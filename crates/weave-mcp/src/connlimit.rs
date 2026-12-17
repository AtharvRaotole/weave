//! Opt-in per-client-IP concurrent connection capping for `weave-mcp --http`.
//!
//! Keying reuses [`crate::ratelimit::rate_limit_key`]: TCP peer address only
//! (never `X-Forwarded-For`), `IpAddr::to_canonical` so IPv4-mapped IPv6 shares
//! the IPv4 bucket, and IPv6 masked to `/64` so a single prefix cannot rotate
//! through `/128` addresses to bypass the cap.
//!
//! Active counts live in a poison-safe mutex. [`ConnPermit`] is an RAII guard:
//! on drop the count decrements and the map entry is removed at zero. Because
//! total connections are already bounded by
//! [`crate::http::MAX_CONCURRENT_CONNECTIONS`], the map size is always
//! `≤ MAX_CONCURRENT_CONNECTIONS` — no eviction, no leak.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};

use crate::ratelimit::rate_limit_key;

/// Bounded per-IP concurrent connection tracker.
#[derive(Debug)]
pub struct PerIpConnLimiter {
    max_per_ip: usize,
    counts: Mutex<HashMap<IpAddr, usize>>,
}

/// RAII permit for one accepted connection under a [`PerIpConnLimiter`].
///
/// Dropping the permit decrements the key's active count and removes the map
/// entry when the count reaches zero.
#[derive(Debug)]
pub struct ConnPermit {
    limiter: Arc<PerIpConnLimiter>,
    key: IpAddr,
}

impl PerIpConnLimiter {
    /// Build a limiter. `max_per_ip` must be ≥ 1 (validated by callers).
    pub fn new(max_per_ip: usize) -> Self {
        Self {
            max_per_ip: max_per_ip.max(1),
            counts: Mutex::new(HashMap::new()),
        }
    }

    /// Maximum concurrent connections allowed per canonical peer key.
    pub fn max_per_ip(&self) -> usize {
        self.max_per_ip
    }

    /// Number of distinct keys currently tracked (non-zero counts only).
    pub fn tracked_keys(&self) -> usize {
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    /// Active connection count for `ip`'s canonical key (0 if untracked).
    pub fn active_for(&self, ip: IpAddr) -> usize {
        let key = rate_limit_key(ip);
        self.counts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .copied()
            .unwrap_or(0)
    }

    /// Try to reserve one slot for `ip`. Returns `None` when the canonical key
    /// is already at `max_per_ip` (fail closed). Never holds the mutex across
    /// I/O or thread spawning — callers must drop the lock before either.
    pub fn try_acquire(self: &Arc<Self>, ip: IpAddr) -> Option<ConnPermit> {
        let key = rate_limit_key(ip);
        {
            let mut map = self.counts.lock().unwrap_or_else(|e| e.into_inner());
            let entry = map.entry(key).or_insert(0);
            if *entry >= self.max_per_ip {
                return None;
            }
            *entry += 1;
        }
        Some(ConnPermit {
            limiter: Arc::clone(self),
            key,
        })
    }
}

impl Drop for ConnPermit {
    fn drop(&mut self) {
        let mut map = self.limiter.counts.lock().unwrap_or_else(|e| e.into_inner());
        let Some(count) = map.get_mut(&self.key) else {
            return;
        };
        *count = count.saturating_sub(1);
        if *count == 0 {
            map.remove(&self.key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::thread;

    fn v4(a: u8, b: u8, c: u8, d: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(a, b, c, d))
    }

    #[test]
    fn allows_up_to_max_then_rejects() {
        let lim = Arc::new(PerIpConnLimiter::new(2));
        let ip = v4(10, 0, 0, 1);
        let a = lim.try_acquire(ip).expect("first");
        let b = lim.try_acquire(ip).expect("second");
        assert!(lim.try_acquire(ip).is_none(), "third must fail closed");
        assert_eq!(lim.active_for(ip), 2);
        drop(a);
        assert_eq!(lim.active_for(ip), 1);
        let c = lim.try_acquire(ip).expect("after drop");
        assert!(lim.try_acquire(ip).is_none());
        drop(b);
        drop(c);
        assert_eq!(lim.active_for(ip), 0);
        assert_eq!(lim.tracked_keys(), 0);
    }

    #[test]
    fn drop_removes_map_entry_at_zero() {
        let lim = Arc::new(PerIpConnLimiter::new(3));
        let ip = v4(192, 0, 2, 1);
        let permits: Vec<_> = (0..3).map(|_| lim.try_acquire(ip).unwrap()).collect();
        assert_eq!(lim.tracked_keys(), 1);
        drop(permits);
        assert_eq!(lim.tracked_keys(), 0);
        assert_eq!(lim.active_for(ip), 0);
    }

    #[test]
    fn ipv4_mapped_ipv6_shares_cap() {
        let lim = Arc::new(PerIpConnLimiter::new(1));
        let v4 = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1));
        let mapped = IpAddr::V6(Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, 0x7f00, 0x0001));
        let _p = lim.try_acquire(v4).unwrap();
        assert!(lim.try_acquire(mapped).is_none());
        assert_eq!(lim.tracked_keys(), 1);
    }

    #[test]
    fn ipv6_same_64_shares_cap_different_64_independent() {
        let lim = Arc::new(PerIpConnLimiter::new(1));
        let a = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 1));
        let b = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 1, 0, 0, 0, 2));
        let c = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 2, 0, 0, 0, 1));
        let _pa = lim.try_acquire(a).unwrap();
        assert!(lim.try_acquire(b).is_none(), "same /64 must share");
        let _pc = lim.try_acquire(c).unwrap();
        assert_eq!(lim.tracked_keys(), 2);
    }

    #[test]
    fn independent_ips_have_independent_caps() {
        let lim = Arc::new(PerIpConnLimiter::new(1));
        let a = v4(10, 0, 0, 1);
        let b = v4(10, 0, 0, 2);
        let _pa = lim.try_acquire(a).unwrap();
        let _pb = lim.try_acquire(b).unwrap();
        assert!(lim.try_acquire(a).is_none());
        assert!(lim.try_acquire(b).is_none());
        assert_eq!(lim.tracked_keys(), 2);
    }

    #[test]
    fn high_concurrency_never_exceeds_cap_and_returns_to_zero() {
        let lim = Arc::new(PerIpConnLimiter::new(8));
        let ip = v4(203, 0, 113, 9);
        let mut handles = Vec::new();
        for _ in 0..64 {
            let lim = Arc::clone(&lim);
            handles.push(thread::spawn(move || {
                let mut held = Vec::new();
                for _ in 0..200 {
                    if let Some(p) = lim.try_acquire(ip) {
                        assert!(lim.active_for(ip) <= 8);
                        held.push(p);
                    }
                    if held.len() > 2 {
                        held.pop();
                    }
                }
                drop(held);
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(lim.active_for(ip), 0);
        assert_eq!(lim.tracked_keys(), 0);
    }
}
