//! Disk Intelligence Harness —— 磁盘清理的专业 Agent 运行时。
//!
//! 与普通 Agent Harness 的区别:核心不是「执行用户指令」,而是
//! **理解磁盘状态,并在安全边界内给出可信的清理方案**。
//!
//! 分层(对应设计文档的工具命名空间):
//! - **Disk Perception**(disk_*):卷/目录/文件/类型的空间感知;
//! - **File Intelligence**(file_*):重复文件、老文件、开发环境识别;
//! - **Cleanup Intelligence**(cleanup_*):候选、评估、计划、预览、验证 ——
//!   风险全部由 risk.rs 确定性判定,**模型只提案**;
//! - **System Context**(system_*):进程等系统状态;
//! - **Memory**(memory_*):保护路径、类别偏好、用户决策 —— 长期上下文;
//! - **Snapshot**(snapshot_*):磁盘底片与增长分析。
//!
//! 执行边界不变:删除永远走安全层(白名单 + 回收站 + 审计日志)+ 用户确认。
//! `request_cleanup` 的确认流程在 ai/agent.rs(需要弹窗与注册表),
//! 其余工具都在这里的 dispatch 中执行。

pub mod collect;
pub mod context;
pub mod duplicates;
pub mod memory;
pub mod planner;
pub mod risk;
pub mod snapshot;

use std::path::PathBuf;

use serde_json::{json, Value};

/// 工具执行需要的环境路径(app data / log 目录下)。
pub struct ToolCtx {
    pub memory_path: PathBuf,
    pub snapshot_dir: PathBuf,
    pub history_path: PathBuf,
}

impl ToolCtx {
    pub fn memory(&self) -> memory::Memory {
        memory::Memory::load(&self.memory_path)
    }
}

/// 人类可读的体积 —— 上下文文本与工具输出共用。
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn home_dir() -> PathBuf {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn arg_str(args: &Value, key: &str) -> String {
    args[key].as_str().unwrap_or("").trim().to_string()
}

fn arg_usize(args: &Value, key: &str, default: usize, max: usize) -> usize {
    args[key].as_u64().unwrap_or(default as u64).clamp(1, max as u64) as usize
}

fn str_array(args: &Value, key: &str) -> Vec<String> {
    args[key]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn error(msg: String) -> Value {
    json!({ "error": msg })
}

// ---------------------------------------------------------------------------
// 工具定义(JSON Schema)
// ---------------------------------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    vec![
        json!({
            "name": "disk_overview",
            "description": "获取磁盘与系统概况:各卷容量/可用空间/压力、内存、CPU、平台。回答空间问题前先调用它,不要凭空猜测。",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "disk_directory_tree",
            "description": "列出一个目录的直接子项(递归统计大小),按大小降序,并给出每项的语义类别与风险。路径支持 ~ 开头。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "max_entries": {"type": "integer", "description": "默认 50,最多 500"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "disk_largest_items",
            "description": "找出目录下最大的文件(超过 min_size_mb)与最大的子目录,用于定位空间大头。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "max_items": {"type": "integer", "description": "默认 20"},
                    "min_size_mb": {"type": "integer", "description": "文件体积下限,默认 50"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "disk_file_info",
            "description": "查看一个路径的详细信息:体积、修改时间、语义类别、风险评估。",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
        json!({
            "name": "disk_type_stats",
            "description": "按扩展名统计目录内文件的数量与体积(前 N 名),看空间都被什么类型的文件占了。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "max_types": {"type": "integer", "description": "默认 15"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "read_text_file",
            "description": "读取一个文本文件的内容(最多 64KB,二进制会报错)。用于查看日志、配置、依赖声明等。路径支持 ~ 开头。",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
        json!({
            "name": "file_find_duplicates",
            "description": "在目录下检测重复文件(体积预过滤 + 内容哈希)。返回每组的路径与可回收体积。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "min_size_mb": {"type": "integer", "description": "默认 1"},
                    "max_groups": {"type": "integer", "description": "默认 20"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "file_find_old",
            "description": "找出目录下超过 days 天未修改的文件,按体积降序 —— 长期不用的东西是清理候选。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "days": {"type": "integer", "description": "默认 90"},
                    "max_items": {"type": "integer", "description": "默认 30"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "file_detect_dev_envs",
            "description": "识别目录下的开发环境缓存与构建产物(node_modules、.venv、__pycache__、target、build 等),给出体积、修改时间与是否可重建(旁边有依赖声明)。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string", "description": "默认用户主目录"},
                    "max_results": {"type": "integer", "description": "默认 30"}
                },
                "required": []
            }
        }),
        json!({
            "name": "cleanup_find_candidates",
            "description": "生成清理候选清单:测量内置清理规则目录与主目录大项,逐项给出类别、风险、预估可回收空间,按收益降序。这是规划清理的起点。",
            "parameters": {
                "type": "object",
                "properties": {
                    "scope": {"type": "string", "enum": ["rules", "home", "all"], "description": "默认 all"},
                    "max": {"type": "integer", "description": "默认 30"}
                },
                "required": []
            }
        }),
        json!({
            "name": "cleanup_assess",
            "description": "对给定路径做确定性风险评估(类别、风险、预估可回收、执行前提)。风险由规则引擎判定,你只负责提案。",
            "parameters": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
                "required": ["paths"]
            }
        }),
        json!({
            "name": "cleanup_build_plan",
            "description": "生成清理计划:去重、嵌套归并,每项带风险与收益预测,汇总预估可回收空间。paths 为空时自动用候选清单。",
            "parameters": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
                "required": []
            }
        }),
        json!({
            "name": "cleanup_preview",
            "description": "清理前复核:逐项检查存在性、体积、保护状态与风险评估。提议清理前必须先调用它。",
            "parameters": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
                "required": ["paths"]
            }
        }),
        json!({
            "name": "cleanup_verify",
            "description": "清理后验证:检查路径是否已不在原地(已移入回收站)。执行清理后调用它确认结果。",
            "parameters": {
                "type": "object",
                "properties": {"paths": {"type": "array", "items": {"type": "string"}}},
                "required": ["paths"]
            }
        }),
        json!({
            "name": "request_cleanup",
            "description": "提议清理:把若干路径移入系统回收站。调用后应用弹窗让用户确认,确认后才真正删除。调用前必须先用 cleanup_preview 复核。被保护的路径会被自动拒绝。",
            "parameters": {
                "type": "object",
                "properties": {
                    "paths": {"type": "array", "items": {"type": "string"}},
                    "reason": {"type": "string", "description": "清理原因,会展示给用户"}
                },
                "required": ["paths", "reason"]
            }
        }),
        json!({
            "name": "system_processes",
            "description": "查看占内存最高的进程 —— 判断文件是否正在被使用。",
            "parameters": {
                "type": "object",
                "properties": {"max": {"type": "integer", "description": "默认 15"}}
            }
        }),
        json!({
            "name": "memory_get",
            "description": "查看用户记忆:保护的路径、类别处置偏好、最近的决策。",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "memory_protect",
            "description": "把路径加入保护名单(用户说「别动」时调用)。之后任何清理提案都会拒绝它。",
            "parameters": {
                "type": "object",
                "properties": {
                    "path": {"type": "string"},
                    "reason": {"type": "string"}
                },
                "required": ["path"]
            }
        }),
        json!({
            "name": "memory_unprotect",
            "description": "把路径移出保护名单(用户明确说要解除保护时调用)。",
            "parameters": {
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }
        }),
        json!({
            "name": "memory_set_preference",
            "description": "设置某个类别的处置策略:protect(绝不碰)/ ask(先问)/ allow(已授权)。类别名用 cleanup_assess 返回的 category。",
            "parameters": {
                "type": "object",
                "properties": {
                    "category": {"type": "string"},
                    "policy": {"type": "string", "enum": ["protect", "ask", "allow"]}
                },
                "required": ["category", "policy"]
            }
        }),
        json!({
            "name": "memory_save_decision",
            "description": "记下用户的一个决定(如「模型缓存要长期保留」),下次对话能看到。",
            "parameters": {
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"]
            }
        }),
        json!({
            "name": "snapshot_save",
            "description": "给磁盘拍一张快照(各卷容量 + 主目录各子项占用),用于追溯空间变化。",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }),
        json!({
            "name": "snapshot_compare",
            "description": "对比最近两张快照,找出哪些目录在增长、哪些在缩小 —— 回答「最近什么吃掉了空间」。",
            "parameters": { "type": "object", "properties": {}, "required": [] }
        }),
    ]
}

/// 工具进度文案 —— agent 每调一个工具推给前端。
pub fn progress_label(name: &str) -> &'static str {
    match name {
        "disk_overview" => "正在查看磁盘概况",
        "disk_directory_tree" => "正在查看目录结构",
        "disk_largest_items" => "正在找空间大头",
        "disk_file_info" => "正在查看文件信息",
        "disk_type_stats" => "正在按类型统计空间",
        "read_text_file" => "正在读取文件",
        "file_find_duplicates" => "正在检测重复文件",
        "file_find_old" => "正在找长期未用的文件",
        "file_detect_dev_envs" => "正在识别开发环境缓存",
        "cleanup_find_candidates" => "正在生成清理候选",
        "cleanup_assess" => "正在评估清理风险",
        "cleanup_build_plan" => "正在生成清理计划",
        "cleanup_preview" => "正在复核清理项",
        "cleanup_verify" => "正在验证清理结果",
        "request_cleanup" => "等待你在弹窗里确认清理",
        "system_processes" => "正在查看进程",
        "memory_get" => "正在读取用户记忆",
        "memory_protect" => "正在记录保护路径",
        "memory_unprotect" => "正在解除保护",
        "memory_set_preference" => "正在更新处置偏好",
        "memory_save_decision" => "正在记录用户决定",
        "snapshot_save" => "正在保存磁盘快照",
        "snapshot_compare" => "正在对比磁盘快照",
        _ => "正在调用工具",
    }
}

// ---------------------------------------------------------------------------
// 工具分发
// ---------------------------------------------------------------------------

/// 执行一个工具(request_cleanup 除外 —— 那个在 agent 循环里走确认流程)。
pub async fn dispatch(ctx: &ToolCtx, name: &str, args: &Value) -> Value {
    match name {
        "disk_overview" => disk_overview(),
        "disk_directory_tree" => {
            let path = arg_str(args, "path");
            let max = arg_usize(args, "max_entries", 50, 500);
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let memory = ctx.memory();
            spawn(move || directory_tree(&path, max, Some(&memory))).await
        }
        "disk_largest_items" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let max = arg_usize(args, "max_items", 20, 200);
            let min_mb = args["min_size_mb"].as_u64().unwrap_or(50).clamp(1, 10240);
            spawn(move || largest_items(&path, max, min_mb)).await
        }
        "disk_file_info" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let memory = ctx.memory();
            spawn(move || file_info(&path, Some(&memory))).await
        }
        "disk_type_stats" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let max = arg_usize(args, "max_types", 15, 100);
            spawn(move || type_stats(&path, max)).await
        }
        "read_text_file" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            spawn(move || read_text_file(&path)).await
        }
        "file_find_duplicates" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let min_mb = args["min_size_mb"].as_u64().unwrap_or(1).clamp(1, 1024);
            let max_groups = arg_usize(args, "max_groups", 20, 100);
            spawn(move || duplicates::find_duplicates(
                &std::path::PathBuf::from(crate::rules::expand(&path)),
                min_mb * 1024 * 1024,
                max_groups,
            )).await
        }
        "file_find_old" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let days = args["days"].as_u64().unwrap_or(90).clamp(1, 3650);
            let max = arg_usize(args, "max_items", 30, 500);
            spawn(move || old_files(&path, days, max)).await
        }
        "file_detect_dev_envs" => {
            let path = if arg_str(args, "path").is_empty() {
                home_dir().to_string_lossy().to_string()
            } else {
                arg_str(args, "path")
            };
            let max = arg_usize(args, "max_results", 30, 200);
            spawn(move || dev_envs(&path, max)).await
        }
        "cleanup_find_candidates" => {
            let scope = arg_str(args, "scope");
            let scope = if scope.is_empty() { "all".to_string() } else { scope };
            let max = arg_usize(args, "max", 30, 100);
            let memory = ctx.memory();
            spawn(move || candidates(&scope, max, Some(&memory))).await
        }
        "cleanup_assess" => {
            let paths = str_array(args, "paths");
            if paths.is_empty() {
                return error("paths 为空".into());
            }
            let memory = ctx.memory();
            spawn(move || json!({ "assessments": risk::assess_all(&paths, Some(&memory)) })).await
        }
        "cleanup_build_plan" => {
            let paths = str_array(args, "paths");
            let memory = ctx.memory();
            spawn(move || build_plan_tool(paths, Some(&memory))).await
        }
        "cleanup_preview" => {
            let paths = str_array(args, "paths");
            if paths.is_empty() {
                return error("paths 为空".into());
            }
            let memory = ctx.memory();
            spawn(move || preview_tool(&paths, Some(&memory))).await
        }
        "cleanup_verify" => {
            let paths = str_array(args, "paths");
            if paths.is_empty() {
                return error("paths 为空".into());
            }
            spawn(move || verify_tool(&paths)).await
        }
        "system_processes" => {
            let max = arg_usize(args, "max", 15, 100);
            spawn(move || top_processes(max)).await
        }
        "memory_get" => {
            let m = ctx.memory();
            json!({
                "protected": m.protected,
                "preferences": m.preferences,
                "decisions": m.decisions,
            })
        }
        "memory_protect" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let reason = arg_str(args, "reason");
            let mut m = ctx.memory();
            m.protect(&path, &reason);
            match m.save(&ctx.memory_path) {
                Ok(()) => json!({ "ok": true, "protected_count": m.protected.len() }),
                Err(e) => error(format!("保存记忆失败: {e}")),
            }
        }
        "memory_unprotect" => {
            let path = arg_str(args, "path");
            if path.is_empty() {
                return error("缺少 path".into());
            }
            let mut m = ctx.memory();
            let removed = m.unprotect(&path);
            match m.save(&ctx.memory_path) {
                Ok(()) => json!({ "ok": true, "removed": removed }),
                Err(e) => error(format!("保存记忆失败: {e}")),
            }
        }
        "memory_set_preference" => {
            let category = arg_str(args, "category");
            let policy = match arg_str(args, "policy").as_str() {
                "protect" => memory::Policy::Protect,
                "allow" => memory::Policy::Allow,
                _ => memory::Policy::Ask,
            };
            if category.is_empty() {
                return error("缺少 category".into());
            }
            let mut m = ctx.memory();
            m.set_preference(&category, policy);
            match m.save(&ctx.memory_path) {
                Ok(()) => json!({ "ok": true, "category": category, "policy": policy.label() }),
                Err(e) => error(format!("保存记忆失败: {e}")),
            }
        }
        "memory_save_decision" => {
            let text = arg_str(args, "text");
            if text.is_empty() {
                return error("缺少 text".into());
            }
            let mut m = ctx.memory();
            m.record_decision(&text);
            match m.save(&ctx.memory_path) {
                Ok(()) => json!({ "ok": true, "decision_count": m.decisions.len() }),
                Err(e) => error(format!("保存记忆失败: {e}")),
            }
        }
        "snapshot_save" => {
            let dir = ctx.snapshot_dir.clone();
            spawn(move || snapshot_tool(&dir)).await
        }
        "snapshot_compare" => {
            let dir = ctx.snapshot_dir.clone();
            spawn(move || compare_tool(&dir)).await
        }
        "request_cleanup" => error("request_cleanup 由 agent 循环处理".into()),
        other => error(format!("未知工具: {other}")),
    }
}

/// 重活一律 spawn_blocking —— 扫目录不能卡住异步运行时。
async fn spawn<F, T>(f: F) -> Value
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static + serde::Serialize,
{
    match tauri::async_runtime::spawn_blocking(f).await {
        Ok(v) => serde_json::to_value(v).unwrap_or_else(|e| error(e.to_string())),
        Err(e) => error(e.to_string()),
    }
}

// ---------------------------------------------------------------------------
// 各工具实现
// ---------------------------------------------------------------------------

fn disk_overview() -> Value {
    let info = crate::system::collect();
    json!({
        "platform": info.platform,
        "hostname": info.hostname,
        "os_version": info.os_version,
        "volumes": info.volumes,
        "memory": {
            "used_bytes": info.memory.used_bytes,
            "total_bytes": info.memory.total_bytes,
        },
        "cpu_usage_percent": info.cpu.usage_percent,
        "home": home_dir().to_string_lossy(),
    })
}

fn directory_tree(path: &str, max_entries: usize, memory: Option<&memory::Memory>) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    let meta = match std::fs::metadata(&root) {
        Ok(m) => m,
        Err(e) => return error(format!("读取 {path} 失败: {e}")),
    };
    if !meta.is_dir() {
        return error(format!("{path} 不是目录"));
    }

    let children = collect::child_sizes(&root);
    let mut items: Vec<Value> = children
        .into_iter()
        .map(|(p, stats)| {
            let a = risk::assess(&p.to_string_lossy(), memory);
            json!({
                "name": p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                "path": p.to_string_lossy(),
                "is_dir": p.is_dir(),
                "size_bytes": stats.bytes,
                "file_count": stats.files,
                "category": a.category,
                "risk": a.risk,
            })
        })
        .collect();
    items.sort_by_key(|it| std::cmp::Reverse(it["size_bytes"].as_u64().unwrap_or(0)));
    let total_entries = items.len();
    let truncated = total_entries > max_entries;
    items.truncate(max_entries);

    json!({
        "path": path,
        "total_entries": total_entries,
        "truncated": truncated,
        "entries": items,
    })
}

fn largest_items(path: &str, max_items: usize, min_mb: u64) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    if !root.is_dir() {
        return error(format!("{path} 不是目录"));
    }

    let opts = collect::CollectOpts {
        min_size: min_mb * 1024 * 1024,
        max_entries: 20_000,
        ..Default::default()
    };
    let collected = collect::collect_files(&root, &opts);

    let mut files: Vec<Value> = collected
        .files
        .iter()
        .map(|f| json!({
            "path": f.path.to_string_lossy(),
            "size_bytes": f.size,
            "human": human_bytes(f.size),
        }))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f["size_bytes"].as_u64().unwrap_or(0)));
    let files_truncated = files.len() > max_items;
    files.truncate(max_items);

    let mut dirs: Vec<Value> = collect::child_sizes(&root)
        .into_iter()
        // 只列目录 —— 大文件已经在 files 清单里,不重复出现
        .filter(|(p, _)| p.is_dir())
        .map(|(p, stats)| json!({
            "path": p.to_string_lossy(),
            "size_bytes": stats.bytes,
            "human": human_bytes(stats.bytes),
        }))
        .collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d["size_bytes"].as_u64().unwrap_or(0)));
    let dirs_truncated = dirs.len() > max_items;
    dirs.truncate(max_items);

    json!({
        "path": path,
        "files": files,
        "files_truncated": files_truncated,
        "directories": dirs,
        "directories_truncated": dirs_truncated,
        "scan_errors": collected.errors,
    })
}

fn file_info(path: &str, memory: Option<&memory::Memory>) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    let meta = match std::fs::symlink_metadata(&root) {
        Ok(m) => m,
        Err(e) => return error(format!("读取 {path} 失败: {e}")),
    };
    let modified = meta.modified().ok().and_then(|t| {
        t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
    });
    let a = risk::assess(path, memory);
    json!({
        "path": path,
        "is_dir": meta.is_dir(),
        "size_bytes": if meta.is_dir() {
            risk::preview_size(&root)
        } else {
            meta.len()
        },
        "modified": modified,
        "assessment": a,
    })
}

fn type_stats(path: &str, max: usize) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    if !root.is_dir() {
        return error(format!("{path} 不是目录"));
    }
    let (stats, file_count, truncated) = collect::type_stats(&root, max);
    json!({ "path": path, "file_count": file_count, "truncated": truncated, "types": stats })
}

/// 文本文件读取上限 —— 上下文装不下更大的。
const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_RESULT_CHARS: usize = 8000;

fn read_text_file(path: &str) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    let meta = match std::fs::metadata(&root) {
        Ok(m) => m,
        Err(e) => return error(format!("读取 {path} 失败: {e}")),
    };
    if !meta.is_file() {
        return error(format!("{path} 不是普通文件"));
    }

    let cap = (meta.len() as usize).min(MAX_READ_BYTES);
    let mut buf = vec![0u8; cap];
    use std::io::Read;
    if let Err(e) = std::fs::File::open(&root).and_then(|mut f| f.read_exact(&mut buf)) {
        return error(format!("读取 {path} 失败: {e}"));
    }

    let text = match String::from_utf8(buf) {
        Ok(t) => t,
        Err(_) => return error(format!("{path} 是二进制文件,无法按文本读取")),
    };
    if text.contains('\0') {
        return error(format!("{path} 是二进制文件,无法按文本读取"));
    }

    let truncated = text.chars().count() > MAX_RESULT_CHARS;
    let content: String = text.chars().take(MAX_RESULT_CHARS).collect();
    json!({
        "path": path,
        "size_bytes": meta.len(),
        "truncated": truncated,
        "content": content,
    })
}

fn old_files(path: &str, days: u64, max: usize) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    if !root.is_dir() {
        return error(format!("{path} 不是目录"));
    }
    let cutoff = now_secs().saturating_sub(days.saturating_mul(86_400));
    let opts = collect::CollectOpts {
        modified_before: Some(cutoff),
        max_entries: 100_000,
        ..Default::default()
    };
    let collected = collect::collect_files(&root, &opts);

    let mut files: Vec<Value> = collected
        .files
        .into_iter()
        .map(|f| json!({
            "path": f.path.to_string_lossy(),
            "size_bytes": f.size,
            "human": human_bytes(f.size),
            "modified": f.modified,
            "age_days": f.modified.map(|m| now_secs().saturating_sub(m) / 86_400),
        }))
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f["size_bytes"].as_u64().unwrap_or(0)));
    let truncated = files.len() > max;
    files.truncate(max);

    json!({
        "path": path,
        "days": days,
        "file_count": files.len(),
        "truncated": truncated || collected.truncated,
        "files": files,
    })
}

fn dev_envs(path: &str, max: usize) -> Value {
    let root = std::path::PathBuf::from(crate::rules::expand(path));
    if !root.is_dir() {
        return error(format!("{path} 不是目录"));
    }
    let (hits, truncated, errors) = collect::find_dev_envs(&root, 6, max);
    let total_bytes: u64 = hits.iter().map(|h| h.size_bytes).sum();
    json!({
        "path": path,
        "count": hits.len(),
        "total_bytes": total_bytes,
        "human": human_bytes(total_bytes),
        "truncated": truncated,
        "scan_errors": errors,
        "hits": hits,
    })
}

/// 候选清单:规则目录 + 主目录大项,过规划引擎排序。
fn candidates(scope: &str, max: usize, memory: Option<&memory::Memory>) -> Value {
    let mut paths: Vec<String> = Vec::new();

    if scope == "rules" || scope == "all" {
        paths.extend(
            crate::rules::list_rules()
                .into_iter()
                .filter(|r| r.exists)
                .map(|r| r.rule.path),
        );
    }
    if scope == "home" || scope == "all" {
        let home = home_dir();
        for (child, stats) in collect::child_sizes(&home) {
            // 只把「够大」的列进候选,避免几十条小目录淹没重点
            if stats.bytes >= 100 * 1024 * 1024 {
                paths.push(child.to_string_lossy().to_string());
            }
        }
    }

    if paths.is_empty() {
        return error("没有可评估的候选路径".into());
    }

    let plan = planner::build_plan(&paths, memory);
    let mut items = plan.items;
    items.sort_by_key(|a| std::cmp::Reverse(a.reclaimable_bytes));
    let truncated = items.len() > max;
    items.truncate(max);

    json!({
        "scope": scope,
        "candidate_count": items.len(),
        "truncated": truncated,
        "estimated_reclaimable": plan.estimated_reclaimable,
        "human": human_bytes(plan.estimated_reclaimable),
        "items": items,
    })
}

fn build_plan_tool(paths: Vec<String>, memory: Option<&memory::Memory>) -> Value {
    let paths = if paths.is_empty() {
        // 自动候选:存在的规则 + 主目录下 ≥100MB 的子项
        let mut auto: Vec<String> = crate::rules::list_rules()
            .into_iter()
            .filter(|r| r.exists)
            .map(|r| r.rule.path)
            .collect();
        let home = home_dir();
        for (child, stats) in collect::child_sizes(&home) {
            if stats.bytes >= 100 * 1024 * 1024 {
                auto.push(child.to_string_lossy().to_string());
            }
        }
        if auto.is_empty() {
            return error("没有可规划的候选路径".into());
        }
        auto
    } else {
        paths
    };

    let plan = planner::build_plan(&paths, memory);
    json!({
        "item_count": plan.items.len(),
        "total_bytes": plan.total_bytes,
        "estimated_reclaimable": plan.estimated_reclaimable,
        "human": human_bytes(plan.estimated_reclaimable),
        "blocked_count": plan.blocked_count,
        "excluded": plan.excluded,
        "items": plan.items,
    })
}

fn preview_tool(paths: &[String], memory: Option<&memory::Memory>) -> Value {
    let preview = crate::safety::preview(paths);
    let assessments = risk::assess_all(paths, memory);
    json!({ "preview": preview, "assessments": assessments })
}

fn verify_tool(paths: &[String]) -> Value {
    let items: Vec<Value> = paths
        .iter()
        .map(|p| {
            let root = std::path::PathBuf::from(crate::rules::expand(p));
            let exists = root.exists();
            json!({
                "path": p,
                "exists": exists,
                "note": if exists {
                    "路径仍在原地 —— 清理可能没有生效"
                } else {
                    "已不在原地(应已移入回收站)"
                },
            })
        })
        .collect();
    let all_gone = items.iter().all(|i| i["exists"] == json!(false));
    json!({ "items": items, "all_gone": all_gone })
}

fn top_processes(max: usize) -> Value {
    use sysinfo::{ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes(ProcessesToUpdate::All, false);
    let mut procs: Vec<(String, u64, u32)> = sys
        .processes()
        .iter()
        .map(|(pid, p)| (p.name().to_string_lossy().into_owned(), p.memory(), pid.as_u32()))
        .collect();
    procs.sort_by_key(|(_, mem, _)| std::cmp::Reverse(*mem));
    procs.truncate(max);

    json!({
        "processes": procs
            .into_iter()
            .map(|(name, mem, pid)| json!({ "name": name, "memory_bytes": mem, "pid": pid }))
            .collect::<Vec<_>>(),
    })
}

fn snapshot_tool(snapshot_dir: &std::path::Path) -> Value {
    let home = home_dir();
    let snap = snapshot::capture(&home);
    match snapshot::save(snapshot_dir, &snap) {
        Ok(file) => json!({
            "ok": true,
            "ts": snap.ts,
            "file": file.to_string_lossy(),
            "top_count": snap.top.len(),
        }),
        Err(e) => error(format!("保存快照失败: {e}")),
    }
}

fn compare_tool(snapshot_dir: &std::path::Path) -> Value {
    match snapshot::latest_two(snapshot_dir) {
        Some((old, new)) => snapshot::compare(&old, &new),
        None => error("还没有至少两张快照 —— 先调用 snapshot_save 拍一张,之后再拍一张才能对比".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("huiclear-harness-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn directory_tree_reports_entries_and_truncation() {
        let dir = fixture("tree");
        std::fs::write(dir.join("small.txt"), vec![0u8; 10]).unwrap();
        std::fs::write(dir.join("big.bin"), vec![0u8; 5000]).unwrap();

        let out = directory_tree(dir.to_str().unwrap(), 1, None);
        assert_eq!(out["total_entries"], json!(2));
        assert_eq!(out["truncated"], json!(true));
        let entries = out["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        // 降序:最大的是 big.bin
        assert_eq!(entries[0]["name"], json!("big.bin"));
        assert_eq!(entries[0]["size_bytes"], json!(5000));
        // 每项带类别与风险
        assert!(entries[0]["category"].is_string());
        assert!(entries[0]["risk"].is_string());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_tree_rejects_missing_paths() {
        let out = directory_tree("/nonexistent/huiclear-tree", 10, None);
        assert!(out["error"].is_string());
    }

    #[test]
    fn read_text_file_rejects_binary_and_missing() {
        let dir = fixture("read");
        std::fs::write(dir.join("bin"), vec![0u8, 1, 2, 0]).unwrap();
        std::fs::write(dir.join("text.txt"), "hello").unwrap();

        let out = read_text_file(dir.join("bin").to_str().unwrap());
        assert!(out["error"].is_string());
        let out = read_text_file(dir.join("text.txt").to_str().unwrap());
        assert_eq!(out["content"], json!("hello"));
        let out = read_text_file(dir.join("nope").to_str().unwrap());
        assert!(out["error"].is_string());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn largest_items_splits_files_and_dirs() {
        let dir = fixture("largest");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        // min_size_mb = 1 —— 两个文件都要超过 1MB 才会进「大文件」清单
        std::fs::write(dir.join("sub/inner.bin"), vec![3u8; 2 * 1024 * 1024]).unwrap();
        std::fs::write(dir.join("movie.bin"), vec![4u8; 60 * 1024 * 1024]).unwrap();

        let out = largest_items(dir.to_str().unwrap(), 5, 1);
        let files = out["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["size_bytes"], json!(60u64 * 1024 * 1024));
        let dirs = out["directories"].as_array().unwrap();
        assert_eq!(dirs[0]["size_bytes"], json!(2u64 * 1024 * 1024));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn human_bytes_scales() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(1024), "1.0 KB");
        assert_eq!(human_bytes(1536), "1.5 KB");
        assert_eq!(human_bytes(5u64 * 1024 * 1024 * 1024), "5.0 GB");
    }

    #[test]
    fn progress_labels_cover_all_tools() {
        for d in tool_defs() {
            let name = d["name"].as_str().unwrap();
            assert_ne!(progress_label(name), "正在调用工具", "{name} 缺少进度文案");
        }
    }
}
