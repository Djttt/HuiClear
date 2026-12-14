import { useEffect, useState } from "react";
import { invoke } from "../lib/tauri.js";

export default function SettingsView({ settings, onThemeChange, onSettingsSaved }) {
  const [ttl, setTtl] = useState("");
  const [top, setTop] = useState("");
  const [theme, setTheme] = useState("system");
  const [saveState, setSaveState] = useState(null); // { kind: "ok" | "err", text }

  useEffect(() => {
    if (!settings) return;
    setTtl(settings.cache_ttl_secs);
    setTop(settings.scan_top);
    setTheme(settings.theme);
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
        },
      });
      // 回显后端 clamp 之后的值,否则用户以为存了个没生效的数
      onSettingsSaved(saved);
      setTtl(saved.cache_ttl_secs);
      setTop(saved.scan_top);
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
      <div className="view-sub">扫描缓存与展示条数、外观。</div>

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
