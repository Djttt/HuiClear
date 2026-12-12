//! 目录树遍历:递归统计文件数与字节数
//!
//! 为什么不用 jwalk:jwalk 0.8 的并行读目录跑在一个**全局 rayon 池**上,
//! 当调用方自己也在 rayon 里并行时(本项目 scanner 就是),池子会饱和并返回
//! `ThreadpoolBusy`。那个错误很容易被当成「这个文件读不了」吞掉,
//! 结果是目录被报成 0 字节 —— 对清理工具来说就是「告诉用户没东西可清」。
//!
//! 这里改成用 rayon 自己做递归:全程只有一个线程池,不存在饱和,
//! 读目录失败会被计入 `errors` 而不是静默变成 0。
//!
//! scanner / safety / rules 三处都用这里,不再各写一遍。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use rayon::prelude::*;

/// 一棵子树的统计结果
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct TreeStats {
    pub files: u64,
    pub bytes: u64,
    /// 读不到的目录/条目数。**不为 0 时结果是不完整的**,调用方应当提示用户
    pub errors: u64,
}

impl TreeStats {
    fn merge(a: TreeStats, b: TreeStats) -> TreeStats {
        TreeStats {
            files: a.files + b.files,
            bytes: a.bytes + b.bytes,
            errors: a.errors + b.errors,
        }
    }

    pub fn is_complete(&self) -> bool {
        self.errors == 0
    }
}

/// 实时计数器:遍历过程中同步累加,让进度界面在单个大目录期间也能看到数字在动。
/// 传 None 表示不需要实时反馈。
pub type Live<'a> = Option<(&'a AtomicU64, &'a AtomicU64)>;

/// 统计一棵子树。符号链接一律跳过(不计大小、不跟随),避免重复计数与成环。
pub fn size_of_tree(root: &Path, cancelled: &AtomicBool, live: Live<'_>) -> TreeStats {
    if cancelled.load(Ordering::Relaxed) {
        return TreeStats::default();
    }

    let meta = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(_) => return TreeStats { errors: 1, ..Default::default() },
    };

    if meta.file_type().is_symlink() {
        return TreeStats::default();
    }
    if meta.is_file() {
        bump(live, 1, meta.len());
        return TreeStats { files: 1, bytes: meta.len(), errors: 0 };
    }
    if !meta.is_dir() {
        return TreeStats::default();
    }

    walk_dir(root, cancelled, live)
}

fn walk_dir(dir: &Path, cancelled: &AtomicBool, live: Live<'_>) -> TreeStats {
    if cancelled.load(Ordering::Relaxed) {
        return TreeStats::default();
    }

    let read = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return TreeStats { errors: 1, ..Default::default() },
    };

    let mut subdirs: Vec<PathBuf> = Vec::new();
    let mut own = TreeStats::default();

    for entry in read {
        if cancelled.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else {
            own.errors += 1;
            continue;
        };

        // symlink_metadata 而不是 entry.file_type():后者的 d_type 在某些文件系统上
        // 会是 Unknown,漏判符号链接就会跟进出环
        let Ok(meta) = entry.metadata() else {
            own.errors += 1;
            continue;
        };
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            subdirs.push(entry.path());
            continue;
        }
        if ft.is_file() {
            own.files += 1;
            own.bytes += meta.len();
        }
    }

    bump(live, own.files, own.bytes);

    // 子目录并行下钻 —— 同一个 rayon 池,不会再出现池饱和
    let subs: TreeStats = subdirs
        .par_iter()
        .map(|d| walk_dir(d, cancelled, live))
        .reduce(TreeStats::default, TreeStats::merge);

    TreeStats::merge(own, subs)
}

fn bump(live: Live<'_>, files: u64, bytes: u64) {
    if let Some((f, b)) = live {
        f.fetch_add(files, Ordering::Relaxed);
        b.fetch_add(bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("huiclear-walk-{name}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn counts_files_and_bytes_recursively() {
        let root = fixture("basic");
        std::fs::create_dir_all(root.join("a/b/c")).unwrap();
        std::fs::write(root.join("f1"), vec![0u8; 10]).unwrap();
        std::fs::write(root.join("a/f2"), vec![0u8; 20]).unwrap();
        std::fs::write(root.join("a/b/c/f3"), vec![0u8; 30]).unwrap();

        let cancelled = AtomicBool::new(false);
        let stats = size_of_tree(&root, &cancelled, None);

        assert_eq!(stats.files, 3);
        assert_eq!(stats.bytes, 60);
        assert!(stats.is_complete());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn symlink_loop_does_not_hang_or_double_count() {
        let root = fixture("loop");
        std::fs::write(root.join("f1"), vec![0u8; 10]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("self")).unwrap();

        let cancelled = AtomicBool::new(false);
        let stats = size_of_tree(&root, &cancelled, None);

        assert_eq!(stats.files, 1, "回环链接不应被跟随");
        assert_eq!(stats.bytes, 10);

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 核心回归:多个子树在 rayon 里并发遍历时,计数不能丢失。
    /// 旧实现用 jwalk 时这里会拿到 ThreadpoolBusy 并静默返回 0。
    #[test]
    fn concurrent_walks_do_not_lose_counts() {
        let root = fixture("concurrent");
        let trees: Vec<PathBuf> = (0..16)
            .map(|i| {
                let d = root.join(format!("t{i}"));
                std::fs::create_dir_all(d.join("nested")).unwrap();
                for j in 0..8 {
                    std::fs::write(d.join(format!("f{j}")), vec![0u8; 100]).unwrap();
                    std::fs::write(d.join("nested").join(format!("g{j}")), vec![0u8; 100])
                        .unwrap();
                }
                d
            })
            .collect();

        let cancelled = AtomicBool::new(false);
        let results: Vec<TreeStats> = trees
            .par_iter()
            .map(|d| size_of_tree(d, &cancelled, None))
            .collect();

        for (i, s) in results.iter().enumerate() {
            assert_eq!(s.files, 16, "第 {i} 棵子树文件数不对: {s:?}");
            assert_eq!(s.bytes, 1600, "第 {i} 棵子树字节数不对: {s:?}");
            assert!(s.is_complete(), "第 {i} 棵子树有读取错误: {s:?}");
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_path_is_reported_as_error_not_zero() {
        let cancelled = AtomicBool::new(false);
        let ghost = std::env::temp_dir().join("huiclear-walk-does-not-exist-xyz");
        let stats = size_of_tree(&ghost, &cancelled, None);
        assert_eq!(stats.files, 0);
        assert!(!stats.is_complete(), "不存在的路径必须被标记为不完整");
    }

    #[test]
    fn cancellation_stops_early() {
        let root = fixture("cancel");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/f"), vec![0u8; 10]).unwrap();

        let cancelled = AtomicBool::new(true);
        let stats = size_of_tree(&root, &cancelled, None);
        assert_eq!(stats.files, 0, "已取消就不该继续统计");

        let _ = std::fs::remove_dir_all(&root);
    }
}