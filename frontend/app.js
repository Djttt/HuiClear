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
const actionBar = document.getElementById("actionBar");
const selectionInfo = document.getElementById("selectionInfo");
const trashBtn = document.getElementById("trashBtn");
const selectAll = document.getElementById("selectAll");
const modal = document.getElementById("confirmModal");
const confirmSummary = document.getElementById("confirmSummary");
const confirmList = document.getElementById("confirmList");
const confirmCancel = document.getElementById("confirmCancel");
const confirmOk = document.getElementById("confirmOk");

let activeScanId = null;
// path -> { size_bytes, name, is_dir }
const scanned = new Map();
const selected = new Set();

function formatBytes(bytes) {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log2(bytes) / 10), units.length - 1);
  return (bytes / 2 ** (10 * i)).toFixed(i === 0 ? 0 : 1) + " " + units[i];
}

function truncate(text, max) {
  return text.length > max ? "…" + text.slice(-max) : text;
}

function updateSelection() {
  let bytes = 0;
  for (const p of selected) bytes += scanned.get(p)?.size_bytes ?? 0;

  selectionInfo.textContent = selected.size === 0
    ? "未选中任何条目"
    : `已选 ${selected.size} 项 · 约 ${formatBytes(bytes)}`;
  trashBtn.disabled = selected.size === 0;

  const boxes = [...tbody.querySelectorAll("input.row-check")];
  selectAll.checked = boxes.length > 0 && boxes.every((b) => b.checked);
}

function showScanUi() {
  errorBox.hidden = true;
  summary.hidden = true;
  table.hidden = true;
  placeholder.hidden = true;
  actionBar.hidden = true;
  progressBox.hidden = false;
  progressFill.style.width = "0%";
  progressText.textContent = "准备扫描…";
  progressStats.textContent = "";
  cancelBtn.hidden = false;
  scanBtn.disabled = true;
  selected.clear();
  scanned.clear();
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

selectAll.addEventListener("change", () => {
  const boxes = [...tbody.querySelectorAll("input.row-check")];
  boxes.forEach((box) => {
    box.checked = selectAll.checked;
    const row = box.closest("tr");
    row.classList.toggle("selected", selectAll.checked);
    if (selectAll.checked) selected.add(row.dataset.path);
    else selected.delete(row.dataset.path);
  });
  updateSelection();
});

function openModal(preview) {
  confirmSummary.textContent =
    `共 ${preview.items.length} 项,其中可移动 ${formatBytes(preview.deletable_bytes)}`;
  confirmList.replaceChildren(
    ...preview.items.map((it) => {
      const row = document.createElement("div");
      row.className = "modal-row" + (it.blocked_reason ? " blocked" : "");
      const p = document.createElement("div");
      p.className = "p";
      p.textContent = it.blocked_reason
        ? `${it.path} — ${it.blocked_reason}`
        : it.path;
      const sz = document.createElement("div");
      sz.className = "s";
      sz.textContent = it.exists ? formatBytes(it.size_bytes) : "—";
      row.append(p, sz);
      return row;
    })
  );
  confirmOk.disabled = preview.deletable_bytes === 0;
  modal.hidden = false;
}

trashBtn.addEventListener("click", async () => {
  try {
    const preview = await invoke("preview_trash", { paths: [...selected] });
    openModal(preview);
  } catch (err) {
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  }
});

confirmCancel.addEventListener("click", () => {
  modal.hidden = true;
});

confirmOk.addEventListener("click", async () => {
  confirmOk.disabled = true;
  confirmOk.textContent = "移动中…";
  try {
    const report = await invoke("delete_to_trash", { paths: [...selected] });
    const failed = report.items.filter((i) => !i.ok);
    modal.hidden = true;
    errorBox.hidden = failed.length === 0;
    errorBox.textContent = failed.length
      ? `${failed.length} 项移动失败:` +
        failed.map((i) => `${i.path}(${i.error})`).join("; ")
      : "";
    await doScan();
  } catch (err) {
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  } finally {
    confirmOk.disabled = false;
    confirmOk.textContent = "确认移动";
  }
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
  actionBar.hidden = false;
  selectAll.checked = false;
  updateSelection();

  tbody.replaceChildren(
    ...f.entries.map((entry) => {
      scanned.set(entry.path, entry);

      const tr = document.createElement("tr");
      tr.dataset.path = entry.path;

      const check = document.createElement("td");
      check.className = "col-check";
      const box = document.createElement("input");
      box.type = "checkbox";
      box.className = "row-check";
      box.addEventListener("change", () => {
        if (box.checked) selected.add(entry.path);
        else selected.delete(entry.path);
        tr.classList.toggle("selected", box.checked);
        updateSelection();
      });
      check.append(box);

      const name = document.createElement("td");
      name.className = "name";
      name.textContent = (entry.is_dir ? "📁 " : "📄 ") + entry.name;
      name.title = entry.path;

      const size = document.createElement("td");
      size.className = "col-size";
      size.textContent = formatBytes(entry.size_bytes);

      tr.append(check, name, size);
      return tr;
    })
  );
});

invoke("get_default_scan_path").then((home) => {
  pathInput.value = home + "/Library/Caches";
});