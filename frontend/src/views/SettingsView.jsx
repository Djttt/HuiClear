import { useEffect, useState } from "react";
import { invoke } from "../lib/tauri.js";

// 与后端 src/ai/mod.rs 的默认值保持一致;placeholder 只是提示,不自动填入
const PROVIDERS = {
  ollama: { label: "Ollama(本地)", defaultBase: "http://localhost:11434", modelHint: "如 qwen2.5:7b", needsKey: false, keyEnv: "" },
  openai: { label: "OpenAI / 兼容网关", defaultBase: "https://api.openai.com/v1", modelHint: "如 gpt-4o-mini", needsKey: true, keyEnv: "OPENAI_API_KEY" },
  anthropic: { label: "Anthropic", defaultBase: "https://api.anthropic.com", modelHint: "如 claude-sonnet-4-5", needsKey: true, keyEnv: "ANTHROPIC_API_KEY" },
};

export default function SettingsView({ settings, onThemeChange, onSettingsSaved }) {
  const [ttl, setTtl] = useState("");
  const [top, setTop] = useState("");
  const [theme, setTheme] = useState("system");
  const [provider, setProvider] = useState("ollama");
  const [baseUrl, setBaseUrl] = useState("");
  const [model, setModel] = useState("");
  const [apiKey, setApiKey] = useState("");
  const [saveState, setSaveState] = useState(null); // { kind: "ok" | "err", text }

  useEffect(() => {
    if (!settings) return;
    setTtl(settings.cache_ttl_secs);
    setTop(settings.scan_top);
    setTheme(settings.theme);
    const ai = settings.ai || {};
    setProvider(PROVIDERS[ai.provider] ? ai.provider : "ollama");
    setBaseUrl(ai.base_url || "");
    setModel(ai.model || "");
    setApiKey(ai.api_key || "");
  }, [settings]);

  const changeTheme = (value) => {
    setTheme(value);
    onThemeChange(value); // 换主题即时生效,不用等保存
  };

  const save = async () => {
    try {
      const saved = await invoke("update_settings", {
        settings: {
          cache_ttl_secs: Number(ttl) || 0,
          scan_top: Number(top) || 50,
          theme,
          ai: {
            provider,
            base_url: baseUrl.trim() || null,
            model: model.trim(),
            api_key: apiKey.trim(),
          },
        },
      });
      // 回显后端 clamp 之后的值,否则用户以为存了个没生效的数
      onSettingsSaved(saved);
      setTtl(saved.cache_ttl_secs);
      setTop(saved.scan_top);
      const savedAi = saved.ai || {};
      setBaseUrl(savedAi.base_url || "");
      setModel(savedAi.model || "");
      setApiKey(savedAi.api_key || "");
      setSaveState({ kind: "ok", text: "已保存" });
      setTimeout(() => setSaveState(null), 2500);
    } catch (err) {
      setSaveState({ kind: "err", text: String(err) });
    }
  };

  if (!settings) {
    return (
      <>
        <div className="view-title">设置</div>
        <div className="view-sub">扫描缓存与展示条数、外观。</div>
        <div className="empty">设置读取失败。</div>
      </>
    );
  }

  return (
    <>
      <div className="view-title">设置</div>
      <div className="view-sub">扫描缓存与展示条数、外观、AI 服务。</div>

      <div className="form">
        <label className="field">
          <span className="field-label">扫描缓存有效期</span>
          <span className="field-input">
            <input
              className="input"
              type="number"
              min="0"
              max="86400"
              step="60"
              value={ttl}
              onChange={(e) => setTtl(e.target.value)}
            />
            <em>秒</em>
          </span>
          <span className="field-hint">重扫同一目录时,超过这个时间才真的重扫。0 表示不用缓存。</span>
        </label>

        <label className="field">
          <span className="field-label">单次扫描展示条数</span>
          <span className="field-input">
            <input
              className="input"
              type="number"
              min="10"
              max="500"
              step="10"
              value={top}
              onChange={(e) => setTop(e.target.value)}
            />
            <em>条</em>
          </span>
          <span className="field-hint">只显示最大的若干条,其余合并进总量。</span>
        </label>

        <div className="field">
          <span className="field-label">外观</span>
          <div className="field-input">
            <select className="input" value={theme} onChange={(e) => changeTheme(e.target.value)}>
              <option value="system">跟随系统</option>
              <option value="light">浅色</option>
              <option value="dark">深色</option>
            </select>
          </div>
        </div>

        <div className="form-group-title">AI 助手</div>

        <label className="field">
          <span className="field-label">服务商</span>
          <span className="field-input">
            <select className="input" value={provider} onChange={(e) => setProvider(e.target.value)}>
              {Object.entries(PROVIDERS).map(([id, p]) => (
                <option key={id} value={id}>{p.label}</option>
              ))}
            </select>
          </span>
          <span className="field-hint">对话走哪家接口;base URL、模型、密钥都在下面配。</span>
        </label>

        <label className="field">
          <span className="field-label">Base URL</span>
          <span className="field-input">
            <input
              className="input"
              type="text"
              value={baseUrl}
              placeholder={PROVIDERS[provider].defaultBase}
              onChange={(e) => setBaseUrl(e.target.value)}
            />
          </span>
          <span className="field-hint">
            留空用默认地址。OpenAI 兼容网关要填到 /v1 这一层。
          </span>
        </label>

        <label className="field">
          <span className="field-label">模型</span>
          <span className="field-input">
            <input
              className="input"
              type="text"
              value={model}
              placeholder={PROVIDERS[provider].modelHint}
              onChange={(e) => setModel(e.target.value)}
            />
          </span>
          <span className="field-hint">必填 —— 对话前会校验。</span>
        </label>

        {PROVIDERS[provider].needsKey && (
          <label className="field">
            <span className="field-label">API key</span>
            <span className="field-input">
              <input
                className="input"
                type="password"
                value={apiKey}
                placeholder={PROVIDERS[provider].keyEnv}
                onChange={(e) => setApiKey(e.target.value)}
              />
            </span>
            <span className="field-hint">
              明文保存在本机设置文件里;留空时改读环境变量 {PROVIDERS[provider].keyEnv}。
            </span>
          </label>
        )}

        <div className="form-actions">
          <button type="button" className="btn btn-primary" onClick={save}>保存</button>
          {saveState && (
            <span className={`save-state${saveState.kind === "err" ? " err" : ""}`}>
              {saveState.text}
            </span>
          )}
        </div>
      </div>
    </>
  );
}
