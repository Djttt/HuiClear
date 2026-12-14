//! 扫描引擎:rayon 并行遍历 + 独立进度 ticker
//! - 后台线程扫描,进度经 Tauri 事件推送(scan-progress / scan-finished)
//! - 支持按 scan_id 取消
//! - 包含隐藏文件(清理工具需要看到 .cache 之类的目录)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rayon::prelude::*;
use serde::Serialize;
use tauri::{AppHandle, Emitter};

use crate::walk;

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
    pub elapsed_ms: u64,
    /// 平均吞吐,给前端显示 MB/s —— 数字在动比进度条在动更能说明「没卡死」
    pub bytes_per_sec: u64,
}

/// 一次扫描的共享状态。计数器由 rayon / jwalk 的多个线程并发累加,
/// 进度 ticker 线程只读不写。
struct ScanState {
    files_scanned: AtomicU64,
    bytes_scanned: AtomicU64,
    done_children: AtomicUsize,
    /// 读不到 / 无权限的条目数。不为 0 表示扫描结果不完整
    incomplete: AtomicU64,
    /// 当前正在扫描的路径。加锁写入的频率被限制在浅层目录,不会成为热点。
    current: Mutex<String>,
    /// 扫描结束标志,ticker 线程据此退出
    done: AtomicBool,
}

impl ScanState {
    fn new() -> Arc<Self> {
        Arc::new(ScanState {
            files_scanned: AtomicU64::new(0),
            bytes_scanned: AtomicU64::new(0),
            done_children: AtomicUsize::new(0),
            incomplete: AtomicU64::new(0),
            current: Mutex::new(String::new()),
            done: AtomicBool::new(false),
        })
    }

    fn set_current(&self, path: &str) {
        if let Ok(mut cur) = self.current.lock() {
            *cur = path.to_string();
        }
    }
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
    /// 无权限 / 读不到的条目数。不为 0 时 total_bytes 是低估的
    pub incomplete: u64,
    /// 结果来自缓存。前端必须显示出来 —— 缓存不保证反映深层变动
    pub from_cache: bool,
    /// 缓存年龄(秒);非缓存结果为 0
    pub cached_age_secs: u64,
    pub entries: Vec<EntryInfo>,
}

/// 启动扫描的结果。
///
/// 缓存命中时**不发事件**,而是把结果直接跟着返回值带回去。原因是一个竞态:
/// 前端要等 invoke 返回才知道 scan_id,如果这里同步 emit,事件会先到,
/// 前端按 scan_id 过滤时把它丢掉,界面就永远卡在「扫描中」。
#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartOutcome {
    Cached(ScanFinished),
    Started { scan_id: String },
}

/// 校验路径并注册任务,然后在后台线程启动扫描。
/// `force` 为真时绕过缓存,`cache_path` 为 None 时完全不用缓存。
pub fn start(
    app: AppHandle,
    registry: ScanRegistry,
    scan_id: String,
    root: PathBuf,
    top: usize,
    force: bool,
    cache_ttl_secs: u64,
    cache_path: Option<PathBuf>,
) -> anyhow::Result<StartOutcome> {
    let meta = std::fs::metadata(&root)?;
    if !meta.is_dir() {
        anyhow::bail!("不是目录: {}", root.display());
    }

    if !force {
        if let Some(cp) = cache_path.as_ref() {
            let cache = crate::cache::Cache::load(cp);
            let now = crate::cache::now_secs();
            if let Some(rec) = cache.lookup(&root, now, cache_ttl_secs) {
                return Ok(StartOutcome::Cached(ScanFinished {
                    scan_id,
                    root: rec.root.clone(),
                    total_bytes: rec.total_bytes,
                    files_scanned: rec.files_scanned,
                    elapsed_ms: 0,
                    cancelled: false,
                    incomplete: rec.incomplete,
                    from_cache: true,
                    cached_age_secs: rec.age_secs(now),
                    entries: rec
                        .entries
                        .iter()
                        .map(|e| EntryInfo {
                            name: e.name.clone(),
                            path: e.path.clone(),
                            size_bytes: e.size_bytes,
                            is_dir: e.is_dir,
                        })
                        .collect(),
                }));
            }
        }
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

    let worker_scan_id = scan_id.clone();
    std::thread::Builder::new()
        .name("scan-worker".into())
        .spawn(move || {
            run_scan(
                app,
                registry.clone(),
                worker_scan_id,
                root,
                children,
                total_children,
                top,
                cancelled,
                cache_path,
            )
        })
        .map_err(|e| anyhow::anyhow!("无法启动扫描线程: {e}"))?;

    Ok(StartOutcome::Started { scan_id })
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
    cache_path: Option<PathBuf>,
) {
    let started = Instant::now();
    let state = ScanState::new();

    // 独立的进度 ticker:每 200ms 无条件推送一次。
    // 关键点是它**不依赖任何子项完成** —— 旧实现在单个大目录扫描期间
    // 一个事件都发不出来,进度条会静止几十秒,看起来像卡死。
    let ticker = {
        let app = app.clone();
        let scan_id = scan_id.clone();
        let state = state.clone();
        std::thread::Builder::new()
            .name("scan-ticker".into())
            .spawn(move || {
                while !state.done.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    emit_progress(
                        &app, &scan_id, &state, started, total_children,
                    );
                }
            })
    };

    // rayon 并行:每个顶层子项一个任务,内部再由 walk 递归下钻
    let entries: Vec<EntryInfo> = children
        .par_iter()
        .filter_map(|child| {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }

            state.set_current(&child.display().to_string());
            let stats = entry_size(child, &cancelled, &state);
            // 读不到的目录数。以前这类错误被静默吞掉,大小会凭空变 0
            if !stats.is_complete() {
                state.incomplete.fetch_add(stats.errors, Ordering::Relaxed);
            }
            state.done_children.fetch_add(1, Ordering::Relaxed);

            Some(EntryInfo {
                name: child
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default(),
                path: child.display().to_string(),
                size_bytes: stats.bytes,
                is_dir: child.is_dir(),
            })
        })
        .collect();

    state.done.store(true, Ordering::Relaxed);
    if let Ok(handle) = ticker {
        let _ = handle.join();
    }

    let mut entries = entries;
    entries.sort_by(|a, b| b.size_bytes.cmp(&a.size_bytes));
    entries.truncate(top);

    let total_bytes = state.bytes_scanned.load(Ordering::Relaxed);
    let files_scanned = state.files_scanned.load(Ordering::Relaxed);
    let incomplete = state.incomplete.load(Ordering::Relaxed);
    let was_cancelled = cancelled.load(Ordering::Relaxed);

    // 写缓存。被取消的结果不写 —— 它是残缺的,下次会当成有效数据用。
    // 注意只缓存截断后的 top N:校验也只覆盖这几条,更深的变动靠 TTL 兜底。
    if let (Some(cp), false) = (&cache_path, was_cancelled) {
        let now = crate::cache::now_secs();
        let mut cache = crate::cache::Cache::load(cp);
        cache.store(crate::cache::RootRecord {
            root: root.display().to_string(),
            scanned_at: now,
            total_bytes,
            files_scanned,
            incomplete,
            entries: entries
                .iter()
                .filter_map(|e| {
                    let fp = crate::cache::fingerprint(std::path::Path::new(&e.path))?;
                    Some(crate::cache::CachedEntry {
                        name: e.name.clone(),
                        path: e.path.clone(),
                        size_bytes: e.size_bytes,
                        is_dir: e.is_dir,
                        fingerprint: fp,
                    })
                })
                .collect(),
        });
        let _ = cache.save(cp);
    }

    let finished = ScanFinished {
        scan_id: scan_id.clone(),
        root: root.display().to_string(),
        total_bytes,
        files_scanned,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled: was_cancelled,
        incomplete,
        from_cache: false,
        cached_age_secs: 0,
        entries,
    };
    let _ = app.emit(EVENT_FINISHED, &finished);

    registry.lock().unwrap().remove(&scan_id);
}

/// 推送一次进度快照
fn emit_progress(
    app: &AppHandle,
    scan_id: &str,
    state: &ScanState,
    started: Instant,
    total_children: usize,
) {
    let elapsed = started.elapsed();
    let elapsed_ms = elapsed.as_millis() as u64;
    let bytes = state.bytes_scanned.load(Ordering::Relaxed);
    let current = state
        .current
        .lock()
        .map(|c| c.clone())
        .unwrap_or_default();

    let _ = app.emit(
        EVENT_PROGRESS,
        &ScanProgress {
            scan_id: scan_id.to_string(),
            done_children: state.done_children.load(Ordering::Relaxed),
            total_children,
            files_scanned: state.files_scanned.load(Ordering::Relaxed),
            bytes_scanned: bytes,
            current,
            elapsed_ms,
            bytes_per_sec: if elapsed_ms > 0 {
                bytes / (elapsed_ms / 1000).max(1)
            } else {
                0
            },
        },
    );
}

/// 统计一个顶层条目的大小。遍历交给 walk::size_of_tree —— 同一个 rayon 池,
/// 不会像 jwalk 那样在池饱和时静默返回 0。
fn entry_size(path: &Path, cancelled: &AtomicBool, state: &ScanState) -> walk::TreeStats {
    walk::size_of_tree(
        path,
        cancelled,
        Some((&state.files_scanned, &state.bytes_scanned)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 契约:缓存命中时结果跟着返回值走。钉住序列化形态,
    /// 前端按这个形状读 —— 内部标签会把内层字段摊平到顶层。
    #[test]
    fn start_outcome_cached_shape_is_flat() {
        let finished = ScanFinished {
            scan_id: "s1".to_string(),
            root: "/tmp".to_string(),
            total_bytes: 10,
            files_scanned: 1,
            elapsed_ms: 5,
            cancelled: false,
            incomplete: 0,
            from_cache: true,
            cached_age_secs: 30,
            entries: vec![],
        };
        let value = serde_json::to_value(StartOutcome::Cached(finished)).expect("序列化");
        assert_eq!(value["kind"].as_str(), Some("cached"));
        // 字段摊平在顶层,不在 finished 键下
        assert_eq!(value["total_bytes"].as_u64(), Some(10));
        assert!(value.get("finished").is_none());

        let started = serde_json::to_value(StartOutcome::Started { scan_id: "s2".to_string() })
            .expect("序列化");
        assert_eq!(started["kind"].as_str(), Some("started"));
        assert_eq!(started["scan_id"].as_str(), Some("s2"));
    }

    /// `name` 必须每个测试唯一:同一测试二进制里所有测试共享同一个进程 id。
    fn fixture(name: &str) -> PathBuf {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("huiclear-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// 验证计数管线:entry_size 现在写进 ScanState,重构时很容易把计数写丢
    #[test]
    fn entry_size_accumulates_into_state() {
        let root = fixture("scanner-count");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("top.bin"), vec![7u8; 100]).unwrap();
        std::fs::write(root.join("a/one.bin"), vec![7u8; 200]).unwrap();
        std::fs::write(root.join("a/b/two.bin"), vec![7u8; 300]).unwrap();

        let cancelled = AtomicBool::new(false);
        let state = ScanState::new();
        let stats = entry_size(&root, &cancelled, &state);

        assert_eq!(stats.files, 3);
        assert_eq!(stats.bytes, 600);
        assert!(stats.is_complete());
        // 实时计数器同步累加,进度界面靠它在大目录期间也能显示变化
        assert_eq!(state.files_scanned.load(Ordering::Relaxed), 3);
        assert_eq!(state.bytes_scanned.load(Ordering::Relaxed), 600);
        assert_eq!(state.incomplete.load(Ordering::Relaxed), 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 符号链接既不能重复计数,也不能成环
    #[cfg(unix)]
    #[test]
    fn symlink_is_not_followed() {
        let root = fixture("scanner-link");
        std::fs::write(root.join("real.bin"), vec![7u8; 500]).unwrap();
        std::os::unix::fs::symlink(&root, root.join("loop")).unwrap();

        let cancelled = AtomicBool::new(false);
        let state = ScanState::new();
        let stats = entry_size(&root, &cancelled, &state);

        assert_eq!(stats.files, 1, "回环符号链接不应导致重复计数");
        assert_eq!(stats.bytes, 500);
        assert_eq!(state.files_scanned.load(Ordering::Relaxed), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 并发扫描多个顶层子项时计数不能丢失。
    /// 回归:jwalk 版本在这里会拿到 ThreadpoolBusy 并静默返回 0。
    #[test]
    fn parallel_children_are_all_counted() {
        let root = fixture("scanner-parallel");
        let dirs: Vec<PathBuf> = (0..12)
            .map(|i| {
                let d = root.join(format!("d{i}"));
                std::fs::create_dir_all(&d).unwrap();
                for j in 0..10 {
                    std::fs::write(d.join(format!("f{j}")), vec![0u8; 50]).unwrap();
                }
                d
            })
            .collect();

        let cancelled = AtomicBool::new(false);
        let state = ScanState::new();
        let results: Vec<walk::TreeStats> = dirs
            .par_iter()
            .map(|d| entry_size(d, &cancelled, &state))
            .collect();

        for (i, s) in results.iter().enumerate() {
            assert_eq!(s.files, 10, "第 {i} 个子项文件数不对: {s:?}");
            assert_eq!(s.bytes, 500, "第 {i} 个子项字节数不对: {s:?}");
            assert!(s.is_complete(), "第 {i} 个子项统计不完整: {s:?}");
        }
        assert_eq!(state.files_scanned.load(Ordering::Relaxed), 120);

        let _ = std::fs::remove_dir_all(&root);
    }
}
