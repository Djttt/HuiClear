//! 应用设置:持久化到 app config 目录
//!
//! 之前 TTL、扫描条数都是硬编码常量,用户改不了。集中到这里之后,
//! 设置页才有东西可读写。

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::ai::AiSettings;

/// 界面主题。默认跟随系统(macOS 的浅色/深色设置)。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// 扫描缓存有效期(秒)
    pub cache_ttl_secs: u64,
    /// 单次扫描展示的最大条目数
    pub scan_top: usize,
    pub theme: Theme,
    /// AI 服务商配置(Ollama / OpenAI / Anthropic)。
    /// 旧的设置文件没有这个字段 —— serde default 补齐,不让应用起不来。
    #[serde(default)]
    pub ai: AiSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            cache_ttl_secs: 600,
            scan_top: 50,
            theme: Theme::System,
            ai: AiSettings::default(),
        }
    }
}

impl Settings {
    /// 读不出来就回默认值 —— 设置文件损坏不该让应用起不来
    pub fn load(path: &Path) -> Settings {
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

    /// 挡住明显离谱的值,免得一个手滑的输入让缓存永久不过期或每次扫全盘
    pub fn sanitize(mut self) -> Settings {
        self.cache_ttl_secs = self.cache_ttl_secs.clamp(0, 86_400);
        self.scan_top = self.scan_top.clamp(10, 500);
        self.ai.sanitize();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-settings-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn defaults_are_sane() {
        let s = Settings::default();
        assert_eq!(s.cache_ttl_secs, 600);
        assert_eq!(s.scan_top, 50);
        assert_eq!(s.theme, Theme::System);
    }

    #[test]
    fn round_trip() {
        let dir = fixture("roundtrip");
        let p = dir.join("settings.json");
        let mut ai = AiSettings::default();
        ai.provider = crate::ai::Provider::Openai;
        ai.base_url = Some("https://gateway.example.com/v1".to_string());
        ai.model = "gpt-4o-mini".to_string();
        ai.api_key = "sk-test".to_string();
        let s = Settings { cache_ttl_secs: 60, scan_top: 20, theme: Theme::Dark, ai: ai.clone() };
        s.save(&p).unwrap();

        let loaded = Settings::load(&p);
        assert_eq!(loaded.cache_ttl_secs, 60);
        assert_eq!(loaded.scan_top, 20);
        assert_eq!(loaded.theme, Theme::Dark);
        assert_eq!(loaded.ai, ai);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_file_without_ai_field_loads_defaults() {
        let dir = fixture("legacy");
        let p = dir.join("settings.json");
        std::fs::write(
            &p,
            r#"{"cache_ttl_secs": 30, "scan_top": 20, "theme": "dark"}"#,
        )
        .unwrap();

        let loaded = Settings::load(&p);
        assert_eq!(loaded.cache_ttl_secs, 30);
        assert_eq!(loaded.theme, Theme::Dark);
        assert_eq!(loaded.ai, AiSettings::default());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_falls_back_to_defaults() {
        let dir = fixture("corrupt");
        let p = dir.join("settings.json");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(Settings::load(&p), Settings::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_clamps_extremes() {
        let s = Settings { cache_ttl_secs: u64::MAX, scan_top: 0, theme: Theme::System, ..Default::default() }.sanitize();
        assert_eq!(s.cache_ttl_secs, 86_400);
        assert_eq!(s.scan_top, 10);

        let s = Settings { cache_ttl_secs: 0, scan_top: 100_000, theme: Theme::System, ..Default::default() }.sanitize();
        assert_eq!(s.cache_ttl_secs, 0);
        assert_eq!(s.scan_top, 500);
    }
}
