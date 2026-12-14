//! 记忆引擎:用户偏好、保护路径与决策记录的持久化。
//!
//! Harness 的「长期上下文」落在一个 JSON 文件里(app data 目录):
//! - `protected` —— 用户明确说过「别动」的路径,风险引擎一律拒绝。
//! - `preferences` —— 按类别的处置策略(protect / ask / allow)。
//! - `decisions` —— agent 替用户记下的决定,下次对话能看到。
//!
//! 读不出来就回空记忆 —— 记忆文件损坏不该让清理流程起不来。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 某个类别的处置策略。默认 ask —— 没表态的一律先问。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    #[default]
    Ask,
    /// 绝不碰 —— 风险引擎直接拒绝。
    Protect,
    /// 用户已授权,风险降一档。
    Allow,
}

impl Policy {
    pub fn label(&self) -> &'static str {
        match self {
            Policy::Ask => "先问",
            Policy::Protect => "保护",
            Policy::Allow => "允许",
        }
    }
}

/// 一条被保护的路径。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProtectedEntry {
    pub path: String,
    pub reason: String,
    /// unix 秒
    pub ts: u64,
}

/// 一条用户决策记录。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Decision {
    /// unix 秒
    pub ts: u64,
    pub text: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Memory {
    #[serde(default)]
    pub protected: Vec<ProtectedEntry>,
    #[serde(default)]
    pub preferences: BTreeMap<String, Policy>,
    #[serde(default)]
    pub decisions: Vec<Decision>,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 规范化路径用于比较:尽量解析符号链接,失败则原样。
fn normalized(path: &str) -> PathBuf {
    let expanded = crate::rules::expand(path.trim());
    let p = PathBuf::from(&expanded);
    p.canonicalize().unwrap_or(p)
}

impl Memory {
    pub fn load(path: &Path) -> Memory {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(path, text)
    }

    /// 路径是否被用户保护。返回保护原因(None = 未保护)。
    pub fn protection_reason(&self, path: &str) -> Option<String> {
        let target = normalized(path);
        self.protected.iter().find_map(|e| {
            let entry = normalized(&e.path);
            (target == entry || target.starts_with(&entry)).then(|| {
                if e.reason.trim().is_empty() {
                    "用户已保护该路径".to_string()
                } else {
                    e.reason.clone()
                }
            })
        })
    }

    pub fn protect(&mut self, path: &str, reason: &str) {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return;
        }
        self.protected.retain(|e| e.path != trimmed);
        self.protected.push(ProtectedEntry {
            path: trimmed.to_string(),
            reason: reason.trim().to_string(),
            ts: now_secs(),
        });
    }

    pub fn unprotect(&mut self, path: &str) -> bool {
        let trimmed = path.trim();
        let before = self.protected.len();
        self.protected.retain(|e| e.path != trimmed);
        self.protected.len() != before
    }

    pub fn set_preference(&mut self, category: &str, policy: Policy) {
        let key = category.trim().to_lowercase();
        if key.is_empty() {
            return;
        }
        self.preferences.insert(key, policy);
    }

    /// 某类别的用户策略(键是 risk::Category 的 serde 名称)。
    pub fn preference(&self, category: &str) -> Option<Policy> {
        self.preferences.get(&category.to_lowercase()).copied()
    }

    pub fn record_decision(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        self.decisions.push(Decision { ts: now_secs(), text: trimmed.to_string() });
        // 决策只留最近 50 条,防止文件无限膨胀
        if self.decisions.len() > 50 {
            let drop = self.decisions.len() - 50;
            self.decisions.drain(0..drop);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-memory-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_file_loads_empty_memory() {
        let m = Memory::load(Path::new("/nonexistent/huiclear-memory.json"));
        assert!(m.protected.is_empty());
        assert!(m.preferences.is_empty());
    }

    #[test]
    fn protect_and_unprotect_round_trip() {
        let dir = fixture("roundtrip");
        let file = dir.join("memory.json");
        let mut m = Memory::default();
        m.protect("~/Projects/keep-me", "重要项目");
        m.set_preference("model_weights", Policy::Protect);
        m.record_decision("模型缓存要长期保留");
        m.save(&file).unwrap();

        let loaded = Memory::load(&file);
        assert_eq!(loaded.protected.len(), 1);
        assert_eq!(loaded.preferences.get("model_weights"), Some(&Policy::Protect));
        assert_eq!(loaded.decisions.len(), 1);
        assert!(loaded.protection_reason("~/Projects/keep-me").is_some());
        assert!(loaded.protection_reason("~/Projects/other").is_none());

        let mut loaded = loaded;
        assert!(loaded.unprotect("~/Projects/keep-me"));
        assert!(!loaded.unprotect("~/Projects/keep-me"));
    }

    #[test]
    fn protection_covers_children() {
        let dir = fixture("children");
        std::fs::create_dir_all(dir.join("proj/sub")).unwrap();
        let mut m = Memory::default();
        m.protect(dir.join("proj").to_str().unwrap(), "项目");
        assert!(m.protection_reason(dir.join("proj/sub").to_str().unwrap()).is_some());
        assert!(m.protection_reason(dir.join("elsewhere").to_str().unwrap()).is_none());
    }

    #[test]
    fn decisions_are_capped() {
        let mut m = Memory::default();
        for i in 0..60 {
            m.record_decision(&format!("d{i}"));
        }
        assert_eq!(m.decisions.len(), 50);
        assert_eq!(m.decisions.last().unwrap().text, "d59");
    }
}
