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
const rulesTotal = document.getElementById("rulesTotal");
const rulesList = document.getElementById("rulesList");
const refreshRules = document.getElementById("refreshRules");
const rescanBtn = document.getElementById("rescanBtn");
const cacheBadge = document.getElementById("cacheBadge");
const trashRulesBtn = document.getElementById("trashRulesBtn");

let activeScanId = null;
// path -> { size_bytes, name, is_dir }
const scanned = new Map();
const selected = new Set();
// 推荐清理项:path -> { info, size_bytes, file_count }
const rules = new Map();
const selectedRules = new Set();
// 用户手动改过勾选状态的项:重新渲染时不要把它们弹回默认值
const touchedRules = new Set();
// 弹窗当前待确认的路径与删除后的刷新回调
let pendingTrash = { paths: [], afterDelete: null };

function formatBytes(bytes) {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log2(bytes) / 10), units.length - 1);
  return (bytes / 2 ** (10 * i)).toFixed(i === 0 ? 0 : 1) + " " + units[i];
}

function truncate(text, max) {
  return text.length > max ? "…" + text.slice(-max) : text;
}

function formatAge(secs) {
  if (secs < 60) return `${secs} 秒`;
  if (secs < 3600) return `${Math.floor(secs / 60)} 分钟`;
  if (secs < 86400) return `${Math.floor(secs / 3600)} 小时`;
  return `${Math.floor(secs / 86400)} 天`;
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
  progressFill.classList.remove("active");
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

async function doScan(force = false) {
  const path = pathInput.value.trim();
  if (!path) return;

  showScanUi();
  try {
    const outcome = await invoke("start_scan", { path, top: 50, force });
    if (outcome.kind === "cached") {
      // 缓存结果跟着返回值走,不走事件 —— 避免事件比 scan_id 先到的竞态
      resetUi();
      renderFinished(outcome.finished);
    } else {
      activeScanId = outcome.scan_id;
    }
  } catch (err) {
    resetUi();
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  }
}

scanBtn.addEventListener("click", () => doScan(false));
// 缓存不保证反映深层变动,所以永远给一个绕过它的入口
rescanBtn.addEventListener("click", () => doScan(true));
pathInput.addEventListener("keydown", (e) => {
  if (e.key === "Enter") doScan(false);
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

function openModal(paths, preview, afterDelete) {
  pendingTrash = { paths, afterDelete };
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

/// 统一的删除入口:先 preview 复核,再弹窗确认
async function requestTrash(paths, afterDelete) {
  if (paths.length === 0) return;
  try {
    const preview = await invoke("preview_trash", { paths });
    openModal(paths, preview, afterDelete);
  } catch (err) {
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  }
}

trashBtn.addEventListener("click", () => {
  requestTrash([...selected], () => doScan());
});

confirmCancel.addEventListener("click", () => {
  modal.hidden = true;
});

confirmOk.addEventListener("click", async () => {
  confirmOk.disabled = true;
  confirmOk.textContent = "移动中…";
  try {
    const { paths, afterDelete } = pendingTrash;
    const report = await invoke("delete_to_trash", { paths });
    const failed = report.items.filter((i) => !i.ok);
    modal.hidden = true;
    errorBox.hidden = failed.length === 0;
    errorBox.textContent = failed.length
      ? `${failed.length} 项移动失败:` +
        failed.map((i) => `${i.path}(${i.error})`).join("; ")
      : "";
    if (afterDelete) await afterDelete();
  } catch (err) {
    errorBox.hidden = false;
    errorBox.textContent = String(err);
  } finally {
    confirmOk.disabled = false;
    confirmOk.textContent = "确认移动";
  }
});

// ---------- 推荐清理项 ----------

const CATEGORY_LABEL = {
  cache: "缓存",
  logs: "日志",
  dev_cache: "开发产物",
  trash: "废纸篓",
  downloads: "下载",
};

function updateRulesTotal() {
  let bytes = 0;
  let count = 0;
  for (const p of selectedRules) {
    const r = rules.get(p);
    if (r) { bytes += r.size_bytes; count += 1; }
  }
  rulesTotal.textContent = count === 0
    ? "未选中"
    : `已选 ${count} 项 · 约 ${formatBytes(bytes)}`;
  trashRulesBtn.disabled = count === 0;
}

function renderRules() {
  rulesList.replaceChildren(
    ...[...rules.values()].map(({ info, size_bytes, file_count }) => {
      const row = document.createElement("div");
      row.className = "rule-row" + (info.exists ? "" : " missing");
      row.dataset.path = info.path;

      const box = document.createElement("input");
      box.type = "checkbox";
      const isDefault = info.exists && !info.risky;
      box.checked = touchedRules.has(info.path)
        ? selectedRules.has(info.path)
        : isDefault;
      box.addEventListener("change", () => {
        touchedRules.add(info.path);
        if (box.checked) selectedRules.add(info.path);
        else selectedRules.delete(info.path);
        updateRulesTotal();
      });

      const main = document.createElement("div");
      main.className = "rule-main";
      const name = document.createElement("div");
      name.className = "rule-name";
      name.textContent = info.name;
      name.title = info.note;
      const path = document.createElement("div");
      path.className = "rule-path";
      path.textContent = info.exists ? info.path : `${info.path}(不存在)`;
      path.title = info.path;
      main.append(name, path);

      const tag = document.createElement("div");
      tag.className = "rule-tag";
      tag.textContent = info.risky
        ? `${CATEGORY_LABEL[info.category] ?? info.category} · 需确认`
        : (CATEGORY_LABEL[info.category] ?? info.category);

      const size = document.createElement("div");
      size.className = "rule-size";
      size.textContent = !info.exists
        ? "—"
        : file_count === undefined
          ? "测量中…"
          : `${formatBytes(size_bytes)}${file_count ? ` · ${file_count}` : ""}`;

      row.append(box, main, tag, size);
      if (box.checked) selectedRules.add(info.path);
      return row;
    })
  );
  updateRulesTotal();
}

async function loadRules() {
  refreshRules.disabled = true;
  rules.clear();
  selectedRules.clear();
  touchedRules.clear();
  rulesList.textContent = "";
  rulesTotal.textContent = "扫描中…";
  try {
    const infos = await invoke("list_rules");
    for (const info of infos) rules.set(info.path, { info });
    renderRules();

    const existing = [...rules.keys()].filter((p) => rules.get(p).info.exists);
    if (existing.length === 0) {
      rulesTotal.textContent = "没有命中任何已知缓存目录";
      return;
    }
    // 大小测量放后端并行做,前端只负责回填
    const measured = await invoke("measure_rules", { paths: existing });
    for (const m of measured) {
      const entry = rules.get(m.path);
      if (entry) { entry.size_bytes = m.size_bytes; entry.file_count = m.file_count; }
    }
    renderRules();
  } catch (err) {
    errorBox.hidden = false;
    errorBox.textContent = String(err);
    rulesTotal.textContent = "加载失败";
  } finally {
    refreshRules.disabled = false;
  }
}

refreshRules.addEventListener("click", loadRules);
trashRulesBtn.addEventListener("click", () => {
  requestTrash([...selectedRules], loadRules);
});

eventBus.listen("scan-progress", (e) => {
  const p = e.payload;
  if (p.scan_id !== activeScanId) return;

  // 进度条只能反映「已完成的顶层子项」—— 我们没法预先知道总字节数,
  // 所以不编造百分比。真正说明「没卡死」的是下面这行一直在跳的数字。
  const pct = p.total_children > 0
    ? Math.round((p.done_children / p.total_children) * 100)
    : 0;
  progressFill.style.width = `${Math.max(pct, 2)}%`;
  progressFill.classList.add("active");
  progressText.textContent =
    `已完成 ${p.done_children}/${p.total_children} 个子项 · ${(p.elapsed_ms / 1000).toFixed(1)}s`;
  progressStats.textContent =
    `${formatBytes(p.bytes_scanned)} · ${p.files_scanned} 个文件 · ` +
    `${formatBytes(p.bytes_per_sec)}/s · ${truncate(p.current, 50)}`;
});

eventBus.listen("scan-finished", (e) => {
  const f = e.payload;
  if (f.scan_id !== activeScanId) return;
  resetUi();
  progressFill.classList.remove("active");
  renderFinished(f);
});

/// 渲染一份扫描结果。事件路径和缓存路径共用,避免两份渲染逻辑走偏。
function renderFinished(f) {
  errorBox.hidden = true;

  if (f.cancelled) {
    placeholder.hidden = false;
    placeholder.textContent = "扫描已取消";
    return;
  }

  summary.hidden = false;
  totalSize.textContent = formatBytes(f.total_bytes);
  scanRoot.textContent = f.from_cache
    ? `${f.root} · ${f.files_scanned} 个文件`
    : `${f.root} · ${f.files_scanned} 个文件 · 耗时 ${(f.elapsed_ms / 1000).toFixed(1)}s`;

  // 缓存命中时必须说清楚数据有多旧 —— 目录 mtime 对深层变动不敏感,
  // 缓存里的数字可能已经不准了
  if (f.from_cache) {
    cacheBadge.hidden = false;
    cacheBadge.textContent = `缓存结果 · ${formatAge(f.cached_age_secs)}前`;
    cacheBadge.title =
      "目录的修改时间对深层变动不敏感,缓存可能已过期。数字有疑问就点「强制重扫」。";
  } else {
    cacheBadge.hidden = true;
  }

  placeholder.hidden = true;
  table.hidden = false;
  actionBar.hidden = false;
  selectAll.checked = false;
  updateSelection();

  // 有目录读不到(通常是无权限)时,总量是低估的 —— 必须说出来,
  // 否则用户会以为「这里没东西可清」
  if (f.incomplete > 0) {
    errorBox.hidden = false;
    errorBox.textContent =
      `有 ${f.incomplete} 个目录无法读取(通常是无权限),上面的总量偏低。` +
      `需要更完整的结果请以管理员权限运行。`;
  }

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
}

invoke("get_default_scan_path").then((home) => {
  // 不再预填 ~/Library/Caches —— 推荐清理项面板已覆盖这类路径,
  // 预填会让人以为只能扫这一个目录
  pathInput.placeholder = `输入目录路径,或直接用上方推荐清理项(主目录:${home})`;
});

loadRules();