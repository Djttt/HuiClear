//! 规则引擎:已知缓存/日志/安装包目录的确定性清理规则
//! 例如:~/Library/Caches、npm/pip/cargo 缓存、浏览器缓存、系统日志等

/// 一条清理规则(占位)
pub struct Rule {
    pub name: &'static str,
    pub category: RuleCategory,
}

#[derive(Clone, Copy)]
pub enum RuleCategory {
    Cache,
    Logs,
    Trash,
    Downloads,
}

pub fn builtin_rules() -> Vec<Rule> {
    vec![
        Rule { name: "用户缓存目录", category: RuleCategory::Cache },
        Rule { name: "系统日志", category: RuleCategory::Logs },
    ]
}
