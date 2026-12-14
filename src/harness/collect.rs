//! 采集器:并行收集文件信息、识别开发环境、按类型统计空间。
//!
//! Disk Perception 层的底层 —— 上面所有 disk_*/file_* 工具都从这里取数。
//! 全部走 rayon 单线程池递归(与 walk 模块同一套做法,避免池饱和),
//! 带条目上限与深度上限:模型要的是「哪里空间大」,不是全盘清单。
//!
//! 符号链接一律跳过:不跟随、不计数,避免重复统计与成环。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use rayon::prelude::*;

use super::risk::{DEV_ARTIFACT_NAMES, DEV_CACHE_NAMES};

/// 一个文件的采集结果。
#[derive(Clone, Debug)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    /// 修改时间(unix 秒);拿不到为 None
    pub modified: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct CollectOpts {
    /// 只要不小于这个体积的文件(0 = 全部)
    pub min_size: u64,
    /// 只要修改时间早于这个 unix 秒的文件(None = 不限)
    pub modified_before: Option<u64>,
    /// 最多收集多少个文件(超出即停,置 truncated)
    pub max_entries: usize,
    /// 最大递归深度(None = 不限)
    pub max_depth: Option<usize>,
    /// 这些名字的目录不下钻(默认跳过 .git)
    pub skip_names: &'static [&'static str],
}

impl Default for CollectOpts {
    fn default() -> Self {
        CollectOpts {
            min_size: 0,
            modified_before: None,
            max_entries: 100_000,
            max_depth: None,
            skip_names: &[".git"],
        }
    }
}

#[derive(Debug)]
pub struct Collected {
    pub files: Vec<FileEntry>,
    /// 达到上限提前停止
    pub truncated: bool,
    /// 读不了的目录数 —— 不为 0 时结果不完整
    pub errors: u64,
}

fn unix_of(time: std::time::SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn walk(dir: &Path, depth: usize, opts: &CollectOpts, budget: &AtomicU64, truncated: &AtomicBool, errors: &AtomicU64) -> Vec<FileEntry> {
    if budget.load(Ordering::Relaxed) == 0 {
        truncated.store(true, Ordering::Relaxed);
        return Vec::new();
    }
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => {
            errors.fetch_add(1, Ordering::Relaxed);
            return Vec::new();
        }
    };

    let mut files = Vec::new();
    let mut subdirs = Vec::new();
    for entry in read.flatten() {
        // DirEntry::file_type 不跟随符号链接 —— 符号链接一律跳过
        let Ok(file_type) = entry.file_type() else { continue };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if opts.skip_names.iter().any(|s| *s == name) {
                continue;
            }
            let can_go = opts.max_depth.map_or(true, |d| depth + 1 <= d);
            if can_go {
                subdirs.push(entry.path());
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if meta.len() < opts.min_size {
            continue;
        }
        let modified = unix_of(meta.modified().unwrap_or_else(|_| SystemTime::now()));
        if let Some(before) = opts.modified_before {
            if modified.map_or(false, |m| m >= before) {
                continue;
            }
        }
        // 预算扣减:超了就停,不再收集
        if budget.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |b| {
            b.checked_sub(1)
        }).is_err() {
            truncated.store(true, Ordering::Relaxed);
            break;
        }
        files.push(FileEntry { path: entry.path(), size: meta.len(), modified });
    }

    let deeper: Vec<FileEntry> = subdirs
        .par_iter()
        .flat_map(|d| walk(d, depth + 1, opts, budget, truncated, errors))
        .collect();
    files.extend(deeper);
    files
}

/// 并行收集文件(带过滤与上限)。
pub fn collect_files(root: &Path, opts: &CollectOpts) -> Collected {
    let budget = AtomicU64::new(opts.max_entries.max(1) as u64);
    let truncated = AtomicBool::new(false);
    let errors = AtomicU64::new(0);
    let files = walk(root, 0, opts, &budget, &truncated, &errors);
    Collected {
        files,
        truncated: truncated.load(Ordering::Relaxed),
        errors: errors.load(Ordering::Relaxed),
    }
}

// ---------------------------------------------------------------------------
// 开发环境识别
// ---------------------------------------------------------------------------

/// 一个识别出来的开发环境/构建产物。
#[derive(Clone, Debug, serde::Serialize)]
pub struct DevHit {
    pub path: String,
    pub kind: String,
    pub size_bytes: u64,
    pub file_count: u64,
    pub modified: Option<u64>,
    /// 旁边有依赖声明(package.json / pyproject.toml / Cargo.toml 等)—— 可重建
    pub rebuild_hint: bool,
}

/// 依赖声明文件:有它,删了也能重建。
fn has_manifest(dir: &Path) -> bool {
    const NAMES: &[&str] = &[
        "package.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock",
        "pyproject.toml", "requirements.txt", "Pipfile", "Cargo.toml",
        "build.gradle", "pom.xml", "go.mod",
    ];
    NAMES.iter().any(|n| dir.join(n).exists())
}

fn dev_kind(name: &str) -> Option<&'static str> {
    if DEV_CACHE_NAMES.contains(&name) {
        Some("dev_cache")
    } else if DEV_ARTIFACT_NAMES.contains(&name) {
        Some("build_artifact")
    } else {
        None
    }
}

/// 扫描 root 下的开发依赖缓存与构建产物(node_modules、.venv、target 等)。
/// 命中即整体上报、不再下钻;按层并行,深度受限,防止扫到磁盘尽头。
pub fn find_dev_envs(root: &Path, max_depth: usize, max_results: usize) -> (Vec<DevHit>, bool, u64) {
    let mut hits: Vec<DevHit> = Vec::new();
    let mut frontier = vec![root.to_path_buf()];
    let mut truncated = false;
    let mut errors = 0u64;

    for _level in 0..max_depth {
        if hits.len() >= max_results || frontier.is_empty() {
            break;
        }
        let mut next_frontier = Vec::new();
        let mut level_hits: Vec<DevHit> = Vec::new();

        for dir in &frontier {
            let read = match std::fs::read_dir(dir) {
                Ok(r) => r,
                Err(_) => {
                    errors += 1;
                    continue;
                }
            };
            for entry in read.flatten() {
                let Ok(file_type) = entry.file_type() else { continue };
                if file_type.is_symlink() || !file_type.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_lowercase();
                if name == ".git" {
                    continue;
                }
                match dev_kind(&name) {
                    Some(kind) => {
                        let stats = crate::walk::size_of_tree(&entry.path(), &AtomicBool::new(false), None);
                        let modified = entry
                            .metadata()
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .and_then(unix_of);
                        let parent = entry.path().parent().map(|p| p.to_path_buf()).unwrap_or_default();
                        level_hits.push(DevHit {
                            path: entry.path().to_string_lossy().to_string(),
                            kind: kind.to_string(),
                            size_bytes: stats.bytes,
                            file_count: stats.files,
                            modified,
                            rebuild_hint: has_manifest(&parent),
                        });
                    }
                    None => next_frontier.push(entry.path()),
                }
            }
        }

        level_hits.sort_by_key(|h| std::cmp::Reverse(h.size_bytes));
        let room = max_results.saturating_sub(hits.len());
        if level_hits.len() > room {
            truncated = true;
        }
        hits.extend(level_hits.into_iter().take(room));
        frontier = next_frontier;
    }

    (hits, truncated, errors)
}

// ---------------------------------------------------------------------------
// 类型统计
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize)]
pub struct TypeStat {
    pub extension: String,
    pub count: u64,
    pub bytes: u64,
}

/// 按扩展名统计目录里的文件数量与体积,取前 max_types 个。
pub fn type_stats(root: &Path, max_types: usize) -> (Vec<TypeStat>, usize, bool) {
    let opts = CollectOpts { max_entries: 200_000, ..Default::default() };
    let collected = collect_files(root, &opts);

    let mut agg: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
    for f in &collected.files {
        let ext = f.path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_else(|| "(无扩展名)".to_string());
        let slot = agg.entry(ext).or_insert((0, 0));
        slot.0 += 1;
        slot.1 += f.size;
    }

    let mut stats: Vec<TypeStat> = agg
        .into_iter()
        .map(|(extension, (count, bytes))| TypeStat { extension, count, bytes })
        .collect();
    stats.sort_by_key(|s| std::cmp::Reverse(s.bytes));
    stats.truncate(max_types);

    (stats, collected.files.len(), collected.truncated)
}

// ---------------------------------------------------------------------------
// 直接子项统计(snapshot / largest items 用)
// ---------------------------------------------------------------------------

/// 并行统计一个目录下每个直接子项的递归占用。
pub fn child_sizes(dir: &Path) -> Vec<(PathBuf, crate::walk::TreeStats)> {
    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let children: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .collect();
    children
        .par_iter()
        .map(|p| {
            let stats = crate::walk::size_of_tree(p, &AtomicBool::new(false), None);
            (p.clone(), stats)
        })
        .collect()
}
