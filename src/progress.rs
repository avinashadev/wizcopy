//! One-line progress display.
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub fn show(bytes: impl Fn() -> u64, total: u64, start: Instant, finished: &AtomicBool) {
    while !finished.load(Ordering::Relaxed) {
        eprint!("\r\x1b[K{}", line(bytes(), total, start.elapsed()));
        let _ = std::io::stderr().flush();
        std::thread::sleep(Duration::from_millis(100));
    }
    eprint!("\r\x1b[K");
}

fn line(done: u64, total: u64, elapsed: Duration) -> String {
    let (d, t) = (done as f64, total as f64);
    let rate = d / elapsed.as_secs_f64().max(1e-9);
    let left = if done == 0 {
        "--:--".into()
    } else {
        let s = ((t - d).max(0.0) / rate).ceil() as u64;
        format!("{}:{:02}", s / 60, s % 60)
    };
    format!(
        "{:5.1}%  {:.2}/{:.2} GB  {:.0} MB/s  {left} left",
        100.0 * d / t.max(1.0),
        d / 1e9,
        t / 1e9,
        rate / 1e6
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_shows_rate_and_time_left() {
        let got = line(1_000_000_000, 41_000_000_000, Duration::from_millis(2500));
        assert_eq!(got, "  2.4%  1.00/41.00 GB  400 MB/s  1:40 left");
        assert!(line(0, 0, Duration::ZERO).contains("--:-- left"));
    }
}
