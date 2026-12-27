use std::process::Command;

#[test]
fn mixed_report_requires_all_29_bots_and_their_cars() {
    let out = Command::new(env!("CARGO_BIN_EXE_vimp-netbench"))
        .args(["--synctest", "mixed", "--players", "29", "--secs", "1", "--profile", "lan", "--phase0", "--csv"])
        .output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    let row: Vec<_> = lines[1].split(',').collect();
    assert_eq!(&row[..7], &["Mixed", "lan", "1", "29", "29", "13", "1"]);
    assert!(row[12].parse::<u64>().unwrap() > 0);
}

#[test]
fn host_stats_are_opt_in_and_cover_only_measured_ticks() {
    let bench = env!("CARGO_BIN_EXE_vimp-netbench");
    let base = ["--players", "4", "--secs", "1", "--tick", "20", "--profile", "lan", "--phase0", "--csv"];
    let plain = Command::new(bench).args(base).output().unwrap();
    assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
    let enabled = Command::new(bench).args(base).arg("--host-stats").output().unwrap();
    assert!(enabled.status.success(), "{}", String::from_utf8_lossy(&enabled.stderr));
    let plain = String::from_utf8(plain.stdout).unwrap();
    let enabled = String::from_utf8(enabled.stdout).unwrap();
    let a: Vec<_> = plain.lines().collect();
    let b: Vec<_> = enabled.lines().collect();
    assert_eq!(a.len(), 2);
    assert_eq!(b.len(), 2);
    let old: Vec<_> = a[0].split(',').collect();
    let new: Vec<_> = b[0].split(',').collect();
    assert_eq!(&new[..old.len()], old.as_slice());
    assert_eq!(new.len() - old.len(), 11);
    let row: Vec<_> = b[1].split(',').collect();
    assert_eq!(row.len(), new.len());
    let col = |name| row[new.iter().position(|&x| x == name).unwrap()];
    assert_eq!(col("core_tick_samples"), "20"); // excludes warmup and late join
    assert!(col("core_tick_p99_ms").parse::<f64>().unwrap() >= col("core_tick_p95_ms").parse::<f64>().unwrap());
    assert!(col("core_tick_max_ms").parse::<f64>().unwrap() >= col("core_tick_p99_ms").parse::<f64>().unwrap());
    assert!(col("process_wall_s").parse::<f64>().unwrap() >= 0.0);
    assert!(col("core_tick_over_budget").parse::<u64>().unwrap() <= 20);
    // Unsupported platforms/containers must say NA, not an invented zero.
    if let (Ok(start), Ok(peak), Ok(end)) = (
        col("process_rss_start_mib").parse::<f64>(),
        col("process_rss_sample_peak_mib").parse::<f64>(),
        col("process_rss_end_mib").parse::<f64>(),
    ) { assert!(peak >= start && peak >= end); }
}

#[test]
fn synctest_host_stats_and_unsupported_mixed_mode() {
    let bench = env!("CARGO_BIN_EXE_vimp-netbench");
    let output = Command::new(bench)
        .args(["--synctest", "mixed", "--players", "29", "--secs", "1", "--profile", "lan", "--phase0", "--csv", "--host-stats"])
        .output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).unwrap();
    let mut lines = text.lines();
    let head: Vec<_> = lines.next().unwrap().split(',').collect();
    let cells: Vec<_> = lines.next().unwrap().split(',').collect();
    assert_eq!(head.len(), cells.len());
    assert_eq!(&cells[..7], &["Mixed", "lan", "1", "29", "29", "13", "1"]);
    assert_eq!(cells[head.iter().position(|&h| h == "core_tick_samples").unwrap()], "20");
    assert!(lines.next().is_none());
    let bad = Command::new(bench).args(["--pings", "30,100", "--host-stats"]).output().unwrap();
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--host-stats requires"));
}

#[test]
fn asymmetric_lines_keep_equal_rtt_classes_distinct() {
    let bench = env!("CARGO_BIN_EXE_vimp-netbench");
    let args = ["--links", "20:80,50:50,80:20", "--players", "12", "--secs", "2", "--seed", "2", "--loss-pct", "0", "--jitter-pct", "0", "--csv"];
    let out = Command::new(bench).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let txt = String::from_utf8(out.stdout).unwrap();
    assert!(txt.contains("drawn_up:down_ms,watching_up:down_ms"));
    for left in ["20:80", "50:50", "80:20"] {
        for right in ["20:80", "50:50", "80:20"] {
            assert!(txt.contains(&format!(",{left},{right},")));
        }
    }
    let repeat = Command::new(bench).args(args).output().unwrap();
    assert_eq!(out.status, repeat.status);
    assert_eq!(txt.as_bytes(), repeat.stdout.as_slice());
    let invalid = Command::new(bench).args(["--pings", "100", "--links", "20:80"]).output().unwrap();
    assert!(!invalid.status.success());
    let invalid = Command::new(bench).args(["--links", "1001:0"]).output().unwrap();
    assert!(!invalid.status.success());
}
