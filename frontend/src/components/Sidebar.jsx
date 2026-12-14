import {
  BrandMark, IconClean, IconScan, IconHistory, IconSystem, IconAi, IconSettings,
} from "./icons.jsx";
import CapacityBar from "./CapacityBar.jsx";
import { formatBytes } from "../lib/format.js";

const NAV = [
  { id: "clean", label: "清理", Icon: IconClean },
  { id: "scan", label: "扫描", Icon: IconScan },
  { id: "history", label: "记录", Icon: IconHistory },
  { id: "system", label: "系统", Icon: IconSystem },
  { id: "ai", label: "AI 助手", Icon: IconAi },
  { id: "settings", label: "设置", Icon: IconSettings },
];

export default function Sidebar({ view, onNavigate, sys, sysError, ai }) {
  return (
    <aside className="sidebar">
      <div className="brand">
        <span className="brand-mark"><BrandMark /></span>
        <span className="brand-name">HuiClear</span>
      </div>

      <nav className="nav">
        {NAV.map(({ id, label, Icon }) => (
          <button
            key={id}
            type="button"
            className={`nav-item${view === id ? " is-active" : ""}`}
            onClick={() => onNavigate(id)}
          >
            <Icon />
            <span>{label}</span>
          </button>
        ))}
      </nav>

      <div className="sidebar-spacer" />

      {/* 读取失败必须看得见 —— 悄悄隐藏等于把故障藏起来 */}
      <div className="sysinfo">
        {sysError ? (
          <>
            <div className="sys-metric">
              <div className="sys-head">
                <span>磁盘</span>
                <span className="num">读取失败</span>
              </div>
            </div>
            <div className="sys-os" title={String(sysError).slice(0, 120)}>
              {String(sysError).slice(0, 60)}
            </div>
          </>
        ) : sys ? (
          <>
            <div className="sys-metric">
              <div className="sys-head">
                <span>磁盘</span>
                <span className="num">
                  {sys.disk ? `可用 ${formatBytes(sys.disk.available_bytes)}` : "读不到"}
                </span>
              </div>
              <CapacityBar
                ratio={sys.disk ? sys.disk.used_ratio : 0}
                high={sys.disk ? sys.disk.is_low : false}
              />
            </div>
            <div className="sys-metric">
              <div className="sys-head">
                <span>内存</span>
                <span className="num">
                  {formatBytes(sys.memory.used_bytes)} / {formatBytes(sys.memory.total_bytes)}
                </span>
              </div>
              <CapacityBar
                ratio={sys.memory.total_bytes ? sys.memory.used_bytes / sys.memory.total_bytes : 0}
                high={sys.memory.is_high}
              />
            </div>
            <div className="sys-metric">
              <div className="sys-head">
                <span>CPU</span>
                <span className="num">
                  {sys.cpu.usage_percent.toFixed(0)}% · {sys.cpu.cores} 核
                </span>
              </div>
              <CapacityBar ratio={sys.cpu.usage_percent / 100} high={sys.cpu.is_high} />
            </div>
            {/* CPU 型号放 title:侧边栏那一行塞不下 */}
            <div
              className="sys-os"
              title={sys.cpu.model ? `${sys.cpu.model}\n${sys.platform}` : sys.platform}
            >
              {sys.platform}
            </div>
          </>
        ) : null}
      </div>

      <div className="sidebar-foot">
        <span className={`dot${ai && ai.ok ? " on" : ""}`} />
        <span className="sidebar-foot-text" title={ai ? ai.base_url : undefined}>
          {ai === null ? "检测中…" : ai.detail}
        </span>
      </div>
    </aside>
  );
}
