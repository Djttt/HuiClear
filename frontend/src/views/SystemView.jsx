import CapacityBar from "../components/CapacityBar.jsx";
import { formatBytes, formatUptime } from "../lib/format.js";

// 单核占用圆饼:环形填充量 = 占用率,百分比放圆心。
// 配色跟 CapacityBar 一个语义 —— 平时中性、吃紧转琥珀,阈值由后端下发。
function CorePie({ percent, high }) {
  const size = 54;
  const stroke = 6;
  const radius = (size - stroke) / 2;
  const circumference = 2 * Math.PI * radius;
  const clamped = Math.max(0, Math.min(100, percent || 0));
  const filled = (clamped / 100) * circumference;
  return (
    <svg
      width={size}
      height={size}
      viewBox={`0 0 ${size} ${size}`}
      className="core-pie"
      role="img"
      aria-label={`占用 ${clamped.toFixed(0)}%`}
    >
      <circle
        cx={size / 2}
        cy={size / 2}
        r={radius}
        fill="none"
        stroke="var(--surface-2)"
        strokeWidth={stroke}
      />
      {/* 0% 时不画值环 —— round 线帽会让 0 长度虚线画出一个小点 */}
      {clamped > 0 && (
        <circle
          cx={size / 2}
          cy={size / 2}
          r={radius}
          fill="none"
          stroke={high ? "var(--risk)" : "var(--fill)"}
          strokeWidth={stroke}
          strokeLinecap="round"
          strokeDasharray={`${filled} ${circumference - filled}`}
          transform={`rotate(-90 ${size / 2} ${size / 2})`}
          className="core-pie-value"
        />
      )}
      <text
        x={size / 2}
        y={size / 2}
        textAnchor="middle"
        dominantBaseline="central"
        className="core-pie-num"
      >
        {clamped.toFixed(0)}%
      </text>
    </svg>
  );
}

// 数据来自 App 级的 5 秒轮询(get_system_info),这里只负责渲染。
export default function SystemView({ info }) {
  if (!info) {
    return (
      <>
        <div className="view-title">系统</div>
        <div className="view-sub">主机、处理器、内存与磁盘卷的实时状态。</div>
        <div className="empty">正在读取系统信息…</div>
      </>
    );
  }

  const memRatio = info.memory.total_bytes ? info.memory.used_bytes / info.memory.total_bytes : 0;
  const hasSwap = info.memory.swap_total_bytes > 0;
  const swapRatio = hasSwap ? info.memory.swap_used_bytes / info.memory.swap_total_bytes : 0;

  return (
    <>
      <div className="view-title">系统</div>
      <div className="view-sub">主机、处理器、内存与磁盘卷的实时状态。</div>

      <div className="sysgrid">
        <div className="syscard">
          <div className="syscard-title">主机</div>
          <div className="kv"><span>名称</span><b>{info.hostname || "未知"}</b></div>
          <div className="kv"><span>系统</span><b>{info.platform}{info.os_version ? ` · ${info.os_version}` : ""}</b></div>
          <div className="kv"><span>内核</span><b>{info.kernel_version ?? "未知"}</b></div>
          <div className="kv"><span>已运行</span><b className="num">{formatUptime(info.uptime_secs)}</b></div>
        </div>

        <div className="syscard">
          <div className="syscard-title">处理器</div>
          <div className="kv"><span>型号</span><b title={info.cpu.model}>{info.cpu.model || "未知"}</b></div>
          <div className="kv">
            <span>核心</span>
            <b className="num">{info.cpu.cores} 物理 / {info.cpu.logical_cores} 逻辑</b>
          </div>
          <div className="kv"><span>总占用</span><b className="num">{info.cpu.usage_percent.toFixed(0)}%</b></div>
        </div>

        <div className="syscard">
          <div className="syscard-title">内存</div>
          <div className="kv">
            <span>已用</span>
            <b className="num">{formatBytes(info.memory.used_bytes)} / {formatBytes(info.memory.total_bytes)}</b>
          </div>
          <CapacityBar ratio={memRatio} high={info.memory.is_high} className="card-bar" />
          {/* 没配 swap 时不该显示一条 0% 的空条 —— 那是「没有这个概念」,不是「占用为零」 */}
          <div className="kv" style={hasSwap ? undefined : { marginTop: 8 }}>
            <span>交换</span>
            <b className="num">
              {hasSwap
                ? `${formatBytes(info.memory.swap_used_bytes)} / ${formatBytes(info.memory.swap_total_bytes)}`
                : "未启用"}
            </b>
          </div>
          {hasSwap && <CapacityBar ratio={swapRatio} high={swapRatio >= info.high_water} className="card-bar" />}
        </div>
      </div>

      <div className="section-title">每个核心的占用</div>
      <div className="coregrid">
        {info.cores.map((c) => (
          <div className="core" key={c.index} title={c.name}>
            <CorePie
              percent={c.usage_percent}
              high={c.usage_percent >= info.cpu_high_water * 100}
            />
            <span className="core-name">核心 {c.index}</span>
          </div>
        ))}
      </div>

      <div className="section-title">磁盘卷</div>
      <div className="table-card">
        <table className="table">
          <thead>
            <tr>
              <th>挂载点</th>
              <th>文件系统</th>
              <th className="col-size">可用</th>
              <th className="col-size">总量</th>
              <th className="col-bar">占用</th>
            </tr>
          </thead>
          <tbody>
            {info.volumes.map((v) => (
              <tr key={v.mount_point}>
                <td>{v.mount_point}</td>
                <td className="td-path">{v.file_system ?? "—"}</td>
                <td className="col-size num">{formatBytes(v.available_bytes)}</td>
                <td className="col-size num">{formatBytes(v.total_bytes)}</td>
                <td className="col-bar">
                  <CapacityBar ratio={v.used_ratio} high={v.is_low} />
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </>
  );
}
