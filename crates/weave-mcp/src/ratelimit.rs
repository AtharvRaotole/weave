//! Opt-in per-client-IP token-bucket rate limiting for `weave-mcp --http`.
//!
//! Keying uses the TCP peer address only — never spoofable `X-Forwarded-For`.
//! Addresses are canonicalized (`IpAddr::to_canonical`) and IPv6 is masked to
//! `/64` so a single prefix cannot rotate through `/128` addresses. Timing uses
//! [`Instant`] (monotonic). The in-memory table is hard-capped at
//! [`MAX_RATE_LIMIT_BUCKETS`] with refill-aware stale/batch eviction; actively
//! denying buckets are never evicted (fail closed for new keys when the table
//! is saturated with denials).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

/// Hard cap on distinct rate-limit keys tracked at once.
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
    /// Current token balance in `[0, burst]` as of [`Self::last`].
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
        let key = rate_limit_key(ip);

        if !self.buckets.contains_key(&key) {
            match self.make_room_for_insert(now) {
                Ok(()) => {
                    self.buckets.insert(
                        key,
                        Bucket {
                            tokens: self.burst,
                            last: now,
                            last_seen: now,
                        },
                    );
                }
                Err(()) => {
                    // Table saturated with actively-denying buckets: fail closed
                    // without inserting or resetting any denied key.
                    return RateLimitDecision::Deny {
                        retry_after_secs: 1,
                    };
                }
            }
        }

        let burst = self.burst;
        let rps = self.rps;
        let entry = self
            .buckets
            .get_mut(&key)
            .expect("bucket inserted or already present");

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

    /// Make room for one new key. Returns `Err(())` when every slot holds an
    /// actively denying bucket (do not insert / do not evict denials).
    fn make_room_for_insert(&mut self, now: Instant) -> Result<(), ()> {
        if self.buckets.len() < MAX_RATE_LIMIT_BUCKETS {
            return Ok(());
        }

        let rps = self.rps;
        let burst = self.burst;

        // Pass 1: drop idle (last_seen ≥ 60s) or refill-full buckets.
        self.buckets
            .retain(|_, b| !is_idle_or_full(b, now, rps, burst));

        if self.buckets.len() < MAX_RATE_LIMIT_BUCKETS {
            return Ok(());
        }

        // Pass 2: amortized batch eviction — remove up to 25% of capacity from
        // buckets that are NOT currently denying (refilled ≥ 1), oldest first.
        let target = MAX_RATE_LIMIT_BUCKETS * 3 / 4;
        let mut candidates: Vec<(IpAddr, Instant)> = self
            .buckets
            .iter()
            .filter(|(_, b)| refilled_tokens(b, now, rps, burst) >= 1.0)
            .map(|(ip, b)| (*ip, b.last_seen))
            .collect();
        candidates.sort_by_key(|(_, last_seen)| *last_seen);

        for (ip, _) in candidates {
            if self.buckets.len() <= target {
                break;
            }
            if let Some(b) = self.buckets.get(&ip) {
                if refilled_tokens(b, now, rps, burst) >= 1.0 {
                    self.buckets.remove(&ip);
                }
            }
        }

        if self.buckets.len() < MAX_RATE_LIMIT_BUCKETS {
            Ok(())
        } else {
            Err(())
        }
    }
}

/// Canonical rate-limit key: IPv4-mapped → IPv4; IPv6 masked to `/64`.
pub fn rate_limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            // Zero the Interface Identifier (lower 64 bits).
            let masked = u128::from(v6) & (!0u128 << 64);
            IpAddr::V6(Ipv6Addr::from(masked))
        }
    }
}

fn clamped_elapsed(from: Instant, now: Instant) -> Duration {
    let elapsed = now.saturating_duration_since(from);
    if elapsed > MAX_REFILL_ELAPSED {
        MAX_REFILL_ELAPSED
    } else {
        elapsed
    }
}

fn refilled_tokens(bucket: &Bucket, now: Instant, rps: f64, burst: f64) -> f64 {
    let secs = clamped_elapsed(bucket.last, now).as_secs_f64();
    if !secs.is_finite() || secs <= 0.0 {
        return bucket.tokens.clamp(0.0, burst);
    }
    let add = (secs * rps).clamp(0.0, burst);
    if !add.is_finite() {
        return burst;
    }
    let next = (bucket.tokens + add).clamp(0.0, burst);
    if next.is_finite() {
        next
    } else {
        burst
    }
}

fn is_idle_or_full(bucket: &Bucket, now: Instant, rps: f64, burst: f64) -> bool {
    if now.saturating_duration_since(bucket.last_seen) >= BUCKET_IDLE {
        return true;
    }
    refilled_tokens(bucket, now, rps, burst) >= burst
}

fn refill(bucket: &mut Bucket, now: Instant, rps: f64, burst: f64) {
    let secs = clamped_elapsed(bucket.last, now).as_secs_f64();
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
    use std::net::Ipv4Addr;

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
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let client = ip(3);
        assert_eq!(lim.check_at(client, t0), RateLimitDecision::Allow);
        assert!(matches!(
            lim.check_at(client, t0),
            RateLimitDecision::Deny { .. }
        ));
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
            let now = t0 + Duration::from_millis(n as u64);
            let _ = lim.check_at(ip(n + 1), now);
            assert!(
                lim.len() <= MAX_RATE_LIMIT_BUCKETS,
                "len {} exceeded cap after {} inserts",
                lim.len(),
                n + 1
            );
        }
        assert!(lim.len() <= MAX_RATE_LIMIT_BUCKETS);
    }

    #[test]
    fn stale_buckets_evicted_before_lru() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        for n in 0..MAX_RATE_LIMIT_BUCKETS {
            let _ = lim.check_at(ip(n as u32 + 1), t0);
        }
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);
        let later = t0 + BUCKET_IDLE + Duration::from_secs(1);
        let _ = lim.check_at(ip(9_000_001), later);
        assert!(lim.len() <= MAX_RATE_LIMIT_BUCKETS);
        assert!(lim.buckets.contains_key(&rate_limit_key(ip(9_000_001))));
    }

    #[test]
    fn flood_cannot_reset_actively_denied_ip() {
        // Victim denied (tokens < 1); other slots still have spare tokens so
        // batch eviction can make room — but must never remove the victim.
        let mut lim = RateLimiter::new(10, 10);
        let t0 = Instant::now();
        let victim = ip(1);
        for _ in 0..10 {
            assert_eq!(lim.check_at(victim, t0), RateLimitDecision::Allow);
        }
        assert!(matches!(
            lim.check_at(victim, t0),
            RateLimitDecision::Deny { .. }
        ));

        for n in 2..=MAX_RATE_LIMIT_BUCKETS as u32 {
            assert_eq!(lim.check_at(ip(n), t0), RateLimitDecision::Allow);
        }
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);

        // Keep `now` fixed so victim does not refill mid-flood; eviction still
        // has a stable last_seen order from insertion sequence.
        for n in 0..200u32 {
            let _ = lim.check_at(ip(10_000_000 + n), t0);
            assert!(
                matches!(
                    lim.check_at(victim, t0),
                    RateLimitDecision::Deny { .. }
                ),
                "victim reset after flood step {n}"
            );
            assert!(
                lim.buckets.contains_key(&rate_limit_key(victim)),
                "victim bucket missing after flood step {n}"
            );
        }
    }

    #[test]
    fn saturated_denials_fail_closed_without_evicting() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        for n in 1..=MAX_RATE_LIMIT_BUCKETS as u32 {
            let ip = ip(n);
            assert_eq!(lim.check_at(ip, t0), RateLimitDecision::Allow);
            assert!(matches!(
                lim.check_at(ip, t0),
                RateLimitDecision::Deny { .. }
            ));
        }
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);

        let newcomer = ip(9_999_999);
        assert_eq!(
            lim.check_at(newcomer, t0),
            RateLimitDecision::Deny {
                retry_after_secs: 1
            }
        );
        assert!(!lim.buckets.contains_key(&rate_limit_key(newcomer)));
        assert_eq!(lim.len(), MAX_RATE_LIMIT_BUCKETS);

        // Original denied IP still denied / present.
        let victim = ip(1);
        assert!(matches!(
            lim.check_at(victim, t0),
            RateLimitDecision::Deny { .. }
        ));
        assert!(lim.buckets.contains_key(&rate_limit_key(victim)));
    }

    #[test]
    fn ipv6_same_64_shares_bucket_different_64_separate() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let a = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 1));
        let b = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 2));
        let c = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, 1));

        assert_eq!(rate_limit_key(a), rate_limit_key(b));
        assert_ne!(rate_limit_key(a), rate_limit_key(c));

        assert_eq!(lim.check_at(a, t0), RateLimitDecision::Allow);
        // Same /64 → already consumed.
        assert!(matches!(
            lim.check_at(b, t0),
            RateLimitDecision::Deny { .. }
        ));
        // Different /64 → fresh bucket.
        assert_eq!(lim.check_at(c, t0), RateLimitDecision::Allow);
    }

    #[test]
    fn ipv4_mapped_ipv6_shares_ipv4_bucket() {
        let mut lim = RateLimiter::new(1, 1);
        let t0 = Instant::now();
        let v4 = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let mapped = IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 0x0001));
        assert_eq!(rate_limit_key(v4), rate_limit_key(mapped));
        assert_eq!(lim.check_at(v4, t0), RateLimitDecision::Allow);
        assert!(matches!(
            lim.check_at(mapped, t0),
            RateLimitDecision::Deny { .. }
        ));
    }

    #[test]
    fn rate_limit_key_masks_ipv6_lower_64() {
        let full = Ipv6Addr::new(0x2001, 0xdb8, 0xabcd, 0x1234, 0x5678, 0x9abc, 0xdef0, 0x1111);
        let key = rate_limit_key(IpAddr::V6(full));
        match key {
            IpAddr::V6(v6) => {
                assert_eq!(
                    v6.segments(),
                    [0x2001, 0xdb8, 0xabcd, 0x1234, 0, 0, 0, 0]
                );
            }
            other => panic!("expected V6 key, got {other:?}"),
        }
    }
}
