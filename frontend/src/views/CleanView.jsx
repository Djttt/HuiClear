import { useCallback, useEffect, useState } from "react";
import { invoke } from "../lib/tauri.js";
import { formatBytes } from "../lib/format.js";

const CATEGORY_LABEL = {
  cache: "缓存",
  logs: "日志",
  dev_cache: "开发产物",
  trash: "废纸篓",
  downloads: "下载",
};

export default function CleanView({ requestTrash }) {
  // path -> { info, size_bytes?, file_count? }
  const [rules, setRules] = useState(() => new Map());
  // 只记录用户手动改过的;未碰过的按默认勾选(存在且非 risky)
  const [selected, setSelected] = useState(() => new Set());
  const [touched, setTouched] = useState(() => new Set());
  const [ready, setReady] = useState(false);
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState(null);

  const loadRules = useCallback(async () => {
    setLoading(true);
    setLoadError(null);
    setRules(new Map());
    setSelected(new Set());
    setTouched(new Set());
    setReady(false);
    try {
      const infos = await invoke("list_rules");
      const next = new Map();
      for (const info of infos) next.set(info.path, { info });
      setRules(next);
      setReady(true);

      const existing = infos.filter((r) => r.exists).map((r) => r.path);
      if (existing.length === 0) return;

      // 大小测量放后端并行做,前端只负责回填
      const measured = await invoke("measure_rules", { paths: existing });
      setRules((prev) => {
        const merged = new Map(prev);
        for (const m of measured) {
          const entry = merged.get(m.path);
          if (entry) {
            merged.set(m.path, { ...entry, size_bytes: m.size_bytes, file_count: m.file_count });
          }
        }
        return merged;
      });
    } catch (err) {
      setLoadError(String(err));
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    loadRules();
  }, [loadRules]);

  const toggle = (path, on) => {
    setTouched((prev) => new Set(prev).add(path));
    setSelected((prev) => {
      const next = new Set(prev);
      if (on) next.add(path);
      else next.delete(path);
      return next;
    });
  };

  // 勾选状态 = 手动改过的用手动值,没碰过的用默认值
  const rows = [];
  let selBytes = 0;
  let selCount = 0;
  let measuredBytes = 0;
  for (const { info, size_bytes, file_count } of rules.values()) {
    if (file_count !== undefined) measuredBytes += size_bytes;
    const checked = touched.has(info.path)
      ? selected.has(info.path)
      : info.exists && !info.risky;
    if (checked) {
      selBytes += size_bytes ?? 0;
      selCount += 1;
    }
    rows.push({ info, size_bytes, file_count, checked });
  }

  const metaText = loadError
    ? `加载失败:${loadError}`
    : !ready
      ? "正在测量本机缓存…"
      : [
          `本机已知缓存共 ${formatBytes(measuredBytes)}`,
          `${rules.size} 条规则`,
          ...(selCount ? [`已选 ${selCount} 项`] : []),
        ].join(" · ");

  const trash = () => {
    const paths = rows.filter((r) => r.checked).map((r) => r.info.path);
    requestTrash(paths, loadRules);
  };

  return (
    <>
      <div className="hero">
        {/* 没选东西时别用玉色 —— 「可回收 0」不是好消息,是个中性状态 */}
        <div className={`hero-num num${selBytes === 0 ? " is-zero" : ""}`}>
          {formatBytes(selBytes)}
        </div>
        <div className="hero-label">已选中,可移入回收站</div>
        <div className="gauge" role="img" aria-label="已选占已知缓存的比例">
          <div
            className="gauge-fill"
            style={{
              width: `${measuredBytes > 0 ? Math.min(100, (selBytes / measuredBytes) * 100) : 0}%`,
            }}
          />
        </div>
        <div className="hero-meta num">{metaText}</div>
      </div>

      <div className="view-bar">
        <button type="button" className="btn btn-ghost" onClick={loadRules} disabled={loading}>
          重新扫描
        </button>
        <button type="button" className="btn btn-primary" onClick={trash} disabled={selCount === 0}>
          移到回收站
        </button>
      </div>

      {rows.length > 0 ? (
        <div className="list-card">
          {rows.map(({ info, size_bytes, file_count, checked }) => (
            <label
              key={info.path}
              className={`row${checked ? " is-selected" : ""}${info.exists ? "" : " is-missing"}`}
            >
              <input
                type="checkbox"
                checked={checked}
                disabled={!info.exists}
                onChange={(e) => toggle(info.path, e.target.checked)}
              />
              <div className="row-main">
                <div className="row-name" title={info.note}>{info.name}</div>
                <div className="row-path" title={info.path}>
                  {info.exists ? info.path : `${info.path}(不存在)`}
                </div>
              </div>
              <span className={`tag${info.risky ? " warn" : ""}`}>
                {(() => {
                  const cat = CATEGORY_LABEL[info.category] ?? info.category;
                  return info.risky ? `${cat} · 需确认` : cat;
                })()}
              </span>
              <div className="row-size num">
                {!info.exists
                  ? "—"
                  : file_count === undefined
                    ? "测量中…"
                    : (
                        <>
                          {formatBytes(size_bytes)}
                          <span className="count">{file_count}</span>
                        </>
                      )}
              </div>
            </label>
          ))}
        </div>
      ) : (
        <div className="empty">{loadError ? "" : "没有命中任何已知缓存目录。"}</div>
      )}
    </>
  );
}
