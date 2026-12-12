//! 安全层:所有删除操作的保障
//!
//! 原则:
//! 1. 只走系统回收站(trash crate),代码里不存在任何永久删除路径
//! 2. 删除前必须先 preview —— 前端展示清单 + 二次确认
//! 3. 白名单保护:系统目录、凭据目录、家目录本身永远拒绝
//! 4. 逐项删除、逐项报告 —— 一个失败不影响其余
//! 5. 每次操作写入 JSONL 审计日志,便于事后核对与手动恢复

use std::path::{Path, PathBuf};

use jwalk::WalkDir;
use serde::Serialize;

/// 预览中的单个条目
#[derive(Clone, Serialize)]
pub struct PreviewItem {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub exists: bool,
    /// 被保护或不可删除的原因(None = 可安全移入回收站)
    pub blocked_reason: Option<String>,
}

/// 预览结果
#[derive(Clone, Serialize)]
pub struct Preview {
    pub items: Vec<PreviewItem>,
    /// 全部条目占用
    pub total_bytes: u64,
    /// 其中实际可删除的部分
    pub deletable_bytes: u64,
}

/// 单个条目的删除结果
#[derive(Clone, Serialize)]
pub struct DeletedItem {
    pub path: String,
    pub size_bytes: u64,
    pub ok: bool,
    pub error: Option<String>,
}

/// 删除结果汇总
#[derive(Clone, Serialize)]
pub struct TrashReport {
    pub items: Vec<DeletedItem>,
    /// 成功移入回收站的总大小
    pub freed_bytes: u64,
    pub log_path: String,
}

fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .map(PathBuf::from)
}

/// 规范化路径:尽量解析符号链接,失败则原样返回
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// 判断 `path` 是否等于或位于 `ancestor` 之下(按路径分量比较,不是字符串包含)
fn is_under(path: &Path, ancestor: &Path) -> bool {
    path == ancestor || path.starts_with(ancestor)
}

/// 返回受保护原因;None 表示该路径允许移入回收站。
///
/// 注意:这里刻意**不**保护 `~/Library`(那下面全是缓存,正是清理主目标),
/// 只保护其中真正不能碰的子目录。
pub fn protection_reason(path: &Path) -> Option<String> {
    let target = canonical(path);

    // 根目录、家目录本身、以及家目录的任何上级(/、/Users、/Users/xxx)一律拒绝
    if let Some(home) = home_dir() {
        let home = canonical(&home);
        if is_under(&home, &target) {
            return Some("不能删除家目录本身或其上级目录".to_string());
        }
    }
    if target.parent().is_none() {
        return Some("不能删除文件系统根目录".to_string());
    }

    #[cfg(target_os = "macos")]
    let protected: Vec<(&str, &str)> = vec![
        ("/System", "macOS 系统卷"),
        ("/usr", "系统命令与库"),
        ("/bin", "系统命令"),
        ("/sbin", "系统命令"),
        ("/etc", "系统配置"),
        ("/var", "系统数据"),
        ("/dev", "设备文件"),
        ("/private", "系统数据实体目录"),
        ("/Applications", "已安装的应用"),
    ];
    #[cfg(not(target_os = "macos"))]
    let protected: Vec<(&str, &str)> = vec![
        ("C:\\Windows", "Windows 系统目录"),
        ("C:\\Program Files", "已安装的应用"),
        ("C:\\Program Files (x86)", "已安装的应用"),
        ("C:\\ProgramData", "程序公共数据"),
    ];

    for (prefix, why) in &protected {
        let p = PathBuf::from(prefix);
        if is_under(&target, &p) {
            return Some(format!("{why}({prefix})"));
        }
    }

    // 凭据与云同步目录:即使在用户目录下也绝不触碰
    if let Some(home) = home_dir().map(|h| canonical(&h)) {
        let sensitive = [
            ".ssh",
            ".gnupg",
            ".aws",
            ".kube",
            "Library/Keychains",
            "Library/Mobile Documents",
            "Library/Application Support/com.apple.TCC",
        ];
        for rel in sensitive {
            if is_under(&target, &home.join(rel)) {
                return Some(format!("受保护的敏感目录(~/{rel})"));
            }
        }
    }

    None
}

/// 递归统计路径占用大小(不跟随符号链接,避免重复计数与环)
fn size_of(path: &Path) -> u64 {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => return 0,
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() {
        return 0;
    }
    let mut total = 0u64;
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .for_each(|r| {
            let Ok(entry) = r else { return };
            let ft = entry.file_type();
            if ft.is_dir() || ft.is_symlink() {
                return;
            }
            if let Ok(m) = entry.metadata() {
                total += m.len();
            }
        });
    total
}

/// 删除前预览:逐项检查存在性、大小与保护状态。只读操作,不动任何文件。
pub fn preview(paths: &[String]) -> Preview {
    let mut items = Vec::with_capacity(paths.len());
    let mut total_bytes = 0u64;
    let mut deletable_bytes = 0u64;

    for raw in paths {
        let path = Path::new(raw);
        let exists = path.exists();
        let blocked = protection_reason(path);

        let size = if exists { size_of(path) } else { 0 };
        total_bytes += size;
        if blocked.is_none() && exists {
            deletable_bytes += size;
        }

        items.push(PreviewItem {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| raw.clone()),
            path: raw.clone(),
            size_bytes: size,
            is_dir: path.is_dir(),
            exists,
            blocked_reason: blocked.or_else(|| {
                if exists {
                    None
                } else {
                    Some("路径不存在(可能已被清理)".to_string())
                }
            }),
        });
    }

    Preview { items, total_bytes, deletable_bytes }
}

/// 逐项移入系统回收站。每个路径独立检查保护状态,失败不中断其余项。
pub fn trash_paths(app: &tauri::AppHandle, paths: &[String]) -> TrashReport {
    let mut items = Vec::with_capacity(paths.len());
    let mut freed_bytes = 0u64;

    for raw in paths {
        let path = Path::new(raw);
        let size = if path.exists() { size_of(path) } else { 0 };

        // 删除前重新校验一遍,不信任前端传来的预览结果
        let result = match protection_reason(path) {
            Some(reason) => Err(reason),
            None => trash::delete(path).map_err(|e| e.to_string()),
        };

        match result {
            Ok(()) => {
                freed_bytes += size;
                items.push(DeletedItem {
                    path: raw.clone(),
                    size_bytes: size,
                    ok: true,
                    error: None,
                });
            }
            Err(e) => items.push(DeletedItem {
                path: raw.clone(),
                size_bytes: size,
                ok: false,
                error: Some(e),
            }),
        }
    }

    let log_path = write_audit_log(app, &items);
    TrashReport { items, freed_bytes, log_path }
}

/// 追加一行 JSONL 审计日志。恢复需用户在访达/资源管理器的回收站中手动操作 ——
/// trash 5.x 没有提供反向恢复 API,所以这里只保证「可追溯」,不承诺程序内一键撤销。
fn write_audit_log(app: &tauri::AppHandle, items: &[DeletedItem]) -> String {
    use std::io::Write;
    use tauri::Manager;

    let fallback = "未知位置".to_string();
    let dir = match app.path().app_log_dir() {
        Ok(d) => d,
        Err(_) => return fallback,
    };
    if std::fs::create_dir_all(&dir).is_err() {
        return fallback;
    }
    let file = dir.join("trash-history.jsonl");
    let display = file.display().to_string();

    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
    {
        for item in items {
            let line = serde_json::json!({
                "ts": ts,
                "path": item.path,
                "size_bytes": item.size_bytes,
                "ok": item.ok,
                "error": item.error,
            });
            let _ = writeln!(f, "{line}");
        }
    }

    display
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_itself_is_protected() {
        if let Some(home) = home_dir() {
            assert!(protection_reason(&home).is_some());
            assert!(protection_reason(home.parent().unwrap()).is_some());
        }
    }

    #[test]
    fn cache_dir_is_not_protected() {
        // 回归测试:旧实现用字符串包含 "/Library/" 会误伤这里
        if let Some(home) = home_dir() {
            let caches = home.join("Library/Caches");
            assert_eq!(protection_reason(&caches), None);
        }
    }

    #[test]
    fn lookalike_prefix_is_not_protected() {
        if let Some(home) = home_dir() {
            let lookalike = home.join("LibraryDanger");
            assert_eq!(protection_reason(&lookalike), None);
        }
    }

    #[test]
    fn root_is_protected() {
        assert!(protection_reason(Path::new("/")).is_some());
    }

    /// 测试夹具放在 target/ 下:避开 /private/var(受保护),也不污染用户目录
    fn temp_junk_file() -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/huiclear-test")
            .join(std::process::id().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("junk.bin");
        std::fs::write(&file, vec![0u8; 4096]).unwrap();
        file
    }

    #[test]
    fn preview_reports_size_and_allows_junk_file() {
        let file = temp_junk_file();
        let p = preview(&[file.to_string_lossy().to_string()]);
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].blocked_reason, None);
        assert_eq!(p.items[0].size_bytes, 4096);
        assert_eq!(p.deletable_bytes, 4096);
    }

    #[test]
    fn preview_flags_missing_path() {
        let ghost = std::env::temp_dir().join("huiclear-does-not-exist-xyz").to_string_lossy().to_string();
        let p = preview(&[ghost]);
        assert!(!p.items[0].exists);
        assert!(p.items[0].blocked_reason.is_some());
        assert_eq!(p.deletable_bytes, 0);
    }

    #[test]
    fn preview_blocks_protected_path() {
        let home = home_dir().expect("no home dir");
        let p = preview(&[home.to_string_lossy().to_string()]);
        assert!(p.items[0].blocked_reason.is_some());
        assert_eq!(p.deletable_bytes, 0);
    }

    /// 端到端:真的走一次系统回收站(只动测试自己造的临时文件)
    #[test]
    fn trash_round_trip() {
        let file = temp_junk_file();
        trash::delete(&file).expect("trash::delete failed");
        assert!(!file.exists(), "文件应已离开原位置");
    }
}
