//! What the ping number in the server list actually is.
//!
//! It is the network round trip to the selected endpoint's own TCP port: a
//! `connect()` that completes the handshake or fails. No payload, no TLS, no
//! Xray, no TUN. It says how far away a server is, not how fast the tunnel will
//! be, and it is labelled that way wherever it is shown.
//!
//! A single handshake is a poor measurement: the first one on a cold path pays
//! for the radio waking, ARP and an expired NAT entry, and any one handshake
//! can land on a retransmission. The value shown must not be a lucky minimum,
//! so the first handshake is treated as a warm-up and discarded, several
//! timed handshakes follow, and the **median** of those is reported. The
//! fastest and slowest successful attempts and the share of attempts that
//! failed travel with it, so an unstable network is visible instead of being
//! averaged away.
//!
//! Budgets are enforced for the whole probe: a catalogue refresh never holds
//! the list open, and a dead server reports "not measured" rather than the
//! last good number.

use std::time::Duration;

/// Timed handshakes after the warm-up. Three is enough for a median to mean
/// something and keeps one unreachable endpoint from costing seconds.
const SAMPLES: usize = 3;
/// Once this many timed attempts have failed and nothing succeeded, the
/// endpoint is treated as unavailable instead of burning the whole budget.
const MAX_FAILURES_BEFORE_GIVING_UP: usize = 2;

/// One measured endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Latency {
    /// Median of the successful timed handshakes: the value the UI shows.
    pub median: u32,
    /// Fastest and slowest successful sample, for diagnostics.
    pub min: u32,
    pub max: u32,
    /// Successful timed samples (1..=SAMPLES).
    pub samples: u8,
    /// Timed attempts that failed (connection refused, timeout, dropped).
    pub failed: u8,
}

impl Latency {
    /// Percentage of timed attempts that did not complete, 0..=100.
    pub fn loss_percent(self) -> u8 {
        let total = u32::from(self.samples) + u32::from(self.failed);
        if total == 0 {
            return 0;
        }
        ((u32::from(self.failed) * 100 + total / 2) / total) as u8
    }
}

/// Median of the samples with its range. An even count averages the two middle
/// values, which is the standard median and cannot be pushed down by one fast
/// outlier the way a minimum can.
pub fn summarize(samples: &[u32]) -> Option<(u32, u32, u32)> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    let middle = sorted.len() / 2;
    let median = if sorted.len() % 2 == 0 {
        let sum = u64::from(sorted[middle - 1]) + u64::from(sorted[middle]);
        u32::try_from((sum + 1) / 2).unwrap_or(u32::MAX)
    } else {
        sorted[middle]
    };
    Some((median, sorted[0], sorted[sorted.len() - 1]))
}

/// Resolves the endpoint once, then measures handshakes until the budget runs
/// out. The name is resolved before the clock starts and every returned address
/// is raced inside one attempt, so DNS and an unreachable address family are
/// not charged to the server.
pub async fn probe(host: &str, port: u16, budget: Duration) -> Option<Latency> {
    let deadline = tokio::time::Instant::now() + budget;
    let addrs: Vec<std::net::SocketAddr> = tokio::time::timeout(
        deadline.saturating_duration_since(tokio::time::Instant::now()),
        tokio::net::lookup_host((host, port)),
    )
    .await
    .ok()?
    .ok()?
    .collect();
    if addrs.is_empty() {
        return None;
    }
    // Warm-up: paid for, reported nowhere. Its failure says nothing either —
    // the timed attempts below decide whether the endpoint is reachable.
    if tokio::time::Instant::now() < deadline {
        let _ = race_handshakes(&addrs, deadline).await;
    }
    let mut samples = Vec::with_capacity(SAMPLES);
    let mut failed = 0u8;
    for _ in 0..SAMPLES {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        match race_handshakes(&addrs, deadline).await {
            Some(rtt) => samples.push(rtt),
            None => {
                failed = failed.saturating_add(1);
                if samples.is_empty() && usize::from(failed) >= MAX_FAILURES_BEFORE_GIVING_UP {
                    break;
                }
            }
        }
    }
    let (median, min, max) = summarize(&samples)?;
    Some(Latency {
        median,
        min,
        max,
        samples: u8::try_from(samples.len()).unwrap_or(u8::MAX),
        failed,
    })
}

/// Fastest successful handshake among the endpoint's addresses, bounded by
/// `deadline`. Unfinished attempts are dropped with the task set.
async fn race_handshakes(
    addrs: &[std::net::SocketAddr],
    deadline: tokio::time::Instant,
) -> Option<u32> {
    let mut tasks = tokio::task::JoinSet::new();
    for addr in addrs {
        let addr = *addr;
        tasks.spawn(async move {
            let started = std::time::Instant::now();
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                return None;
            }
            let elapsed = started.elapsed().as_millis();
            Some(u32::try_from(elapsed).unwrap_or(u32::MAX).max(1))
        });
    }
    let mut best: Option<u32> = None;
    let collect = async {
        while let Some(joined) = tasks.join_next().await {
            if let Ok(Some(rtt)) = joined {
                best = Some(best.map_or(rtt, |current: u32| current.min(rtt)));
            }
        }
    };
    let collect_budget = deadline.saturating_duration_since(tokio::time::Instant::now());
    let _ = tokio::time::timeout(collect_budget, collect).await;
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_odd_sample_count_reports_the_middle_value() {
        assert_eq!(summarize(&[40, 10, 30]), Some((30, 10, 40)));
        assert_eq!(summarize(&[7]), Some((7, 7, 7)));
    }

    #[test]
    fn an_even_sample_count_reports_the_average_of_the_middle_pair() {
        assert_eq!(summarize(&[10, 40]), Some((25, 10, 40)));
        assert_eq!(summarize(&[10, 20, 30, 41]), Some((25, 10, 41)));
    }

    #[test]
    fn one_fast_outlier_does_not_become_the_result() {
        // The old code showed the smallest value; the median keeps a lucky
        // handshake from posing as the server's distance.
        let (median, min, max) = summarize(&[15, 300, 320]).expect("summary");
        assert_eq!(median, 300);
        assert_eq!(min, 15);
        assert_eq!(max, 320);
    }

    #[test]
    fn no_samples_means_no_measurement() {
        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn loss_is_reported_as_a_share_of_attempts() {
        let latency = Latency {
            median: 90,
            min: 80,
            max: 90,
            samples: 3,
            failed: 1,
        };
        assert_eq!(latency.loss_percent(), 25);
        let steady = Latency {
            median: 90,
            min: 90,
            max: 90,
            samples: 3,
            failed: 0,
        };
        assert_eq!(steady.loss_percent(), 0);
    }
}
