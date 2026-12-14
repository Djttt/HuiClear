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

/// AI 对话:前端送完整对话历史,返回一条回复。
///
/// 服务商与 base URL 从设置读(Ollama / OpenAI / Anthropic)。
/// 请求在异步运行时里发,不阻塞主线程。
#[tauri::command]
pub async fn ai_chat(
    app: tauri::AppHandle,
    messages: Vec<crate::ai::AiMessage>,
) -> Result<String, String> {
    let settings = crate::settings::Settings::load(&settings_path(&app));
    crate::ai::chat(&settings.ai, messages).await
}

/// 检测当前配置的 AI 服务状态。
///
/// 与旧 check_ollama 同一个原则:只报真正能确认的事 —— TCP 可达、
/// 模型/key 填没填。远程服务不发真实请求(会花钱、占配额),
/// 第一次真实对话才是真正的检测。
///
/// TCP 检测带 400ms 超时,放主线程会顿一下,所以跑在 spawn_blocking 上。
#[tauri::command]
pub async fn check_ai(app: tauri::AppHandle) -> crate::ai::AiStatus {
    let ai = crate::settings::Settings::load(&settings_path(&app)).ai;
    // ai::check 内部所有失败路径都已兜住,这个任务不会 panic
    tauri::async_runtime::spawn_blocking(move || crate::ai::check(&ai))
        .await
        .expect("AI 检测任务 panic")
}

/// agent 模式对话:注入系统快照,循环调用本地工具,直到模型给出结论。
///
/// 工具里的 request_cleanup 会暂停循环、弹窗等用户确认 —— 确认后才走
/// 安全层删除。删除永远不绕过用户。
#[tauri::command]
pub async fn agent_chat(
    app: tauri::AppHandle,
    messages: Vec<crate::ai::AiMessage>,
    cleanup: State<'_, crate::ai::agent::CleanupRegistry>,
) -> Result<String, String> {
    let settings = crate::settings::Settings::load(&settings_path(&app));
    let cleanup = cleanup.inner().clone();
    crate::ai::agent::run_agent(&app, &settings.ai, messages, &cleanup).await
}

/// 前端对 agent 清理提案的确认结果 —— 通知等待中的 agent 循环。
///
/// `paths` 是用户勾选的项(部分批准);不传或 approved=false 都按拒绝处理。
/// 后端只认提案路径的子集并逐项复核,不信任前端结果。
///
/// 提案过期(超时/界面关闭)时静默忽略:那边早已按「未确认」处理了。
#[tauri::command]
pub fn agent_cleanup_decision(
    app: tauri::AppHandle,
    proposal_id: String,
    approved: bool,
    paths: Option<Vec<String>>,
) {
    use tauri::Manager;
    // 从 State 里把 Arc 克隆出来 —— 不带着借用跨语句
    let registry = app
        .state::<crate::ai::agent::CleanupRegistry>()
        .inner()
        .clone();
    // 先绑定再判断 —— if-let  scrutinee 里的锁守卫会活到块尾,和 registry 的析构打架
    let pending = registry.lock().unwrap().remove(&proposal_id);
    if let Some(tx) = pending {
        let decision = if approved {
            crate::ai::agent::Approval::Approved { paths: paths.unwrap_or_default() }
        } else {
            crate::ai::agent::Approval::Rejected
        };
        let _ = tx.send(decision);
    }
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
