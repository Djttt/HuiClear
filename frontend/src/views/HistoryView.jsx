import { useEffect, useState } from "react";
import { invoke } from "../lib/tauri.js";
import { formatBytes, formatTime } from "../lib/format.js";

// 每次切到这个视图都重新读盘 —— 清理动作可能发生在别处。
export default function HistoryView({ active }) {
  const [history, setHistory] = useState(null);
  const [error, setError] = useState(null);

  useEffect(() => {
    if (!active) return;
    invoke("get_history")
      .then((h) => {
        setHistory(h);
        setError(null);
      })
      .catch((err) => setError(String(err)));
  }, [active]);

  return (
    <>
      <div className="view-title">清理记录</div>
      <div className="view-sub">所有移入回收站的操作都会留痕。</div>

      <div className="stats">
        <div className="stat">
          <div className="stat-num num">{history ? formatBytes(history.freed_bytes) : "0 B"}</div>
          <div className="stat-label">累计释放</div>
        </div>
        <div className="stat">
          <div className="stat-num num">{history ? history.success_count : 0}</div>
          <div className="stat-label">成功次数</div>
        </div>
        <div className="stat">
          <div className={`stat-num num${history && history.failure_count > 0 ? " fail" : ""}`}>
            {history ? history.failure_count : 0}
          </div>
          <div className="stat-label">失败次数</div>
        </div>
      </div>

      {error ? (
        <div className="empty">读取记录失败:{error}</div>
      ) : history && history.entries.length > 0 ? (
        <div className="table-card">
          <table className="table">
            <thead>
              <tr>
                <th>时间</th>
                <th>路径</th>
                <th className="col-size">大小</th>
                <th>结果</th>
              </tr>
            </thead>
            <tbody>
              {history.entries.map((e, i) => (
                <tr key={`${e.ts}-${i}`}>
                  <td className="time num">{formatTime(e.ts)}</td>
                  <td className="td-path" title={e.path}>{e.path}</td>
                  <td className="col-size num">{e.ok ? formatBytes(e.size_bytes) : "—"}</td>
                  <td className={e.ok ? "ok" : "fail"}>{e.ok ? "已移入回收站" : e.error ?? "失败"}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <div className="empty">
          {history
            ? "还没有清理记录。在「清理」或「扫描」里移入回收站之后,这里会有账。"
            : "正在读取记录…"}
        </div>
      )}

      {history && (
        <div className="foot-note">
          文件在系统回收站里,可从访达 / 资源管理器还原。审计日志:
          <span className="path">{history.log_path}</span>
        </div>
      )}
    </>
  );
}
