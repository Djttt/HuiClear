//! 磁盘快照:给磁盘留「底片」,让空间变化可追溯。
//!
//! 每次快照记录:各卷容量 + 根目录下每个直接子项的占用。
//! 对比两份快照就能回答「最近是什么吃掉了空间」——
//! 这是从一次性清理工具走向持续存储管理的基础。
//!
//! 快照存成 JSON(按时间戳命名),最多保留 30 份,旧的自动清掉。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::collect::child_sizes;

/// 最多保留的快照份数。
const MAX_SNAPSHOTS: usize = 30;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirSnap {
    pub path: String,
    pub bytes: u64,
    pub files: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VolumeSnap {
    pub mount: String,
    pub total_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    /// unix 秒
    pub ts: u64,
    /// 快照的根目录
    pub root: String,
    pub volumes: Vec<VolumeSnap>,
    /// 根目录下各直接子项的占用
    pub top: Vec<DirSnap>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 采集一份快照:卷信息 + root 直接子项占用(并行统计)。
pub fn capture(root: &Path) -> Snapshot {
    let info = crate::system::collect();
    let volumes = info
        .volumes
        .iter()
        .map(|v| VolumeSnap {
            mount: v.mount_point.clone(),
            total_bytes: v.total_bytes,
            available_bytes: v.available_bytes,
        })
        .collect();

    let mut top: Vec<DirSnap> = child_sizes(root)
        .into_iter()
        .map(|(path, stats)| DirSnap {
            path: path.to_string_lossy().to_string(),
            bytes: stats.bytes,
            files: stats.files,
        })
        .collect();
    top.sort_by_key(|d| std::cmp::Reverse(d.bytes));

    Snapshot { ts: now_secs(), root: root.to_string_lossy().to_string(), volumes, top }
}

/// 保存快照到 dir(文件名按时间戳),并清掉超出上限的旧快照。
pub fn save(dir: &Path, snap: &Snapshot) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let file = dir.join(format!("snapshot-{}.json", snap.ts));
    let text = serde_json::to_string_pretty(snap)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(&file, text)?;

    // 清理旧快照
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    files.sort();
    if files.len() > MAX_SNAPSHOTS {
        for old in files.drain(0..files.len() - MAX_SNAPSHOTS) {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(file)
}

/// 读取 dir 下最近两份快照(旧, 新)。不足两份返回 None。
pub fn latest_two(dir: &Path) -> Option<(Snapshot, Snapshot)> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    if files.len() < 2 {
        return None;
    }
    files.sort();
    let newer = files.pop()?;
    let older = files.pop()?;
    let old: Snapshot = serde_json::from_str(&std::fs::read_to_string(older).ok()?).ok()?;
    let new: Snapshot = serde_json::from_str(&std::fs::read_to_string(newer).ok()?).ok()?;
    Some((old, new))
}

/// 一个目录在两份快照之间的变化。
#[derive(Clone, Debug, Serialize)]
pub struct DirDelta {
    pub path: String,
    pub old_bytes: u64,
    pub new_bytes: u64,
    /// 正数 = 增长,负数 = 减少
    pub delta_bytes: i64,
}

/// 对比两份快照:各目录变化 + 卷可用空间变化。
pub fn compare(old: &Snapshot, new: &Snapshot) -> serde_json::Value {
    let mut paths: Vec<&str> = Vec::new();
    for d in old.top.iter().chain(new.top.iter()) {
        if !paths.contains(&d.path.as_str()) {
            paths.push(d.path.as_str());
        }
    }

    let mut deltas: Vec<DirDelta> = paths
        .iter()
        .map(|path| {
            let old_bytes = old.top.iter().find(|d| d.path == *path).map(|d| d.bytes).unwrap_or(0);
            let new_bytes = new.top.iter().find(|d| d.path == *path).map(|d| d.bytes).unwrap_or(0);
            DirDelta {
                path: path.to_string(),
                old_bytes,
                new_bytes,
                delta_bytes: new_bytes as i64 - old_bytes as i64,
            }
        })
        .collect();
    deltas.sort_by_key(|d| std::cmp::Reverse(d.delta_bytes.abs()));

    let volume_delta = old
        .volumes
        .first()
        .zip(new.volumes.first())
        .map(|(o, n)| n.available_bytes as i64 - o.available_bytes as i64)
        .unwrap_or(0);

    serde_json::json!({
        "old_ts": old.ts,
        "new_ts": new.ts,
        "available_delta_bytes": volume_delta,
        "deltas": deltas,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snap(ts: u64, entries: &[(&str, u64)]) -> Snapshot {
        Snapshot {
            ts,
            root: "/test".to_string(),
            volumes: vec![VolumeSnap { mount: "/".into(), total_bytes: 100, available_bytes: 50 }],
            top: entries
                .iter()
                .map(|(p, b)| DirSnap { path: p.to_string(), bytes: *b, files: 1 })
                .collect(),
        }
    }

    #[test]
    fn compare_reports_growth_and_shrink() {
        let old = snap(1, &[("/test/cache", 100), ("/test/docs", 200)]);
        let new = snap(2, &[("/test/cache", 300), ("/test/newdir", 50)]);
        let v = compare(&old, &new);
        let deltas = v["deltas"].as_array().unwrap();
        assert_eq!(deltas.len(), 3);
        // 按变化绝对值降序:cache(+200) 第一
        assert_eq!(deltas[0]["path"], json_str("/test/cache"));
        assert_eq!(deltas[0]["delta_bytes"], json!(200));
        assert_eq!(v["available_delta_bytes"], json!(0));
    }

    fn json_str(s: &str) -> serde_json::Value {
        serde_json::Value::String(s.to_string())
    }

    #[test]
    fn save_and_latest_two_round_trip() {
        let dir = std::env::temp_dir().join(format!("huiclear-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        save(&dir, &snap(100, &[("/a", 10)])).unwrap();
        assert!(latest_two(&dir).is_none());
        save(&dir, &snap(200, &[("/a", 20)])).unwrap();
        save(&dir, &snap(300, &[("/a", 30)])).unwrap();

        let (old, new) = latest_two(&dir).unwrap();
        assert_eq!(old.ts, 200);
        assert_eq!(new.ts, 300);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_snapshots_are_pruned() {
        let dir = std::env::temp_dir().join(format!("huiclear-snapshot-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for ts in 1..=(MAX_SNAPSHOTS + 5) {
            save(&dir, &snap(ts as u64, &[("/a", ts as u64)])).unwrap();
        }
        let count = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(count, MAX_SNAPSHOTS);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
