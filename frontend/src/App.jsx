import { useCallback, useEffect, useRef, useState } from "react";
import Sidebar from "./components/Sidebar.jsx";
import ConfirmModal from "./components/ConfirmModal.jsx";
import CleanView from "./views/CleanView.jsx";
import ScanView from "./views/ScanView.jsx";
import HistoryView from "./views/HistoryView.jsx";
import SystemView from "./views/SystemView.jsx";
import AiView from "./views/AiView.jsx";
import SettingsView from "./views/SettingsView.jsx";
import { invoke } from "./lib/tauri.js";

const SYS_REFRESH_MS = 5000;

export default function App() {
  const [view, setView] = useState("clean");
  const [settings, setSettings] = useState(null);
  const [sysInfo, setSysInfo] = useState(null);
  const [sysError, setSysError] = useState(null);
  const [ollama, setOllama] = useState(null); // null = 检测中
  const [notice, setNotice] = useState(null); // 扫描视图的提示条,全局唯一的错误展示位
  const [trashModal, setTrashModal] = useState(null); // { preview, paths, afterDelete }
  const [deleting, setDeleting] = useState(false);

  const sysBusy = useRef(false);

  const applyTheme = useCallback((theme) => {
    if (theme === "system") delete document.documentElement.dataset.theme;
    else document.documentElement.dataset.theme = theme;
  }, []);

  const checkOllama = useCallback(async () => {
    let up = false;
    try {
      up = await invoke("check_ollama");
    } catch {
      up = false;
    }
    setOllama(up);
    return up;
  }, []);

  // 启动加载:设置、Ollama 连通性。规则由 CleanView 挂载时自己加载。
  useEffect(() => {
    invoke("get_settings")
      .then((s) => {
        setSettings(s);
        applyTheme(s.theme);
      })
      .catch(() => {});
    checkOllama();
  }, [applyTheme, checkOllama]);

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

  return (
    <div className="app">
      <Sidebar
        view={view}
        onNavigate={setView}
        sys={sysInfo}
        sysError={sysError}
        ollama={ollama}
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
        <div className={`view${view === "ai" ? " is-active" : ""}`}>
          <AiView ollama={ollama} onRecheck={checkOllama} />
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
    </div>
  );
}
