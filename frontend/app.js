const { invoke } = window.__TAURI__.core;
const eventBus = window.__TAURI__.event;

const pathInput = document.getElementById("scanPath");
const scanBtn = document.getElementById("scanBtn");
const cancelBtn = document.getElementById("cancelBtn");
const progressBox = document.getElementById("progressBox");
const progressText = document.getElementById("progressText");
const progressFill = document.getElementById("progressFill");
const progressStats = document.getElementById("progressStats");
const summary = document.getElementById("summary");
const totalSize = document.getElementById("totalSize");
const scanRoot = document.getElementById("scanRoot");
const errorBox = document.getElementById("errorBox");
const table = document.getElementById("resultTable");
const tbody = document.getElementById("resultBody");
const placeholder = document.getElementById("placeholder");

let activeScanId = null;

function formatBytes(bytes) {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log2(bytes) / 10), units.length - 1);
  return (bytes / 2 ** (10 * i)).toFixed(i === 0 ? 0 : 1) + " " + units[i];
}

function truncate(text, max) {
  return text.length > max ? "…" + text.slice(-max) : text;
}

function showScanUi() {
  errorBox.hidden = true;
  summary.hidden = true;
  table.hidden = true;
  placeholder.hidden = true;
  progressBox.hidden = false;
  progressFill.style.width = "0%";
  progressText.textContent = "准备扫描…";
  progressStats.textContent = "";
  cancelBtn.hidden = false;
  scanBtn.disabled = true;
}

function resetUi() {
  progressBox.hidden = true;
  cancelBtn.hidden = true;
  scanBtn.disabled = false;
  activeScanId = null;
}

async function doScan() {
  const path = pathInput.value.trim();
  if (!path) return;

  showScanUi();
  try {
    activeScanId = await invoke("start_scan", { path, top: 50 });
  } catch (err) {
    resetUi();
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  }
}

scanBtn.addEventListener("click", doScan);
pathInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter") doScan();
});
cancelBtn.addEventListener("click", () => {
  if (activeScanId) invoke("cancel_scan", { scanId: activeScanId });
});

eventBus.listen("scan-progress", (e) => {
  const p = e.payload;
  if (p.scan_id !== activeScanId) return;
  const pct = p.total_children > 0
    ? Math.round((p.done_children / p.total_children) * 100)
    : 0;
  progressFill.style.width = pct + "%";
  progressText.textContent = `扫描中 ${pct}%(${p.done_children}/${p.total_children} 个子项)`;
  progressStats.textContent =
    `${formatBytes(p.bytes_scanned)} · ${p.files_scanned} 个文件 · ${truncate(p.current, 60)}`;
});

eventBus.listen("scan-finished", (e) => {
  const f = e.payload;
  if (f.scan_id !== activeScanId) return;
  resetUi();

  if (f.cancelled) {
    placeholder.hidden = false;
    placeholder.textContent = "扫描已取消";
    return;
  }

  summary.hidden = false;
  totalSize.textContent = formatBytes(f.total_bytes);
  scanRoot.textContent =
    `${f.root} · ${f.files_scanned} 个文件 · 耗时 ${(f.elapsed_ms / 1000).toFixed(1)}s`;

  placeholder.hidden = true;
  table.hidden = false;
  tbody.replaceChildren(
    ...f.entries.map((entry) => {
      const tr = document.createElement("tr");
      const name = document.createElement("td");
      name.className = "name";
      name.textContent = (entry.is_dir ? "📁 " : "📄 ") + entry.name;
      name.title = entry.path;
      const size = document.createElement("td");
      size.className = "col-size";
      size.textContent = formatBytes(entry.size_bytes);
      tr.append(name, size);
      return tr;
    })
  );
});

invoke("get_default_scan_path").then((home) => {
  pathInput.value = home + "/Library/Caches";
});
