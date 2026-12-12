const { invoke } = window.__TAURI__.core;
const eventBus = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);

// ── 状态 ──────────────────────────────────────────────
// 每个视图自己维护选择,互不干扰 —— 之前两个选择状态同时显示,
// 一个说「已选 10 项」一个说「未选中任何条目」,看着就矛盾。
const rules = new Map();        // path -> { info, size_bytes, file_count }
const selectedRules = new Set();
const touchedRules = new Set(); // 用户手动改过的,重新渲染时不弹回默认值

const scanned = new Map();      // path -> entry
const selectedScan = new Set();
let activeScanId = null;

let pendingTrash = { paths: [], afterDelete: null };
let settings = null;

// ── 工具 ──────────────────────────────────────────────

function formatBytes(bytes) {
  if (!bytes) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(Math.floor(Math.log2(bytes) / 10), units.length - 1);
  return (bytes / 2 ** (10 * i)).toFixed(i === 0 ? 0 : 1) + " " + units[i];
}

function formatAge(secs) {
  if (secs < 60) return `${secs} 秒`;
  if (secs < 3600) return `${Math.floor(secs / 60)} 分钟`;
  if (secs < 86400) return `${Math.floor(secs / 3600)} 小时`;
  return `${Math.floor(secs / 86400)} 天`;
}

function formatTime(ts) {
  if (!ts) return "—";
  const d = new Date(ts * 1000);
  const p = (n) => String(n).padStart(2, "0");
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())} ${p(d.getHours())}:${p(d.getMinutes())}`;
}

function truncate(text, max) {
  return text.length > max ? "…" + text.slice(-max) : text;
}

// ── 视图切换 ──────────────────────────────────────────

const VIEWS = ["clean", "scan", "history", "system", "ai", "settings"];

function showView(name) {
  for (const v of VIEWS) $(`view-${v}`).hidden = v !== name;
  for (const btn of document.querySelectorAll(".nav-item")) {
    btn.classList.toggle("is-active", btn.dataset.view === name);
  }
  // 记录页、系统页和设置页是按需加载的,切过去才读盘
  if (name === "history") loadHistory();
  if (name === "system") {
    renderSystem(lastSystemInfo);
    loadSystemInfo();
  }
  if (name === "settings") loadSettings();
}

$("nav").addEventListener("click", (e) => {
  const btn = e.target.closest(".nav-item");
  if (btn) showView(btn.dataset.view);
});

// ── 主题 ──────────────────────────────────────────────

function applyTheme(theme) {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}

// ── 共用的删除流程 ────────────────────────────────────

/// 先 preview 复核,再弹窗确认。所有视图走这一个入口。
async function requestTrash(paths, afterDelete) {
  if (paths.length === 0) return;
  try {
    const preview = await invoke("preview_trash", { paths });
    pendingTrash = { paths, afterDelete };

    $("confirmSummary").textContent =
      `共 ${preview.items.length} 项,其中可移动 ${formatBytes(preview.deletable_bytes)}`;
    $("confirmList").replaceChildren(
      ...preview.items.map((it) => {
        const row = document.createElement("div");
        row.className = "modal-row" + (it.blocked_reason ? " blocked" : "");
        const p = document.createElement("div");
        p.className = "p";
        p.textContent = it.blocked_reason ? `${it.path} — ${it.blocked_reason}` : it.path;
        const s = document.createElement("div");
        s.className = "s";
        s.textContent = it.exists ? formatBytes(it.size_bytes) : "—";
        row.append(p, s);
        return row;
      })
    );
    $("confirmOk").disabled = preview.deletable_bytes === 0;
    $("confirmModal").hidden = false;
  } catch (err) {
    notify(String(err));
  }
}

$("confirmCancel").addEventListener("click", () => { $("confirmModal").hidden = true; });

$("confirmOk").addEventListener("click", async () => {
  const ok = $("confirmOk");
  ok.disabled = true;
  ok.textContent = "移动中…";
  try {
    const { paths, afterDelete } = pendingTrash;
    const report = await invoke("delete_to_trash", { paths });
    const failed = report.items.filter((i) => !i.ok);
    $("confirmModal").hidden = true;
    if (failed.length) {
      notify(`${failed.length} 项移动失败:` + failed.map((i) => `${i.path}(${i.error})`).join("; "));
    }
    if (afterDelete) await afterDelete();
  } catch (err) {
    notify(String(err));
  } finally {
    ok.disabled = false;
    ok.textContent = "确认移动";
  }
});

function notify(msg) {
  // 复用扫描视图的提示条:错误只有一个展示位,避免到处冒 toast
  showView("scan");
  $("errorBox").hidden = false;
  $("errorBox").textContent = msg;
}

// ── 清理视图 ──────────────────────────────────────────

const CATEGORY_LABEL = {
  cache: "缓存",
  logs: "日志",
  dev_cache: "开发产物",
  trash: "废纸篓",
  downloads: "下载",
};

function updateCleanHero() {
  let selBytes = 0;
  let totalBytes = 0;
  let selCount = 0;
  let measured = 0;

  for (const { info, size_bytes, file_count } of rules.values()) {
    if (file_count !== undefined) measured += size_bytes;
    if (selectedRules.has(info.path)) {
      selBytes += size_bytes;
      selCount += 1;
    }
  }

  $("reclaimNum").textContent = formatBytes(selBytes);
  // 没选东西时别用玉色 —— 「可回收 0」不是好消息,是个中性状态
  $("reclaimNum").classList.toggle("is-zero", selBytes === 0);
  $("gaugeFill").style.width =
    measured > 0 ? `${Math.min(100, (selBytes / measured) * 100)}%` : "0%";

  const parts = [`本机已知缓存共 ${formatBytes(measured)}`, `${rules.size} 条规则`];
  if (selCount) parts.push(`已选 ${selCount} 项`);
  $("reclaimMeta").textContent = parts.join(" · ");

  $("trashRulesBtn").disabled = selCount === 0;
}

function renderRules() {
  const frag = [...rules.values()].map(({ info, size_bytes, file_count }) => {
    const row = document.createElement("div");
    row.className = "row" + (info.exists ? "" : " is-missing");
    row.dataset.path = info.path;

    const box = document.createElement("input");
    box.type = "checkbox";
    const isDefault = info.exists && !info.risky;
    box.checked = touchedRules.has(info.path) ? selectedRules.has(info.path) : isDefault;
    box.disabled = !info.exists;
    box.addEventListener("change", () => {
      touchedRules.add(info.path);
      if (box.checked) selectedRules.add(info.path);
      else selectedRules.delete(info.path);
      row.classList.toggle("is-selected", box.checked);
      updateCleanHero();
    });

    const main = document.createElement("div");
    main.className = "row-main";
    const name = document.createElement("div");
    name.className = "row-name";
    name.textContent = info.name;
    name.title = info.note;
    const path = document.createElement("div");
    path.className = "row-path";
    path.textContent = info.exists ? info.path : `${info.path}(不存在)`;
    path.title = info.path;
    main.append(name, path);

    const tag = document.createElement("div");
    tag.className = "tag" + (info.risky ? " warn" : "");
    const cat = CATEGORY_LABEL[info.category] ?? info.category;
    tag.textContent = info.risky ? `${cat} · 需确认` : cat;

    const size = document.createElement("div");
    size.className = "row-size num";
    if (!info.exists) {
      size.textContent = "—";
    } else if (file_count === undefined) {
      size.textContent = "测量中…";
    } else {
      size.innerHTML = `${formatBytes(size_bytes)}<span class="count">${file_count}</span>`;
    }

    row.append(box, main, tag, size);
    if (box.checked) {
      selectedRules.add(info.path);
      row.classList.add("is-selected");
    }
    return row;
  });

  $("rulesList").replaceChildren(...frag);
  $("rulesEmpty").hidden = rules.size > 0;
  updateCleanHero();
}

async function loadRules() {
  $("refreshRules").disabled = true;
  rules.clear();
  selectedRules.clear();
  touchedRules.clear();
  $("rulesList").textContent = "";
  $("reclaimMeta").textContent = "正在测量本机缓存…";

  try {
    const infos = await invoke("list_rules");
    for (const info of infos) rules.set(info.path, { info });
    renderRules();

    const existing = [...rules.values()].filter((r) => r.info.exists).map((r) => r.info.path);
    if (existing.length === 0) return;

    // 大小测量放后端并行做,前端只负责回填
    const measured = await invoke("measure_rules", { paths: existing });
    for (const m of measured) {
      const entry = rules.get(m.path);
      if (entry) { entry.size_bytes = m.size_bytes; entry.file_count = m.file_count; }
    }
    renderRules();
  } catch (err) {
    $("reclaimMeta").textContent = `加载失败:${err}`;
  } finally {
    $("refreshRules").disabled = false;
  }
}

$("refreshRules").addEventListener("click", loadRules);
$("trashRulesBtn").addEventListener("click", () => {
  requestTrash([...selectedRules], loadRules);
});

// ── 扫描视图 ──────────────────────────────────────────

function updateScanSelection() {
  let bytes = 0;
  for (const p of selectedScan) bytes += scanned.get(p)?.size_bytes ?? 0;
  $("selectionInfo").textContent = selectedScan.size === 0
    ? "未选中任何条目"
    : `已选 ${selectedScan.size} 项 · ${formatBytes(bytes)}`;
  $("trashBtn").disabled = selectedScan.size === 0;

  const boxes = [...$("resultBody").querySelectorAll("input.row-check")];
  $("selectAll").checked = boxes.length > 0 && boxes.every((b) => b.checked);
}

function showScanUi() {
  $("errorBox").hidden = true;
  $("summary").hidden = true;
  $("resultTable").hidden = true;
  $("scanPlaceholder").hidden = true;
  $("progressBox").hidden = false;
  $("progressFill").style.width = "0%";
  $("progressFill").classList.remove("active");
  $("progressText").textContent = "准备扫描…";
  $("progressStats").textContent = "";
  $("cancelBtn").hidden = false;
  $("scanBtn").disabled = true;
  selectedScan.clear();
  scanned.clear();
}

function resetScanUi() {
  $("progressBox").hidden = true;
  $("cancelBtn").hidden = true;
  $("scanBtn").disabled = false;
  activeScanId = null;
}

async function doScan(force = false) {
  const path = $("scanPath").value.trim();
  if (!path) {
    $("errorBox").hidden = false;
    $("errorBox").textContent = "先填一个目录路径。";
    return;
  }

  showScanUi();
  try {
    const outcome = await invoke("start_scan", { path, force });
    if (outcome.kind === "cached") {
      // 缓存结果跟着返回值走,不走事件 —— 避免事件比 scan_id 先到的竞态
      resetScanUi();
      renderScanResult(outcome.finished);
    } else {
      activeScanId = outcome.scan_id;
    }
  } catch (err) {
    resetScanUi();
    $("errorBox").hidden = false;
    $("errorBox").textContent = String(err);
  }
}

$("scanBtn").addEventListener("click", () => doScan(false));
$("rescanBtn").addEventListener("click", () => doScan(true));
$("scanPath").addEventListener("keydown", (e) => {
  if (e.key === "Enter") doScan(false);
});
$("cancelBtn").addEventListener("click", () => {
  if (activeScanId) invoke("cancel_scan", { scanId: activeScanId });
});

$("selectAll").addEventListener("change", (e) => {
  const on = e.target.checked;
  for (const box of $("resultBody").querySelectorAll("input.row-check")) {
    box.checked = on;
    const row = box.closest("tr");
    row.classList.toggle("is-selected", on);
    if (on) selectedScan.add(row.dataset.path);
    else selectedScan.delete(row.dataset.path);
  }
  updateScanSelection();
});

$("trashBtn").addEventListener("click", () => {
  requestTrash([...selectedScan], () => doScan(false));
});

eventBus.listen("scan-progress", (e) => {
  const p = e.payload;
  if (p.scan_id !== activeScanId) return;

  // 百分比只能反映已完成的顶层子项(无法预知总字节数),不编造数字。
  // 真正说明「没卡死」的是右边一直在跳的字节数与速率。
  const pct = p.total_children > 0
    ? Math.round((p.done_children / p.total_children) * 100)
    : 0;
  $("progressFill").style.width = `${Math.max(pct, 2)}%`;
  $("progressFill").classList.add("active");
  $("progressText").textContent =
    `已完成 ${p.done_children}/${p.total_children} 个子项 · ${(p.elapsed_ms / 1000).toFixed(1)}s`;
  $("progressStats").textContent =
    `${formatBytes(p.bytes_scanned)} · ${p.files_scanned} 个文件 · ${formatBytes(p.bytes_per_sec)}/s · ${truncate(p.current, 40)}`;
});

eventBus.listen("scan-finished", (e) => {
  const f = e.payload;
  if (f.scan_id !== activeScanId) return;
  resetScanUi();
  renderScanResult(f);
});

function renderScanResult(f) {
  $("errorBox").hidden = true;

  if (f.cancelled) {
    $("scanPlaceholder").hidden = false;
    $("scanPlaceholder").textContent = "扫描已取消。";
    return;
  }

  $("summary").hidden = false;
  $("totalSize").textContent = formatBytes(f.total_bytes);
  $("scanRoot").textContent = f.from_cache
    ? `${f.root} · ${f.files_scanned} 个文件`
    : `${f.root} · ${f.files_scanned} 个文件 · 耗时 ${(f.elapsed_ms / 1000).toFixed(1)}s`;

  // 缓存命中必须说清楚数据有多旧 —— 目录 mtime 对深层变动不敏感
  if (f.from_cache) {
    const badge = $("cacheBadge");
    badge.hidden = false;
    badge.textContent = `缓存结果 · ${formatAge(f.cached_age_secs)}前`;
    badge.title = "目录的修改时间对深层变动不敏感,缓存可能已过期。有疑问就点「强制重扫」。";
  } else {
    $("cacheBadge").hidden = true;
  }

  // 有目录读不到时总量是低估的,必须说出来,否则用户以为「这里没东西可清」
  if (f.incomplete > 0) {
    $("errorBox").hidden = false;
    $("errorBox").textContent =
      `有 ${f.incomplete} 个目录无法读取(通常是无权限),上面的总量偏低。需要更完整的结果请以管理员权限运行。`;
  }

  $("scanPlaceholder").hidden = true;
  $("resultTable").hidden = false;
  $("selectAll").checked = false;
  updateScanSelection();

  $("resultBody").replaceChildren(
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
        if (box.checked) selectedScan.add(entry.path);
        else selectedScan.delete(entry.path);
        tr.classList.toggle("is-selected", box.checked);
        updateScanSelection();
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

// ── 记录视图 ──────────────────────────────────────────

async function loadHistory() {
  try {
    const h = await invoke("get_history");
    $("histFreed").textContent = formatBytes(h.freed_bytes);
    $("histOk").textContent = h.success_count;
    $("histFail").textContent = h.failure_count;
    $("histLogPath").textContent = h.log_path;

    if (h.entries.length === 0) {
      $("histTable").hidden = true;
      $("histEmpty").hidden = false;
      return;
    }

    $("histEmpty").hidden = true;
    $("histTable").hidden = false;
    $("histBody").replaceChildren(
      ...h.entries.map((e) => {
        const tr = document.createElement("tr");

        const time = document.createElement("td");
        time.className = "time";
        time.textContent = formatTime(e.ts);

        const path = document.createElement("td");
        path.className = "path";
        path.textContent = e.path;
        path.title = e.path;

        const size = document.createElement("td");
        size.className = "col-size";
        size.textContent = e.ok ? formatBytes(e.size_bytes) : "—";

        const res = document.createElement("td");
        res.className = e.ok ? "ok" : "fail";
        res.textContent = e.ok ? "已移入回收站" : (e.error ?? "失败");

        tr.append(time, path, size, res);
        return tr;
      })
    );
  } catch (err) {
    $("histEmpty").hidden = false;
    $("histEmpty").textContent = `读取记录失败:${err}`;
  }
}

// ── AI 视图 ───────────────────────────────────────────

async function checkOllama() {
  let up = false;
  try {
    up = await invoke("check_ollama");
  } catch {
    up = false;
  }
  $("modelDot").classList.toggle("on", up);
  $("modelStatus").textContent = up ? "检测到 Ollama" : "未检测到 Ollama";
  return up;
}

$("checkOllama").addEventListener("click", async () => {
  const up = await checkOllama();
  const box = document.querySelector("#view-ai .empty");
  box.querySelector(".empty-title").textContent = up
    ? "检测到 Ollama 在运行,但 AI 层还没接入"
    : "AI 层还没接入";
});

// ── 设置视图 ──────────────────────────────────────────

async function loadSettings() {
  try {
    settings = await invoke("get_settings");
    $("setTtl").value = settings.cache_ttl_secs;
    $("setTop").value = settings.scan_top;
    $("setTheme").value = settings.theme;
    applyTheme(settings.theme);
  } catch (err) {
    $("saveState").textContent = `读取设置失败:${err}`;
  }
}

$("setTheme").addEventListener("change", (e) => applyTheme(e.target.value));

$("saveSettings").addEventListener("click", async () => {
  const state = $("saveState");
  state.classList.remove("err");
  try {
    const saved = await invoke("update_settings", {
      settings: {
        cache_ttl_secs: Number($("setTtl").value) || 0,
        scan_top: Number($("setTop").value) || 50,
        theme: $("setTheme").value,
      },
    });
    // 回显后端 clamp 之后的值,否则用户以为存了个没生效的数
    settings = saved;
    $("setTtl").value = saved.cache_ttl_secs;
    $("setTop").value = saved.scan_top;
    state.textContent = "已保存";
    setTimeout(() => { state.textContent = ""; }, 2500);
  } catch (err) {
    state.classList.add("err");
    state.textContent = String(err);
  }
});

// ── 系统信息 ──────────────────────────────────────────

const SYS_REFRESH_MS = 5000;
let sysTimer = null;
let sysBusy = false;

function setBar(fillEl, ratio, high) {
  fillEl.style.width = `${Math.round(Math.max(0, Math.min(1, ratio)) * 100)}%`;
  fillEl.classList.toggle("low", high);
}

async function loadSystemInfo() {
  // 上一轮还没回来就跳过,避免轮询堆叠
  if (sysBusy) return;
  sysBusy = true;
  try {
    const info = await invoke("get_system_info");

    $("sysInfo").hidden = false;

    if (info.disk) {
      setBar($("diskFill"), info.disk.used_ratio, info.disk.is_low);
      $("diskVal").textContent =
        `可用 ${formatBytes(info.disk.available_bytes)}`;
    } else {
      setBar($("diskFill"), 0, false);
      $("diskVal").textContent = "读不到";
    }

    setBar($("memFill"), info.memory.total_bytes
      ? info.memory.used_bytes / info.memory.total_bytes : 0, info.memory.is_high);
    $("memVal").textContent =
      `${formatBytes(info.memory.used_bytes)} / ${formatBytes(info.memory.total_bytes)}`;

    setBar($("cpuFill"), info.cpu.usage_percent / 100, info.cpu.is_high);
    $("cpuVal").textContent = `${info.cpu.usage_percent.toFixed(0)}% · ${info.cpu.cores} 核`;

    // CPU 型号放 title:侧边栏只有 168px,塞不下
    $("osLine").textContent = info.platform;
    $("osLine").title = info.cpu.model
      ? `${info.cpu.model}\n${info.platform}`
      : info.platform;

    // 系统页正开着就同步刷新
    lastSystemInfo = info;
    if (!$("view-system").hidden) renderSystem(info);
  } catch (err) {
    // 读取失败必须看得见。悄悄隐藏等于把故障藏起来 —— 之前
    // get_system_info 漏注册就是这么消失的,没有任何提示。
    $("sysInfo").hidden = false;
    $("diskVal").textContent = "读取失败";
    $("memVal").textContent = "";
    $("cpuVal").textContent = "";
    $("osLine").textContent = String(err).slice(0, 60);
  } finally {
    sysBusy = false;
  }
}

function formatUptime(secs) {
  if (!secs) return "—";
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d} 天 ${h} 小时`;
  if (h > 0) return `${h} 小时 ${m} 分`;
  return `${m} 分钟`;
}

// ── 系统视图 ──────────────────────────────────────────

let lastSystemInfo = null;

function renderSystem(info) {
  if (!info) return;

  $("sysHost").textContent = info.hostname || "未知";
  $("sysOs").textContent =
    `${info.platform}${info.os_version ? ` · ${info.os_version}` : ""}`;
  $("sysKernel").textContent = info.kernel_version ?? "未知";
  $("sysUptime").textContent = formatUptime(info.uptime_secs);

  $("sysCpuModel").textContent = info.cpu.model || "未知";
  $("sysCpuCores").textContent =
    `${info.cpu.cores} 物理 / ${info.cpu.logical_cores} 逻辑`;
  $("sysCpuTotal").textContent = `${info.cpu.usage_percent.toFixed(0)}%`;

  $("sysMem").textContent =
    `${formatBytes(info.memory.used_bytes)} / ${formatBytes(info.memory.total_bytes)}`;
  setBar($("sysMemFill"), info.memory.total_bytes
    ? info.memory.used_bytes / info.memory.total_bytes : 0, info.memory.is_high);

  // 没配 swap 时不该显示一条 0% 的空条 —— 那是「没有这个概念」,不是「占用为零」
  if (info.memory.swap_total_bytes > 0) {
    $("sysSwap").textContent =
      `${formatBytes(info.memory.swap_used_bytes)} / ${formatBytes(info.memory.swap_total_bytes)}`;
    $("sysSwapFill").parentElement.hidden = false;
    setBar($("sysSwapFill"), info.memory.swap_used_bytes / info.memory.swap_total_bytes,
      info.memory.swap_used_bytes / info.memory.swap_total_bytes >= info.high_water);
  } else {
    $("sysSwap").textContent = "未启用";
    $("sysSwapFill").parentElement.hidden = true;
  }

  $("coreGrid").replaceChildren(
    ...info.cores.map((c) => {
      const box = document.createElement("div");
      box.className = "core";
      const head = document.createElement("div");
      head.className = "core-head";
      const label = document.createElement("span");
      label.textContent = `核心 ${c.index}`;
      const val = document.createElement("span");
      val.className = "num";
      val.textContent = `${c.usage_percent.toFixed(0)}%`;
      head.append(label, val);
      const bar = document.createElement("div");
      bar.className = "sys-bar";
      const fill = document.createElement("i");
      bar.append(fill);
      setBar(fill, c.usage_percent / 100, c.usage_percent >= info.cpu_high_water * 100);
      box.append(head, bar);
      box.title = c.name;
      return box;
    })
  );

  $("volBody").replaceChildren(
    ...info.volumes.map((v) => {
      const tr = document.createElement("tr");

      const mount = document.createElement("td");
      mount.textContent = v.mount_point;

      const fs = document.createElement("td");
      fs.className = "path";
      fs.textContent = v.file_system ?? "—";

      const avail = document.createElement("td");
      avail.className = "col-size";
      avail.textContent = formatBytes(v.available_bytes);

      const total = document.createElement("td");
      total.className = "col-size";
      total.textContent = formatBytes(v.total_bytes);

      const barCell = document.createElement("td");
      barCell.className = "col-bar";
      const bar = document.createElement("div");
      bar.className = "vol-bar";
      const fill = document.createElement("i");
      fill.style.width = `${Math.round(v.used_ratio * 100)}%`;
      if (v.is_low) fill.classList.add("low");
      bar.append(fill);
      barCell.append(bar);

      tr.append(mount, fs, avail, total, barCell);
      return tr;
    })
  );
}

// ── 启动 ──────────────────────────────────────────────

$("scanPath").placeholder = "输入目录路径,例如 ~ 或 ~/Downloads";
loadSettings();
loadRules();
loadSystemInfo();
checkOllama();

// 磁盘/内存/CPU 是随时间变的,得刷新。窗口不可见时停掉 ——
// 一个清理工具没必要在后台一直采样。
sysTimer = setInterval(() => {
  if (!document.hidden) loadSystemInfo();
}, SYS_REFRESH_MS);