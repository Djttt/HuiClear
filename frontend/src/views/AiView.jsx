import { useEffect, useRef, useState } from "react";
import { invoke, listen } from "../lib/tauri.js";
import { renderMarkdown } from "../lib/markdown.js";

const PROVIDER_LABEL = { ollama: "Ollama", openai: "OpenAI", anthropic: "Anthropic" };

const MODE_HINT = {
  ask: "纯问答:只根据对话给清理建议,不查看系统。",
  agent: "可查看磁盘与文件状态、生成带风险评估的清理计划;清理前会弹窗请你确认,确认后才删除。",
};

export default function AiView({ ai, onRecheck }) {
  const [mode, setMode] = useState("ask"); // "ask" | "agent"
  const [messages, setMessages] = useState([]); // { role: "user" | "assistant", content }
  const [input, setInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(null);
  const [checking, setChecking] = useState(false);
  const [progress, setProgress] = useState(null); // agent 工具进度
  const listRef = useRef(null);

  // 新消息时贴底 —— 对话是往上长的,不贴底就看不见最新一条
  useEffect(() => {
    const el = listRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [messages, busy]);

  // agent 每调一个工具推一条进度 —— 工具轮次多,盲等「思考中」很煎熬
  useEffect(() => {
    let alive = true;
    let unlisten;
    listen("agent-progress", (e) => {
      if (alive) setProgress(e.payload.text);
    }).then((fn) => {
      if (!alive) fn();
      else unlisten = fn;
    });
    return () => {
      alive = false;
      if (unlisten) unlisten();
    };
  }, []);

  const recheck = async () => {
    setChecking(true);
    try {
      await onRecheck();
    } finally {
      setChecking(false);
    }
  };

  const send = async () => {
    const text = input.trim();
    if (!text || busy) return;
    setError(null);
    setInput("");
    setProgress(null);
    const history = [...messages, { role: "user", content: text }];
    setMessages(history);
    setBusy(true);
    try {
      const command = mode === "agent" ? "agent_chat" : "ai_chat";
      const reply = await invoke(command, { messages: history });
      setMessages((prev) => [...prev, { role: "assistant", content: reply }]);
    } catch (err) {
      // 回滚没得到回复的那条,恢复输入框 —— 改一改就能直接重试
      setMessages((prev) => prev.slice(0, -1));
      setInput(text);
      setError(String(err));
    } finally {
      setBusy(false);
      setProgress(null);
    }
  };

  const onKeyDown = (e) => {
    // 输入法选字时的 Enter 不算发送
    if (e.key === "Enter" && !e.nativeEvent.isComposing) {
      e.preventDefault();
      send();
    }
  };

  const providerLabel = ai ? PROVIDER_LABEL[ai.provider] ?? ai.provider : "";

  return (
    <>
      <div className="view-title">AI 助手</div>
      <div className="view-sub">模型对话 —— 清理建议由模型给出,删除动作永远走系统回收站。</div>

      <div className="ai-mode" role="tablist">
        <button
          type="button"
          role="tab"
          aria-selected={mode === "ask"}
          className={mode === "ask" ? "is-active" : ""}
          onClick={() => setMode("ask")}
        >
          ask
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={mode === "agent"}
          className={mode === "agent" ? "is-active" : ""}
          onClick={() => setMode("agent")}
        >
          agent
        </button>
      </div>
      <div className="ai-mode-hint">{MODE_HINT[mode]}</div>

      <div className="ai-status" title={ai ? ai.base_url : undefined}>
        <span className={`dot${ai && ai.ok ? " on" : ""}`} />
        <span className="ai-status-text">
          {ai === null
            ? "检测中…"
            : `${providerLabel}${ai.model ? ` · ${ai.model}` : ""} —— ${ai.detail}`}
        </span>
        <button type="button" className="btn btn-ghost" onClick={recheck} disabled={checking}>
          {checking ? "检测中…" : "重新检测"}
        </button>
      </div>

      {messages.length === 0 ? (
        <div className="empty tall">
          <p className="empty-title">可以问它什么</p>
          <p>
            识别哪些大文件删了没影响、把扫描结果按用途归类、
            用一句话描述你想清理什么。
          </p>
          <p className="empty-note">
            {ai && !ai.ok ? "当前 AI 服务不可用 —— 到「设置 → AI 助手」配置后点「重新检测」。" : ""}
            无论接不接入,<strong>删除动作永远走系统回收站并需要你确认</strong>。
          </p>
        </div>
      ) : (
        <div className="chat" ref={listRef}>
          {messages.map((m, i) => (
            <div
              key={i}
              className={`chat-bubble ${m.role}${m.role === "assistant" ? " markdown" : ""}`}
            >
              {m.role === "assistant" ? (
                // markdown-it 输出是转义过原始 HTML 的,渲染安全
                <div dangerouslySetInnerHTML={{ __html: renderMarkdown(m.content) }} />
              ) : (
                m.content
              )}
            </div>
          ))}
          {busy && (
            <div className="chat-bubble assistant thinking">
              {mode === "agent" && progress ? progress : "思考中…"}
            </div>
          )}
        </div>
      )}

      {error && <div className="chat-error">{error}</div>}

      <div className="chat-input-row">
        <input
          className="input"
          type="text"
          value={input}
          placeholder={ai && ai.ok ? "问点什么,Enter 发送" : "先在设置里配置 AI 服务"}
          onChange={(e) => setInput(e.target.value)}
          onKeyDown={onKeyDown}
        />
        <button type="button" className="btn btn-primary" onClick={send} disabled={busy || !input.trim()}>
          发送
        </button>
      </div>
    </>
  );
}
