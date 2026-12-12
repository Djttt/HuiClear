//! 清理记录:读取安全层写下的审计日志
//!
//! 后端一直在往 `trash-history.jsonl` 追加记录,但之前没有任何界面能看到 ——
//! 删了什么、释放了多少、日志在哪,全都查不到。这个模块把它读出来。

use std::path::Path;

use serde::{Deserialize, Serialize};

/// 单条审计记录。字段与安全层写入时的 JSON 保持一致。
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HistoryEntry {
    /// unix 秒
    pub ts: u64,
    pub path: String,
    pub size_bytes: u64,
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// 读取结果
#[derive(Clone, Serialize)]
pub struct History {
    /// 最新在前
    pub entries: Vec<HistoryEntry>,
    /// 成功移入回收站的总量
    pub freed_bytes: u64,
    pub success_count: u64,
    pub failure_count: u64,
    pub log_path: String,
}

impl History {
    fn empty(log_path: String) -> History {
        History {
            entries: vec![],
            freed_bytes: 0,
            success_count: 0,
            failure_count: 0,
            log_path,
        }
    }
}

/// 读取审计日志。文件不存在返回空记录 —— 第一次用本来就没有历史。
///
/// 逐行解析:某一行坏掉(比如写入时被中断)不应该让整份历史读不出来。
pub fn load(log_path: &Path) -> History {
    let text = match std::fs::read_to_string(log_path) {
        Ok(t) => t,
        Err(_) => return History::empty(log_path.display().to_string()),
    };

    let mut out = History::empty(log_path.display().to_string());

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<HistoryEntry>(line) else {
            continue;
        };
        if entry.ok {
            out.freed_bytes += entry.size_bytes;
            out.success_count += 1;
        } else {
            out.failure_count += 1;
        }
        out.entries.push(entry);
    }

    // 最新在前
    out.entries.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-history-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_log_is_not_an_error() {
        let h = load(Path::new("/nonexistent/trash-history.jsonl"));
        assert!(h.entries.is_empty());
        assert_eq!(h.freed_bytes, 0);
    }

    #[test]
    fn sums_successes_and_counts_failures() {
        let dir = fixture("sums");
        let p = dir.join("log.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"ts":100,"path":"/a","size_bytes":1000,"ok":true,"error":null}"#, "\n",
                r#"{"ts":101,"path":"/b","size_bytes":2000,"ok":true,"error":null}"#, "\n",
                r#"{"ts":102,"path":"/c","size_bytes":500,"ok":false,"error":"权限不足"}"#, "\n",
            ),
        )
        .unwrap();

        let h = load(&p);
        assert_eq!(h.freed_bytes, 3000);
        assert_eq!(h.success_count, 2);
        assert_eq!(h.failure_count, 1);
        assert_eq!(h.entries.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn newest_first() {
        let dir = fixture("order");
        let p = dir.join("log.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"ts":1,"path":"/old","size_bytes":1,"ok":true,"error":null}"#, "\n",
                r#"{"ts":2,"path":"/new","size_bytes":1,"ok":true,"error":null}"#, "\n",
            ),
        )
        .unwrap();

        let h = load(&p);
        assert_eq!(h.entries[0].path, "/new");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 一行坏数据不能毁掉整份历史
    #[test]
    fn corrupt_line_is_skipped_not_fatal() {
        let dir = fixture("corrupt-line");
        let p = dir.join("log.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"ts":1,"path":"/a","size_bytes":100,"ok":true,"error":null}"#, "\n",
                "{ truncated json\n",
                r#"{"ts":2,"path":"/b","size_bytes":200,"ok":true,"error":null}"#, "\n",
            ),
        )
        .unwrap();

        let h = load(&p);
        assert_eq!(h.entries.len(), 2, "坏行应跳过,好行照常读出");
        assert_eq!(h.freed_bytes, 300);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_error_field_is_tolerated() {
        let dir = fixture("no-error-field");
        let p = dir.join("log.jsonl");
        std::fs::write(&p, r#"{"ts":1,"path":"/a","size_bytes":5,"ok":true}"#).unwrap();
        let h = load(&p);
        assert_eq!(h.entries.len(), 1);
        assert!(h.entries[0].error.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}