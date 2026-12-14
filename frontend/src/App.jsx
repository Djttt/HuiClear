import { useCallback, useEffect, useRef, useState } from "react";
import Sidebar from "./components/Sidebar.jsx";
import ConfirmModal from "./components/ConfirmModal.jsx";
import CleanView from "./views/CleanView.jsx";
import ScanView from "./views/ScanView.jsx";
import HistoryView from "./views/HistoryView.jsx";
import SystemView from "./views/SystemView.jsx";
import AiView from "./views/AiView.jsx";
import SettingsView from "./views/SettingsView.jsx";
import { invoke, listen } from "./lib/tauri.js";

const SYS_REFRESH_MS = 5000;

export default function App() {
  const [view, setView] = useState("clean");
  const [settings, setSettings] = useState(null);
  const [sysInfo, setSysInfo] = useState(null);
  const [sysError, setSysError] = useState(null);
  const [aiStatus, setAiStatus] = useState(null); // null = 检测中
  const [notice, setNotice] = useState(null); // 扫描视图的提示条,全局唯一的错误展示位
  const [trashModal, setTrashModal] = useState(null); // { preview, paths, afterDelete }
  const [deleting, setDeleting] = useState(false);
  // agent 提议的清理:弹窗等用户拍板 —— 删除由后端在确认后执行
  const [agentCleanup, setAgentCleanup] = useState(null); // { proposal_id, paths, reason, preview }
  const [agentDeciding, setAgentDeciding] = useState(false);

  const sysBusy = useRef(false);

  const applyTheme = useCallback((theme) => {
    if (theme === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
  }, []);

  const checkAi = useCallback(async () => {
    try {
      setAiStatus(await invoke("check_ai"));
    } catch (err) {
      setAiStatus({ provider: "ollama", base_url: "", model: "", ok: false, detail: `检测失败:${err}` });
    }
  }, []);

  // 启动加载设置。规则由 CleanView 挂载时自己加载。
  useEffect(() => {
    invoke("get_settings")
      .then((s) => {
        setSettings(s);
        applyTheme(s.theme);
      })
      .catch(() => {});
  }, [applyTheme]);

  // 设置就绪/保存后重新检测 AI 服务 —— 服务商、地址、模型、key 都可能变了
  useEffect(() => {
    if (settings) checkAi();
  }, [settings, checkAi]);

  // agent 的清理提案:监听后端事件,在 App 层弹窗 —— 切到别的视图也看得见
  useEffect(() => {
    let alive = true;
    let unlisten;
    listen("agent-cleanup-request", (e) => {
      if (alive) setAgentCleanup(e.payload);
    }).then((fn) => {
      if (!alive) fn();
      else unlisten = fn;
    });
    return () => {
      alive = false;
      if (unlisten) unlisten();
    };
  }, []);

  const loadSystemInfo = useCallback(async () => {
    // 上一轮还没回来就跳过,避免轮询堆叠
    if (sysBusy.current) return;
    sysBusy.current = true;
    try {
      const info = await invoke("get_system_info");
      setSysInfo(info);
      setSysError(null);
    } catch (err) {
      // 读取失败必须看得见 —— 悄悄隐藏等于把故障藏起来
      setSysError(err);
    } finally {
      sysBusy.current = false;
    }
  }, []);

  // 磁盘/内存/CPU 随时间变,得刷新。窗口不可见时停掉 ——
  // 一个清理工具没必要在后台一直采样。
  useEffect(() => {
    loadSystemInfo();
    const timer = setInterval(() => {
      if (!document.hidden) loadSystemInfo();
    }, SYS_REFRESH_MS);
    return () => clearInterval(timer);
  }, [loadSystemInfo]);

  const notify = useCallback((msg) => {
    // 错误只有一个展示位:复用扫描视图的提示条,避免到处冒 toast
    setNotice(String(msg));
    setView("scan");
  }, []);

  // 共用的删除流程:先 preview 复核,再弹窗确认。所有视图走这一个入口。
  const requestTrash = useCallback(
    async (paths, afterDelete) => {
      if (paths.length === 0) return;
      try {
        const preview = await invoke("preview_trash", { paths });
        setTrashModal({ preview, paths, afterDelete });
      } catch (err) {
        notify(String(err));
      }
    },
    [notify],
  );

  const confirmTrash = useCallback(async () => {
    if (!trashModal || deleting) return;
    setDeleting(true);
    try {
      const report = await invoke("delete_to_trash", { paths: trashModal.paths });
      const failed = report.items.filter((i) => !i.ok);
      setTrashModal(null);
      if (failed.length) {
        notify(
          `${failed.length} 项移动失败:` +
            failed.map((i) => `${i.path}(${i.error})`).join("; "),
        );
      }
      if (trashModal.afterDelete) await trashModal.afterDelete();
    } catch (err) {
      notify(String(err));
    } finally {
      setDeleting(false);
    }
  }, [trashModal, deleting, notify]);

  // 把用户对 agent 清理提案的决定送回后端 —— 后端据此决定删哪些。
  // paths 是弹窗里勾选的项;不传按全量处理(后端只认提案路径的子集)。
  const decideAgentCleanup = useCallback(async (approved, paths) => {
    if (!agentCleanup || agentDeciding) return;
    setAgentDeciding(true);
    try {
      // Tauri 的参数键是 camelCase:Rust 的 proposal_id 对应前端的 proposalId
      await invoke("agent_cleanup_decision", {
        proposalId: agentCleanup.proposal_id,
        approved,
        paths: paths ?? null,
      });
    } finally {
      // 失败也关窗 —— 卡住弹窗比等后端超时更糟;决定送不到时后端按「未确认」兜底
      setAgentCleanup(null);
      setAgentDeciding(false);
    }
  }, [agentCleanup, agentDeciding]);

  return (
    <div className="app">
      <Sidebar
        view={view}
        onNavigate={setView}
        sys={sysInfo}
        sysError={sysError}
        ai={aiStatus}
      />

      {/* 六个视图全部挂载、用 CSS 切换 —— 切走再切回,扫描结果和勾选都还在 */}
      <main className="content">
        <div className={`view${view === "clean" ? " is-active" : ""}`}>
          <CleanView requestTrash={requestTrash} />
        </div>
        <div className={`view${view === "scan" ? " is-active" : ""}`}>
          <ScanView notice={notice} setNotice={setNotice} requestTrash={requestTrash} />
        </div>
        <div className={`view${view === "history" ? " is-active" : ""}`}>
          <HistoryView active={view === "history"} />
        </div>
        <div className={`view${view === "system" ? " is-active" : ""}`}>
          <SystemView info={sysInfo} />
        </div>
        <div className={`view ai-view${view === "ai" ? " is-active" : ""}`}>
          <AiView ai={aiStatus} onRecheck={checkAi} />
        </div>
        <div className={`view${view === "settings" ? " is-active" : ""}`}>
          <SettingsView
            settings={settings}
            onThemeChange={applyTheme}
            onSettingsSaved={setSettings}
          />
        </div>
      </main>

      {trashModal && (
        <ConfirmModal
          preview={trashModal.preview}
          deleting={deleting}
          onConfirm={confirmTrash}
          onCancel={() => setTrashModal(null)}
        />
      )}
      {agentCleanup && (
        <ConfirmModal
          preview={agentCleanup.preview}
          assessments={agentCleanup.assessments}
          selectable
          deleting={agentDeciding}
          note={agentCleanup.reason ? `AI 助手想清理这些:${agentCleanup.reason}` : undefined}
          onConfirm={(paths) => decideAgentCleanup(true, paths)}
          onCancel={() => decideAgentCleanup(false)}
        />
      )}
    </div>
  );
}
