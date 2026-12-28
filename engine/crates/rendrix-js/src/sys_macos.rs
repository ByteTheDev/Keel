//! The numbers behind `rendrix.sys` on macOS, from sysctl, Mach and `getifaddrs`.

use serde_json::{json, Value};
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

pub fn uptime_seconds() -> Option<f64> {
    let boot: libc::timeval = sysctl("kern.boottime")?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((now.as_secs_f64() - boot.tv_sec as f64 - boot.tv_usec as f64 / 1e6).max(0.0))
}

pub fn load_average() -> Option<Vec<f64>> {
    let mut load = [0f64; 3];
    // SAFETY: `load` has room for the three values asked for.
    (unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == 3).then(|| load.to_vec())
}

/// Idle and total CPU ticks since boot, over all cores.
#[allow(deprecated)] // libc points to the mach2 crate for `mach_host_self`.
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

/// The host port. Every `mach_host_self` call takes another reference, so ask once.
#[allow(deprecated)]
fn host() -> libc::mach_port_t {
    static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
    // SAFETY: no arguments, always succeeds.
    *HOST.get_or_init(|| unsafe { libc::mach_host_self() })
}

#[derive(Default)]
pub struct Memory {
    pub total: Option<u64>,
    pub free: Option<u64>,
    pub available: Option<u64>,
    pub swap_total: Option<u64>,
    pub swap_free: Option<u64>,
    pub rss: Option<u64>,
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
        let mut task: libc::proc_taskinfo = zeroed();
        let size = size_of::<libc::proc_taskinfo>() as i32;
        if libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, (&mut task as *mut libc::proc_taskinfo).cast(), size) == size {
            m.rss = Some(task.pti_resident_size);
        }
    }
    m
}

pub fn battery() -> Option<Value> {
    let out = std::process::Command::new("/usr/bin/pmset").args(["-g", "batt"]).stdin(std::process::Stdio::null()).output().ok()?;
    parse_battery(&String::from_utf8_lossy(&out.stdout))
}

/// `pmset -g batt` prints ` -InternalBattery-0 (id=1234)	85%; charging; 1:02 remaining present: true`.
fn parse_battery(text: &str) -> Option<Value> {
    let line = text.lines().find(|l| l.contains("InternalBattery"))?;
    let mut parts = line.split('\t').nth(1)?.split(';').map(str::trim);
    let percent: f64 = parts.next()?.strip_suffix('%')?.parse().ok()?;
    let status = parts.next()?;
    let charging = matches!(status, "charging" | "charged" | "finishing charge");
    Some(json!({ "present": true, "percent": percent, "charging": charging, "status": status }))
}

/// The network interfaces, and whether one of them has an address that reaches beyond the link.
pub fn network() -> (Vec<Value>, bool) {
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
                    out.push(json!({
                        "name": CStr::from_ptr(i.ifa_name).to_string_lossy(),
                        "state": if up { "up" } else { "down" },
                        "loopback": has(libc::IFF_LOOPBACK),
                        // 32-bit counters: they start over every 4 GB.
                        "rxBytes": data.map_or(0, |d| d.ifi_ibytes),
                        "txBytes": data.map_or(0, |d| d.ifi_obytes),
                    }));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_system_reports_plausible_numbers() {
        assert!(hostname().is_some() && kernel_version().is_some() && cpu_model().is_some());
        assert!(uptime_seconds().unwrap() > 1.0);
        assert_eq!(load_average().unwrap().len(), 3);
        let (idle, total) = cpu_ticks().unwrap();
        assert!(idle > 0 && idle < total);
        let m = memory();
        let total = m.total.unwrap();
        assert!(total > 1 << 30 && m.free.unwrap() <= m.available.unwrap() && m.available.unwrap() < total);
        assert!((1 << 20..total).contains(&m.rss.unwrap()));
        assert!(network().0.iter().any(|i| i["name"] == "lo0" && i["loopback"] == true && i["state"] == "up"));
    }

    #[test]
    fn battery_lines_are_understood() {
        let text = |s: &str| format!("Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t{s} present: true\n");
        let b = parse_battery(&text("85%; charging; 1:02 remaining")).unwrap();
        assert_eq!((b["percent"].as_f64(), b["charging"].as_bool()), (Some(85.0), Some(true)));
        assert_eq!(parse_battery(&text("40%; discharging; (no estimate)")).unwrap()["charging"], false);
        assert_eq!(parse_battery(&text("80%; AC attached; not charging")).unwrap()["charging"], false);
        assert!(parse_battery("Now drawing from 'AC Power'\n").is_none());
    }
}
