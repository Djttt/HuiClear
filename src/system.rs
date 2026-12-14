//! 系统基本信息:根卷容量、内存、CPU、平台标识
//!
//! 侧边栏那一栏显示的就是这里的数据。对磁盘清理工具来说
//! 「还剩多少空间」最重要,但内存和 CPU 能解释「为什么卡」——
//! 磁盘满和内存不足的表现很像,分得清才有用。

use std::time::Duration;

use serde::Serialize;

/// 占用超过这个比例就标琥珀色。
/// 阈值放在 Rust 侧并有单测,是为了让「什么时候算紧张」这件事可验证,
/// 而不是散落在前端某个 class 里。
pub const HIGH_WATER: f64 = 0.90;
pub const CPU_HIGH_WATER: f64 = 0.85;

/// CPU 使用率的采样窗口。太短会被单次抖动带偏,太长则响应迟钝。
const CPU_SAMPLE: Duration = Duration::from_millis(250);

/// 一个卷的容量。
///
/// 手写字段序列化:除了三个原始字段,还要带出 used_ratio / is_low。
/// 它们原是普通方法,derive(Serialize) 不会输出 —— 前端拿到 undefined,
/// 侧边栏磁盘条一直显示 0%。阈值常量留在 Rust 侧,前端不抄一份。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiskSpace {
    pub total_bytes: u64,
    /// 已用 = 总量 - 可用
    pub used_bytes: u64,
    /// 普通用户实际还能用的空间(不含系统保留)
    pub available_bytes: u64,
}

impl DiskSpace {
    /// 已用占比,0.0–1.0。总量为 0 时返回 0
    pub fn used_ratio(&self) -> f64 {
        ratio(self.used_bytes, self.total_bytes)
    }

    /// 可用不足 10% —— 这时候清理不再是「省点空间」,而是「快出问题了」
    pub fn is_low(&self) -> bool {
        self.total_bytes > 0 && (self.available_bytes as f64 / self.total_bytes as f64) < 0.10
    }
}

impl Serialize for DiskSpace {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Serialized {
            total_bytes: u64,
            used_bytes: u64,
            available_bytes: u64,
            used_ratio: f64,
            is_low: bool,
        }
        Serialized {
            total_bytes: self.total_bytes,
            used_bytes: self.used_bytes,
            available_bytes: self.available_bytes,
            used_ratio: self.used_ratio(),
            is_low: self.is_low(),
        }
        .serialize(serializer)
    }
}

/// 内存
#[derive(Clone, Copy, Debug, Serialize)]
pub struct MemoryInfo {
    pub total_bytes: u64,
    pub used_bytes: u64,
    /// 交换空间。系统没配 swap 时总量为 0
    pub swap_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub is_high: bool,
}

impl MemoryInfo {
    pub fn used_ratio(&self) -> f64 {
        ratio(self.used_bytes, self.total_bytes)
    }
}

/// 单个逻辑核
#[derive(Clone, Debug, Serialize)]
pub struct CoreInfo {
    pub index: usize,
    pub name: String,
    pub usage_percent: f64,
}

/// 一个磁盘卷
#[derive(Clone, Debug, Serialize)]
pub struct VolumeInfo {
    pub mount_point: String,
    pub file_system: Option<String>,
    pub total_bytes: u64,
    pub available_bytes: u64,
    pub used_ratio: f64,
    pub is_low: bool,
}

/// CPU
#[derive(Clone, Debug, Serialize)]
pub struct CpuInfo {
    pub model: String,
    /// 物理核数
    pub cores: usize,
    /// 逻辑核数(含超线程)
    pub logical_cores: usize,
    /// 全部核心的加权使用率,0–100
    pub usage_percent: f64,
    pub is_high: bool,
}

fn ratio(used: u64, total: u64) -> f64 {
    if total == 0 {
        return 0.0;
    }
    (used as f64 / total as f64).clamp(0.0, 1.0)
}

/// 系统视图要的全部信息。侧边栏那条只用其中几项。
#[derive(Clone, Serialize)]
pub struct SystemInfo {
    pub platform: String,
    pub hostname: String,
    pub os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub uptime_secs: u64,
    pub cpu: CpuInfo,
    pub cores: Vec<CoreInfo>,
    pub memory: MemoryInfo,
    pub volumes: Vec<VolumeInfo>,
    /// 阈值随数据一起下发,前端不再抄一份常量 —— 两处各写一遍迟早会漂移
    pub high_water: f64,
    pub cpu_high_water: f64,
    /// 读不到就是 None —— 前端隐藏容量条,而不是显示假的 0
    pub disk: Option<DiskSpace>,
}

/// 查询根卷容量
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

/// 「macos · aarch64」这样的系统标识。
/// 取自编译期常量,报的是这个二进制跑在什么平台上。
pub fn platform() -> String {
    format!("{} · {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// 采集全部信息。
///
/// 注意:CPU 使用率必须**采样两次**才有意义 —— 单次读数要么是 0 要么是上一次
/// 开机以来的平均值。所以这里会阻塞 CPU_SAMPLE 时长,调用方应当放到工作线程上。
pub fn collect() -> SystemInfo {
    use sysinfo::{Disks, System};

    let mut sys = System::new();
    sys.refresh_memory();
    sys.refresh_cpu_all();
    std::thread::sleep(CPU_SAMPLE);
    sys.refresh_cpu_all();

    let cpus = sys.cpus();
    let usage: f64 = if cpus.is_empty() {
        0.0
    } else {
        cpus.iter().map(|c| c.cpu_usage() as f64).sum::<f64>() / cpus.len() as f64
    };

    let total_mem = sys.total_memory();
    let used_mem = sys.used_memory();
    let total_swap = sys.total_swap();
    let used_swap = sys.used_swap();

    // 用 sysinfo 现成的 uptime(),而不是拿 boot_time() 减当前时间 ——
    // 后者在 macOS 上实测减出来是 0。
    let uptime = System::uptime();

    // 卷列表:按可用空间从大到小,最常被清理的排前面
    let mut volumes: Vec<VolumeInfo> = Disks::new_with_refreshed_list()
        .list()
        .iter()
        .map(|d| {
            let total = d.total_space();
            let available = d.available_space();
            // file_system() 返回的是 &OsStr(不是 Option),空串表示系统没报
            let fs = d.file_system().to_string_lossy().into_owned();
            VolumeInfo {
                mount_point: d.mount_point().display().to_string(),
                file_system: if fs.is_empty() { None } else { Some(fs) },
                total_bytes: total,
                available_bytes: available,
                used_ratio: ratio(total.saturating_sub(available), total),
                is_low: total > 0 && (available as f64 / total as f64) < 0.10,
            }
        })
        .filter(|v| v.total_bytes > 0)
        .collect();
    volumes.sort_by(|a, b| b.available_bytes.cmp(&a.available_bytes));

    SystemInfo {
        platform: platform(),
        hostname: System::host_name().unwrap_or_default(),
        os_version: System::os_version(),
        kernel_version: System::kernel_version(),
        uptime_secs: uptime,
        cpu: CpuInfo {
            model: cpus.first().map(|c| c.brand().to_string()).unwrap_or_default(),
            cores: System::physical_core_count().unwrap_or(cpus.len()),
            logical_cores: cpus.len(),
            usage_percent: (usage.clamp(0.0, 100.0) * 10.0).round() / 10.0,
            is_high: usage / 100.0 >= CPU_HIGH_WATER,
        },
        cores: cpus
            .iter()
            .enumerate()
            .map(|(i, c)| CoreInfo {
                index: i,
                name: c.brand().to_string(),
                usage_percent: ((c.cpu_usage() as f64).clamp(0.0, 100.0) * 10.0).round() / 10.0,
            })
            .collect(),
        memory: MemoryInfo {
            total_bytes: total_mem,
            used_bytes: used_mem,
            swap_total_bytes: total_swap,
            swap_used_bytes: used_swap,
            is_high: ratio(used_mem, total_mem) >= HIGH_WATER,
        },
        volumes,
        disk: root_disk(),
        high_water: HIGH_WATER,
        cpu_high_water: CPU_HIGH_WATER,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_numbers_are_plausible() {
        let d = root_disk().expect("根卷容量应该读得到");
        assert!(d.total_bytes > 0, "总量不该为 0");
        assert!(d.available_bytes <= d.total_bytes);
        assert!(d.used_bytes <= d.total_bytes);
    }

    #[test]
    fn zero_total_does_not_produce_nan() {
        let d = DiskSpace { total_bytes: 0, used_bytes: 0, available_bytes: 0 };
        assert_eq!(d.used_ratio(), 0.0);
        assert!(!d.is_low());

        let m = MemoryInfo {
            total_bytes: 0,
            used_bytes: 0,
            swap_total_bytes: 0,
            swap_used_bytes: 0,
            is_high: false,
        };
        assert_eq!(m.used_ratio(), 0.0);
    }

    /// 回归:used_ratio / is_low 必须出现在序列化输出里。
    /// 它们曾是普通方法,derive 不序列化,前端磁盘条拿到 undefined 一直显示 0%。
    #[test]
    fn disk_serialization_includes_computed_fields() {
        let d = DiskSpace { total_bytes: 100, used_bytes: 95, available_bytes: 5 };
        let value = serde_json::to_value(&d).expect("DiskSpace 应该可序列化");
        assert_eq!(value["used_ratio"].as_f64(), Some(0.95));
        assert_eq!(value["is_low"].as_bool(), Some(true));
    }

    #[test]
    fn low_disk_flag() {
        let d = DiskSpace { total_bytes: 100, used_bytes: 95, available_bytes: 5 };
        assert!(d.is_low(), "可用不足 10% 应判定为吃紧");
        let d = DiskSpace { total_bytes: 100, used_bytes: 50, available_bytes: 50 };
        assert!(!d.is_low());
    }

    #[test]
    fn collect_returns_sane_snapshot() {
        let info = collect();

        assert!(info.cpu.cores >= 1, "至少一个核");
        assert!(
            (0.0..=100.0).contains(&info.cpu.usage_percent),
            "CPU 使用率必须在 0–100:{}",
            info.cpu.usage_percent
        );
        assert!(info.memory.total_bytes > 0, "总内存不该为 0");
        assert!(info.memory.used_bytes <= info.memory.total_bytes);
        assert!(info.platform.contains("·"));
    }

    /// CPU 采样依赖两次 refresh 之间的间隔。这里验证它不会给出越界或 NaN 的值 ——
    /// 采样写错最常见的表现就是 -0 或 >100。
    #[test]
    fn cpu_usage_is_finite_and_bounded() {
        for _ in 0..3 {
            let info = collect();
            assert!(info.cpu.usage_percent.is_finite());
            assert!(info.cpu.usage_percent >= 0.0);
            assert!(info.cpu.usage_percent <= 100.0);
        }
    }
}