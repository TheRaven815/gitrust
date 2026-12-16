//! Performance budget definitions and zero-`unsafe` process telemetry helpers.

use std::time::Duration;

/// Formal release performance budgets for `GitRust`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerformanceBudgets {
    /// Cold window/core bootstrap to first interactive frame (`< 400 ms`).
    pub cold_startup_ms: u64,
    /// Idle resident set size (RSS) ceiling in MiB (`< 90 MB`).
    pub idle_rss_mb: u64,
    /// First-frame raw diff parse for 15,000+ line multi-hunk diff (`< 80 ms`).
    pub large_diff_first_frame_ms: u64,
    /// Background `syntect` highlight completion on 15,000+ line diff (`< 100 ms`).
    pub large_diff_highlight_ms: u64,
    /// 30+ multi-commit combined diff calculation target (`< 30 ms` in release).
    pub multi_commit_30_ms: u64,
    /// 8+ repository group SQLite registry open & hydration (`< 10 ms` in release).
    pub sqlite_group_open_ms: u64,
    /// Maximum acceptable main-thread dispatch time for concurrent background tasks (`~0 ms`).
    pub ui_dispatch_blocking_ms: u64,
}

impl Default for PerformanceBudgets {
    fn default() -> Self {
        Self::RELEASE
    }
}

impl PerformanceBudgets {
    /// Canonical production release budgets.
    pub const RELEASE: Self = Self {
        cold_startup_ms: 400,
        idle_rss_mb: 90,
        large_diff_first_frame_ms: 80,
        large_diff_highlight_ms: 100,
        multi_commit_30_ms: 30,
        sqlite_group_open_ms: 10,
        ui_dispatch_blocking_ms: 5,
    };

    /// Evaluates whether a measured duration met `budget_ms` (accounting for debug vs release
    /// builds cleanly when `allow_debug_headroom` is enabled).
    pub fn meets_latency(elapsed: Duration, budget_ms: u64, allow_debug_headroom: bool) -> bool {
        let effective_ms = if cfg!(debug_assertions) && allow_debug_headroom {
            budget_ms.saturating_mul(4)
        } else {
            budget_ms
        };
        elapsed.as_millis() as u64 <= effective_ms
    }
}

/// Measures the current process's Resident Set Size (RSS) in bytes without using any `unsafe` FFI.
///
/// Intended strictly for startup diagnostics and automated performance budget tests.
pub fn current_process_rss_bytes() -> Option<u64> {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                let kb = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                return Some(kb * 1024);
            }
        }
        None
    }

    #[cfg(target_os = "macos")]
    {
        use std::process::Command;
        let pid = std::process::id().to_string();
        let out = Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let kb = String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .ok()?;
        Some(kb * 1024)
    }

    #[cfg(windows)]
    {
        use crate::platform::configure_background_command;
        use std::process::{Command, Stdio};

        let pid = std::process::id();
        let mut cmd = Command::new("tasklist");
        cmd.args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_background_command(&mut cmd);
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        parse_windows_tasklist_csv_rss_bytes(&stdout)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        None
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_windows_tasklist_csv_rss_bytes(stdout: &str) -> Option<u64> {
    let line = stdout.lines().map(str::trim).find(|l| !l.is_empty())?;
    // CSV columns: "Image Name","PID","Session Name","Session#","Mem Usage" (e.g. "18,432 K").
    // Split on `","` so locale thousands-separator commas inside `"Mem Usage"` are preserved.
    let inner = line.strip_prefix('"')?.strip_suffix('"')?;
    let mut cols = inner.rsplit("\",\"");
    let mem_col = cols.next()?;
    if cols.count() < 4 {
        return None;
    }
    let digits: String = mem_col.chars().filter(char::is_ascii_digit).collect();
    let kb = digits.parse::<u64>().ok()?;
    kb.checked_mul(1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rss_telemetry_reports_sane_footprint() {
        if let Some(bytes) = current_process_rss_bytes() {
            let mb = bytes / (1024 * 1024);
            assert!(bytes > 0);
            assert!(mb < 512, "unexpectedly high test process RSS: {mb} MB");
        }
    }

    #[test]
    fn windows_tasklist_csv_parser_handles_commas_dots_and_nbsp_separators() {
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "\"gitrust.exe\",\"1234\",\"Console\",\"1\",\"18,432 K\"\r\n"
            ),
            Some(18_432 * 1024)
        );
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "\"gitrust.exe\",\"1234\",\"Console\",\"1\",\"18,000 K\"\r\n"
            ),
            Some(18_000 * 1024)
        );
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "\"gitrust.exe\",\"1234\",\"Console\",\"1\",\"1,234,567 K\"\r\n"
            ),
            Some(1_234_567 * 1024)
        );
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "\"gitrust.exe\",\"1234\",\"Console\",\"1\",\"18.432 K\"\r\n"
            ),
            Some(18_432 * 1024)
        );
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "\"gitrust.exe\",\"1234\",\"Console\",\"1\",\"18\u{a0}432 Ko\"\r\n"
            ),
            Some(18_432 * 1024)
        );
        assert_eq!(
            parse_windows_tasklist_csv_rss_bytes(
                "INFO: No tasks are running which match the specified criteria.\r\n"
            ),
            None
        );
    }
}
