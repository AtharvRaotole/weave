//! Opt-in per-client-IP token-bucket rate limiting for `weave-mcp --http`.
//!
//! Keying uses the TCP peer [`IpAddr`] only — never spoofable
//! `X-Forwarded-For`. Timing uses [`Instant`] (monotonic). The in-memory
//! table is hard-capped at [`MAX_RATE_LIMIT_BUCKETS`] with stale-then-LRU
//! eviction so an IP-rotation flood cannot OOM the process.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

/// Hard cap on distinct client IPs tracked at once.
pub const MAX_RATE_LIMIT_BUCKETS: usize = 4096;
/// Buckets idle longer than this are preferred eviction candidates.
pub const BUCKET_IDLE: Duration = Duration::from_secs(60);
/// Clamp elapsed refill windows so pathological Instant gaps cannot explode.
const MAX_REFILL_ELAPSED: Duration = Duration::from_secs(3600);

/// Outcome of a single rate-limit check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RateLimitDecision {
    Allow,
    Deny {
        /// `Retry-After` seconds: `ceil` of wait, always ≥ 1.
        retry_after_secs: u64,
    },
}

#[derive(Clone, Debug)]
struct Bucket {
    /// Current token balance in `[0, burst]`.
    tokens: f64,
    /// Last refill / check time (monotonic).
    last: Instant,
    /// Least-recently-seen key for LRU eviction.
    last_seen: Instant,
}

/// Bounded per-IP token bucket.
#[derive(Debug)]
pub struct RateLimiter {
    rps: f64,
    burst: f64,
    buckets: HashMap<IpAddr, Bucket>,
}

impl RateLimiter {
    /// Build a limiter. `rps` and `burst` must be ≥ 1 (validated by callers).
    pub fn new(rps: u32, burst: u32) -> Self {
        let rps = (rps as f64).max(1.0);
        let burst = (burst as f64).max(1.0);
        Self {
            rps,
            burst,
            buckets: HashMap::new(),
        }
    }

    pub fn len(&self) -> usize {
        self.buckets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buckets.is_empty()
    }

    /// Check-and-consume one token for `ip` at wall-clock-independent `now`.
    pub fn check_at(&mut self, ip: IpAddr, now: Instant) -> RateLimitDecision {
        self.evict_if_needed(ip, now);

        let burst = self.burst;
        let rps = self.rps;
        let entry = self.buckets.entry(ip).or_insert_with(|| Bucket {
            tokens: burst,
            last: now,
            last_seen: now,
        });

        refill(entry, now, rps, burst);
        entry.last_seen = now;

        if entry.tokens >= 1.0 {
            entry.tokens = (entry.tokens - 1.0).clamp(0.0, burst);
            entry.last = now;
            RateLimitDecision::Allow
        } else {
            let retry_after_secs = retry_after_secs(entry.tokens, rps);
            entry.last = now;
            RateLimitDecision::Deny { retry_after_secs }
        }
    }

    /// Convenience wrapper around [`Self::check_at`] using [`Instant::now`].
    pub fn check(&mut self, ip: IpAddr) -> RateLimitDecision {
        self.check_at(ip, Instant::now())
    }

    fn evict_if_needed(&mut self, incoming: IpAddr, now: Instant) {
        if self.buckets.contains_key(&incoming) {
            return;
        }
        if self.buckets.len() < MAX_RATE_LIMIT_BUCKETS {
            return;
        }

        // Pass 1: drop stale (idle > 60s) or full (unused capacity) buckets.
        let burst = self.burst;
        self.buckets.retain(|_, b| {
            let idle = now.saturating_duration_since(b.last_seen) <= BUCKET_IDLE;
            let not_full = b.tokens < burst;
            idle && not_full
        });

        if self.buckets.len() < MAX_RATE_LIMIT_BUCKETS {
            return;
        }

        // Pass 2: evict least-recently-seen until there is room.
        while self.buckets.len() >= MAX_RATE_LIMIT_BUCKETS {
            let Some(oldest) = self
                .buckets
                .iter()
                .min_by_key(|(_, b)| b.last_seen)
                .map(|(ip, _)| *ip)
            else {
                break;
            };
            self.buckets.remove(&oldest);
        }
    }
}

fn refill(bucket: &mut Bucket, now: Instant, rps: f64, burst: f64) {
    let elapsed = now.saturating_duration_since(bucket.last);
    let elapsed = if elapsed > MAX_REFILL_ELAPSED {
        MAX_REFILL_ELAPSED
    } else {
        elapsed
    };
    let secs = elapsed.as_secs_f64();
    if !secs.is_finite() || secs <= 0.0 {
        bucket.tokens = bucket.tokens.clamp(0.0, burst);
        return;
    }
    let add = (secs * rps).clamp(0.0, burst);
    if !add.is_finite() {
        bucket.tokens = burst;
        bucket.last = now;
        return;
    }
    let next = (bucket.tokens + add).clamp(0.0, burst);
    bucket.tokens = if next.is_finite() { next } else { burst };
    bucket.last = now;
}

/// `ceil` seconds until one full token is available; always ≥ 1.
pub fn retry_after_secs(tokens: f64, rps: f64) -> u64 {
    let rps = if rps.is_finite() && rps > 0.0 { rps } else { 1.0 };
    let tokens = if tokens.is_finite() {
        tokens.clamp(0.0, rps.max(1.0))
    } else {
        0.0
    };
    let need = (1.0 - tokens).max(0.0);
    let secs = (need / rps).ceil();
    if !secs.is_finite() || secs < 1.0 {
        1
    } else if secs > u64::MAX as f64 {
        u64::MAX
    } else {
        secs as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    fn ip(n: u32) -> IpAddr {
        IpAddr::V4(Ipv4Addr::from(n))
    }

    #[test]
    fn burst_allows_then_denies() {
        let mut lim = RateLimiter::new(1, 3);
        let t0 = Instant::now();
        let client = ip(1);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        match lim.check_at(client, t0) {
            RateLimitDecision::Deny { retry_after_secs } => {
                assert!(retry_after_secs >= 1, "{retry_after_secs}");
            }
            other => panic!("expected Deny, got {other:?}"),
        }
    }

    #[test]
    fn sustained_refill_over_time() {
        let mut lim = RateLimiter::new(10, 1);
        let t0 = Instant::now();
        let client = ip(2);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        assert!(matches!(
            lim.check_at(client, t0),
            RateLimitDecision::Deny { .. }
        ));
        // 100ms at 10 rps → 1 token.
        let t1 = t0 + Duration::from_millis(100);
        assert_eq!(lim.check_at(client, t1), RateLimitDecision::Allow);
    }

    #[test]
    fn retry_after_always_at_least_one() {
        assert_eq!(retry_after_secs(0.0, 1_000_000.0), 1);
        assert_eq!(retry_after_secs(0.9, 10.0), 1);
        assert_eq!(retry_after_secs(0.0, 0.5), 2);
        assert_eq!(retry_after_secs(f64::NAN, 1.0), 1);
        assert_eq!(retry_after_secs(0.0, f64::INFINITY), 1);
    }

    #[test]
    fn monotonic_clock_ignores_wall_jumps() {
        // Instant arithmetic is monotonic; advancing Instant refills, while the
        // limiter never consults SystemTime.
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let client = ip(3);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        assert!(matches!(
            lim.check_at(client, t0),
            RateLimitDecision::Deny { .. }
        ));
        // Same Instant → still denied (no wall-clock cheat).
        assert!(matches!(
            lim.check_at(client, t0),
            RateLimitDecision::Deny { .. }
        ));
        assert_eq!(
            lim.check_at(client, t0 + Duration::from_secs(1)),
            RateLimitDecision::Allow
        );
    }

    #[test]
    fn table_stays_bounded_under_ip_flood() {
        let mut lim = RateLimiter::new(100, 100);
        let t0 = Instant::now();
        for n in 0..(MAX_RATE_LIMIT_BUCKETS as u32 + 500) {
            // Spread last_seen slightly so LRU has a total order.
            let now = t0 + Duration::from_millis(n as u64);
            let _ = lim.check_at(ip(n + 1), now);
            assert!(
                lim.len() <= MAX_RATE_LIMIT_BUCKETS,
                "len {} exceeded cap after {} inserts",
                lim.len(),
                n + 1
            );
        }
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);
    }

    #[test]
    fn stale_buckets_evicted_before_lru() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        // Fill the table.
        for n in 0..MAX_RATE_LIMIT_BUCKETS {
            let _ = lim.check_at(ip(n as u32 + 1), t0);
        }
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);
        // Age every bucket past idle, then insert one more — should not grow.
        let later = t0 + BUCKET_IDLE + Duration::from_secs(1);
        let _ = lim.check_at(ip(9_000_001), later);
        assert!(lim.len() <= MAX_RATE_LIMIT_BUCKETS);
        assert!(lim.buckets.contains_key(&ip(9_000_001)));
    }

    #[test]
    fn ipv6_clients_are_keyed_separately() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let a = IpAddr::V6(Ipv6Addr::LOCALHOST);
        let b = IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0, 0, 2));
        assert_eq!(lim.check_at(a, t0), RateLimitDecision::Allow);
        assert_eq!(lim.check_at(b, t0), RateLimitDecision::Allow);
        assert!(matches!(
            lim.check_at(a, t0),
            RateLimitDecision::Deny { .. }
        ));
    }
}
