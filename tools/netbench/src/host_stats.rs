//! Opt-in timings for the in-process benchmark. These are not a dedicated
//! server's resource usage or OS scheduling latency.
use std::time::Instant;

pub const HEADER: [&str; 11] = [
    "core_tick_samples", "core_tick_p95_ms", "core_tick_p99_ms", "core_tick_max_ms",
    "core_tick_over_budget", "process_wall_s", "process_cpu_ms", "process_cpu_pct_one_core",
    "process_rss_start_mib", "process_rss_sample_peak_mib", "process_rss_end_mib",
];

#[derive(Default)]
pub struct HostStats {
    start: Option<Instant>,
    cpu_start: Option<u64>,
    hz: Option<u64>,
    rss_start: Option<u64>,
    rss_peak: Option<u64>,
    next_rss_sample: u64,
    ticks: Vec<f64>,
    over_budget: u64,
}

pub struct Summary {
    samples: usize,
    p95: Option<f64>,
    p99: Option<f64>,
    max: Option<f64>,
    over_budget: u64,
    wall: f64,
    cpu_ms: Option<f64>,
    rss_start: Option<u64>,
    rss_peak: Option<u64>,
    rss_end: Option<u64>,
}

impl HostStats {
    pub fn start(&mut self, now: u64) {
        *self = Self::default();
        self.hz = clock_hz();
        self.rss_start = rss_kib();
        self.rss_peak = self.rss_start;
        self.cpu_start = cpu_ticks();
        self.next_rss_sample = now.saturating_add(250);
        self.start = Some(Instant::now());
    }

    pub fn record_tick(&mut self, elapsed_ms: f64, tick_hz: u64) {
        if self.start.is_none() { return; }
        self.ticks.push(elapsed_ms);
        if elapsed_ms > 1000.0 / tick_hz.max(1) as f64 {
            self.over_budget += 1;
        }
    }

    pub fn sample(&mut self, now: u64) {
        if self.start.is_some() && now >= self.next_rss_sample {
            self.rss_peak = self.rss_peak.max(rss_kib());
            self.next_rss_sample = now.saturating_add(250);
        }
    }

    pub fn finish(&mut self) -> Option<Summary> {
        let wall = self.start.take()?.elapsed().as_secs_f64();
        let end = cpu_ticks();
        let cpu_ms = self.cpu_start.zip(end).zip(self.hz).and_then(|((a, b), hz)| {
            b.checked_sub(a).map(|d| d as f64 * 1000.0 / hz as f64)
        });
        let rss_end = rss_kib();
        self.rss_peak = self.rss_peak.max(rss_end);
        self.ticks.sort_by(f64::total_cmp);
        Some(Summary {
            samples: self.ticks.len(),
            p95: percentile(&self.ticks, 95),
            p99: percentile(&self.ticks, 99),
            max: self.ticks.last().copied(),
            over_budget: self.over_budget,
            wall,
            cpu_ms,
            rss_start: self.rss_start,
            rss_peak: self.rss_peak,
            rss_end,
        })
    }
}

fn percentile(sorted: &[f64], pct: usize) -> Option<f64> {
    if sorted.is_empty() { return None; }
    // nearest rank, non-interpolated, including the highest observation
    sorted.get((pct * sorted.len()).div_ceil(100).saturating_sub(1)).copied()
}

fn fmt(v: Option<f64>) -> String {
    v.filter(|x| x.is_finite()).map_or_else(|| "NA".into(), |x| format!("{x:.3}"))
}

impl Summary {
    pub fn cells(&self) -> Vec<String> {
        let mib = |n: Option<u64>| n.map(|k| k as f64 / 1024.0);
        vec![
            self.samples.to_string(), fmt(self.p95), fmt(self.p99), fmt(self.max),
            self.over_budget.to_string(), fmt(Some(self.wall)), fmt(self.cpu_ms),
            fmt(self.cpu_ms.filter(|_| self.wall > 0.0).map(|ms| ms / (self.wall * 10.0))),
            fmt(mib(self.rss_start)), fmt(mib(self.rss_peak)), fmt(mib(self.rss_end)),
        ]
    }
}

// Linux exposes total process user+system CPU ticks (not solely Core), and
// the resident set in KiB. Unavailable fields remain NA on other systems.
#[cfg(any(target_os = "linux", test))]
fn parse_cpu_ticks(stat: &str) -> Option<u64> {
    // The comm field may contain spaces and closing parentheses.
    let fields: Vec<_> = stat.get(stat.rfind(')')? + 1..)?.split_whitespace().collect();
    fields.get(11)?.parse::<u64>().ok()?.checked_add(fields.get(12)?.parse().ok()?)
}

#[cfg(any(target_os = "linux", test))]
fn parse_rss(status: &str) -> Option<u64> {
    let mut fields = status.lines().find_map(|s| s.strip_prefix("VmRSS:"))?.split_whitespace();
    let kib = fields.next()?.parse().ok()?;
    if fields.next()? != "kB" { return None; }
    Some(kib)
}

#[cfg(target_os = "linux")]
fn cpu_ticks() -> Option<u64> {
    parse_cpu_ticks(&std::fs::read_to_string("/proc/self/stat").ok()?)
}
#[cfg(not(target_os = "linux"))]
fn cpu_ticks() -> Option<u64> { None }

#[cfg(target_os = "linux")]
fn rss_kib() -> Option<u64> {
    parse_rss(&std::fs::read_to_string("/proc/self/status").ok()?)
}
#[cfg(not(target_os = "linux"))]
fn rss_kib() -> Option<u64> { None }

#[cfg(target_os = "linux")]
fn clock_hz() -> Option<u64> {
    let out = std::process::Command::new("getconf").arg("CLK_TCK").output().ok()?;
    if !out.status.success() { return None; }
    std::str::from_utf8(&out.stdout).ok()?.trim().parse::<u64>().ok().filter(|v| *v > 0)
}
#[cfg(not(target_os = "linux"))]
fn clock_hz() -> Option<u64> { None }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cpu_parser_and_memory_units() {
        assert_eq!(parse_cpu_ticks("42 (a b)c) R 0 0 0 0 0 0 0 0 0 0 123 45 0"), Some(168));
        assert_eq!(parse_cpu_ticks("42 (nope) R x"), None);
        assert_eq!(parse_rss("VmSize: 120 kB\nVmRSS: 4096 kB\n"), Some(4096));
        assert_eq!(parse_rss("VmRSS: 4096 bytes"), None);
    }
    #[test]
    fn percentile_and_budget_are_measured_only_between_start_and_finish() {
        let mut s = HostStats::default();
        s.record_tick(100.0, 20);
        s.start(10_000);
        for i in 1..=100 { s.record_tick(i as f64, 20); }
        let r = s.finish().unwrap();
        assert_eq!((r.samples, r.p95, r.p99, r.max, r.over_budget), (100, Some(95.0), Some(99.0), Some(100.0), 50));
        s.record_tick(100.0, 20);
        assert!(s.finish().is_none());
        assert_eq!(r.cells().len(), HEADER.len());
        assert_eq!(percentile(&[], 99), None);
    }
}
