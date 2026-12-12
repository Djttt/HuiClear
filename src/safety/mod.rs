//! 安全层:所有删除操作的安全保障
//! 原则:走系统回收站(trash crate)、白名单保护、预览 + 二次确认、可撤销

/// 受保护路径(占位白名单)
pub fn is_protected(path: &str) -> bool {
    path.contains("/System/")
        || path.contains("/Library/")
        || path.to_lowercase().contains("windows\\system32")
}
