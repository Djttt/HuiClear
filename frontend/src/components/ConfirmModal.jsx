import { formatBytes } from "../lib/format.js";

// 删除前的最后一步:逐项复核结果展示在这里,被保护项标红并给出原因。
export default function ConfirmModal({ preview, deleting, onConfirm, onCancel, note }) {
  const canDelete = preview.deletable_bytes > 0;
  return (
    <div className="modal-backdrop" role="dialog" aria-modal="true" aria-label="确认移入回收站">
      <div className="modal">
        <div className="modal-title">确认移入回收站?</div>
        <div className="modal-summary">
          共 {preview.items.length} 项,其中可移动 {formatBytes(preview.deletable_bytes)}
        </div>
        <div className="modal-list">
          {preview.items.map((it) => (
            <div className={`modal-row${it.blocked_reason ? " blocked" : ""}`} key={it.path}>
              <div className="p">
                {it.blocked_reason ? `${it.path} — ${it.blocked_reason}` : it.path}
              </div>
              <div className="s num">{it.exists ? formatBytes(it.size_bytes) : "—"}</div>
            </div>
          ))}
        </div>
        <div className="modal-note">文件进入系统回收站,可从访达 / 回收站还原。</div>
        {note && <div className="modal-note">{note}</div>}
        <div className="modal-actions">
          <button type="button" className="btn btn-ghost" onClick={onCancel} disabled={deleting}>
            取消
          </button>
          <button
            type="button"
            className="btn btn-primary"
            onClick={onConfirm}
            disabled={!canDelete || deleting}
          >
            {deleting ? "移动中…" : "确认移动"}
          </button>
        </div>
      </div>
    </div>
  );
}
