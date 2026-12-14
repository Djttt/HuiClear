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
pub async fn start_scan(
    app: tauri::AppHandle,
    registry: State<'_, ScanRegistry>,
    path: String,
    top: Option<usize>,
    force: Option<bool>,
) -> Result<scanner::StartOutcome, String> {
    use tauri::Manager;

    let scan_id = scanner::next_scan_id();
    // 缓存文件放在 app cache 目录。取不到就退化成不用缓存,而不是让扫描失败。
    let cache_path = app
        .path()
        .app_cache_dir()
        .map(|d| d.join("scan-cache.json"))
        .ok();
    let registry = registry.inner().clone();
    let root = expand_tilde(&path);
    let force = force.unwrap_or(false);

    // TTL 与条目上限来自设置,不再硬编码
    let settings = crate::settings::Settings::load(&settings_path(&app));
    let top = top.unwrap_or(settings.scan_top);
    let ttl = settings.cache_ttl_secs;

    // 缓存查命中与否都要读盘 + 逐条 stat,放主线程会卡界面
    tauri::async_runtime::spawn_blocking(move || {
        scanner::start(
            app, registry, scan_id, root, top, force, ttl, cache_path,
        )
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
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
pub async fn preview_trash(paths: Vec<String>) -> Result<crate::safety::Preview, String> {
    if paths.is_empty() {
        return Err("没有选中任何条目".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || crate::safety::preview(&paths))
        .await
        .map_err(|e| e.to_string())
}

/// 把选中路径逐项移入系统回收站
#[tauri::command]
pub async fn delete_to_trash(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<crate::safety::TrashReport, String> {
    if paths.is_empty() {
        return Err("没有选中任何条目".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || crate::safety::trash_paths(&app, &paths))
        .await
        .map_err(|e| e.to_string())
}

/// 列出内置清理规则及其存在性(只 stat,不测量大小)
#[tauri::command]
pub fn list_rules() -> Vec<crate::rules::RuleInfo> {
    crate::rules::list_rules()
}

/// 并行测量规则路径的大小。
///
/// 用 async + spawn_blocking:Tauri 2 里同步命令跑在主线程上,
/// 直接扫几个 GB 的缓存目录会把整个窗口卡死。
#[tauri::command]
pub async fn measure_rules(paths: Vec<String>) -> Result<Vec<crate::rules::Measured>, String> {
    if paths.is_empty() {
        return Err("没有可测量的路径".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || crate::rules::measure_rules(&paths))
        .await
        .map_err(|e| e.to_string())
}

/// 设置文件位置(app config 目录)
fn settings_path(app: &tauri::AppHandle) -> std::path::PathBuf {
    use tauri::Manager;
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("settings.json")
}

/// 审计日志位置(app log 目录)
fn history_path(app: &tauri::AppHandle) -> std::path::PathBuf {
    use tauri::Manager;
    app.path()
        .app_log_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."))
        .join("trash-history.jsonl")
}

/// 读取设置
#[tauri::command]
pub fn get_settings(app: tauri::AppHandle) -> crate::settings::Settings {
    crate::settings::Settings::load(&settings_path(&app))
}

/// 保存设置。返回保存后的值(经过 clamp),前端据此回显。
#[tauri::command]
pub fn update_settings(
    app: tauri::AppHandle,
    settings: crate::settings::Settings,
) -> Result<crate::settings::Settings, String> {
    let settings = settings.sanitize();
    settings
        .save(&settings_path(&app))
        .map_err(|e| format!("保存设置失败: {e}"))?;
    Ok(settings)
}

/// 读取清理记录
#[tauri::command]
pub fn get_history(app: tauri::AppHandle) -> crate::history::History {
    crate::history::load(&history_path(&app))
}

/// 侧边栏的系统信息:磁盘 / 内存 / CPU / 平台标识
///
/// 必须异步:CPU 使用率要采样两次,中间有 250ms 的阻塞等待,
/// 放主线程上每 5 秒轮询一次会周期性顿一下。
#[tauri::command]
pub async fn get_system_info() -> Result<crate::system::SystemInfo, String> {
    tauri::async_runtime::spawn_blocking(crate::system::collect)
        .await
        .map_err(|e| e.to_string())
}

/// 检测本机 Ollama 是否在监听默认端口。
///
/// 只做 TCP 连通性判断,不发 HTTP —— AI 层还没接入,与其在界面上显示一个
/// 假装知道模型列表的状态,不如只报我们真正能确认的事:端口通不通。
#[tauri::command]
pub fn check_ollama() -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;

    let Ok(addrs) = "127.0.0.1:11434".to_socket_addrs() else {
        return false;
    };
    addrs
        .into_iter()
        .any(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok())
}

#[cfg(test)]
mod tests {
    /// 前端 `invoke("x")` 的每个命令都必须在 `invoke_handler!` 里注册过。
    ///
    /// 漏注册在编译期完全看不出来 —— 前端只会拿到一个 "command not found" 的错误,
    /// 如果那个调用被 try/catch 包着,界面上就只是少一块东西,没有任何提示。
    /// 这个测试就是为了把这类静默失败变成红灯。
    #[test]
    fn every_frontend_command_is_registered() {
        let handler = include_str!("main.rs");

        // 前端拆成 React 后住在 frontend/src 下 —— 扫整个目录树,
        // 以后新增文件也自动被覆盖,不用在这里维护文件清单。
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("frontend/src");
        let mut called: Vec<String> = Vec::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            let entries = std::fs::read_dir(&dir)
                .unwrap_or_else(|e| panic!("读取前端目录 {}: {e}", dir.display()));
            for entry in entries {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if ext != "js" && ext != "jsx" {
                    continue;
                }
                let js = std::fs::read_to_string(&path)
                    .unwrap_or_else(|e| panic!("读取 {}: {e}", path.display()));
                let mut rest = js.as_str();
                while let Some(i) = rest.find("invoke(\"") {
                    let after = &rest[i + 8..];
                    match after.find('"') {
                        Some(end) => called.push(after[..end].to_string()),
                        None => break,
                    }
                    rest = &rest[i + 8..];
                }
            }
        }

        assert!(!called.is_empty(), "没找到任何 invoke 调用,测试本身失效了");

        let mut missing = vec![];
        for name in &called {
            if !handler.contains(&format!("commands::{name},")) {
                missing.push(name.clone());
            }
        }
        assert!(
            missing.is_empty(),
            "前端调用了但未注册的命令: {missing:?}(加到 main.rs 的 invoke_handler!)"
        );
    }
}
