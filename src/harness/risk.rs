//! 风险引擎:确定性的清理风险评估与可回收空间估算。
//!
//! Disk Intelligence Harness 的核心边界:**模型只提案,规则引擎判定**。
//! 模型拿到的风险等级、可回收估算、执行前提全部由这里确定性计算 ——
//! 不依赖模型的「自觉」,也不把「能不能删」交给模型判断。
//!
//! 分类靠路径语义(目录名、扩展名),不猜文件内容;判不了就是 Unknown,
//! 风险直接给 High —— 宁可让用户多确认,不替用户冒险。
//!
//! 保护优先级:安全层白名单 > 用户记忆(保护路径 / 类别偏好) > 分类风险。

use std::path::Path;
use std::time::SystemTime;

use serde::Serialize;

use super::memory::{Memory, Policy};
use crate::safety;

/// 风险等级。blocked 的条目一律 High(且可回收估算为 0)。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Risk {
    Low,
    Medium,
    High,
}

impl Risk {
    /// 中文标签 —— 给界面与上下文文本用。
    #[allow(dead_code)]
    pub fn label(&self) -> &'static str {
        match self {
            Risk::Low => "低",
            Risk::Medium => "中",
            Risk::High => "高",
        }
    }
}

/// 路径语义类别。serde 名称就是记忆引擎偏好表的键。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// 可重建缓存(~/Library/Caches、.cache 等)
    Cache,
    /// 日志
    Logs,
    /// 开发依赖缓存(node_modules、.venv、.gradle 等)
    DevCache,
    /// 开发构建产物(target、build、dist 等)
    DevArtifact,
    /// 下载目录 —— 可能有还要用的东西
    Downloads,
    /// 用户文档 / 桌面
    Documents,
    /// 音视频等媒体素材
    Media,
    /// 应用数据(Application Support、Containers 等)
    AppData,
    /// 判不了用途 —— 必须人工确认
    #[default]
    Unknown,
}

impl Category {
    pub fn label(&self) -> &'static str {
        match self {
            Category::Cache => "缓存",
            Category::Logs => "日志",
            Category::DevCache => "开发依赖缓存",
            Category::DevArtifact => "开发构建产物",
            Category::Downloads => "下载",
            Category::Documents => "用户文档",
            Category::Media => "媒体素材",
            Category::AppData => "应用数据",
            Category::Unknown => "用途不明",
        }
    }

    /// 理论可回收系数:体积 × 系数 = 预估可回收。
    /// 用户文档与媒体素材系数为 0 —— 它们不是「垃圾」,不该被建议清理。
    pub fn reclaimable_factor(&self) -> f64 {
        match self {
            Category::Cache => 1.0,
            Category::Logs => 0.9,
            Category::DevCache => 0.9,
            Category::DevArtifact => 0.8,
            Category::Downloads => 0.3,
            Category::AppData => 0.2,
            Category::Unknown => 0.2,
            Category::Documents | Category::Media => 0.0,
        }
    }

    /// 执行前提:清理这类路径前应当核实什么。空 = 没有额外前提。
    pub fn requirements(&self) -> &'static [&'static str] {
        match self {
            Category::DevCache => &[
                "确认对应项目/应用还能重新生成依赖",
                "检查是否有进程正在使用它",
            ],
            Category::DevArtifact => &["确认项目近期没有构建需求,产物可重新生成"],
            Category::Downloads => &["用户必须自行确认内容,可能有还要用的文件"],
            Category::AppData => &["可能包含应用配置或用户数据,建议先检查"],
            Category::Unknown => &["无法判断用途,必须人工确认后再决定"],
            Category::Documents | Category::Media => &["属于用户资料,不建议清理"],
            Category::Cache | Category::Logs => &[],
        }
    }
}

/// 单个路径的完整评估结果。
#[derive(Clone, Debug, Serialize)]
pub struct Assessment {
    pub path: String,
    pub category: Category,
    pub risk: Risk,
    /// 分类把握 0–1。Unknown 给低分,提醒模型别轻信。
    pub confidence: f64,
    pub exists: bool,
    pub size_bytes: u64,
    /// 风险调整后的预估可回收空间
    pub reclaimable_bytes: u64,
    pub reasons: Vec<String>,
    pub requirements: Vec<String>,
    /// 被保护或不可清理的原因(None = 允许进入清理流程)
    pub blocked_reason: Option<String>,
}

// 目录名 → 类别。精确匹配优先于子串匹配。
pub(crate) const DEV_CACHE_NAMES: &[&str] = &[
    "node_modules", ".venv", "venv", "__pycache__", ".gradle", ".cargo",
    ".next", ".turbo", ".parcel-cache", ".uv", "deriveddata", ".yarn",
];
pub(crate) const DEV_ARTIFACT_NAMES: &[&str] = &["target", "build", "dist", "out"];
const APP_DATA_NAMES: &[&str] = &[
    "application support", "containers", "group containers", "appdata",
    "roaming", "local",
];
const MEDIA_EXTENSIONS: &[&str] = &[
    "mp4", "mov", "mkv", "avi", "wmv", "flv", "webm", "m4v",
    "mp3", "wav", "flac", "aac", "m4a",
];

/// 从路径语义判断类别。返回 (类别, 把握)。
pub fn detect_category(path: &Path) -> (Category, f64) {
    let mut best = (Category::Unknown, 0.3);

    for comp in path.components() {
        let Some(name) = comp.as_os_str().to_str() else { continue };
        let lower = name.to_lowercase();

        if DEV_CACHE_NAMES.contains(&lower.as_str()) {
            return (Category::DevCache, 0.95);
        }
        if DEV_ARTIFACT_NAMES.contains(&lower.as_str()) {
            // build/dist 也可能是用户目录名,把握给低一档
            let conf = if lower == "target" { 0.85 } else { 0.7 };
            best = (Category::DevArtifact, conf);
            continue;
        }
        if lower == "caches" || lower == "cache" || lower.ends_with(".cache") {
            return (Category::Cache, 0.9);
        }
        if lower == "logs" || lower == "log" {
            return (Category::Logs, 0.9);
        }
        if lower == "downloads" {
            return (Category::Downloads, 0.95);
        }
        if lower == "documents" || lower == "desktop" {
            return (Category::Documents, 0.9);
        }
        if APP_DATA_NAMES.contains(&lower.as_str()) {
            best = (Category::AppData, 0.8);
        }
    }

    if best.0 == Category::Unknown && path.is_file() {
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if MEDIA_EXTENSIONS.contains(&ext.to_lowercase().as_str()) {
                return (Category::Media, 0.85);
            }
        }
    }
    best
}

/// 修改时间距今是否不足 `days` 天(stat 失败按「近期」处理 —— 保守)。
fn modified_within_days(path: &Path, days: u64) -> bool {
    let Ok(meta) = std::fs::metadata(path) else { return true };
    let Ok(modified) = meta.modified() else { return true };
    let Ok(age) = SystemTime::now().duration_since(modified) else { return true };
    age.as_secs() < days.saturating_mul(86_400)
}

/// 完整评估:安全层 + 用户记忆 + 路径语义,全部确定性计算。
pub fn assess(path: &str, memory: Option<&Memory>) -> Assessment {
    let expanded = crate::rules::expand(path.trim());
    let p = Path::new(&expanded);
    let exists = p.exists();

    let (category, confidence) = detect_category(p);
    let size = if exists { preview_size(p) } else { 0 };

    // 保护优先级:安全层白名单 > 用户保护路径 > 类别偏好 Protect
    let blocked = safety::protection_reason(p)
        .or_else(|| memory.and_then(|m| m.protection_reason(path.trim())))
        .or_else(|| {
            memory.and_then(|m| {
                m.preference(&category_to_key(category))
                    .filter(|p| *p == Policy::Protect)
                    .map(|_| format!("用户已将「{}」类别设为保护", category.label()))
            })
        });

    let mut reasons = Vec::new();
    let mut risk;

    if let Some(why) = blocked {
        risk = Risk::High;
        reasons.push(format!("已被保护:{why}"));
        return Assessment {
            path: path.to_string(),
            category,
            risk,
            confidence,
            exists,
            size_bytes: size,
            reclaimable_bytes: 0,
            reasons,
            requirements: vec![],
            blocked_reason: Some(why),
        };
    }

    let allowed = memory.and_then(|m| m.preference(&category_to_key(category)))
        .filter(|p| *p == Policy::Allow);

    risk = match category {
        Category::Cache | Category::Logs => Risk::Low,
        Category::DevCache | Category::DevArtifact => {
            // 近期还在动 —— 可能正在用,升一档
            if modified_within_days(p, 7) { Risk::Medium } else { Risk::Low }
        }
        Category::Downloads | Category::AppData => Risk::Medium,
        Category::Documents | Category::Media => Risk::High,
        Category::Unknown => Risk::High,
    };
    if allowed.is_some() && risk == Risk::Medium {
        risk = Risk::Low;
        reasons.push("用户已授权该类别,风险降一档".to_string());
    }

    reasons.push(format!("路径语义判定为「{}」(把握 {:.0}%)", category.label(), confidence * 100.0));
    if confidence < 0.5 {
        reasons.push("无法从路径判断用途,建议人工确认".to_string());
    }

    let factor = category.reclaimable_factor();
    let reclaimable = ((size as f64) * factor) as u64;
    if factor == 0.0 {
        reasons.push(format!("「{}」不属于可清理垃圾,不建议动", category.label()));
    }

    Assessment {
        path: path.to_string(),
        category,
        risk,
        confidence,
        exists,
        size_bytes: size,
        reclaimable_bytes: reclaimable,
        reasons,
        requirements: category.requirements().iter().map(|s| s.to_string()).collect(),
        blocked_reason: None,
    }
}

/// 批量评估。
pub fn assess_all(paths: &[String], memory: Option<&Memory>) -> Vec<Assessment> {
    paths.iter().map(|p| assess(p, memory)).collect()
}

fn category_to_key(category: Category) -> String {
    serde_json::to_value(category)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string())
}

/// 递归统计路径占用(符号链接跳过,与 walk 模块一致)。
pub fn preview_size(path: &Path) -> u64 {
    let cancelled = std::sync::atomic::AtomicBool::new(false);
    crate::walk::size_of_tree(path, &cancelled, None).bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试目录放主目录下的临时目录:
    /// - 系统临时目录在 /var/folders 下,安全层保护整个 /var,会被判「受保护」;
    /// - 项目住在 ~/Desktop 下,路径里的 Desktop 分量会被判成 Documents,
    ///   类别断言全被污染。主目录根下没有这些干扰分量。
    fn fixture(name: &str) -> std::path::PathBuf {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .expect("测试需要主目录");
        let dir = std::path::Path::new(&home)
            .join(format!("huiclear-test-risk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn dev_cache_names_are_detected() {
        let (c, conf) = detect_category(Path::new("/Users/x/Projects/app/node_modules"));
        assert_eq!(c, Category::DevCache);
        assert!(conf > 0.9);

        let (c, _) = detect_category(Path::new("/Users/x/proj/.venv"));
        assert_eq!(c, Category::DevCache);

        let (c, _) = detect_category(Path::new("/Users/x/Library/Developer/Xcode/DerivedData"));
        assert_eq!(c, Category::DevCache);
    }

    #[test]
    fn cache_logs_downloads_documents_detected() {
        let (c, _) = detect_category(Path::new("/Users/x/Library/Caches/com.foo"));
        assert_eq!(c, Category::Cache);

        let (c, _) = detect_category(Path::new("/Users/x/Library/Logs"));
        assert_eq!(c, Category::Logs);

        let (c, _) = detect_category(Path::new("/Users/x/Downloads"));
        assert_eq!(c, Category::Downloads);

        let (c, _) = detect_category(Path::new("/Users/x/Documents/work"));
        assert_eq!(c, Category::Documents);
    }

    #[test]
    fn unknown_paths_get_high_risk() {
        let dir = fixture("unknown");

        let a = assess(dir.to_str().unwrap(), None);
        assert_eq!(a.category, Category::Unknown);
        assert_eq!(a.risk, Risk::High);
        assert!(a.blocked_reason.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn documents_and_media_are_not_reclaimable() {
        let a_docs = assess("~/Documents", None);
        assert_eq!(a_docs.category, Category::Documents);
        assert_eq!(a_docs.reclaimable_bytes, 0);

        let dir = fixture("media");
        std::fs::write(dir.join("movie.mp4"), vec![0u8; 100]).unwrap();

        let a = assess(dir.join("movie.mp4").to_str().unwrap(), None);
        assert_eq!(a.category, Category::Media);
        assert_eq!(a.risk, Risk::High);
        assert_eq!(a.reclaimable_bytes, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn safety_layer_always_blocks() {
        // 家目录本身永远被安全层拒绝,与记忆无关
        let a = assess("~", None);
        assert!(a.blocked_reason.is_some());
        assert_eq!(a.reclaimable_bytes, 0);
    }

    #[test]
    fn memory_protection_blocks_and_category_policy_applies() {
        let dir = fixture("memory");

        let mut memory = Memory::default();
        memory.protect(dir.to_str().unwrap(), "测试保护");
        let a = assess(dir.to_str().unwrap(), Some(&memory));
        assert!(a.blocked_reason.is_some());

        // 类别偏好:Downloads 设成 allow 后风险降档
        memory.set_preference("downloads", Policy::Allow);
        let fake = Path::new("/Users/nobody/Downloads");
        let (cat, _) = detect_category(fake);
        assert_eq!(cat, Category::Downloads);
        let key = category_to_key(cat);
        assert_eq!(memory.preference(&key), Some(Policy::Allow));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_risk_is_low_and_fully_reclaimable() {
        let dir = fixture("cache");
        // 造一个名字含 caches 的目录,里面放点数据
        let caches = dir.join("Library").join("Caches");
        std::fs::create_dir_all(&caches).unwrap();
        std::fs::write(caches.join("blob"), vec![0u8; 4096]).unwrap();

        let a = assess(caches.to_str().unwrap(), None);
        assert_eq!(a.category, Category::Cache);
        assert_eq!(a.risk, Risk::Low);
        assert_eq!(a.reclaimable_bytes, 4096);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
