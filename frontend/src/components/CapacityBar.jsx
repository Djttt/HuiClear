// 容量条:平时中性,吃紧转琥珀 —— 阈值由后端下发(is_high / is_low),
// 前端不抄一份常量。
export default function CapacityBar({ ratio, high, className = "" }) {
  const pct = Math.round(Math.max(0, Math.min(1, ratio || 0)) * 100);
  return (
    <div className={`capbar ${className}`}>
      <i className={high ? "is-high" : ""} style={{ width: `${pct}%` }} />
    </div>
  );
}
