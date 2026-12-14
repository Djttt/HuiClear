import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke, listen } from "../lib/tauri.js";
import { formatBytes, formatAge, truncate } from "../lib/format.js";

export default function ScanView({ notice, setNotice, requestTrash }) {
  const [path, setPath] = useState("");
  const [scanning, setScanning] = useState(false);
  const [progress, setProgress] = useState(null);
  const [result, setResult] = useState(null);
  const [placeholder, setPlaceholder] = useState(null);
  const [selected, setSelected] = useState(() => new Set());
  const activeScanId = useRef(null);

  const applyResult = useCallback(
    (f) => {
      setNotice(null);
      if (f.cancelled) {
        setResult(null);
        setPlaceholder("扫描已取消。");
        return;
      }
      setResult(f);
      setPlaceholder(null);
      setSelected(new Set());
      // 有目录读不到时总量是低估的,必须说出来,否则用户以为「这里没东西可清」
      if (f.incomplete > 0) {
        setNotice(
          `有 ${f.incomplete} 个目录无法读取(通常是无权限),上面的总量偏低。需要更完整的结果请以管理员权限运行。`,
        );
      }
    },
    [setNotice],
  );

  // 进度与结果事件。按 scan_id 过滤,防止上一轮扫描的尾巴混进来。
  useEffect(() => {
    let alive = true;
    const unsubs = [];
    const track = (p) => {
      p.then((un) => {
        if (alive) unsubs.push(un);
        else un();
      });
    };

    track(
      listen("scan-progress", (e) => {
        const p = e.payload;
        if (p.scan_id !== activeScanId.current) return;
        // 百分比只能反映已完成的顶层子项(无法预知总字节数),不编造数字。
        // 真正说明「没卡死」的是右边一直在跳的字节数与速率。
        const pct = p.total_children > 0 ? Math.round((p.done_children / p.total_children) * 100) : 0;
        setProgress({
          pct: Math.max(pct, 2),
          text: `已完成 ${p.done_children}/${p.total_children} 个子项 · ${(p.elapsed_ms / 1000).toFixed(1)}s`,
          stats: `${formatBytes(p.bytes_scanned)} · ${p.files_scanned} 个文件 · ${formatBytes(p.bytes_per_sec)}/s · ${truncate(p.current, 40)}`,
        });
      }),
    );

    track(
      listen("scan-finished", (e) => {
        const f = e.payload;
        if (f.scan_id !== activeScanId.current) return;
        activeScanId.current = null;
        setScanning(false);
        setProgress(null);
        applyResult(f);
      }),
    );

    return () => {
      alive = false;
      unsubs.forEach((un) => un());
    };
  }, [applyResult]);

  const doScan = useCallback(
    async (force) => {
      const trimmed = path.trim();
      if (!trimmed) {
        setNotice("先填一个目录路径。");
        return;
      }
      setNotice(null);
      setResult(null);
      setPlaceholder(null);
      setSelected(new Set());
      setProgress(null);
      setScanning(true);
      try {
        const outcome = await invoke("start_scan", { path: trimmed, force });
        if (outcome.kind === "cached") {
          // 缓存结果跟着返回值走,不走事件 —— 避免事件比 scan_id 先到的竞态。
          // 内部标签把 ScanFinished 的字段摊平在顶层,直接当结果用。
          setScanning(false);
          applyResult(outcome);
        } else {
          activeScanId.current = outcome.scan_id;
        }
      } catch (err) {
        setScanning(false);
        setNotice(String(err));
      }
    },
    [path, setNotice, applyResult],
  );

  const cancel = () => {
    if (activeScanId.current) invoke("cancel_scan", { scanId: activeScanId.current });
  };

  const entryMap = useMemo(() => {
    const m = new Map();
    if (result) for (const e of result.entries) m.set(e.path, e);
    return m;
  }, [result]);

  const selBytes = [...selected].reduce((sum, p) => sum + (entryMap.get(p)?.size_bytes ?? 0), 0);
  const allChecked =
    result !== null && result.entries.length > 0 && result.entries.every((e) => selected.has(e.path));

  const toggleAll = (on) => {
    setSelected(on && result ? new Set(result.entries.map((e) => e.path)) : new Set());
  };

  const trash = () => requestTrash([...selected], () => doScan(false));

  return (
    <>
      <div className="view-title">扫描目录</div>
      <div className="view-sub">输入路径,找出占空间最多的条目。</div>

      <div className="toolbar">
        <input
          className="input"
          type="text"
          value={path}
          onChange={(e) => setPath(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") doScan(false);
          }}
          placeholder="输入目录路径,例如 ~ 或 ~/Downloads"
        />
        <button type="button" className="btn btn-primary" onClick={() => doScan(false)} disabled={scanning}>
          扫描
        </button>
        <button
          type="button"
          className="btn btn-ghost"
          onClick={() => doScan(true)}
          disabled={scanning}
          title="忽略缓存,重新完整扫描"
        >
          强制重扫
        </button>
        {scanning && (
          <button type="button" className="btn btn-danger-ghost" onClick={cancel}>
            取消
          </button>
        )}
      </div>

      {scanning && progress && (
        <div className="progress">
          <div className="progress-head">
            <span>{progress.text}</span>
            <span className="num">{progress.stats}</span>
          </div>
          <div className="progress-bar">
            <div className="progress-fill active" style={{ width: `${progress.pct}%` }} />
          </div>
        </div>
      )}

      {notice && <div className="notice">{notice}</div>}

      {result && (
        <div className="summary">
          <div className="summary-line">
            <span className="summary-total num">{formatBytes(result.total_bytes)}</span>
            {result.from_cache && (
              /* 缓存命中必须说清楚数据有多旧 —— 目录 mtime 对深层变动不敏感 */
              <span
                className="badge-cache"
                title="目录的修改时间对深层变动不敏感,缓存可能已过期。有疑问就点「强制重扫」。"
              >
                缓存结果 · {formatAge(result.cached_age_secs)}前
              </span>
            )}
          </div>
          <div className="summary-root">
            {result.root} · {result.files_scanned} 个文件
            {result.from_cache ? "" : ` · 耗时 ${(result.elapsed_ms / 1000).toFixed(1)}s`}
          </div>
        </div>
      )}

      <div className="table-card">
        {result && result.entries.length > 0 ? (
          <table className="table">
            <thead>
              <tr>
                <th className="col-check">
                  <input
                    type="checkbox"
                    checked={allChecked}
                    onChange={(e) => toggleAll(e.target.checked)}
                    title="全选 / 全不选"
                  />
                </th>
                <th>名称</th>
                <th className="col-size">大小</th>
              </tr>
            </thead>
            <tbody>
              {result.entries.map((entry) => (
                <tr key={entry.path} className={selected.has(entry.path) ? "is-selected" : ""}>
                  <td className="col-check">
                    <input
                      type="checkbox"
                      checked={selected.has(entry.path)}
                      onChange={(e) => {
                        setSelected((prev) => {
                          const next = new Set(prev);
                          if (e.target.checked) next.add(entry.path);
                          else next.delete(entry.path);
                          return next;
                        });
                      }}
                    />
                  </td>
                  <td className="name" title={entry.path}>
                    {(entry.is_dir ? "📁 " : "📄 ") + entry.name}
                  </td>
                  <td className="col-size num">{formatBytes(entry.size_bytes)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <div className="empty">{placeholder ?? "输入目录路径后点「扫描」。"}</div>
        )}
      </div>

      <div className="view-bar">
        <span className="sel-info">
          {selected.size === 0 ? "未选中任何条目" : `已选 ${selected.size} 项 · ${formatBytes(selBytes)}`}
        </span>
        <button type="button" className="btn btn-primary" onClick={trash} disabled={selected.size === 0}>
          移到回收站
        </button>
      </div>
    </>
  );
}
