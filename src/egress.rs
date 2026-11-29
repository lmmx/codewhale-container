use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Format current UTC wall-clock time as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`)
/// using Howard Hinnant's civil-from-days algorithm (zero external crates).
pub fn utc_timestamp_now() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_utc(secs)
}

pub fn format_utc(epoch_secs: u64) -> String {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}Z")
}

/// Render a single-line structured header for the append-only egress audit log.
pub fn session_header(
    timestamp: &str,
    run_id: &str,
    network_mode: &str,
    auth_mode: &str,
    workspace: &Path,
) -> String {
    format!(
        "=== {timestamp} run={run_id} net={network_mode} auth={auth_mode} dir={} ===",
        workspace.display()
    )
}

/// Append a completed session's Squid + optional git-gateway logs to `egress.log`.
pub fn append_session_log(
    log_path: &Path,
    header: &str,
    proxy_logs: &str,
    gitgw_logs: Option<&str>,
) -> Result<(), String> {
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create log dir '{}': {e}", parent.display()))?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .map_err(|e| format!("failed to open egress log '{}': {e}", log_path.display()))?;

    writeln!(f, "{header}").map_err(|e| format!("failed writing egress header: {e}"))?;
    if !proxy_logs.trim().is_empty() {
        writeln!(f, "{}", proxy_logs.trim_end())
            .map_err(|e| format!("failed writing proxy logs: {e}"))?;
    }
    if let Some(gw) = gitgw_logs {
        if !gw.trim().is_empty() {
            writeln!(f, "--- git-gateway ---")
                .map_err(|e| format!("failed writing git-gateway separator: {e}"))?;
            writeln!(f, "{}", gw.trim_end())
                .map_err(|e| format!("failed writing git-gateway logs: {e}"))?;
        }
    }
    writeln!(f).map_err(|e| format!("failed writing trailing newline: {e}"))?;
    Ok(())
}

/// Count destinations in squid's native access log: one `(host, verdict)`
/// per distinct pair, with how often it occurred, most frequent first.
///
/// Field 4 is `RESULT/STATUS` and field 7 the URL; a CONNECT's URL is
/// `host:port`, any other request's is a full URL.
pub fn tally_destinations(squid_log: &str) -> Vec<(String, String, usize)> {
    let mut counts: std::collections::BTreeMap<(String, String), usize> = Default::default();
    for line in squid_log.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 7 || !f[0].contains('.') || f[0].parse::<f64>().is_err() {
            continue;
        }
        let verdict = if f[3].contains("DENIED") {
            "denied"
        } else {
            "allowed"
        };
        let url = f[6];
        let host = url
            .split("://")
            .nth(1)
            .unwrap_or(url)
            .split(['/', '?'])
            .next()
            .unwrap_or(url);
        let host = host.rsplit_once(':').map_or(host, |(h, _)| h).to_string();
        if host.is_empty() || host == "-" {
            continue;
        }
        *counts.entry((host, verdict.to_string())).or_default() += 1;
    }
    let mut out: Vec<_> = counts.into_iter().map(|((h, v), n)| (h, v, n)).collect();
    out.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn tallies_connect_and_accel_lines() {
        let log = "\
1795948395.655      0 10.89.0.4 TCP_DENIED/403 3804 CONNECT example.com:443 - HIER_NONE/- text/html
1795948395.700     12 10.89.0.4 TCP_TUNNEL/200 900 CONNECT registry.npmjs.org:443 - HIER_DIRECT/1.2.3.4 -
1795948395.701     12 10.89.0.4 TCP_TUNNEL/200 900 CONNECT registry.npmjs.org:443 - HIER_DIRECT/1.2.3.4 -
1795948396.000     30 10.89.0.4 TCP_MISS/200 120 POST https://api.deepseek.com/v1/chat/completions - FIRSTUP_PARENT/cwc_deepseek_api application/json
2026/11/29 10:33:03| Accepting HTTP Socket connections
";
        let t = super::tally_destinations(log);
        assert_eq!(t[0], ("registry.npmjs.org".into(), "allowed".into(), 2));
        assert!(t.contains(&("example.com".into(), "denied".into(), 1)));
        assert!(t.contains(&("api.deepseek.com".into(), "allowed".into(), 1)));
        assert_eq!(t.len(), 3);
    }

    use super::*;

    #[test]
    fn formats_known_utc_timestamps() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_795_705_200), "2026-11-26T15:00:00Z");
    }

    #[test]
    fn header_has_stable_fields() {
        let h = session_header(
            "2026-11-26T15:00:00Z",
            "cwc-deadbeef",
            "restricted",
            "broker",
            Path::new("/tmp/repo"),
        );
        assert_eq!(
            h,
            "=== 2026-11-26T15:00:00Z run=cwc-deadbeef net=restricted auth=broker dir=/tmp/repo ==="
        );
    }
}
