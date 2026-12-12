//! 扫描结果缓存
//!
//! # 诚实说明:这个缓存不精确
//!
//! 目录的 mtime 只在它的**直接**子项增删改时才更新。也就是说:
//! `~/Downloads/node_modules/x/y.log` 变了,`~/Downloads` 的 mtime 纹丝不动。
//! 所以「指纹没变」**不能**证明深层内容没变。
//!
//! 这里用三重约束把误差控制在明面上,而不是假装它精确:
//! 1. 指纹:文件看 (mtime, len);目录额外看直接子项数量 —— 能抓到大部分常见变动
//! 2. TTL:超过时限一律失效,不管指纹对不对
//! 3. 强制重扫:前端始终提供绕过缓存的入口
//!
//! 前端会把「数据来自多久以前的缓存」显示出来,让用户自己判断要不要重扫。

use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 缓存默认有效期(秒)。超过就重新扫描。
pub const DEFAULT_TTL_SECS: u64 = 600;

/// 最多保留多少个根目录的缓存记录,超出按最久未用淘汰
const MAX_ROOTS: usize = 32;

/// 一个顶层条目的指纹与统计
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CachedEntry {
    pub name: String,
    pub path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub fingerprint: Fingerprint,
}

/// 失效判据
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct Fingerprint {
    /// 修改时间(unix 秒);取不到时为 0
    pub mtime: i64,
    /// 文件长度,或目录自身的长度
    pub len: u64,
    /// 直接子项数量。目录深层变动不一定反映在它上面,见模块注释
    pub children: u64,
}

/// 一个扫描根目录的记录
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootRecord {
    pub root: String,
    /// 扫描完成时间(unix 秒)
    pub scanned_at: u64,
    pub total_bytes: u64,
    pub files_scanned: u64,
    pub incomplete: u64,
    pub entries: Vec<CachedEntry>,
}

impl RootRecord {
    pub fn age_secs(&self, now: u64) -> u64 {
        now.saturating_sub(self.scanned_at)
    }
}

/// 整个缓存文件
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cache {
    pub records: HashMap<String, RootRecord>,
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 采集一个路径的指纹。路径消失时返回 None —— 直接判定为失效。
pub fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    // 目录才数直接子项;对超大目录来说这一步远小于完整遍历
    let children = if meta.is_dir() {
        std::fs::read_dir(path).map(|rd| rd.count() as u64).unwrap_or(0)
    } else {
        0
    };

    Some(Fingerprint { mtime, len: meta.len(), children })
}

impl Cache {
    /// 从磁盘读取。文件不存在或损坏时返回空缓存 —— 缓存坏了不该让功能不能用。
    pub fn load(path: &Path) -> Cache {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// 写盘:先写临时文件再 rename,避免写一半被读到
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        let text = serde_json::to_string(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, path)
    }

    /// 命中且未过期才返回。任何指纹对不上都算未命中。
    pub fn lookup(&self, root: &Path, now: u64, ttl_secs: u64) -> Option<&RootRecord> {
        let rec = self.records.get(&root.display().to_string())?;
        if rec.age_secs(now) > ttl_secs {
            return None;
        }
        // 逐条复核指纹。这里只做 stat + 数直接子项,比遍历快几个数量级
        for e in &rec.entries {
            match fingerprint(Path::new(&e.path)) {
                Some(fp) if fp == e.fingerprint => {}
                _ => return None,
            }
        }
        Some(rec)
    }

    /// 写入一条记录,并淘汰过老的根目录
    pub fn store(&mut self, rec: RootRecord) {
        self.records.insert(rec.root.clone(), rec);
        if self.records.len() > MAX_ROOTS {
            let mut keys: Vec<(u64, String)> = self
                .records
                .iter()
                .map(|(k, v)| (v.scanned_at, k.clone()))
                .collect();
            keys.sort();
            let drop_count = self.records.len() - MAX_ROOTS;
            for (_, k) in keys.into_iter().take(drop_count) {
                self.records.remove(&k);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-cache-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn entry(path: &Path) -> CachedEntry {
        CachedEntry {
            name: path.file_name().unwrap().to_string_lossy().to_string(),
            path: path.display().to_string(),
            size_bytes: 100,
            is_dir: path.is_dir(),
            fingerprint: fingerprint(path).unwrap(),
        }
    }

    #[test]
    fn round_trip_through_disk() {
        let dir = fixture("roundtrip");
        let file = dir.join("a.bin");
        std::fs::write(&file, vec![0u8; 100]).unwrap();

        let mut cache = Cache::default();
        cache.store(RootRecord {
            root: dir.display().to_string(),
            scanned_at: now_secs(),
            total_bytes: 100,
            files_scanned: 1,
            incomplete: 0,
            entries: vec![entry(&file)],
        });

        let cache_path = dir.join("cache.json");
        cache.save(&cache_path).unwrap();

        let loaded = Cache::load(&cache_path);
        let hit = loaded.lookup(&dir, now_secs(), DEFAULT_TTL_SECS);
        assert!(hit.is_some(), "刚写入的记录应当命中");
        assert_eq!(hit.unwrap().files_scanned, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_cache_file_is_not_an_error() {
        let cache = Cache::load(Path::new("/nonexistent/huiclear/cache.json"));
        assert!(cache.records.is_empty());
    }

    #[test]
    fn corrupt_cache_file_falls_back_to_empty() {
        let dir = fixture("corrupt");
        let p = dir.join("cache.json");
        std::fs::write(&p, "{ not json").unwrap();
        assert!(Cache::load(&p).records.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ttl_expiry_invalidates() {
        let dir = fixture("ttl");
        let file = dir.join("a.bin");
        std::fs::write(&file, vec![0u8; 100]).unwrap();

        let mut cache = Cache::default();
        let now = now_secs();
        cache.store(RootRecord {
            root: dir.display().to_string(),
            scanned_at: now - 1000,
            total_bytes: 100,
            files_scanned: 1,
            incomplete: 0,
            entries: vec![entry(&file)],
        });

        assert!(cache.lookup(&dir, now, 600).is_none(), "超过 TTL 必须失效");
        assert!(cache.lookup(&dir, now - 1000, 600).is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_change_invalidates() {
        let dir = fixture("change");
        let file = dir.join("a.bin");
        std::fs::write(&file, vec![0u8; 100]).unwrap();

        let mut cache = Cache::default();
        let now = now_secs();
        cache.store(RootRecord {
            root: dir.display().to_string(),
            scanned_at: now,
            total_bytes: 100,
            files_scanned: 1,
            incomplete: 0,
            entries: vec![entry(&file)],
        });
        assert!(cache.lookup(&dir, now, DEFAULT_TTL_SECS).is_some());

        // 改内容 → 长度变了 → 必须失效
        std::fs::write(&file, vec![0u8; 999]).unwrap();
        assert!(
            cache.lookup(&dir, now, DEFAULT_TTL_SECS).is_none(),
            "文件内容变化后缓存必须失效"
        );

        // 删掉 → 指纹取不到 → 必须失效
        std::fs::remove_file(&file).unwrap();
        assert!(cache.lookup(&dir, now, DEFAULT_TTL_SECS).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adding_a_child_to_a_dir_invalidates() {
        let dir = fixture("childcount");
        let sub = dir.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a"), vec![0u8; 10]).unwrap();

        let mut cache = Cache::default();
        let now = now_secs();
        cache.store(RootRecord {
            root: dir.display().to_string(),
            scanned_at: now,
            total_bytes: 10,
            files_scanned: 1,
            incomplete: 0,
            entries: vec![entry(&sub)],
        });
        assert!(cache.lookup(&dir, now, DEFAULT_TTL_SECS).is_some());

        std::fs::write(sub.join("b"), vec![0u8; 10]).unwrap();
        assert!(
            cache.lookup(&dir, now, DEFAULT_TTL_SECS).is_none(),
            "子目录条目数变化后缓存必须失效"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn store_evicts_oldest_roots() {
        let dir = fixture("evict");
        let mut cache = Cache::default();
        for i in 0..(MAX_ROOTS + 5) {
            cache.store(RootRecord {
                root: format!("/fake/root-{i}"),
                scanned_at: 1000 + i as u64,
                total_bytes: 0,
                files_scanned: 0,
                incomplete: 0,
                entries: vec![],
            });
        }
        assert_eq!(cache.records.len(), MAX_ROOTS);
        // 最老的 5 条应该被淘汰
        assert!(cache.records.contains_key("/fake/root-31"));
        assert!(!cache.records.contains_key("/fake/root-0"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}