//! 系统基本信息:根卷容量、系统类型与架构
//!
//! 侧边栏那一栏显示的就是这里的数据。对磁盘清理工具来说,
//! 「还剩多少空间」比 CPU、内存之类的都重要。

use serde::Serialize;

/// 一个卷的容量
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct DiskSpace {
    pub total_bytes: u64,
    /// 已用 = 总量 - 总空闲(含普通用户不可用的保留块)
    pub used_bytes: u64,
    /// 普通用户实际还能用的空间(不含系统保留)
    pub available_bytes: u64,
}

impl DiskSpace {
    /// 已用占比,0.0–1.0。总量为 0 时返回 0
    pub fn used_ratio(&self) -> f64 {
        if self.total_bytes == 0 {
            return 0.0;
        }
        (self.used_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
    }

    /// 可用不足 10% —— 界面据此把容量条标成琥珀色:
    /// 这时候清理不再是「省点空间」,而是「快出问题了」
    pub fn is_low(&self) -> bool {
        self.total_bytes > 0 && (self.available_bytes as f64 / self.total_bytes as f64) < 0.10
    }
}

/// 查询根卷容量。拿不到就返回 None —— 侧边栏那一栏隐藏即可,不该报错。
///
/// 用 sysinfo 而不是自己调 statvfs:libc 在 Apple 平台把 `fsblkcnt_t`
/// 声明成了 `c_uint`(u32),而 Darwin 实际是 u64 —— 结构体布局对不上,
/// 手写的 FFI 会静默读出垃圾数字(实测把 228 GiB 读成了 62 TB)。
pub fn root_disk() -> Option<DiskSpace> {
    use sysinfo::Disks;

    let disks = Disks::new_with_refreshed_list();

    // 优先取挂在根上的那个卷;取不到就用第一个(Windows 上通常是 C:)
    let disk = disks
        .list()
        .iter()
        .find(|d| d.mount_point() == std::path::Path::new("/"))
        .or_else(|| disks.list().first())?;

    let total = disk.total_space();
    if total == 0 {
        return None;
    }
    let available = disk.available_space();
    Some(DiskSpace {
        total_bytes: total,
        used_bytes: total.saturating_sub(available),
        available_bytes: available,
    })
}

/// 侧边栏那一栏要的全部信息。磁盘读不到时 `disk` 为 None,前端隐藏容量条即可。
#[derive(Clone, Serialize)]
pub struct SystemInfo {
    pub platform: String,
    pub disk: Option<DiskSpace>,
}

pub fn collect() -> SystemInfo {
    SystemInfo { platform: platform(), disk: root_disk() }
}

/// 「macos · arm64」这样的系统标识。
/// 取自编译期常量,不是运行时探测 —— 报的是这个二进制跑在什么平台上。
pub fn platform() -> String {
    format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_disk_reports_plausible_numbers() {
        let d = root_disk().expect("根卷容量应该读得到");
        assert!(d.total_bytes > 0, "总量不该为 0");
        assert!(d.available_bytes <= d.total_bytes);
        assert!(d.used_bytes <= d.total_bytes);
    }

    #[test]
    fn ratio_stays_in_range() {
        let d = DiskSpace { total_bytes: 0, used_bytes: 0, available_bytes: 0 };
        assert_eq!(d.used_ratio(), 0.0, "总量为 0 不能除出 NaN");

        let d = DiskSpace { total_bytes: 100, used_bytes: 25, available_bytes: 75 };
        assert!((d.used_ratio() - 0.25).abs() < 1e-9);
        assert!(!d.is_low());

        let d = DiskSpace { total_bytes: 100, used_bytes: 95, available_bytes: 5 };
        assert!(d.is_low(), "可用不足 10% 应判定为吃紧");
    }

    #[test]
    fn platform_string_is_not_empty() {
        let p = platform();
        assert!(p.contains("·"));
        assert!(!p.starts_with(" ·"));
    }
}