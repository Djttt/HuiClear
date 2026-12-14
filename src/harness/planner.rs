//! 规划引擎:把候选路径整理成一份带风险与收益预测的清理计划。
//!
//! 计划是「Plan → Preview → Approve → Trash → Verify」工作流的第一环:
//! - 候选先做**去重与嵌套归并**(子目录被上级覆盖时不重复列)。
//! - 每项带上风险引擎的评估:类别、风险、预估可回收、执行前提。
//! - 汇总给出总体积与**风险调整后的预估可回收空间** —— 这是产品核心指标,
//!   不是「目录有多大」,而是「清理它大概能拿回多少、代价是什么」。
//!
//! 计划本身不动任何文件;执行永远走安全层 + 用户确认。

use serde::Serialize;

use super::memory::Memory;
use super::risk::{self, Assessment};

/// 被计划排除的候选(去重或嵌套归并掉的部分)。
#[derive(Clone, Debug, Serialize)]
pub struct Excluded {
    pub path: String,
    pub reason: String,
}

/// 一份清理计划。
#[derive(Clone, Debug, Serialize)]
pub struct Plan {
    pub items: Vec<Assessment>,
    pub excluded: Vec<Excluded>,
    /// 所有条目的总体积(含被保护项,便于用户看到全貌)
    pub total_bytes: u64,
    /// 风险调整后的预估可回收空间
    pub estimated_reclaimable: u64,
    /// 其中被保护的条目数 —— 确认弹窗里会标红
    pub blocked_count: usize,
}

/// 路径是否等于或位于 `ancestor` 之下(按路径分量比较,不是字符串包含)。
fn is_under(path: &std::path::Path, ancestor: &std::path::Path) -> bool {
    path == ancestor || path.starts_with(ancestor)
}

/// 去重 + 嵌套归并:被上级目录覆盖的子项排除,避免重复计算与重复弹窗。
pub fn dedup_and_unnest(paths: &[String]) -> (Vec<String>, Vec<Excluded>) {
    let mut seen = std::collections::HashSet::new();
    let mut unique: Vec<String> = Vec::new();
    let mut excluded = Vec::new();

    for raw in paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !seen.insert(trimmed.to_string()) {
            excluded.push(Excluded { path: trimmed.to_string(), reason: "重复条目".to_string() });
        } else {
            unique.push(trimmed.to_string());
        }
    }

    // 按分量深度升序 —— 上级目录先入选,其子项归并进去
    unique.sort_by_key(|p| std::path::Path::new(p).components().count());
    let mut kept: Vec<String> = Vec::new();
    let mut result = Vec::with_capacity(unique.len());
    for p in &unique {
        let pp = std::path::Path::new(p);
        if let Some(ancestor) = kept.iter().find(|k| is_under(pp, std::path::Path::new(k))) {
            excluded.push(Excluded {
                path: p.clone(),
                reason: format!("已被上级目录 {ancestor} 覆盖"),
            });
            continue;
        }
        kept.push(p.clone());
        result.push(p.clone());
    }

    (result, excluded)
}

/// 生成计划:每项过风险引擎,汇总收益。
pub fn build_plan(raw_paths: &[String], memory: Option<&Memory>) -> Plan {
    let (paths, excluded) = dedup_and_unnest(raw_paths);
    let items = risk::assess_all(&paths, memory);

    let total_bytes = items.iter().map(|a| a.size_bytes).sum();
    let estimated_reclaimable = items.iter().map(|a| a.reclaimable_bytes).sum();
    let blocked_count = items.iter().filter(|a| a.blocked_reason.is_some()).count();

    // 被保护项也放进 items(弹窗要标红展示),但单独计数
    Plan { items, excluded, total_bytes, estimated_reclaimable, blocked_count }
}

/// 计划校验:执行前复核 —— 路径是否还存在、是否被保护。
/// 返回 (仍可清理的路径, 问题列表)。扫描与执行之间文件可能变化,这一步不能省。
pub fn validate_plan(paths: &[String], memory: Option<&Memory>) -> (Vec<String>, Vec<String>) {
    let mut ok = Vec::new();
    let mut issues = Vec::new();
    for p in paths {
        let path = std::path::Path::new(p.trim());
        if !path.exists() {
            issues.push(format!("{p} 已不存在,跳过"));
            continue;
        }
        let a = risk::assess(p, memory);
        if let Some(why) = a.blocked_reason {
            issues.push(format!("{p} 被保护:{why}"));
            continue;
        }
        ok.push(p.trim().to_string());
    }
    (ok, issues)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试目录放主目录下的临时目录 —— 理由同 risk.rs:
    /// /var 下会被安全层保护,~/Desktop 下的路径会被判成 Documents。
    fn fixture(name: &str) -> std::path::PathBuf {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .expect("测试需要主目录");
        let dir = std::path::Path::new(&home)
            .join(format!("huiclear-test-planner-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn duplicates_are_excluded() {
        let (paths, excluded) = dedup_and_unnest(&vec![
            "/a/b".to_string(),
            "/a/b".to_string(),
            " /a/b ".to_string(),
        ]);
        assert_eq!(paths, vec!["/a/b".to_string()]);
        assert_eq!(excluded.len(), 2);
    }

    #[test]
    fn nested_paths_collapse_into_ancestor() {
        let (paths, excluded) = dedup_and_unnest(&vec![
            "/Users/x/Projects/app".to_string(),
            "/Users/x/Projects/app/node_modules".to_string(),
            "/Users/x/Projects/app/node_modules/.cache".to_string(),
        ]);
        assert_eq!(paths, vec!["/Users/x/Projects/app".to_string()]);
        assert_eq!(excluded.len(), 2);
        assert!(excluded[0].reason.contains("覆盖"));
    }

    #[test]
    fn plan_totals_sum_reclaimable_not_raw_size() {
        let dir = fixture("plan");
        let caches = dir.join("Library").join("Caches");
        std::fs::create_dir_all(&caches).unwrap();
        std::fs::write(caches.join("blob"), vec![0u8; 2048]).unwrap();

        let plan = build_plan(&[caches.to_str().unwrap().to_string()], None);
        assert_eq!(plan.items.len(), 1);
        assert_eq!(plan.total_bytes, 2048);
        // 缓存系数 1.0 —— 预估可回收等于体积
        assert_eq!(plan.estimated_reclaimable, 2048);
        assert_eq!(plan.blocked_count, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn blocked_paths_count_in_plan() {
        let plan = build_plan(&["~".to_string()], None);
        assert_eq!(plan.blocked_count, 1);
        assert_eq!(plan.estimated_reclaimable, 0);
    }

    #[test]
    fn validate_flags_missing_and_protected() {
        let dir = fixture("validate");

        let (ok, issues) = validate_plan(
            &[dir.to_str().unwrap().to_string(), "/nonexistent/huiclear".to_string(), "~".to_string()],
            None,
        );
        assert_eq!(ok, vec![dir.to_str().unwrap().to_string()]);
        assert_eq!(issues.len(), 2);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
