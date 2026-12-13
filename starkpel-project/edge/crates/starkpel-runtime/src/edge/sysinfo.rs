//! Host measurements for the agent's telemetry, read without `unsafe` code: `/proc/loadavg`
//! and `/proc/meminfo` on Linux, and `df -P -k` for the disk (POSIX output format). Anything
//! that cannot be read is reported as unknown (`None`), never as zero.

use std::path::Path;
use std::process::Command;

/// One-minute load average divided by the available parallelism, clamped to `0..=1`.
#[must_use]
pub fn cpu_load_ratio() -> Option<f64> {
    let text = std::fs::read_to_string("/proc/loadavg").ok()?;
    let load: f64 = text.split_whitespace().next()?.parse().ok()?;
    let cpus = std::thread::available_parallelism().ok()?.get();
    let cpus = f64::from(u32::try_from(cpus).unwrap_or(u32::MAX));
    Some((load / cpus).clamp(0.0, 1.0))
}

/// `(used, total)` memory in bytes (`MemTotal - MemAvailable`, `MemTotal`).
#[must_use]
pub fn memory() -> Option<(u64, u64)> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let field = |name: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(name))?;
        let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        kib.checked_mul(1024)
    };
    let total = field("MemTotal:")?;
    let available = field("MemAvailable:")?;
    Some((total.saturating_sub(available), total))
}

/// `(total, free)` bytes of the file system that holds `path`.
#[must_use]
pub fn disk(path: &Path) -> Option<(u64, u64)> {
    let out = Command::new("df")
        .arg("-P")
        .arg("-k")
        .arg(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    parse_df(&String::from_utf8_lossy(&out.stdout))
}

fn parse_df(text: &str) -> Option<(u64, u64)> {
    let line = text.lines().nth(1)?;
    let mut fields = line.split_whitespace();
    let _filesystem = fields.next()?;
    let total: u64 = fields.next()?.parse().ok()?;
    let _used = fields.next()?;
    let available: u64 = fields.next()?.parse().ok()?;
    Some((total.checked_mul(1024)?, available.checked_mul(1024)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn df_posix_output_is_parsed() {
        let text = "Filesystem 1024-blocks Used Available Capacity Mounted on\n\
                    /dev/vda 264000000 40000000 224000000 16% /\n";
        assert_eq!(
            parse_df(text),
            Some((264_000_000 * 1024, 224_000_000 * 1024))
        );
        assert_eq!(parse_df("Filesystem\n"), None);
    }
}
