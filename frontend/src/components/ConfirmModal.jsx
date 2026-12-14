import { useState } from "react";
import { formatBytes } from "../lib/format.js";

const RISK_LABEL = { low: "低", medium: "中", high: "高" };

const CATEGORY_LABEL = {
  cache: "缓存",
  logs: "日志",
  dev_cache: "开发依赖缓存",
  dev_artifact: "开发构建产物",
  downloads: "下载",
  documents: "用户文档",
  media: "媒体素材",
  app_data: "应用数据",
  unknown: "用途不明",
};

// 可清理 = 存在且未被保护。被保护/不存在的项不可勾选。
const isDeletable = (it) => it.exists && !it.blocked_reason;

// 删除前的最后一步:逐项复核结果展示在这里,被保护项标红并给出原因。
// agent 提案还带 assessments(风险引擎的判定)—— 每项标出类别与风险,让用户看得懂再拍板。
// selectable(agent 提案):默认全选,点击行逐项勾选 —— 只清理选中的项,不必全要或全不要。
export default function ConfirmModal({ preview, deleting, onConfirm, onCancel, note, assessments, selectable }) {
  const byPath = new Map((assessments ?? []).map((a) => [a.path, a]));
  const deletablePaths = preview.items.filter(isDeletable).map((it) => it.path);

  // 弹窗每次提案都是新挂载的 —— 初始化即「全选可清理项」
  const [selected, setSelected] = useState(() => (selectable ? deletablePaths : []));

  const toggle = (path) => {
    if (!selectable || deleting) return;
    setSelected((prev) => (prev.includes(path) ? prev.filter((p) => p !== path) : [...prev, path]));
  };

  const selectedSet = new Set(selected);
  const selectedBytes = preview.items
    .filter((it) => selectedSet.has(it.path) && isDeletable(it))
    .reduce((sum, it) => sum + it.size_bytes, 0);

  const canConfirm = selectable ? selected.length > 0 : preview.deletable_bytes > 0;

  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="确认移入回收站">
      <div className="modal">
        <div className="modal-title">确认移入回收站?</div>
        <div className="modal-summary">
          {selectable
            ? `共 ${preview.items.length} 项 · 已选 ${selected.length} 项,可回收 ${formatBytes(selectedBytes)}`
            : `共 ${preview.items.length} 项,其中可移动 ${formatBytes(preview.deletable_bytes)}`}
        </div>
        <div className="modal-list">
          {preview.items.map((it) => {
            const deletable = isDeletable(it);
            const chosen = selectedSet.has(it.path);
            const rowClass =
              `modal-row${it.blocked_reason ? " blocked" : ""}` +
              (selectable && deletable ? " selectable" : "") +
              (selectable && chosen ? " chosen" : "");
            return (
              <div
                className={rowClass}
                key={it.path}
                onClick={selectable && deletable ? () => toggle(it.path) : undefined}
              >
                {selectable && (
                  <input
                    type="checkbox"
                    checked={chosen}
                    disabled={!deletable || deleting}
                    onChange={() => toggle(it.path)}
                    // 行点击也会触发 —— 复选框自己点时别让行再切一次
                    onClick={(e) => e.stopPropagation()}
                  />
                )}
                <div className="p">
                  {(() => {
                    const a = byPath.get(it.path);
                    if (!a) return null;
                    const category = CATEGORY_LABEL[a.category] ?? a.category;
                    const risk = RISK_LABEL[a.risk] ?? a.risk;
                    return (
                      <span className={`risk-chip ${a.risk}`} title={a.reasons?.join("\n")}>
                        {category} · {risk}风险
                      </span>
                    );
                  })()}
                  {it.blocked_reason ? `${it.path} — ${it.blocked_reason}` : it.path}
                </div>
                <div className="s num">{it.exists ? formatBytes(it.size_bytes) : "—"}</div>
              </div>
            );
          })}
        </div>
        <div className="modal-note">
          {selectable
            ? "点击行可勾选/取消;只有选中的项会移入回收站。被保护或已不存在的项不可选。"
            : "文件进入系统回收站,可从访达 / 回收站还原。"}
        </div>
        {note && <div className="modal-note">{note}</div>}
        <div className="modal-actions">
          <button type="button" className="btn btn-ghost" onClick={onCancel} disabled={deleting}>
            取消
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => onConfirm(selectable ? selected : undefined)}
            disabled={!canConfirm || deleting}
          >
            {deleting ? "移动中…" : selectable ? `确认移动已选(${selected.length})` : "确认移动"}
          </button>
        </div>
      </div>
    </div>
  );
}
