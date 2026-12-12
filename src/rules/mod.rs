//! 规则引擎:已知缓存 / 日志 / 开发产物目录的确定性清理规则
//!
//! 设计要点:
//! - 规则是**数据**不是代码:每条规则只有一个路径模板 + 分类 + 说明,
//!   匹配逻辑全部交给 safety 层的白名单复核,规则本身不做任何删除决策
//! - 路径模板支持 `~` 与 `%VAR%`(Windows 环境变量),在运行时展开
//! - `risky: true` 的规则前端默认不勾选(如「下载」目录 —— 里面常有要留的东西)
//! - 列出规则时只做 stat(快),大小测量走单独的命令,避免打开面板就卡住

use rayon::prelude::*;
use serde::Serialize;

/// 规则分类
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// 应用缓存
    Cache,
    /// 日志
    Logs,
    /// 开发构建产物 / 包管理器缓存
    DevCache,
    /// 废纸篓
    Trash,
    /// 下载目录等用户内容(高风险)
    Downloads,
}

/// 一条清理规则
#[derive(Clone, Serialize)]
pub struct Rule {
    pub id: &'static str,
    pub name: &'static str,
    pub category: Category,
    /// 展开后的绝对路径
    pub path: String,
    pub note: &'static str,
    /// 高风险:前端默认不勾选
    pub risky: bool,
}

/// 列出规则时的运行时状态
#[derive(Clone, Serialize)]
pub struct RuleInfo {
    #[serde(flatten)]
    pub rule: Rule,
    pub exists: bool,
}

/// 大小测量结果
#[derive(Clone, Serialize)]
pub struct Measured {
    pub path: String,
    pub size_bytes: u64,
    pub file_count: u64,
}

/// 内置规则表。按平台返回对应的一组。
pub fn builtin_rules() -> Vec<Rule> {
    let raw: Vec<(&str, &str, Category, &str, &str, bool)> = if cfg!(target_os = "macos") {
        vec![
            ("mac-caches", "用户缓存目录", Category::Cache,
             "~/Library/Caches", "各应用的缓存,删除后应用会自行重建", false),
            ("mac-xcode-derived", "Xcode DerivedData", Category::DevCache,
             "~/Library/Developer/Xcode/DerivedData", "Xcode 构建产物,重新编译即可恢复", false),
            ("mac-sim-caches", "模拟器缓存", Category::Cache,
             "~/Library/Developer/CoreSimulator/Caches", "iOS 模拟器缓存", false),
            ("mac-sim-devices", "模拟器设备数据", Category::DevCache,
             "~/Library/Developer/CoreSimulator/Devices", "模拟器实例,删掉后需重建模拟器", true),
            ("mac-logs", "用户日志", Category::Logs,
             "~/Library/Logs", "应用与系统用户日志", false),
            ("mac-homebrew", "Homebrew 缓存", Category::DevCache,
             "~/Library/Caches/Homebrew", " brew 下载的安装包缓存", false),
            ("mac-npm", "npm 缓存", Category::DevCache,
             "~/.npm/_cacache", "npm 下载缓存", false),
            ("mac-yarn", "Yarn 缓存", Category::DevCache,
             "~/Library/Caches/Yarn", "Yarn 下载缓存", false),
            ("mac-pip", "pip 缓存", Category::DevCache,
             "~/Library/Caches/pip", "pip 下载缓存", false),
            ("mac-gradle", "Gradle 缓存", Category::DevCache,
             "~/.gradle/caches", "Gradle 依赖缓存", false),
            ("mac-cargo", "Cargo 下载缓存", Category::DevCache,
             "~/.cargo/registry/cache", "Rust crate 下载缓存(src 目录不在此列)", false),
            ("mac-generic-cache", "通用缓存目录", Category::Cache,
             "~/.cache", "XDG 风格的通用缓存", false),
            ("mac-trash", "废纸篓", Category::Trash,
             "~/.Trash", "废纸篓内容 —— 这通常是回收站里最大的一块", false),
            ("mac-downloads", "下载目录", Category::Downloads,
             "~/Downloads", "里面可能有还要用的东西,请自行确认", true),
        ]
    } else {
        vec![
            ("win-user-temp", "用户临时目录", Category::Cache,
             "%TEMP%", "用户级临时文件", false),
            ("win-crashdumps", "崩溃转储", Category::Logs,
             "%LOCALAPPDATA%\\CrashDumps", "程序崩溃时生成的 dump", false),
            ("win-logs", "用户日志", Category::Logs,
             "%LOCALAPPDATA%\\Packages", "UWP 应用数据目录(仅日志部分建议清理)", true),
            ("win-npm", "npm 缓存", Category::DevCache,
             "%LOCALAPPDATA%\\npm-cache", "npm 下载缓存", false),
            ("win-pip", "pip 缓存", Category::DevCache,
             "%LOCALAPPDATA%\\pip\\Cache", "pip 下载缓存", false),
            ("win-gradle", "Gradle 缓存", Category::DevCache,
             "%USERPROFILE%\\.gradle\\caches", "Gradle 依赖缓存", false),
            ("win-cargo", "Cargo 下载缓存", Category::DevCache,
             "%USERPROFILE%\\.cargo\\registry\\cache", "Rust crate 下载缓存", false),
            ("win-generic-cache", "通用缓存目录", Category::Cache,
             "%USERPROFILE%\\.cache", "跨平台工具的缓存目录", false),
            ("win-downloads", "下载目录", Category::Downloads,
             "%USERPROFILE%\\Downloads", "里面可能有还要用的东西,请自行确认", true),
        ]
    };

    raw.into_iter()
        .map(|(id, name, category, template, note, risky)| Rule {
            id,
            name,
            category,
            path: expand(template),
            note,
            risky,
        })
        .collect()
}

/// 展开路径模板:`~` → 用户主目录,`%VAR%` → 环境变量。
/// 展开不了的占位符原样保留,调用方会看到它不存在。
pub fn expand(template: &str) -> String {
    let mut out = template.to_string();

    if let Some(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok() {
        if out == "~" {
            out = home;
        } else if let Some(rest) = out.strip_prefix("~/") {
            out = format!("{home}/{rest}");
        }
    }

    // %VAR% 形式(Windows 风格),循环展开支持嵌套,设上限防死循环
    for _ in 0..8 {
        let start = match out.find('%') {
            Some(i) => i,
            None => break,
        };
        let end = match out[start + 1..].find('%') {
            Some(i) => start + 1 + i,
            None => break,
        };
        if end == start {
            break;
        }
        let var = &out[start + 1..end];
        if var.is_empty() {
            break;
        }
        match std::env::var(var) {
            Ok(val) => out.replace_range(start..=end, &val),
            Err(_) => break,
        }
    }

    out
}

/// 列出规则及其存在性。只做 stat,不测量大小 —— 打开面板要快。
pub fn list_rules() -> Vec<RuleInfo> {
    builtin_rules()
        .into_iter()
        .map(|rule| {
            let exists = std::path::Path::new(&rule.path).exists();
            RuleInfo { rule, exists }
        })
        .collect()
}

/// 递归统计大小与文件数(不跟随符号链接)
fn measure(path: &str) -> Measured {
    use jwalk::WalkDir;
    use std::path::Path;

    let p = Path::new(path);
    let meta = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return Measured { path: path.to_string(), size_bytes: 0, file_count: 0 },
    };

    if meta.is_file() {
        return Measured { path: path.to_string(), size_bytes: meta.len(), file_count: 1 };
    }
    if !meta.is_dir() {
        return Measured { path: path.to_string(), size_bytes: 0, file_count: 0 };
    }

    let mut size = meta.len();
    let mut count = 0u64;
    WalkDir::new(p)
        .follow_links(false)
        .into_iter()
        .for_each(|r| {
            let Ok(entry) = r else { return };
            let ft = entry.file_type();
            if ft.is_dir() || ft.is_symlink() {
                return;
            }
            count += 1;
            if let Ok(m) = entry.metadata() {
                size += m.len();
            }
        });

    Measured { path: path.to_string(), size_bytes: size, file_count: count }
}

/// 并行测量多条规则的大小。规则之间互不依赖,天然可并行。
pub fn measure_rules(paths: &[String]) -> Vec<Measured> {
    paths.par_iter().map(|p| measure(p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands_to_home() {
        if let Some(home) = std::env::var("HOME").ok() {
            assert_eq!(expand("~/Library/Caches"), format!("{home}/Library/Caches"));
            assert_eq!(expand("~"), home);
        }
    }

    #[test]
    fn env_var_expands() {
        // 用一定存在的环境变量,避免在多线程测试里 set_var
        let path = std::env::var("PATH").expect("no PATH");
        assert_eq!(expand("%PATH%"), path);
        assert_eq!(expand("/x%PATH%/y"), format!("/x{path}/y"));
    }

    #[test]
    fn unresolved_placeholder_is_kept() {
        // 展开不了的占位符不能变成空串,否则会去删根目录
        assert_eq!(expand("%HUICLEAR_NOPE%/y"), "%HUICLEAR_NOPE%/y");
    }

    #[test]
    fn rules_have_unique_ids_and_absolute_paths() {
        let rules = builtin_rules();
        let mut ids: Vec<&str> = rules.iter().map(|r| r.id).collect();
        let before = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), before, "规则 id 不能重复");

        for r in &rules {
            assert!(
                std::path::Path::new(&r.path).is_absolute(),
                "{} 展开后不是绝对路径: {}",
                r.id,
                r.path
            );
        }
    }

    #[test]
    fn risky_rules_are_flagged() {
        let rules = builtin_rules();
        assert!(rules.iter().any(|r| r.category == Category::Downloads && r.risky));
    }
}