// SPDX-License-Identifier: GPL-2.0-or-later
//! Memory facts for FR-021 and FR-022: what is available now and whether the system is
//! under memory pressure. The sources are files, so tests give their own.

use std::fs;
use std::path::Path;

/// `MemAvailable` of a `/proc/meminfo` text, in bytes.
pub fn parse_available(text: &str) -> Option<u64> {
    for l in text.lines() {
        if let Some(rest) = l.strip_prefix("MemAvailable:") {
            let kb: u64 = rest.trim().trim_end_matches("kB").trim().parse().ok()?;
            return Some(kb * 1024);
        }
    }
    None
}

pub fn available(path: &Path) -> Option<u64> {
    parse_available(&fs::read_to_string(path).ok()?)
}

/// `some avg10` of a `/proc/pressure/memory` text, in percent.
pub fn parse_psi_some_avg10(text: &str) -> Option<f64> {
    for l in text.lines() {
        if let Some(rest) = l.strip_prefix("some ") {
            for f in rest.split_whitespace() {
                if let Some(v) = f.strip_prefix("avg10=") {
                    return v.parse().ok();
                }
            }
        }
    }
    None
}

pub fn psi(path: &Path) -> Option<f64> {
    parse_psi_some_avg10(&fs::read_to_string(path).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_and_psi() {
        let m = "MemTotal:        3918104 kB\nMemFree:  100 kB\nMemAvailable:    1234567 kB\n";
        assert_eq!(parse_available(m), Some(1234567 * 1024));
        assert_eq!(parse_available("MemTotal: 1 kB\n"), None);
        let p = "some avg10=12.50 avg60=3.00 avg300=1.00 total=123\nfull avg10=1.00 avg60=0.00 avg300=0.00 total=5\n";
        assert_eq!(parse_psi_some_avg10(p), Some(12.5));
        assert_eq!(parse_psi_some_avg10("junk"), None);
    }
}
