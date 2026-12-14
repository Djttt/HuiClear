//! agent 模式:由 Disk Intelligence Harness 驱动的对话循环。
//!
//! ask 模式只聊天;agent 模式把 harness 的磁盘工具交给模型:
//! 感知(disk_* / file_* / read_text_file)、规划(cleanup_*)、记忆(memory_*)、
//! 快照(snapshot_*)。
//!
//! 分工明确:**模型提案,风险引擎判定,安全层执行**。
//! 风险等级、可回收估算、执行前提全部由 harness 确定性计算,不依赖模型自觉。
//!
//! 安全边界与全应用一致:**删除永远经过用户确认**。模型调用
//! `request_cleanup` 时,循环暂停、应用弹窗,用户点确认后才走安全层
//! (白名单 + 回收站 + 审计日志)真正移动文件;拒绝或超时则什么都不删。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::{join_url, post_json, AiMessage, AiSettings, Provider, SYSTEM_PROMPT};
use crate::harness::{self, ToolCtx};

/// 用户对清理提案的决定:拒绝,或批准并只清理选中的项。
/// 部分批准是常态 —— 确认弹窗里用户逐项勾选,而不是全要或全不要。
#[derive(Debug)]
pub enum Approval {
    Rejected,
    Approved { paths: Vec<String> },
}

/// 待确认的清理提案:前端决定结果,oneshot 通知等待中的 agent 循环。
pub type CleanupRegistry = Arc<Mutex<HashMap<String, oneshot::Sender<Approval>>>>;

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

/// 工具结果进上下文前的字符上限 —— 防止一次扫描结果灌满上下文。
const MAX_RESULT_CHARS: usize = 8000;

/// 各家服务商的工具定义格式不同:Anthropic 用 input_schema,其余包一层 function。
fn tool_defs_for(provider: Provider) -> Value {
    let defs = harness::tool_defs();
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
                "function": { "name": d["name"], "description": d["description"], "parameters": d["parameters"] },
            }))
            .collect::<Vec<_>>()),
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

/// 工具结果截断 —— 一次扫描可能返回几万条,上下文装不下也不需要。
fn truncate_result(result: &str) -> String {
    if result.chars().count() <= MAX_RESULT_CHARS {
        return result.to_string();
    }
    let head: String = result.chars().take(MAX_RESULT_CHARS).collect();
    format!("{head}\n…(结果过长,已截断)")
}

/// harness 工具的执行环境:记忆、快照、审计日志的位置(app data / log 目录)。
fn tool_ctx(app: &tauri::AppHandle) -> ToolCtx {
    use tauri::Manager;
    let data = app
        .path()
        .app_data_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    let log = app
        .path()
        .app_log_dir()
        .unwrap_or_else(|_| std::path::PathBuf::from("."));
    ToolCtx {
        memory_path: data.join("harness").join("memory.json"),
        snapshot_dir: data.join("harness").join("snapshots"),
        history_path: log.join("trash-history.jsonl"),
    }
}

/// 提议清理:暂停循环,弹窗等用户确认,确认后才走安全层删除。
///
/// 工作流是 Plan → Preview → Approve → Trash → Verify 的中间三环:
/// 模型已经用 cleanup_* 工具做好了计划与复核,这里把计划交给用户拍板,
/// 拍板后由安全层执行(白名单 + 回收站 + 审计日志),逐项报告结果。
async fn request_cleanup(
    app: &tauri::AppHandle,
    cleanup: &CleanupRegistry,
    ctx: &ToolCtx,
    call: &ToolCall,
) -> String {
    let paths = str_array(&call.arguments, "paths");
    let reason = call.arguments["reason"].as_str().unwrap_or("").trim().to_string();
    if paths.is_empty() {
        return error_json("paths 为空".to_string());
    }

    let memory = harness::memory::Memory::load(&ctx.memory_path);

    // 去重 + 嵌套归并 —— 子目录被上级覆盖时不重复弹窗、不重复计数
    let (paths, excluded) = harness::planner::dedup_and_unnest(&paths);
    if paths.is_empty() {
        return error_json("整理后没有剩余路径".to_string());
    }

    // 预览 + 风险评估:弹窗里每项都带类别与风险,用户看得懂再拍板
    let preview_paths = paths.clone();
    let assess_paths = paths.clone();
    let preview =
        match tauri::async_runtime::spawn_blocking(move || crate::safety::preview(&preview_paths)).await
        {
            Ok(p) => p,
            Err(e) => return error_json(format!("预览失败: {e}")),
        };
    let assessments = harness::risk::assess_all(&assess_paths, Some(&memory));

    // 执行前复核:存在性与保护状态 —— 全部被保护/不存在时不必弹窗打扰用户
    let (valid, issues) = harness::planner::validate_plan(&paths, Some(&memory));
    if valid.is_empty() {
        return error_json(format!("没有可清理的路径:{}", issues.join("; ")));
    }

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
                "assessments": assessments,
                "excluded": excluded,
            }),
        )
        .is_err()
    {
        cleanup.lock().unwrap().remove(&proposal_id);
        return error_json("无法向界面发送确认请求".to_string());
    }

    let decision = match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
        Ok(Ok(v)) => v,
        // 发送端被丢弃(界面关闭)或超时 —— 都按未确认处理
        _ => Approval::Rejected,
    };
    cleanup.lock().unwrap().remove(&proposal_id);

    let selected = match decision {
        Approval::Rejected => {
            return json!({
                "approved": false,
                "note": "用户没有批准这次清理,未删除任何文件。",
            })
            .to_string();
        }
        Approval::Approved { paths } => paths,
    };

    // 不信任前端勾选的结果:只认本次提案提出过的路径的子集,再逐项复核
    let allowed: std::collections::HashSet<String> = valid.iter().cloned().collect();
    let selected: Vec<String> = selected.into_iter().filter(|p| allowed.contains(p)).collect();
    let (to_clean, issues) = harness::planner::validate_plan(&selected, Some(&memory));
    if to_clean.is_empty() {
        let detail = if issues.is_empty() {
            String::new()
        } else {
            format!("({})", issues.join("; "))
        };
        return json!({
            "approved": false,
            "note": format!("没有选中可清理的项目,未删除任何文件{detail}"),
        })
        .to_string();
    }

    // 用户已确认 —— 与安全层同路径:白名单 + 回收站 + 审计日志。
    // trash_paths 内部会逐项重新校验保护状态,不信任这里的结果。
    let app = app.clone();
    let cleaned_count = to_clean.len();
    let report = match tauri::async_runtime::spawn_blocking(move || {
        crate::safety::trash_paths(&app, &to_clean)
    })
    .await
    {
        Ok(r) => r,
        Err(e) => return error_json(format!("删除失败: {e}")),
    };

    json!({
        "approved": true,
        "report": report,
        "note": format!(
            "{} 项已移入系统回收站,可从访达/回收站还原。建议调用 cleanup_verify 验证。",
            cleaned_count
        ),
    })
    .to_string()
}

/// 执行一个工具调用。request_cleanup 走确认流程,其余交给 harness 分发。
async fn execute_tool(
    app: &tauri::AppHandle,
    cleanup: &CleanupRegistry,
    ctx: &ToolCtx,
    call: &ToolCall,
) -> String {
    if call.name == "request_cleanup" {
        return request_cleanup(app, cleanup, ctx, call).await;
    }
    let result = harness::dispatch(ctx, &call.name, &call.arguments).await;
    result.to_string()
}

/// agent 一轮对话:注入 L0 上下文,循环调用工具,直到模型给出文本结论。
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

    let ctx = tool_ctx(app);
    let history_path = ctx.history_path.clone();
    let memory_path = ctx.memory_path.clone();
    let (info, chat_history, memory) =
        match tauri::async_runtime::spawn_blocking(move || {
            let info = crate::system::collect();
            let chat_history = crate::history::load(&history_path);
            let memory = harness::memory::Memory::load(&memory_path);
            (info, chat_history, memory)
        })
        .await
        {
            Ok(t) => t,
            Err(e) => return Err(format!("读取系统上下文失败: {e}")),
        };

    // L0 + L1 上下文:每次会话都注入,模型不必先问就能知道磁盘状态与用户约束
    let context_text = harness::context::build(&info, &chat_history, &memory);

    let system_text = format!(
        "{SYSTEM_PROMPT}\n\n\
你现在处于 agent 模式,由 Disk Intelligence Harness 提供磁盘工具。\n\
工作纪律:\n\
1. 先用 disk_overview 了解磁盘整体状态,不要猜。\n\
2. 用 disk_* / file_* 工具定位空间大头、重复文件与开发环境缓存。\n\
3. 用 cleanup_find_candidates / cleanup_assess / cleanup_build_plan 生成计划 —— \
风险与可回收估算由规则引擎确定性判定,你只负责提案与解释。\n\
4. 提议清理前必须先 cleanup_preview 复核;被保护的路径永远不要列入提案。\n\
5. 调用 request_cleanup 提议 —— 应用会弹窗让用户确认,确认后才走回收站。\n\
6. 清理后用 cleanup_verify 验证结果。\n\
用户说「别动某个目录」或表达长期偏好时,用 memory_* 工具记下来。\n\n\
{context_text}"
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
                json!({ "text": format!("第 {round} 步 · {}", harness::progress_label(&call.name)) }),
            );
            let result = execute_tool(app, cleanup, &ctx, call).await;
            let result = truncate_result(&result);
            messages.push(tool_result_message(ai.provider, &call.id, &result));
        }
    }

    Err(format!("agent 工具调用超过 {MAX_TOOL_ROUNDS} 轮仍未给出结论"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_defs_cover_the_harness_surface() {
        let defs = harness::tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        for expected in [
            "disk_overview",
            "disk_directory_tree",
            "disk_largest_items",
            "file_find_duplicates",
            "file_detect_dev_envs",
            "cleanup_find_candidates",
            "cleanup_build_plan",
            "cleanup_preview",
            "cleanup_verify",
            "request_cleanup",
            "memory_protect",
            "snapshot_save",
        ] {
            assert!(names.contains(&expected), "缺少工具 {expected}");
        }
        for d in &defs {
            assert!(d["name"].is_string());
            assert!(d["description"].is_string());
        }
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
                    "function": { "name": "disk_overview", "arguments": "{}" }
                }]
            }}]
        });
        let step = parse_step(Provider::Openai, &v).unwrap();
        assert!(step.text.is_none());
        assert_eq!(step.calls.len(), 1);
        assert_eq!(step.calls[0].name, "disk_overview");
        assert_eq!(step.calls[0].id, "call_1");
        assert_eq!(step.assistant_message["role"], json!("assistant"));
    }

    #[test]
    fn parse_ollama_tool_calls_without_id_get_generated_ids() {
        let v = json!({
            "message": {
                "role": "assistant",
                "tool_calls": [{
                    "function": { "name": "disk_directory_tree", "arguments": "{\"path\":\"~\"}" }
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
                { "type": "tool_use", "id": "tu_1", "name": "disk_overview", "input": {} }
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
    fn truncate_result_caps_length() {
        let long = "x".repeat(MAX_RESULT_CHARS + 1000);
        let out = truncate_result(&long);
        assert!(out.contains("已截断"));
        assert!(out.chars().count() <= MAX_RESULT_CHARS + 20);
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
        sender.send(Approval::Approved { paths: vec!["/a".to_string()] }).unwrap();
        match rx.blocking_recv().unwrap() {
            Approval::Approved { paths } => assert_eq!(paths, vec!["/a".to_string()]),
            Approval::Rejected => panic!("应为批准"),
        }
        assert!(registry.lock().unwrap().is_empty());
    }
}
