//! 扫描引擎:jwalk 并行遍历 + rayon 顶层聚合
//! - 后台线程扫描,进度经 Tauri 事件推送(scan-progress / scan-finished)
//! - 支持按 scan_id 取消
//! - 包含隐藏文件(清理工具需要看到 .cache 之类的目录)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use jwalk::WalkDir;
use rayon::prelude::*;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// 进度事件名
pub const EVENT_PROGRESS: &str = "scan-progress";
/// 完成事件名
pub const EVENT_FINISHED: &str = "scan-finished";

/// 扫描任务注册表:scan_id -> 取消标志
pub type ScanRegistry = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

static SCAN_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn next_scan_id() -> String {
    format!("scan-{}", SCAN_COUNTER.fetch_add(1, Ordering::Relaxed) + 1)
}

/// 扫描结果中的单个条目(顶层子项)
#[derive(Debug, Clone, Serialize)]
pub struct EntryInfo {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

/// 扫描进度事件负载
#[derive(Clone, Serialize)]
pub struct ScanProgress {
    pub scan_id: String,
    pub done_children: usize,
    pub total_children: usize,
    pub files_scanned: u64,
    pub bytes_scanned: u64,
    pub current: String,
}

/// 扫描完成事件负载
#[derive(Clone, Serialize)]
pub struct ScanFinished {
    pub scan_id: String,
    pub root: String,
    pub total_bytes: u64,
    pub files_scanned: u64,
    pub elapsed_ms: u64,
    pub cancelled: bool,
    pub entries: Vec<EntryInfo>,
}

/// 校验路径并注册任务,然后在后台线程启动扫描
pub fn start(
    app: AppHandle,
    registry: ScanRegistry,
    scan_id: String,
    root: PathBuf,
    top: usize,
) -> anyhow::Result<()> {
    let meta = std::fs::metadata(&root)?;
    if !meta.is_dir() {
        anyhow::bail!("不是目录: {}", root.display());
    }

    let children: Vec<PathBuf> = std::fs::read_dir(&root)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .collect();
    let total_children = children.len();

    let cancelled = Arc::new(AtomicBool::new(false));
    registry
        .lock()
        .unwrap()
        .insert(scan_id.clone(), cancelled.clone());

    std::thread::Builder::new()
        .name("scan-worker".into())
        .spawn(move || {
            run_scan(
                app,
                registry.clone(),
                scan_id,
                root,
                children,
                total_children,
                top,
                cancelled,
            )
        })
        .map_err(|e| anyhow::anyhow!("无法启动扫描线程: {e}"))?;

    Ok(())
}

fn run_scan(
    app: AppHandle,
    registry: ScanRegistry,
    scan_id: String,
    root: PathBuf,
    children: Vec<PathBuf>,
    total_children: usize,
    top: usize,
    cancelled: Arc<AtomicBool>,
) {
    let started = Instant::now();
    let files_scanned = AtomicU64::new(0);
    let bytes_scanned = AtomicU64::new(0);
    let done_children = AtomicUsize::new(0);
    let last_emit_ms = AtomicU64::new(0);

    // rayon 并行:每个顶层子项一个任务,内部再用 jwalk 并行下钻
    let entries: Vec<EntryInfo> = children
        .par_iter()
        .filter_map(|child| {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }

            let size = entry_size(child, &cancelled, &files_scanned, &bytes_scanned);
            let done = done_children.fetch_add(1, Ordering::Relaxed) + 1;

            // 节流:约每 200ms 推送一次进度
            let elapsed_ms = started.elapsed().as_millis() as u64;
            if elapsed_ms - last_emit_ms.load(Ordering::Relaxed) >= 200 || done == total_children
            {
                last_emit_ms.store(elapsed_ms, Ordering::Relaxed);
                let progress = ScanProgress {
                    scan_id: scan_id.clone(),
                    done_children: done,
                    total_children,
                    files_scanned: files_scanned.load(Ordering::Relaxed),
                    bytes_scanned: bytes_scanned.load(Ordering::Relaxed),
                    current: child.display().to_string(),
                };
                let _ = app.emit(EVENT_PROGRESS, &progress);
            }

            Some(EntryInfo {
                name: child
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                path: child.display().to_string(),
                size_bytes: size,
                is_dir: child.is_dir(),
            })
        })
        .collect();

    let mut entries = entries;
    entries.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    entries.truncate(top);

    let finished = ScanFinished {
        scan_id: scan_id.clone(),
        root: root.display().to_string(),
        total_bytes: bytes_scanned.load(Ordering::Relaxed),
        files_scanned: files_scanned.load(Ordering::Relaxed),
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled: cancelled.load(Ordering::Relaxed),
        entries,
    };
    let _ = app.emit(EVENT_FINISHED, &finished);

    registry.lock().unwrap().remove(&scan_id);
}

/// 递归统计一个顶层条目的大小(符号链接不计,避免重复/环)
fn entry_size(
    path: &Path,
    cancelled: &AtomicBool,
    files: &AtomicU64,
    bytes: &AtomicU64,
) -> u64 {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        files.fetch_add(1, Ordering::Relaxed);
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }

    let sub_total = AtomicU64::new(0);
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .for_each(|result| {
            let Ok(entry) = result else { return };
            if cancelled.load(Ordering::Relaxed) {
                return;
            }
            let file_type = entry.file_type();
            if file_type.is_dir() || file_type.is_symlink() {
                return;
            }
            if let Ok(meta) = entry.metadata() {
                files.fetch_add(1, Ordering::Relaxed);
                bytes.fetch_add(meta.len(), Ordering::Relaxed);
                sub_total.fetch_add(meta.len(), Ordering::Relaxed);
            }
        });
    sub_total.load(Ordering::Relaxed)
}
