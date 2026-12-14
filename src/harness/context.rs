//! 上下文引擎:L0 全局上下文 —— 每次 agent 会话注入的磁盘状态。
//!
//! 设计原则(见 Disk Intelligence Harness 的上下文分层):
//! - **L0(这里)**:每次模型调用都带 —— 卷状态、空间压力、清理历史、
//!   用户保护规则。轻量、确定、不依赖模型自觉。
//! - **L1**:记忆里的偏好与决策,同样随会话注入(量小)。
//! - **L2**:文件详情、目录树、重复检测等 —— 由模型按需调工具获取,
//!   不预先塞进提示词,避免把几十万条文件记录灌给模型。
//!
//! 上下文负责「模型能知道什么」;工具负责「模型还能查什么」。

use super::memory::Memory;
use crate::history::History;
use crate::system::SystemInfo;

/// 空间压力标签。
fn pressure_label(available_ratio: f64) -> &'static str {
    if available_ratio < 0.10 {
        "紧张"
    } else if available_ratio < 0.25 {
        "偏紧"
    } else {
        "正常"
    }
}

fn human_bytes(bytes: u64) -> String {
    super::human_bytes(bytes)
}

/// 组装 L0 + L1 上下文文本,注入 agent 系统提示词。
pub fn build(sys: &SystemInfo, history: &History, memory: &Memory) -> String {
    let mut s = String::from("【磁盘上下文(L0)】\n");
    s.push_str(&format!("- 系统:{} {}\n", sys.platform, sys.hostname));

    for v in &sys.volumes {
        let avail_ratio = if v.total_bytes > 0 {
            v.available_bytes as f64 / v.total_bytes as f64
        } else {
            0.0
        };
        s.push_str(&format!(
            "- 卷 {}:可用 {} / 共 {}(压力:{})\n",
            v.mount_point,
            human_bytes(v.available_bytes),
            human_bytes(v.total_bytes),
            pressure_label(avail_ratio)
        ));
    }
    s.push_str(&format!(
        "- 内存:已用 {} / 共 {}\n",
        human_bytes(sys.memory.used_bytes),
        human_bytes(sys.memory.total_bytes)
    ));

    // 清理历史:L1 —— 上次清了多少、什么时候清的
    if history.success_count > 0 {
        s.push_str(&format!(
            "- 清理历史:已成功 {} 次,累计移入回收站 {}\n",
            history.success_count,
            human_bytes(history.freed_bytes)
        ));
        if let Some(last) = history.entries.first() {
            s.push_str(&format!("- 最近一次清理:{}({})\n", last.path, last.ts));
        }
    } else {
        s.push_str("- 清理历史:暂无记录\n");
    }

    // 用户记忆:L1 —— 保护路径与类别偏好
    if !memory.protected.is_empty() {
        s.push_str("【用户保护的路径 —— 永远不要列入清理提案】\n");
        for p in memory.protected.iter().take(10) {
            s.push_str(&format!("- {}\n", p.path));
        }
        if memory.protected.len() > 10 {
            s.push_str(&format!("- …等共 {} 条\n", memory.protected.len()));
        }
    }
    if !memory.preferences.is_empty() {
        s.push_str("【类别处置偏好】\n");
        for (category, policy) in &memory.preferences {
            s.push_str(&format!("- {category}:{policy}\n", policy = policy.label()));
        }
    }
    if !memory.decisions.is_empty() {
        s.push_str("【最近的用户决策】\n");
        for d in memory.decisions.iter().rev().take(3) {
            s.push_str(&format!("- {}\n", d.text));
        }
    }

    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::memory::Policy;

    #[test]
    fn context_mentions_volumes_memory_and_protections() {
        let info = crate::system::collect();
        let history = History {
            entries: vec![],
            freed_bytes: 0,
            success_count: 0,
            failure_count: 0,
            log_path: String::new(),
        };
        let mut memory = Memory::default();
        memory.protect("~/Projects/keep", "重要项目");
        memory.set_preference("downloads", Policy::Ask);

        let text = build(&info, &history, &memory);
        assert!(text.contains("磁盘上下文"));
        assert!(text.contains("卷"));
        assert!(text.contains("内存"));
        assert!(text.contains("~/Projects/keep"));
        assert!(text.contains("downloads"));
    }

    #[test]
    fn pressure_labels_are_ordered() {
        assert_eq!(pressure_label(0.05), "紧张");
        assert_eq!(pressure_label(0.15), "偏紧");
        assert_eq!(pressure_label(0.5), "正常");
    }
}
