// Tauri 桥接:withGlobalTauri 为 true 时 window.__TAURI__ 可用。
// 只在 Tauri 窗口内运行 —— 浏览器直接打开没有这个对象。
export function isTauri() {
  return Boolean(window.__TAURI__ && window.__TAURI__.core);
}

export function invoke(command, args) {
  return window.__TAURI__.core.invoke(command, args);
}

export function listen(event, handler) {
  return window.__TAURI__.event.listen(event, handler);
}
