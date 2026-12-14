import { useState } from "react";

export default function AiView({ ollama, onRecheck }) {
  const [checking, setChecking] = useState(false);

  const recheck = async () => {
    setChecking(true);
    try {
      await onRecheck();
    } finally {
      setChecking(false);
    }
  };

  return (
    <>
      <div className="view-title">AI 助手</div>
      <div className="view-sub">本地模型接入后,清理建议由模型给出 —— 删除动作永远走系统回收站。</div>

      <div className="empty tall">
        <p className="empty-title">
          {ollama ? "检测到 Ollama 在运行,但 AI 层还没接入" : "AI 层还没接入"}
        </p>
        <p>
          接入后可以做:识别哪些大文件删了没影响、把扫描结果按用途归类、
          用一句话描述你想清理什么。
        </p>
        <p className="empty-note">
          需要本机安装 Ollama 并拉取一个模型。无论接不接入,
          <strong>删除动作永远走系统回收站并需要你确认</strong>。
        </p>
        <button type="button" className="btn btn-ghost" onClick={recheck} disabled={checking}>
          {checking ? "检测中…" : "重新检测 Ollama"}
        </button>
      </div>
    </>
  );
}
