//! AI 层:模型对话接入 —— 支持三种服务商。
//!
//! 两种问答形态:`chat`(ask,纯对话)与 `agent::run_agent`(agent,
//! 带本地清理工具与用户确认的清理流程)。
//!
//! - **Ollama**(本地,默认 `http://localhost:11434`)
//! - **OpenAI**(及 OpenAI 兼容网关,默认 `https://api.openai.com/v1`)
//! - **Anthropic**(默认 `https://api.anthropic.com`)
//!
//! base URL 由用户配置 —— 不必指向本机 Ollama;留空时用服务商默认地址。
//! API key 优先读设置,留空时回退到环境变量(`OPENAI_API_KEY` / `ANTHROPIC_API_KEY`)。
//!
//! 不变的约束:**AI 只输出建议,永远不直接删文件**。删除一律走系统回收站 + 用户确认。
//! 系统提示词把这条边界写死在每次对话里。

use serde::{Deserialize, Serialize};
use std::time::Duration;

pub mod agent;

/// 单次对话请求的超时上限 —— 大模型/慢网络需要足够的耐心。
pub const CHAT_TIMEOUT: Duration = Duration::from_secs(120);

/// Anthropic 要求显式带版本头。
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Anthropic 的 max_tokens 是必填项。建议类回答用不了那么多。
const ANTHROPIC_MAX_TOKENS: u32 = 2048;

/// 系统提示词:把「只建议、不删除」的边界钉进每次对话。
pub const SYSTEM_PROMPT: &str = "你是 HuiClear(磁盘清理工具)里的 AI 助手。\
你的职责:给出磁盘清理建议、把文件按用途归类、把用户的自然语言描述翻译成清理需求。\
铁律:你只能建议,永远不能直接删除文件 —— 应用里所有删除动作都走系统回收站并需要用户确认。\
用中文回答,简洁、实用。";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    #[default]
    Ollama,
    Openai,
    Anthropic,
}

impl Provider {
    pub fn label(&self) -> &'static str {
        match self {
            Provider::Ollama => "Ollama",
            Provider::Openai => "OpenAI",
            Provider::Anthropic => "Anthropic",
        }
    }

    /// 用户没填 base URL 时用这个。
    ///
    /// 跟各家官方客户端的约定保持一致:OpenAI 的 base 含 `/v1`,
    /// Anthropic 的 base 只到主机名、路径里带 `v1/messages`。
    pub fn default_base_url(&self) -> &'static str {
        match self {
            Provider::Ollama => "http://localhost:11434",
            Provider::Openai => "https://api.openai.com/v1",
            Provider::Anthropic => "https://api.anthropic.com",
        }
    }

    /// API key 兜底环境变量名(Ollama 不需要 key)。
    pub fn key_env(&self) -> Option<&'static str> {
        match self {
            Provider::Openai => Some("OPENAI_API_KEY"),
            Provider::Anthropic => Some("ANTHROPIC_API_KEY"),
            Provider::Ollama => None,
        }
    }
}

/// 随 settings.json 持久化的 AI 配置。
///
/// `#[serde(default)]`:旧的设置文件没有这个字段(或只有部分字段)时,
/// 缺什么补什么,不让应用因为设置文件旧了而起不来。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub provider: Provider,
    /// 空 = 用服务商默认地址。
    pub base_url: Option<String>,
    pub model: String,
    pub api_key: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        AiSettings {
            provider: Provider::default(),
            base_url: None,
            model: String::new(),
            api_key: String::new(),
        }
    }
}

impl AiSettings {
    pub fn effective_base_url(&self) -> String {
        match self.base_url.as_deref().map(str::trim) {
            Some(s) if !s.is_empty() => s.to_string(),
            _ => self.provider.default_base_url().to_string(),
        }
    }

    /// 设置里填的优先;留空时回退环境变量。
    pub fn effective_api_key(&self) -> Option<String> {
        let from_settings = self.api_key.trim();
        if !from_settings.is_empty() {
            return Some(from_settings.to_string());
        }
        self.provider
            .key_env()
            .and_then(|name| std::env::var(name).ok())
            .filter(|v| !v.trim().is_empty())
    }

    /// 保存前去掉首尾空白;空白 base URL 归一成「没填」。
    pub fn sanitize(&mut self) {
        self.base_url = self
            .base_url
            .take()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.model = self.model.trim().to_string();
        self.api_key = self.api_key.trim().to_string();
    }
}

/// 对话里的一条消息。role:system / user / assistant。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AiMessage {
    pub role: String,
    pub content: String,
}

/// 服务状态检测的结果。`ok` = 「现在就能发起对话」。
#[derive(Clone, Debug, Serialize)]
pub struct AiStatus {
    pub provider: Provider,
    /// 完整地址 —— 前端拿它做 title 悬浮展示。
    pub base_url: String,
    pub model: String,
    pub ok: bool,
    /// 一句话结论,短到能放进侧边栏。
    pub detail: String,
}

/// base + path 拼接,容忍两侧多余的斜杠。
pub(crate) fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

/// 从地址里取出「主机:端口」用于展示和 TCP 检测。解析失败返回 None。
fn host_port(base: &str) -> Option<String> {
    let url = url::Url::parse(base).ok()?;
    let host = url.host_str()?;
    let port = url.port_or_known_default()?;
    Some(format!("{host}:{port}"))
}

/// TCP 连通性:只报真正能确认的事,不发 HTTP。
fn tcp_reachable(base: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};

    let Ok(url) = url::Url::parse(base) else {
        return false;
    };
    let Some(host) = url.host_str() else {
        return false;
    };
    let Some(port) = url.port_or_known_default() else {
        return false;
    };
    let Ok(addrs) = (host, port).to_socket_addrs() else {
        return false;
    };
    addrs
        .into_iter()
        .any(|addr| TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok())
}

/// 检测当前配置的 AI 服务。
///
/// 远程服务商不发真实请求(会花钱、占配额)—— TCP 可达 + key/模型齐了
/// 就算「可以对话」;第一次真实对话才是真正的检测。
pub fn check(ai: &AiSettings) -> AiStatus {
    let base = ai.effective_base_url();
    let model = ai.model.trim().to_string();
    let host = host_port(&base).unwrap_or_else(|| base.clone());

    let status = |ok: bool, detail: String| AiStatus {
        provider: ai.provider,
        base_url: base.clone(),
        model: model.clone(),
        ok,
        detail,
    };

    if !tcp_reachable(&base) {
        return status(false, format!("连不上 {host}"));
    }
    if model.is_empty() {
        return status(false, format!("{} 可达,但未填模型名", ai.provider.label()));
    }
    if ai.provider == Provider::Ollama {
        return status(true, format!("Ollama 在线 · {model}"));
    }
    match ai.effective_api_key() {
        Some(_) => status(true, format!("{} 已配置 · {model}", ai.provider.label())),
        None => {
            let env = ai.provider.key_env().unwrap_or("API key");
            status(false, format!("{} 缺 API key(设置或环境变量 {env})", ai.provider.label()))
        }
    }
}

/// Ollama / OpenAI 的 messages 数组里可以带 system 角色,原样送。
fn conversation(messages: &[AiMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
        .collect()
}

/// Anthropic 的 messages 只认 user/assistant —— 先滤掉 system。
fn anthropic_conversation(messages: &[AiMessage]) -> Vec<serde_json::Value> {
    messages
        .iter()
        .filter(|m| m.role == "user" || m.role == "assistant")
        .map(|m| serde_json::json!({ "role": m.role, "content": m.content }))
        .collect()
}

fn system_text(messages: &[AiMessage]) -> Option<String> {
    let parts: Vec<&str> = messages
        .iter()
        .filter(|m| m.role == "system")
        .map(|m| m.content.as_str())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("\n"))
    }
}

fn ollama_body(model: &str, messages: &[AiMessage]) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "messages": conversation(messages),
        "stream": false,
    })
}

fn openai_body(model: &str, messages: &[AiMessage]) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "messages": conversation(messages),
    })
}

/// Anthropic 要求 system 单独放顶层,且 messages 里只有 user/assistant。
fn anthropic_body(model: &str, messages: &[AiMessage]) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": model,
        "messages": anthropic_conversation(messages),
        "max_tokens": ANTHROPIC_MAX_TOKENS,
    });
    if let Some(system) = system_text(messages) {
        body["system"] = serde_json::Value::String(system);
    }
    body
}

fn ollama_reply(v: &serde_json::Value) -> Result<String, String> {
    v["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "Ollama 响应里读不到回复".to_string())
}

fn openai_reply(v: &serde_json::Value) -> Result<String, String> {
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| "OpenAI 响应里读不到回复".to_string())
}

/// Anthropic 的 content 是块数组,把 text 块拼起来。
fn anthropic_reply(v: &serde_json::Value) -> Result<String, String> {
    let blocks = v["content"]
        .as_array()
        .ok_or_else(|| "Anthropic 响应里读不到回复".to_string())?;
    let text: String = blocks
        .iter()
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    if text.trim().is_empty() {
        Err("Anthropic 返回了空内容".to_string())
    } else {
        Ok(text)
    }
}

fn conn_error(e: &reqwest::Error, base: &str) -> String {
    if e.is_timeout() {
        return format!("请求超时({} 秒)—— 模型可能太大或网络太慢", CHAT_TIMEOUT.as_secs());
    }
    if e.is_connect() {
        let host = host_port(base).unwrap_or_else(|| base.to_string());
        return format!("连不上 {host} —— 请检查地址、端口与服务是否运行");
    }
    e.to_string()
}

fn http_error(status: u16, body: &str) -> String {
    let detail: String = body.chars().take(200).collect();
    match status {
        401 | 403 => format!("鉴权失败({status}),请检查 API key。响应:{detail}"),
        404 => format!("接口不存在({status}),请检查 base URL 与模型名。响应:{detail}"),
        429 => format!("请求太频繁({status}),请稍后再试。响应:{detail}"),
        502 | 504 => format!(
            "网关错误({status})—— 地址背后的服务不可用或超时,检查服务是否启动。响应:{detail}"
        ),
        _ => format!("接口返回 {status}:{detail}"),
    }
}

/// 是否本机回环地址。
///
/// 本地服务必须直连、不走代理:reqwest 默认启用系统代理(读 HTTP_PROXY /
/// ALL_PROXY 环境变量),代理工具接到 localhost 的请求后往往连不通目标,
/// 回一个 502 —— 看起来像接口错了,其实是代理劫持。
fn is_local(base: &str) -> bool {
    let Ok(url) = url::Url::parse(base) else {
        return false;
    };
    match url.host_str() {
        Some(h) => {
            let h = h.trim_start_matches('[').trim_end_matches(']').to_lowercase();
            h == "localhost" || h == "0.0.0.0" || h == "::1" || h.starts_with("127.")
        }
        None => false,
    }
}

/// 发一个 JSON 请求并解析 JSON 响应 —— ask 与 agent 共用。
///
/// 错误统一映射成可读消息;本地地址直连(不走代理环境变量)。
pub(crate) async fn post_json(
    ai: &AiSettings,
    url: &str,
    body: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let mut builder = reqwest::Client::builder().timeout(CHAT_TIMEOUT);
    if is_local(url) {
        // 本地网关直连 —— 环境变量里的代理别插手
        builder = builder.no_proxy();
    }
    let client = builder
        .build()
        .map_err(|e| format!("HTTP 客户端初始化失败: {e}"))?;

    // Ollama 不需要 key;其余服务商带上鉴权头
    let mut req = client.post(url).json(body);
    if ai.provider != Provider::Ollama {
        if let Some(key) = ai.effective_api_key() {
            if ai.provider == Provider::Anthropic {
                req = req.header("x-api-key", key).header("anthropic-version", ANTHROPIC_VERSION);
            } else {
                req = req.bearer_auth(key);
            }
        }
    }

    let resp = req.send().await.map_err(|e| conn_error(&e, url))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| format!("读取响应失败: {e}"))?;
    if !(200..300).contains(&status) {
        return Err(http_error(status, &text));
    }

    serde_json::from_str(&text).map_err(|_| {
        let head: String = text.chars().take(120).collect();
        format!("响应不是合法 JSON:{head}")
    })
}

/// 发一轮对话:前端送完整历史,返回一条回复。
///
/// 不缓存、不重试 —— 对话是实时请求,每次都是真的。
pub async fn chat(ai: &AiSettings, messages: Vec<AiMessage>) -> Result<String, String> {
    let model = ai.model.trim().to_string();
    if model.is_empty() {
        return Err("还没填模型名 —— 到「设置 → AI 助手」里填一个".to_string());
    }
    if !messages.iter().any(|m| m.role == "user" || m.role == "assistant") {
        return Err("没有要发送的消息".to_string());
    }

    let base = ai.effective_base_url();

    // 系统提示词前置 —— 把「只建议、不删除」的边界钉进每次对话
    let mut all = vec![AiMessage {
        role: "system".to_string(),
        content: SYSTEM_PROMPT.to_string(),
    }];
    all.extend(messages);

    let (url, body) = match ai.provider {
        Provider::Ollama => (join_url(&base, "/api/chat"), ollama_body(&model, &all)),
        Provider::Openai => {
            if ai.effective_api_key().is_none() {
                return Err("缺少 OpenAI API key —— 在设置里填,或设环境变量 OPENAI_API_KEY".to_string());
            }
            (join_url(&base, "/chat/completions"), openai_body(&model, &all))
        }
        Provider::Anthropic => {
            if ai.effective_api_key().is_none() {
                return Err(
                    "缺少 Anthropic API key —— 在设置里填,或设环境变量 ANTHROPIC_API_KEY".to_string()
                );
            }
            (join_url(&base, "/v1/messages"), anthropic_body(&model, &all))
        }
    };

    let v = post_json(ai, &url, &body).await?;

    match ai.provider {
        Provider::Ollama => ollama_reply(&v),
        Provider::Openai => openai_reply(&v),
        Provider::Anthropic => anthropic_reply(&v),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, content: &str) -> AiMessage {
        AiMessage {
            role: role.to_string(),
            content: content.to_string(),
        }
    }

    #[test]
    fn join_url_tolerates_slashes() {
        assert_eq!(join_url("http://a.b:11434", "/api/chat"), "http://a.b:11434/api/chat");
        assert_eq!(join_url("http://a.b:11434/", "api/chat"), "http://a.b:11434/api/chat");
        assert_eq!(
            join_url("https://api.openai.com/v1", "/chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
    }

    #[test]
    fn default_base_urls_follow_sdk_conventions() {
        assert_eq!(Provider::Ollama.default_base_url(), "http://localhost:11434");
        assert_eq!(Provider::Openai.default_base_url(), "https://api.openai.com/v1");
        assert_eq!(Provider::Anthropic.default_base_url(), "https://api.anthropic.com");
    }

    #[test]
    fn effective_base_url_falls_back_to_default() {
        let mut ai = AiSettings::default();
        assert_eq!(ai.effective_base_url(), "http://localhost:11434");
        ai.base_url = Some("  http://my-host:8080 ".to_string());
        assert_eq!(ai.effective_base_url(), "http://my-host:8080");
        ai.base_url = Some("   ".to_string());
        assert_eq!(ai.effective_base_url(), "http://localhost:11434");
    }

    #[test]
    fn anthropic_body_moves_system_out_of_messages() {
        let msgs = vec![
            msg("system", "s"),
            msg("user", "hi"),
        ];
        let body = anthropic_body("m", &msgs);
        assert_eq!(body["system"], serde_json::json!("s"));
        assert_eq!(body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(body["messages"][0]["role"], serde_json::json!("user"));
        assert_eq!(body["max_tokens"], serde_json::json!(ANTHROPIC_MAX_TOKENS));
    }

    #[test]
    fn ollama_and_openai_bodies_keep_conversation() {
        let msgs = vec![
            msg("system", "s"),
            msg("user", "hi"),
            msg("assistant", "ho"),
        ];
        let ollama = ollama_body("m", &msgs);
        // Ollama / OpenAI 支持 system 角色,三条都要带上
        assert_eq!(ollama["messages"].as_array().unwrap().len(), 3);
        assert_eq!(ollama["stream"], serde_json::json!(false));
        let openai = openai_body("m", &msgs);
        assert_eq!(openai["messages"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn parse_replies_per_provider() {
        let ollama = serde_json::json!({"message": {"content": "ok"}});
        assert_eq!(ollama_reply(&ollama).unwrap(), "ok");

        let openai = serde_json::json!({"choices": [{"message": {"content": "ok"}}]});
        assert_eq!(openai_reply(&openai).unwrap(), "ok");

        let anthropic = serde_json::json!({
            "content": [{"type": "text", "text": "he"}, {"type": "text", "text": "llo"}]
        });
        assert_eq!(anthropic_reply(&anthropic).unwrap(), "hello");

        assert!(ollama_reply(&serde_json::json!({})).is_err());
        assert!(openai_reply(&serde_json::json!({})).is_err());
        assert!(anthropic_reply(&serde_json::json!({"content": []})).is_err());
    }

    #[test]
    fn http_error_maps_common_statuses() {
        assert!(http_error(401, "bad key").contains("鉴权失败"));
        assert!(http_error(404, "nope").contains("接口不存在"));
        assert!(http_error(429, "slow down").contains("太频繁"));
        assert!(http_error(500, "boom").contains("500"));
        assert!(http_error(502, "bad gateway").contains("网关错误"));
    }

    #[test]
    fn is_local_detects_loopback_addresses() {
        assert!(is_local("http://localhost:9331"));
        assert!(is_local("http://127.0.0.1:9331/v1"));
        assert!(is_local("http://[::1]:9331"));
        assert!(is_local("http://127.1.2.3:8080"));
        assert!(!is_local("https://api.openai.com/v1"));
        assert!(!is_local("https://api.anthropic.com"));
        assert!(!is_local("http://my-server.lan:8080"));
    }

    // ── HTTP 端到端:mock 服务器验证请求路径、鉴权头与响应解析 ──────────

    /// 起一个一次性的 mock HTTP 服务器:录下第一个请求,回固定响应。
    fn spawn_mock(
        response: serde_json::Value,
        captured: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    ) -> u16 {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            // 读到 body 结尾为止 —— Content-Length 说了算,不能等连接关闭
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end: Option<usize> = None;
            let mut content_length: Option<usize> = None;
            loop {
                let Ok(n) = stream.read(&mut chunk) else {
                    break;
                };
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
                        for line in head.lines() {
                            if let Some(v) = line.strip_prefix("content-length:") {
                                content_length = v.trim().parse().ok();
                            }
                        }
                    }
                }
                if let (Some(he), Some(cl)) = (header_end, content_length) {
                    if buf.len() >= he + cl {
                        break;
                    }
                }
            }
            *captured.lock().unwrap() = Some(String::from_utf8_lossy(&buf).to_string());

            let body = response.to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
        });
        port
    }

    #[test]
    fn chat_openai_sends_bearer_to_chat_completions() {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let port = spawn_mock(
            serde_json::json!({"choices": [{"message": {"content": "mock-ok"}}]}),
            captured.clone(),
        );
        let mut ai = AiSettings::default();
        ai.provider = Provider::Openai;
        ai.base_url = Some(format!("http://127.0.0.1:{port}/v1"));
        ai.model = "m".to_string();
        ai.api_key = "sk-x".to_string();

        let reply = tauri::async_runtime::block_on(chat(&ai, vec![msg("user", "hi")])).unwrap();
        assert_eq!(reply, "mock-ok");

        let req = captured.lock().unwrap().clone().unwrap().to_lowercase();
        assert!(req.contains("post /v1/chat/completions"), "{req}");
        assert!(req.contains("authorization: bearer sk-x"), "{req}");
        assert!(req.contains("\"model\":\"m\""), "{req}");
        // 系统提示词必须跟着一起送出去
        assert!(req.contains("你是 huiclear"), "{req}");
    }

    #[test]
    fn chat_anthropic_sends_key_header_and_v1_messages() {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let port = spawn_mock(
            serde_json::json!({"content": [{"type": "text", "text": "mock-ok"}]}),
            captured.clone(),
        );
        let mut ai = AiSettings::default();
        ai.provider = Provider::Anthropic;
        ai.base_url = Some(format!("http://127.0.0.1:{port}"));
        ai.model = "m".to_string();
        ai.api_key = "sk-ant".to_string();

        let reply = tauri::async_runtime::block_on(chat(&ai, vec![msg("user", "hi")])).unwrap();
        assert_eq!(reply, "mock-ok");

        let req = captured.lock().unwrap().clone().unwrap().to_lowercase();
        assert!(req.contains("post /v1/messages"), "{req}");
        assert!(req.contains("x-api-key: sk-ant"), "{req}");
        assert!(req.contains("anthropic-version: 2023-06-01"), "{req}");
        assert!(req.contains("\"max_tokens\":2048"), "{req}");
    }

    #[test]
    fn chat_ollama_hits_api_chat_without_auth() {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(None));
        let port = spawn_mock(
            serde_json::json!({"message": {"content": "mock-ok"}}),
            captured.clone(),
        );
        let mut ai = AiSettings::default();
        ai.base_url = Some(format!("http://127.0.0.1:{port}"));
        ai.model = "m".to_string();

        let reply = tauri::async_runtime::block_on(chat(&ai, vec![msg("user", "hi")])).unwrap();
        assert_eq!(reply, "mock-ok");

        let req = captured.lock().unwrap().clone().unwrap().to_lowercase();
        assert!(req.contains("post /api/chat"), "{req}");
        assert!(req.contains("\"stream\":false"), "{req}");
        assert!(!req.contains("authorization"), "{req}");
    }
}
