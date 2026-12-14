//! agent 模式:带本地清理工具的对话循环。
//!
//! ask 模式只聊天;agent 模式把本机的系统信息、清理规则、目录内容包装成
//! 工具给模型调用,模型按需查看系统后给出清理建议。
//!
//! 安全边界与全应用一致:**删除永远经过用户确认**。模型调用
//! `request_cleanup` 时,循环暂停、应用弹窗,用户点确认后才走安全层
//! (白名单 + 回收站 + 审计日志)真正移动文件;拒绝或超时则什么都不删。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::{join_url, post_json, AiMessage, AiSettings, Provider, SYSTEM_PROMPT};

/// 待确认的清理提案:前端决定结果,oneshot 通知等待中的 agent 循环。
pub type CleanupRegistry = Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>;

static PROPOSAL_COUNTER: AtomicU64 = AtomicU64::new(0);
static CALL_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn next_proposal_id() -> String {
    format!("cleanup-{}", PROPOSAL_COUNTER.fetch_add(1, Ordering::Relaxed) + 1)
}

/// 工具调用轮数上限 —— 防止模型在循环里打转烧 token。
const MAX_TOOL_ROUNDS: usize = 12;

/// 等用户确认的上限。超时按拒绝处理,不做任何删除。
const APPROVAL_TIMEOUT: Duration = Duration::from_secs(600);

/// Anthropic 的 max_tokens 必填。agent 的分析回答比 ask 长,给得宽一点。
const ANTHROPIC_MAX_TOKENS: u32 = 4096;

/// 读文本文件的字节上限。
const MAX_READ_BYTES: usize = 64 * 1024;

/// 工具结果进上下文前的字符上限。
const MAX_RESULT_CHARS: usize = 8000;

/// 工具定义(JSON Schema)。Anthropic 只是把 parameters 改名成 input_schema。
fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "get_system_info",
            "description": "获取本机系统状态:磁盘各卷的容量与可用空间、内存占用、CPU 占用。回答磁盘空间类问题前必须调用它,不要凭空猜测。",
            "parameters": {"type": "object", "properties": {}, "required": []}
        }),
        json!({
            "name": "list_cleanup_rules",
            "description": "列出内置清理规则(常见缓存/日志/开发产物目录)及其是否存在。",
            "parameters": {"type": "object", "properties": {}, "required": []}
        }),
        json!({
            "name": "measure_cleanup_rules",
            "description": "测量清理规则目录的大小与文件数。不传 paths 时测量所有存在的规则。",
            "parameters": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
                "required": []
            }
        }),
        json!({
            "name": "list_directory",
            "description": "列出一个目录的直接子项(名称、大小、是否目录),按大小降序。目录大小是递归统计的。路径支持 ~ 开头。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "目录路径"},
                    "max_entries": {"type": "integer", "description": "最多返回的条目数,默认 50"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "read_text_file",
            "description": "读取一个文本文件的内容(最多 64KB,仅文本文件,二进制会报错)。路径支持 ~ 开头。用于查看日志、配置等。",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
        json!({
            "name": "request_cleanup",
            "description": "提议清理:把若干路径移入系统回收站。调用后应用会弹窗让用户确认,用户确认后才真正删除。调用前必须先用 list_directory / measure_cleanup_rules 等工具核实内容。",
            "parameters": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}, "description": "要移入回收站的路径"},
                    "reason": {"type": "string", "description": "清理原因,会展示给用户"}
                },
                "required": ["paths", "reason"]
            }
        }),
    ]
}

/// 各家服务商的工具定义格式不同:Anthropic 用 input_schema,其余包一层 function。
fn tool_defs_for(provider: Provider) -> Value {
    let defs = tool_defs();
    match provider {
        Provider::Anthropic => json!(defs
            .iter()
            .map(|d| json!({
                "name": d["name"],
                "description": d["description"],
                "input_schema": d["parameters"],
            }))
            .collect::<Vec<_>>()),
        _ => json!(defs
            .iter()
            .map(|d| json!({
                "type": "function",
                "function": {
                    "name": d["name"],
                    "description": d["description"],
                    "parameters": d["parameters"],
                }
            }))
            .collect::<Vec<_>>()),
    }
}

fn tool_label(name: &str) -> &'static str {
    match name {
        "get_system_info" => "正在查看系统信息",
        "list_cleanup_rules" => "正在读取清理规则",
        "measure_cleanup_rules" => "正在测量规则目录大小",
        "list_directory" => "正在查看目录",
        "read_text_file" => "正在读取文件",
        "request_cleanup" => "等待你在弹窗里确认清理",
        _ => "正在调用工具",
    }
}

/// 模型一轮响应:纯文本,或要求调用工具。
struct Step {
    /// 回传给模型的 assistant 消息原样保留 —— 各家格式不同,不重建
    assistant_message: Value,
    text: Option<String>,
    calls: Vec<ToolCall>,
}

struct ToolCall {
    id: String,
    name: String,
    arguments: Value,
}

fn parse_step(provider: Provider, v: &Value) -> Result<Step, String> {
    match provider {
        Provider::Ollama | Provider::Openai => {
            // Ollama 原生响应在 message,OpenAI 在 choices[0].message
            let msg = if provider == Provider::Ollama {
                v["message"].clone()
            } else {
                v["choices"][0]["message"].clone()
            };
            let text = msg["content"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let mut calls = Vec::new();
            if let Some(tcs) = msg["tool_calls"].as_array() {
                for tc in tcs {
                    let name = tc["function"]["name"]
                        .as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "工具调用缺少函数名".to_string())?;
                    // 部分 Ollama 版本不给 id —— 自己生成一个用于配对
                    let id = tc["id"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            format!("call-{}", CALL_COUNTER.fetch_add(1, Ordering::Relaxed) + 1)
                        });
                    // arguments 是 JSON 字符串(Ollama/OpenAI 惯例);已是对象的也认
                    let arguments = match &tc["function"]["arguments"] {
                        Value::String(s) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                        other => other.clone(),
                    };
                    calls.push(ToolCall { id, name, arguments });
                }
            }
            Ok(Step { assistant_message: msg, text, calls })
        }
        Provider::Anthropic => {
            let blocks = v["content"]
                .as_array()
                .ok_or_else(|| "Anthropic 响应缺少 content".to_string())?;
            let mut text_parts = Vec::new();
            let mut calls = Vec::new();
            for b in blocks {
                match b["type"].as_str() {
                    Some("text") => {
                        if let Some(t) = b["text"].as_str() {
                            text_parts.push(t.to_string());
                        }
                    }
                    Some("tool_use") => {
                        let name = b["name"]
                            .as_str()
                            .map(str::to_string)
                            .ok_or_else(|| "tool_use 缺少 name".to_string())?;
                        let id = b["id"]
                            .as_str()
                            .map(str::to_string)
                            .ok_or_else(|| "tool_use 缺少 id".to_string())?;
                        calls.push(ToolCall {
                            id,
                            name,
                            arguments: b["input"].clone(),
                        });
                    }
                    _ => {}
                }
            }
            let text = if text_parts.is_empty() {
                None
            } else {
                Some(text_parts.join(""))
            };
            // assistant 消息保留全部块(text + tool_use)原样回传
            Ok(Step {
                assistant_message: json!({ "role": "assistant", "content": blocks }),
                text,
                calls,
            })
        }
    }
}

/// 工具结果消息。Anthropic 的 tool_result 放在 user 消息里,其余是 tool 角色。
fn tool_result_message(provider: Provider, call_id: &str, content: &str) -> Value {
    match provider {
        Provider::Anthropic => json!({
            "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": call_id, "content": content }],
        }),
        _ => json!({ "role": "tool", "tool_call_id": call_id, "content": content }),
    }
}

fn initial_messages(history: &[AiMessage]) -> Vec<Value> {
    history
        .iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .map(|m| json!({ "role": m.role, "content": m.content }))
        .collect()
}

fn request_body(
    provider: Provider,
    model: &str,
    system_text: &str,
    messages: &[Value],
    tools: &Value,
) -> Value {
    match provider {
        // Anthropic 的 system 在顶层;其余服务商的 system 已在 messages 里
        Provider::Anthropic => json!({
            "model": model,
            "system": system_text,
            "messages": messages,
            "max_tokens": ANTHROPIC_MAX_TOKENS,
            "tools": tools,
        }),
        Provider::Ollama => json!({
            "model": model,
            "messages": messages,
            "tools": tools,
            "stream": false,
        }),
        Provider::Openai => json!({
            "model": model,
            "messages": messages,
            "tools": tools,
        }),
    }
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// 系统快照:agent 模式每轮都带上 —— 即使模型不支持工具调用,
/// 也至少能回答「磁盘还有多大」这类问题,而不是瞎猜。
fn system_snapshot(info: &crate::system::SystemInfo) -> String {
    let mut s = String::from("当前系统状态快照:\n");
    for v in &info.volumes {
        s.push_str(&format!(
            "- 卷 {}:可用 {} / 共 {}(已用 {:.0}%)\n",
            v.mount_point,
            human_bytes(v.available_bytes),
            human_bytes(v.total_bytes),
            v.used_ratio * 100.0
        ));
    }
    s.push_str(&format!(
        "- 内存:已用 {} / 共 {}\n",
        human_bytes(info.memory.used_bytes),
        human_bytes(info.memory.total_bytes)
    ));
    s.push_str(&format!("- CPU 总占用:{:.0}%\n", info.cpu.usage_percent));
    s
}

fn error_json(msg: String) -> String {
    json!({ "error": msg }).to_string()
}

fn str_array(value: &Value, key: &str) -> Vec<String> {
    value[key]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn list_directory_impl(path: &str, max_entries: usize) -> Value {
    let root = crate::rules::expand(path);
    let meta = match std::fs::metadata(&root) {
        Ok(m) => m,
        Err(e) => return json!({ "error": format!("读取 {path} 失败: {e}") }),
    };
    if !meta.is_dir() {
        return json!({ "error": format!("{path} 不是目录") });
    }
    let read = match std::fs::read_dir(&root) {
        Ok(r) => r,
        Err(e) => return json!({ "error": format!("读取 {path} 失败: {e}") }),
    };

    let mut items = Vec::new();
    let mut total = 0usize;
    for entry in read.flatten() {
        total += 1;
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size = if is_dir {
            // 目录大小递归统计 —— 清理决策要的是「这块占多少」
            crate::walk::size_of_tree(&path, &AtomicBool::new(false), None).bytes
        } else {
            meta.len()
        };
        items.push(json!({
            "name": entry.file_name().to_string_lossy(),
            "path": path.to_string_lossy(),
            "is_dir": is_dir,
            "size_bytes": size,
        }));
    }

    items.sort_by_key(|it| std::cmp::Reverse(it["size_bytes"].as_u64().unwrap_or(0)));
    let truncated = items.len() > max_entries;
    items.truncate(max_entries);

    json!({
        "path": path,
        "total_entries": total,
        "truncated": truncated,
        "entries": items,
    })
}

fn read_text_file_impl(path: &str) -> Value {
    let root = crate::rules::expand(path);
    let meta = match std::fs::metadata(&root) {
        Ok(m) => m,
        Err(e) => return json!({ "error": format!("读取 {path} 失败: {e}") }),
    };
    if !meta.is_file() {
        return json!({ "error": format!("{path} 不是普通文件") });
    }

    let cap = (meta.len() as usize).min(MAX_READ_BYTES);
    let mut buf = vec![0u8; cap];
    use std::io::Read;
    if let Err(e) = std::fs::File::open(&root).and_then(|mut f| f.read_exact(&mut buf)) {
        return json!({ "error": format!("读取 {path} 失败: {e}") });
    }

    let text = match String::from_utf8(buf) {
        Ok(t) => t,
        Err(_) => return json!({ "error": format!("{path} 是二进制文件,无法按文本读取") }),
    };
    // 带 NUL 的基本也是二进制,文本模型读它没有意义
    if text.contains('\0') {
        return json!({ "error": format!("{path} 是二进制文件,无法按文本读取") });
    }

    let truncated = text.chars().count() > MAX_RESULT_CHARS;
    let content: String = text.chars().take(MAX_RESULT_CHARS).collect();
    json!({
        "path": path,
        "size_bytes": meta.len(),
        "truncated": truncated,
        "content": content,
    })
}

/// 提议清理:暂停循环,弹窗等用户确认,确认后才走安全层删除。
async fn request_cleanup(
    app: &tauri::AppHandle,
    cleanup: &CleanupRegistry,
    call: &ToolCall,
) -> String {
    let paths = str_array(&call.arguments, "paths");
    let reason = call.arguments["reason"].as_str().unwrap_or("").trim().to_string();
    if paths.is_empty() {
        return error_json("paths 为空".to_string());
    }

    // 预览闭包要拿走 paths 的所有权,先复制一份 —— 后面发事件和删除还要用
    let preview_paths = paths.clone();
    let preview =
        match tauri::async_runtime::spawn_blocking(move || crate::safety::preview(&preview_paths)).await
        {
            Ok(p) => p,
            Err(e) => return error_json(format!("预览失败: {e}")),
        };

    let proposal_id = next_proposal_id();
    let (tx, rx) = oneshot::channel();
    cleanup.lock().unwrap().insert(proposal_id.clone(), tx);

    use tauri::Emitter;
    if app
        .emit(
            "agent-cleanup-request",
            json!({
                "proposal_id": proposal_id,
                "paths": paths,
                "reason": reason,
                "preview": preview,
            }),
        )
        .is_err()
    {
        cleanup.lock().unwrap().remove(&proposal_id);
        return error_json("无法向界面发送确认请求".to_string());
    }

    let approved = match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
        Ok(Ok(v)) => v,
        // 发送端被丢弃(界面关闭)或超时 —— 都按未确认处理
        _ => false,
    };
    cleanup.lock().unwrap().remove(&proposal_id);

    if !approved {
        return json!({
            "approved": false,
            "note": "用户没有批准这次清理,未删除任何文件。",
        })
        .to_string();
    }

    // 用户已确认 —— 与安全层同路径:白名单 + 回收站 + 审计日志
    let app = app.clone();
    let paths = paths.clone();
    let report = match tauri::async_runtime::spawn_blocking(move || {
        crate::safety::trash_paths(&app, &paths)
    })
    .await
    {
        Ok(r) => r,
        Err(e) => return error_json(format!("删除失败: {e}")),
    };

    json!({ "approved": true, "report": report }).to_string()
}

async fn execute_tool(app: &tauri::AppHandle, cleanup: &CleanupRegistry, call: &ToolCall) -> String {
    match call.name.as_str() {
        "get_system_info" => {
            match tauri::async_runtime::spawn_blocking(crate::system::collect).await {
                Ok(info) => serde_json::to_string(&info).unwrap_or_else(|e| error_json(e.to_string())),
                Err(e) => error_json(e.to_string()),
            }
        }
        "list_cleanup_rules" => {
            let rules = crate::rules::list_rules();
            serde_json::to_string(&rules).unwrap_or_else(|e| error_json(e.to_string()))
        }
        "measure_cleanup_rules" => {
            let mut paths = str_array(&call.arguments, "paths");
            if paths.is_empty() {
                paths = crate::rules::list_rules()
                    .into_iter()
                    .filter(|r| r.exists)
                    .map(|r| r.rule.path)
                    .collect();
            }
            if paths.is_empty() {
                return error_json("没有可测量的路径".to_string());
            }
            match tauri::async_runtime::spawn_blocking(move || crate::rules::measure_rules(&paths)).await
            {
                Ok(m) => serde_json::to_string(&m).unwrap_or_else(|e| error_json(e.to_string())),
                Err(e) => error_json(e.to_string()),
            }
        }
        "list_directory" => {
            let path = call.arguments["path"].as_str().unwrap_or("").trim().to_string();
            if path.is_empty() {
                return error_json("缺少 path".to_string());
            }
            let max_entries = call.arguments["max_entries"].as_u64().unwrap_or(50).clamp(1, 500) as usize;
            match tauri::async_runtime::spawn_blocking(move || list_directory_impl(&path, max_entries)).await
            {
                Ok(v) => v.to_string(),
                Err(e) => error_json(e.to_string()),
            }
        }
        "read_text_file" => {
            let path = call.arguments["path"].as_str().unwrap_or("").trim().to_string();
            if path.is_empty() {
                return error_json("缺少 path".to_string());
            }
            match tauri::async_runtime::spawn_blocking(move || read_text_file_impl(&path)).await {
                Ok(v) => v.to_string(),
                Err(e) => error_json(e.to_string()),
            }
        }
        "request_cleanup" => request_cleanup(app, cleanup, call).await,
        other => error_json(format!("未知工具: {other}")),
    }
}

/// agent 一轮对话:注入系统快照,循环调用工具,直到模型给出文本结论。
pub async fn run_agent(
    app: &tauri::AppHandle,
    ai: &AiSettings,
    history: Vec<AiMessage>,
    cleanup: &CleanupRegistry,
) -> Result<String, String> {
    let model = ai.model.trim().to_string();
    if model.is_empty() {
        return Err("还没填模型名 —— 到「设置 → AI 助手」里填一个".to_string());
    }
    if ai.provider != Provider::Ollama && ai.effective_api_key().is_none() {
        return Err(format!("缺少 {} API key —— 在设置里填或设环境变量", ai.provider.label()));
    }
    if !history.iter().any(|m| m.role == "user" || m.role == "assistant") {
        return Err("没有要发送的消息".to_string());
    }

    let base = ai.effective_base_url();
    let url = match ai.provider {
        Provider::Ollama => join_url(&base, "/api/chat"),
        Provider::Openai => join_url(&base, "/chat/completions"),
        Provider::Anthropic => join_url(&base, "/v1/messages"),
    };
    let tools = tool_defs_for(ai.provider);

    let snapshot = tauri::async_runtime::spawn_blocking(crate::system::collect)
        .await
        .map(|info| system_snapshot(&info))
        .unwrap_or_else(|_| "（系统快照读取失败）".to_string());

    let system_text = format!(
        "{SYSTEM_PROMPT}\n\n\
你现在处于 agent 模式:可以调用工具查看本机系统状态与文件,再给出清理建议。\n\
工具使用原则:\n\
- 回答磁盘/系统空间问题前,先调用 get_system_info,不要猜。\n\
- 提议清理前,先用 list_directory / measure_cleanup_rules 等核实内容。\n\
- 需要清理时调用 request_cleanup —— 应用会弹窗让用户确认,确认后才真正删除。\n\n\
{snapshot}"
    );

    let mut messages = initial_messages(&history);
    if ai.provider != Provider::Anthropic {
        // Anthropic 的 system 走顶层字段,不进 messages
        messages.insert(0, json!({ "role": "system", "content": system_text }));
    }

    let mut last_text: Option<String> = None;
    for round in 1..=MAX_TOOL_ROUNDS {
        let body = request_body(ai.provider, &model, &system_text, &messages, &tools);
        let v = post_json(ai, &url, &body).await?;
        let step = parse_step(ai.provider, &v)?;

        if let Some(t) = step.text {
            last_text = Some(t);
        }
        if step.calls.is_empty() {
            return last_text.ok_or_else(|| "模型返回了空内容".to_string());
        }

        messages.push(step.assistant_message);

        use tauri::Emitter;
        for call in &step.calls {
            let _ = app.emit(
                "agent-progress",
                json!({ "text": format!("第 {round} 步 · {}", tool_label(&call.name)) }),
            );
            let result = execute_tool(app, cleanup, call).await;
            messages.push(tool_result_message(ai.provider, &call.id, &result));
        }
    }

    Err(format!("agent 工具调用超过 {MAX_TOOL_ROUNDS} 轮仍未给出结论"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_defs_cover_the_six_tools() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "get_system_info",
                "list_cleanup_rules",
                "measure_cleanup_rules",
                "list_directory",
                "read_text_file",
                "request_cleanup",
            ]
        );
    }

    #[test]
    fn anthropic_tool_defs_use_input_schema() {
        let defs = tool_defs_for(Provider::Anthropic);
        let arr = defs.as_array().unwrap();
        assert!(arr[0].get("input_schema").is_some());
        assert!(arr[0].get("type").is_none());

        let openai = tool_defs_for(Provider::Openai);
        let arr = openai.as_array().unwrap();
        assert_eq!(arr[0]["type"], json!("function"));
        assert!(arr[0]["function"]["parameters"].is_object());
    }

    #[test]
    fn parse_openai_tool_calls() {
        let v = json!({
            "choices": [{ "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "get_system_info", "arguments": "{}" }
                }]
            }}]
        });
        let step = parse_step(Provider::Openai, &v).unwrap();
        assert!(step.text.is_none());
        assert_eq!(step.calls.len(), 1);
        assert_eq!(step.calls[0].name, "get_system_info");
        assert_eq!(step.calls[0].id, "call_1");
        assert_eq!(step.assistant_message["role"], json!("assistant"));
    }

    #[test]
    fn parse_ollama_tool_calls_without_id_get_generated_ids() {
        let v = json!({
            "message": {
                "role": "assistant",
                "tool_calls": [{
                    "function": { "name": "list_directory", "arguments": "{\"path\":\"~\"}" }
                }]
            }
        });
        let step = parse_step(Provider::Ollama, &v).unwrap();
        assert_eq!(step.calls.len(), 1);
        assert!(step.calls[0].id.starts_with("call-"));
        assert_eq!(step.calls[0].arguments["path"], json!("~"));
    }

    #[test]
    fn parse_anthropic_tool_use_and_text() {
        let v = json!({
            "content": [
                { "type": "text", "text": "我先看看" },
                { "type": "tool_use", "id": "tu_1", "name": "get_system_info", "input": {} }
            ]
        });
        let step = parse_step(Provider::Anthropic, &v).unwrap();
        assert_eq!(step.text.as_deref(), Some("我先看看"));
        assert_eq!(step.calls.len(), 1);
        assert_eq!(step.calls[0].id, "tu_1");
        // assistant 消息保留全部块
        assert_eq!(step.assistant_message["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn tool_result_messages_follow_provider_shapes() {
        let anth = tool_result_message(Provider::Anthropic, "tu_1", "ok");
        assert_eq!(anth["role"], json!("user"));
        assert_eq!(anth["content"][0]["type"], json!("tool_result"));
        assert_eq!(anth["content"][0]["tool_use_id"], json!("tu_1"));

        let oa = tool_result_message(Provider::Openai, "call_1", "ok");
        assert_eq!(oa["role"], json!("tool"));
        assert_eq!(oa["tool_call_id"], json!("call_1"));
    }

    #[test]
    fn anthropic_request_body_keeps_system_out_of_messages() {
        let body = request_body(
            Provider::Anthropic,
            "m",
            "sys",
            &[json!({ "role": "user", "content": "hi" })],
            &json!([]),
        );
        assert_eq!(body["system"], json!("sys"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["max_tokens"], json!(ANTHROPIC_MAX_TOKENS));
        assert!(body["tools"].is_array());
    }

    #[test]
    fn snapshot_mentions_volumes_and_memory() {
        let info = crate::system::collect();
        let snap = system_snapshot(&info);
        assert!(snap.contains("当前系统状态快照"));
        assert!(snap.contains("内存"));
        // 本机至少有一个卷 —— 快照里必有「可用」
        assert!(snap.contains("可用"));
    }

    #[test]
    fn human_bytes_scales() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(5u64 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn proposal_ids_are_unique() {
        assert_ne!(next_proposal_id(), next_proposal_id());
    }

    #[test]
    fn cleanup_approval_round_trips_through_registry() {
        let registry = CleanupRegistry::default();
        let id = next_proposal_id();
        let (tx, rx) = oneshot::channel();
        registry.lock().unwrap().insert(id.clone(), tx);
        assert!(registry.lock().unwrap().contains_key(&id));
        let sender = registry.lock().unwrap().remove(&id).unwrap();
        sender.send(true).unwrap();
        assert_eq!(rx.blocking_recv().unwrap(), true);
        assert!(registry.lock().unwrap().is_empty());
    }

    #[test]
    fn list_directory_reports_entries_and_truncation() {
        let dir = std::env::temp_dir().join(format!("huiclear-agent-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("small.txt"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("big.bin"), vec![0u8; 5000]).unwrap();

        let out = list_directory_impl(dir.to_str().unwrap(), 1);
        assert_eq!(out["total_entries"], json!(2));
        assert_eq!(out["truncated"], json!(true));
        assert_eq!(out["entries"].as_array().unwrap().len(), 1);
        // 降序:最大的是 big.bin
        assert_eq!(out["entries"][0]["name"], json!("big.bin"));
        assert_eq!(out["entries"][0]["size_bytes"], json!(5000));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_text_file_rejects_binary_and_missing() {
        let dir = std::env::temp_dir().join(format!("huiclear-agent-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bin"), vec![0u8, 1, 2, 0]).unwrap();
        std::fs::write(dir.join("text.txt"), "hello").unwrap();

        let out = read_text_file_impl(dir.join("bin").to_str().unwrap());
        assert!(out["error"].is_string());
        let out = read_text_file_impl(dir.join("text.txt").to_str().unwrap());
        assert_eq!(out["content"], json!("hello"));
        let out = read_text_file_impl(dir.join("nope").to_str().unwrap());
        assert!(out["error"].is_string());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
