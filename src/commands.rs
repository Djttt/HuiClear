//! Tauri 命令层:前端通过 invoke 调用后端能力

use std::sync::atomic::Ordering;

use tauri::State;

use crate::scanner::{self, ScanRegistry};

/// 展开路径开头的 `~` 为用户主目录
fn expand_tilde(path: &str) -> std::path::PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return std::path::Path::new(&home).join(rest);
        }
    }
    if path == "~" {
        if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
            return std::path::PathBuf::from(home);
        }
    }
    std::path::PathBuf::from(path)
}

/// 启动一次扫描,立即返回 scan_id;进度与结果通过事件推送
#[tauri::command]
pub fn start_scan(
    app: tauri::AppHandle,
    registry: State<'_, ScanRegistry>,
    path: String,
    top: Option<usize>,
) -> Result<String, String> {
    let scan_id = scanner::next_scan_id();
    scanner::start(
        app,
        registry.inner().clone(),
        scan_id.clone(),
        expand_tilde(&path),
        top.unwrap_or(50),
    )
    .map_err(|e| e.to_string())?;
    Ok(scan_id)
}

/// 取消进行中的扫描
#[tauri::command]
pub fn cancel_scan(registry: State<'_, ScanRegistry>, scan_id: String) -> bool {
    match registry.lock().unwrap().get(&scan_id) {
        Some(flag) => {
            flag.store(true, Ordering::Relaxed);
            true
        }
        None => false,
    }
}

/// 前端初始化时获取默认扫描路径(用户主目录)
#[tauri::command]
pub fn get_default_scan_path() -> String {
    #[cfg(target_os = "windows")]
    let key = "USERPROFILE";
    #[cfg(not(target_os = "windows"))]
    let key = "HOME";
    std::env::var(key).unwrap_or_else(|_| ".".into())
}

/// 删除前预览:检查选中路径的大小与保护状态。只读,不动文件。
#[tauri::command]
pub fn preview_trash(paths: Vec<String>) -> Result<crate::safety::Preview, String> {
    if paths.is_empty() {
        return Err("没有选中任何条目".to_string());
    }
    Ok(crate::safety::preview(&paths))
}

/// 把选中路径逐项移入系统回收站
#[tauri::command]
pub fn delete_to_trash(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<crate::safety::TrashReport, String> {
    if paths.is_empty() {
        return Err("没有选中任何条目".to_string());
    }
    Ok(crate::safety::trash_paths(&app, &paths))
}
