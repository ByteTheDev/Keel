//! Memory, processor, battery, disk and network figures. What a platform does not say is `-2`.

use crate::*;

const UNKNOWN: i64 = -2;

#[derive(Default)]
struct Memory {
    total: Option<u64>,
    free: Option<u64>,
    available: Option<u64>,
    swap_total: Option<u64>,
    swap_free: Option<u64>,
    resident: Option<u64>,
}

struct Interface {
    name: String,
    up: bool,
    loopback: bool,
    received: u64,
    sent: u64,
}

struct Battery {
    percent: i64,
    charging: bool,
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod platform {
    use super::*;
    use std::ffi::{CStr, CString};
    use std::mem::{size_of, zeroed};

    /// Read a fixed-size sysctl value.
    fn sysctl<T: Copy>(name: &str) -> Option<T> {
        let name = CString::new(name).ok()?;
        let mut len = size_of::<T>();
        // SAFETY: `value` has room for `len` bytes, and callers pass plain C types, for which any bytes are valid.
        unsafe {
            let mut value: T = zeroed();
            let ok = libc::sysctlbyname(name.as_ptr(), (&mut value as *mut T).cast(), &mut len, std::ptr::null_mut(), 0) == 0;
            (ok && len == size_of::<T>()).then_some(value)
        }
    }

    fn sysctl_string(name: &str) -> Option<String> {
        let name = CString::new(name).ok()?;
        let mut buf = [0u8; 256];
        let mut len = buf.len();
        // SAFETY: the call writes at most `len` bytes into `buf`.
        let ok = unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) } == 0;
        let text = CStr::from_bytes_until_nul(&buf).ok()?.to_str().ok()?;
        (ok && !text.is_empty()).then(|| text.to_string())
    }

    pub fn hostname() -> Option<String> {
        sysctl_string("kern.hostname")
    }

    pub fn kernel_version() -> Option<String> {
        sysctl_string("kern.osrelease")
    }

    pub fn cpu_model() -> Option<String> {
        sysctl_string("machdep.cpu.brand_string")
    }

    pub fn uptime_ms() -> Option<u64> {
        let boot: libc::timeval = sysctl("kern.boottime")?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
        Some((now.as_millis() as u64).saturating_sub(boot.tv_sec as u64 * 1000 + boot.tv_usec as u64 / 1000))
    }

    /// The host port. Every `mach_host_self` call takes another reference, so ask once.
    #[allow(deprecated)] // libc points to the mach2 crate for `mach_host_self`.
    fn host() -> libc::mach_port_t {
        static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        // SAFETY: no arguments, always succeeds.
        *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
    }

    /// Idle and total processor ticks since boot, over all cores.
    pub fn cpu_ticks() -> Option<(u64, u64)> {
        // SAFETY: `info` and `count` describe the structure this flavor fills in.
        let info = unsafe {
            let mut info: libc::host_cpu_load_info = zeroed();
            let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
            let ok = libc::host_statistics64(host(), libc::HOST_CPU_LOAD_INFO, (&mut info as *mut libc::host_cpu_load_info).cast(), &mut count) == libc::KERN_SUCCESS;
            ok.then_some(info)?
        };
        Some((info.cpu_ticks[libc::CPU_STATE_IDLE as usize] as u64, info.cpu_ticks.iter().map(|t| *t as u64).sum()))
    }

    pub fn memory() -> Memory {
        let mut m = Memory { total: sysctl::<u64>("hw.memsize"), ..Memory::default() };
        if let Some(swap) = sysctl::<libc::xsw_usage>("vm.swapusage") {
            (m.swap_total, m.swap_free) = (Some(swap.xsu_total), Some(swap.xsu_avail));
        }
        // SAFETY: each call gets a structure of the size it is told.
        unsafe {
            let page = libc::sysconf(libc::_SC_PAGESIZE).max(0) as u64;
            let mut vm: libc::vm_statistics64 = zeroed();
            let mut count = libc::HOST_VM_INFO64_COUNT;
            if libc::host_statistics64(host(), libc::HOST_VM_INFO64, (&mut vm as *mut libc::vm_statistics64).cast(), &mut count) == libc::KERN_SUCCESS {
                m.free = Some(vm.free_count as u64 * page);
                // Inactive and purgeable pages are given up on demand.
                m.available = Some((vm.free_count as u64 + vm.inactive_count as u64 + vm.purgeable_count as u64) * page);
            }
            // iOS does not offer this.
            #[cfg(target_os = "macos")]
            {
                let mut task: libc::proc_taskinfo = zeroed();
                let size = size_of::<libc::proc_taskinfo>() as i32;
                if libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, (&mut task as *mut libc::proc_taskinfo).cast(), size) == size {
                    m.resident = Some(task.pti_resident_size);
                }
            }
        }
        m
    }

    pub fn battery() -> Option<Battery> {
        let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "batt"]).stdin(std::process::Stdio::null()).output().ok()?;
        parse_battery(&String::from_utf8_lossy(&out.stdout))
    }

    /// `pmset -g batt` prints ` -InternalBattery-0 (id=1234)\t85%; charging; 1:02 remaining present: true`.
    pub(super) fn parse_battery(text: &str) -> Option<Battery> {
        let line = text.lines().find(|l| l.contains("InternalBattery"))?;
        let mut parts = line.split('\t').nth(1)?.split(';').map(str::trim);
        let percent = parts.next()?.strip_suffix('%')?.parse().ok()?;
        let charging = matches!(parts.next()?, "charging" | "charged" | "finishing charge");
        Some(Battery { percent, charging })
    }

    pub fn network() -> (Vec<Interface>, bool) {
        let mut out = Vec::new();
        let mut online = false;
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        // SAFETY: the list stays valid until `freeifaddrs`, and each address is read as its family says.
        unsafe {
            if libc::getifaddrs(&mut list) != 0 {
                return (out, false);
            }
            let mut next = list;
            while let Some(i) = next.as_ref() {
                next = i.ifa_next;
                let Some(addr) = i.ifa_addr.as_ref() else { continue };
                let has = |flag: i32| i.ifa_flags & flag as u32 != 0;
                let up = has(libc::IFF_UP) && has(libc::IFF_RUNNING);
                // Tunnels are up without a network, so they do not count as being online.
                let counts = up && !has(libc::IFF_LOOPBACK) && !has(libc::IFF_POINTOPOINT);
                match addr.sa_family as i32 {
                    libc::AF_LINK => {
                        let data = i.ifa_data.cast::<libc::if_data>().as_ref();
                        out.push(Interface {
                            name: CStr::from_ptr(i.ifa_name).to_string_lossy().into_owned(),
                            up,
                            loopback: has(libc::IFF_LOOPBACK),
                            // 32-bit counters: they start over every 4 GB.
                            received: data.map_or(0, |d| d.ifi_ibytes as u64),
                            sent: data.map_or(0, |d| d.ifi_obytes as u64),
                        });
                    }
                    libc::AF_INET => {
                        let a = i.ifa_addr.cast::<libc::sockaddr_in>().read_unaligned();
                        let ip = std::net::Ipv4Addr::from(u32::from_be(a.sin_addr.s_addr));
                        online |= counts && !ip.is_link_local() && !ip.is_unspecified();
                    }
                    libc::AF_INET6 => {
                        let a = i.ifa_addr.cast::<libc::sockaddr_in6>().read_unaligned();
                        // 2000::/3 is the global range.
                        online |= counts && a.sin6_addr.s6_addr[0] & 0xe0 == 0x20;
                    }
                    _ => {}
                }
            }
            libc::freeifaddrs(list);
        }
        (out, online)
    }
}

/// Linux and Android read `/proc` and `/sys`; anywhere else these find nothing.
#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod platform {
    use super::*;
    use std::fs;

    fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
        fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
    }

    pub fn hostname() -> Option<String> {
        read("/etc/hostname").or_else(|| std::env::var("COMPUTERNAME").ok())
    }

    pub fn kernel_version() -> Option<String> {
        read("/proc/sys/kernel/osrelease")
    }

    pub fn cpu_model() -> Option<String> {
        let text = read("/proc/cpuinfo")?;
        let line = text.lines().find(|l| l.starts_with("model name") || l.starts_with("Hardware"))?;
        line.split_once(':').map(|(_, v)| v.trim().to_string())
    }

    pub fn uptime_ms() -> Option<u64> {
        let seconds: f64 = read("/proc/uptime")?.split_whitespace().next()?.parse().ok()?;
        Some((seconds * 1000.0) as u64)
    }

    pub fn cpu_ticks() -> Option<(u64, u64)> {
        let text = read("/proc/stat")?;
        let nums: Vec<u64> = text.lines().next()?.split_whitespace().skip(1).filter_map(|t| t.parse().ok()).collect();
        (nums.len() >= 4).then(|| (nums[3] + nums.get(4).copied().unwrap_or(0), nums.iter().sum()))
    }

    pub fn memory() -> Memory {
        let mut m = Memory::default();
        let kb = |line: &str| line.split_whitespace().nth(1).and_then(|v| v.parse::<u64>().ok()).map(|k| k * 1024);
        for line in read("/proc/meminfo").unwrap_or_default().lines() {
            let slot = match line.split(':').next() {
                Some("MemTotal") => &mut m.total,
                Some("MemFree") => &mut m.free,
                Some("MemAvailable") => &mut m.available,
                Some("SwapTotal") => &mut m.swap_total,
                Some("SwapFree") => &mut m.swap_free,
                _ => continue,
            };
            *slot = kb(line);
        }
        m.resident = read("/proc/self/status").and_then(|t| t.lines().find(|l| l.starts_with("VmRSS:")).and_then(kb));
        m
    }

    pub fn battery() -> Option<Battery> {
        for entry in fs::read_dir("/sys/class/power_supply").ok()?.flatten() {
            let p = entry.path();
            if read(p.join("type")).is_some_and(|k| k.eq_ignore_ascii_case("battery")) {
                let percent = read(p.join("capacity")).and_then(|s| s.parse().ok())?;
                let status = read(p.join("status")).unwrap_or_default();
                return Some(Battery { percent, charging: status.eq_ignore_ascii_case("charging") || status.eq_ignore_ascii_case("full") });
            }
        }
        None
    }

    pub fn network() -> (Vec<Interface>, bool) {
        let mut out = Vec::new();
        let mut online = false;
        for entry in fs::read_dir("/sys/class/net").into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let p = entry.path();
            let state = read(p.join("operstate")).unwrap_or_default();
            let loopback = name == "lo";
            let up = state == "up" || (loopback && state == "unknown");
            online |= up && !loopback;
            let count = |f: &str| read(p.join(f)).and_then(|s| s.parse().ok()).unwrap_or(0);
            out.push(Interface { received: count("statistics/rx_bytes"), sent: count("statistics/tx_bytes"), name, up, loopback });
        }
        (out, online)
    }
}

fn load_average(which: usize) -> Option<i64> {
    #[cfg(unix)]
    {
        #[cfg(not(target_os = "android"))]
        {
            let mut load = [0f64; 3];
            // SAFETY: `load` has room for the three values asked for.
            (unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == 3).then(|| (load[which] * 1000.0) as i64)
        }
        #[cfg(target_os = "android")]
        {
            let text = std::fs::read_to_string("/proc/loadavg").ok()?;
            text.split_whitespace().nth(which)?.parse::<f64>().ok().map(|v| (v * 1000.0) as i64)
        }
    }
    #[cfg(not(unix))]
    {
        let _ = which;
        None
    }
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast)] // the field widths differ between systems
fn disk(path: &str) -> Result<(u64, u64), String> {
    let c = std::ffi::CString::new(path).map_err(|_| "not a path".to_string())?;
    // SAFETY: `info` is filled in before it is read.
    unsafe {
        let mut info: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut info) != 0 {
            return Err(format!("{path}: {}", std::io::Error::last_os_error()));
        }
        Ok((info.f_blocks as u64 * info.f_frsize as u64, info.f_bavail as u64 * info.f_frsize as u64))
    }
}

#[cfg(not(unix))]
fn disk(_path: &str) -> Result<(u64, u64), String> {
    Err("disk space is not reported on this platform".into())
}

/// `which`: 0 total memory, 1 free, 2 available, 3 swap total, 4 swap free, 5 this process's
/// resident bytes, 6 uptime in ms, 7 idle and 8 total processor ticks, 9 battery percent,
/// 10 battery charging, 11 online, 12 to 14 load averages in thousandths.
#[no_mangle]
pub extern "C" fn keel_machine_number(which: i64) -> i64 {
    number(|| {
        let value = match which {
            0..=5 => {
                let m = platform::memory();
                [m.total, m.free, m.available, m.swap_total, m.swap_free, m.resident][which as usize].map(|v| v as i64)
            }
            6 => platform::uptime_ms().map(|v| v as i64),
            7 => platform::cpu_ticks().map(|t| t.0 as i64),
            8 => platform::cpu_ticks().map(|t| t.1 as i64),
            9 => platform::battery().map(|b| b.percent),
            10 => platform::battery().map(|b| b.charging as i64),
            11 => Some(platform::network().1 as i64),
            12..=14 => load_average(which as usize - 12),
            _ => return Err("unknown figure".into()),
        };
        Ok(value.unwrap_or(UNKNOWN))
    })
}

/// `which`: 0 processor model, 1 host name, 2 kernel version, 3 network interfaces, one per line
/// as name, up, loopback, bytes received and bytes sent, separated by tabs.
#[no_mangle]
pub extern "C" fn keel_machine_text(which: i64) -> i64 {
    bytes(|| {
        let value = match which {
            0 => platform::cpu_model(),
            1 => platform::hostname(),
            2 => platform::kernel_version(),
            3 => Some(platform::network().0.iter().map(|i| format!("{}\t{}\t{}\t{}\t{}", i.name, i.up as u8, i.loopback as u8, i.received, i.sent)).collect::<Vec<_>>().join("\n")),
            _ => return Err("unknown figure".into()),
        };
        Ok(value.unwrap_or_default().into_bytes())
    })
}

/// Bytes on the disk holding `path`: `which` 0 in all, 1 free to this user.
#[no_mangle]
pub unsafe extern "C" fn keel_machine_disk(path: *const c_char, which: i64) -> i64 {
    number(|| {
        let (total, available) = disk(text(path)?)?;
        Ok(if which == 0 { total } else { available } as i64)
    })
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #[test]
    fn battery_lines_are_understood() {
        let parse = |s: &str| super::platform::parse_battery(&format!("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t{s} present: true\n"));
        let b = parse("85%; charging; 1:02 remaining").unwrap();
        assert_eq!((b.percent, b.charging), (85, true));
        assert!(!parse("40%; discharging; (no estimate)").unwrap().charging);
        assert!(!parse("80%; AC attached; not charging").unwrap().charging);
        assert!(super::platform::parse_battery("Now drawing from 'AC Power'\n").is_none());
    }
}
