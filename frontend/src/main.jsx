import ReactDOM from "react-dom/client";
import App from "./App.jsx";
import { isTauri } from "./lib/tauri.js";
import "./styles.css";

// 界面只在 Tauri 窗口里有意义。浏览器直接打开时把原因说清楚,
// 而不是让 invoke 抛一堆看不懂的错。
if (isTauri()) {
  ReactDOM.createRoot(document.getElementById("root")).render(<App />);
} else {
  document.getElementById("root").innerHTML =
    '<p style="padding: 32px; color: #6d6875">这个界面需要运行在 Tauri 窗口里(cargo run)。</p>';
}
