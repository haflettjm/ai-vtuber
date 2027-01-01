//! Readings of the machine for the console's performance view. Reads /proc and /sys only.
use serde_json::{json, Value};
use std::{fs, path::PathBuf, sync::Mutex};

/// Load of this computer, for the console. It keeps the last reading, since use of the processor is
/// the difference between two, and caches percentages across concurrent polls inside 25 ticks (~250 ms).
#[derive(Default)]
pub struct Machine {
    last: Mutex<Option<Sample>>,
}

#[derive(Clone, Copy)]
// In clock ticks since the start: `busy` and `total` for the computer, `own` for Nova.
struct Ticks { busy: u64, total: u64, own: u64 }

#[derive(Clone, Copy)]
struct Sample { ticks: Ticks, cpu: Option<f64>, own: Option<f64> }

fn number(path: PathBuf) -> Option<u64> { fs::read_to_string(path).ok()?.trim().parse().ok() }

fn cpu_ticks(stat: &str) -> Option<(u64, u64)> {
    // user nice system idle iowait irq softirq steal
    let v: Vec<u64> = stat.lines().next()?.strip_prefix("cpu ")?.split_whitespace().take(8).filter_map(|x| x.parse().ok()).collect();
    if v.len() < 8 { return None; }
    let total = v.iter().sum::<u64>();
    Some((total - v[3] - v[4], total))
}

fn own_ticks(stat: &str) -> Option<u64> {
    // The name can hold spaces, so count fields from the closing bracket.
    let f: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
    Some(f.get(11)?.parse::<u64>().ok()? + f.get(12)?.parse::<u64>().ok()?)
}

fn kb(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix(key)?.split_whitespace().next()?.parse::<u64>().ok()).map(|n| n * 1024)
}

impl Machine {
    /// A reading as JSON. `nova_cpu_pct` is 100 for one full core. Values that cannot be read are
    /// null, as the processor ones are the first time.
    pub fn read(&self) -> Value {
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
        let now = fs::read_to_string("/proc/stat").ok().as_deref().and_then(cpu_ticks)
            .zip(fs::read_to_string("/proc/self/stat").ok().as_deref().and_then(own_ticks))
            .map(|((busy, total), own)| Ticks { busy, total, own });
        let (cpu, own) = {
            let mut last = self.last.lock().unwrap();
            match (*last, now) {
                (Some(prev), Some(curr)) if curr.total.saturating_sub(prev.ticks.total) >= 25 => {
                    let span = (curr.total - prev.ticks.total) as f64;
                    let c = Some(100.0 * curr.busy.saturating_sub(prev.ticks.busy) as f64 / span);
                    let o = Some(100.0 * cores * curr.own.saturating_sub(prev.ticks.own) as f64 / span);
                    *last = Some(Sample { ticks: curr, cpu: c, own: o });
                    (c, o)
                }
                (Some(prev), Some(_)) => (prev.cpu, prev.own),
                (None, Some(curr)) => {
                    *last = Some(Sample { ticks: curr, cpu: None, own: None });
                    (None, None)
                }
                _ => (None, None),
            }
        };
        let mem = fs::read_to_string("/proc/meminfo").unwrap_or_default();
        let status = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let total = kb(&mem, "MemTotal:");
        let threads = status
            .lines()
            .find_map(|l| l.strip_prefix("Threads:")?.trim().parse::<u64>().ok());
        let open_fds = fs::read_dir("/proc/self/fd").ok().map(|d| d.count() as u64);
        json!({
            "cpu_pct": cpu, "nova_cpu_pct": own, "cores": cores,
            "ram_used": total.zip(kb(&mem, "MemAvailable:")).map(|(t, a)| t.saturating_sub(a)), "ram_total": total,
            "nova_ram": kb(&status, "VmRSS:"),
            "threads": threads,
            "open_fds": open_fds,
            "gpu": gpu(),
        })
    }
}

/// The card with the most memory, for drivers that report it here (AMD). None otherwise.
fn gpu() -> Option<Value> {
    fs::read_dir("/sys/class/drm").ok()?.flatten().map(|e| e.path().join("device"))
        .filter_map(|d| {
            let total = number(d.join("mem_info_vram_total"))?;
            Some((total, json!({ "busy_pct": number(d.join("gpu_busy_percent")),
                "vram_used": number(d.join("mem_info_vram_used")), "vram_total": total })))
        })
        .max_by_key(|(total, _)| *total).map(|(_, v)| v)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ticks_from_proc_lines() {
        assert_eq!(cpu_ticks("cpu  10 1 5 80 4 0 0 0 0 0\ncpu0 1 1"), Some((16, 100)));
        assert_eq!(cpu_ticks("nonsense"), None);
        assert_eq!(own_ticks("12 (nova (x) y) S 1 1 1 0 -1 0 0 0 0 0 70 30 0 0"), Some(100));
        assert_eq!(kb("MemTotal:  2 kB\n", "MemTotal:"), Some(2048));
        let m = Machine::default();
        assert!(m.read()["cpu_pct"].is_null(), "one reading has nothing to compare with");
        assert!(m.read()["ram_total"].as_u64().unwrap() > 0);
    }
}
