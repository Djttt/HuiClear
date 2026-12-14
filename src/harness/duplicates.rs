//! 重复文件检测:体积预过滤 + 内容哈希。
//!
//! 只看文件名会误判,所以分两步:
//! 1. 按体积分组 —— 体积不同必然不是重复,先排除大头;
//! 2. 对同体积组做内容哈希 —— 小文件(≤64MB)全量哈希,
//!    大文件取「头部 + 尾部 + 体积」哈希,兼顾速度与区分度。
//!
//! 哈希用的是 std 的 SipHash,不是加密哈希 —— 它的用途是**预过滤**,
//! 真正删除仍要过安全层与用户确认,碰撞不构成安全问题。

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Serialize;

use super::collect::{collect_files, CollectOpts};

/// 全量哈希的体积上限;超过就只哈希头尾。
const FULL_HASH_LIMIT: u64 = 64 * 1024 * 1024;
/// 头尾各取多少字节。
const EDGE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct DupGroup {
    /// 每个文件的体积(组内相同)
    pub size_bytes: u64,
    pub hash: String,
    /// 组内文件路径
    pub files: Vec<String>,
    /// 保留一份、删掉其余可回收的体积
    pub wasted_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DupReport {
    pub groups: Vec<DupGroup>,
    /// 参与检测的文件数
    pub scanned_files: usize,
    pub truncated: bool,
    pub errors: u64,
}

/// 对一个文件做内容哈希。
fn hash_file(path: &Path, size: u64) -> Option<u64> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut hasher = DefaultHasher::new();

    if size <= FULL_HASH_LIMIT {
        let mut buf = Vec::new();
        file.read_to_end(&mut buf).ok()?;
        buf.hash(&mut hasher);
    } else {
        let mut head = vec![0u8; EDGE_BYTES];
        let mut tail = vec![0u8; EDGE_BYTES];
        file.read_exact(&mut head).ok()?;
        use std::io::Seek;
        file.seek(std::io::SeekFrom::End(-(EDGE_BYTES as i64))).ok()?;
        file.read_exact(&mut tail).ok()?;
        head.hash(&mut hasher);
        tail.hash(&mut hasher);
        size.hash(&mut hasher);
    }
    Some(hasher.finish())
}

/// 在 root 下查找重复文件。
pub fn find_duplicates(root: &Path, min_size_bytes: u64, max_groups: usize) -> DupReport {
    let opts = CollectOpts {
        min_size: min_size_bytes,
        max_entries: 100_000,
        ..Default::default()
    };
    let collected = collect_files(root, &opts);

    // 体积预过滤:只有同体积的文件才可能重复
    let mut by_size: BTreeMap<u64, Vec<PathBuf>> = Default::default();
    for f in &collected.files {
        by_size.entry(f.size).or_default().push(f.path.clone());
    }

    let candidates: Vec<(u64, &Vec<PathBuf>)> = by_size
        .iter()
        .filter(|(_, v)| v.len() >= 2)
        .map(|(size, v)| (*size, v))
        .collect();

    // 并行哈希各候选组
    let hashed: Vec<(u64, u64, PathBuf)> = candidates
        .par_iter()
        .flat_map(|(size, group)| {
            group
                .par_iter()
                .filter_map(|p| hash_file(p, *size).map(|h| (*size, h, p.clone())))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut by_hash: BTreeMap<(u64, u64), Vec<PathBuf>> = Default::default();
    for (size, hash, path) in hashed {
        by_hash.entry((size, hash)).or_default().push(path);
    }

    let mut groups: Vec<DupGroup> = by_hash
        .into_iter()
        .filter(|(_, files)| files.len() >= 2)
        .map(|((size, hash), files)| DupGroup {
            size_bytes: size,
            hash: format!("{hash:016x}"),
            wasted_bytes: (files.len() as u64 - 1).saturating_mul(size),
            files: files.iter().map(|p| p.to_string_lossy().to_string()).collect(),
        })
        .collect();

    groups.sort_by_key(|g| std::cmp::Reverse(g.wasted_bytes));
    let truncated = groups.len() > max_groups;
    groups.truncate(max_groups);

    DupReport {
        groups,
        scanned_files: collected.files.len(),
        truncated: truncated || collected.truncated,
        errors: collected.errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-dup-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn identical_files_are_grouped() {
        let dir = fixture("identical");
        std::fs::write(dir.join("a.bin"), vec![7u8; 1000]).unwrap();
        std::fs::write(dir.join("b.bin"), vec![7u8; 1000]).unwrap();
        std::fs::write(dir.join("c.bin"), vec![9u8; 1000]).unwrap();
        std::fs::write(dir.join("small.txt"), b"tiny").unwrap();

        let report = find_duplicates(&dir, 100, 10);
        assert_eq!(report.groups.len(), 1);
        let g = &report.groups[0];
        assert_eq!(g.size_bytes, 1000);
        assert_eq!(g.files.len(), 2);
        assert_eq!(g.wasted_bytes, 1000);
        // small.txt 低于 min_size,不参与
        assert_eq!(report.scanned_files, 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn same_size_different_content_is_not_duplicate() {
        let dir = fixture("differ");
        std::fs::write(dir.join("x.bin"), vec![1u8; 500]).unwrap();
        std::fs::write(dir.join("y.bin"), vec![2u8; 500]).unwrap();

        let report = find_duplicates(&dir, 100, 10);
        assert!(report.groups.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nested_duplicates_are_found() {
        let dir = fixture("nested");
        std::fs::create_dir_all(dir.join("sub/deep")).unwrap();
        std::fs::write(dir.join("top.bin"), vec![5u8; 300]).unwrap();
        std::fs::write(dir.join("sub/deep/copy.bin"), vec![5u8; 300]).unwrap();

        let report = find_duplicates(&dir, 100, 10);
        assert_eq!(report.groups.len(), 1);
        assert_eq!(report.groups[0].files.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
