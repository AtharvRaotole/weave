//! Low-cardinality Prometheus metrics for `weave-mcp --http --metrics`.
//!
//! Counters/gauges are thread-safe atomics. Labels are fixed enums only — never
//! tool names, args, session IDs, approver PII, secrets, or signatures.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Process-wide HTTP / policy / approval counters for Prometheus exposition.
#[derive(Debug, Default)]
pub struct Metrics {
    http_2xx: AtomicU64,
    http_4xx: AtomicU64,
    http_5xx: AtomicU64,
    policy_allowed: AtomicU64,
    policy_denied: AtomicU64,
    policy_error: AtomicU64,
    approval_accepted: AtomicU64,
    approval_rejected: AtomicU64,
    approval_replayed: AtomicU64,
    approval_error: AtomicU64,
    audit_write_errors: AtomicU64,
    http_rate_limited: AtomicU64,
    http_connections_rejected: AtomicU64,
    policy_reload_ok: AtomicU64,
    policy_reload_error: AtomicU64,
    inflight_requests: AtomicUsize,
}

/// Fixed HTTP status class labels (never raw status codes as high-cardinality labels).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpStatusClass {
    S2xx,
    S4xx,
    S5xx,
}

impl HttpStatusClass {
    pub fn from_status(status: u16) -> Self {
        match status {
            200..=299 => Self::S2xx,
            400..=499 => Self::S4xx,
            _ => Self::S5xx,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::S2xx => "2xx",
            Self::S4xx => "4xx",
            Self::S5xx => "5xx",
        }
    }
}

/// Policy decision label (`allowed` / `denied` / `error`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyDecisionMetric {
    Allowed,
    Denied,
    Error,
}

impl PolicyDecisionMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Error => "error",
        }
    }
}

/// `SIGHUP` policy reload result (`ok` / `error`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyReloadMetric {
    Ok,
    Error,
}

impl PolicyReloadMetric {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Error => "error",
        }
    }
}

/// Approval receipt outcome (`accepted` / `rejected` / `replayed` / `error`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApprovalOutcome {
    Accepted,
    Rejected,
    Replayed,
    /// Ledger integrity or I/O failure (not a clean replay denial).
    Error,
}

impl ApprovalOutcome {
    fn label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Rejected => "rejected",
            Self::Replayed => "replayed",
            Self::Error => "error",
        }
    }
}

impl Metrics {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_http_status(&self, status: u16) {
        match HttpStatusClass::from_status(status) {
            HttpStatusClass::S2xx => self.http_2xx.fetch_add(1, Ordering::Relaxed),
            HttpStatusClass::S4xx => self.http_4xx.fetch_add(1, Ordering::Relaxed),
            HttpStatusClass::S5xx => self.http_5xx.fetch_add(1, Ordering::Relaxed),
        };
    }

    pub fn record_policy_decision(&self, decision: PolicyDecisionMetric) {
        match decision {
            PolicyDecisionMetric::Allowed => self.policy_allowed.fetch_add(1, Ordering::Relaxed),
            PolicyDecisionMetric::Denied => self.policy_denied.fetch_add(1, Ordering::Relaxed),
            PolicyDecisionMetric::Error => self.policy_error.fetch_add(1, Ordering::Relaxed),
        };
    }

    pub fn record_approval(&self, outcome: ApprovalOutcome) {
        match outcome {
            ApprovalOutcome::Accepted => self.approval_accepted.fetch_add(1, Ordering::Relaxed),
            ApprovalOutcome::Rejected => self.approval_rejected.fetch_add(1, Ordering::Relaxed),
            ApprovalOutcome::Replayed => self.approval_replayed.fetch_add(1, Ordering::Relaxed),
            ApprovalOutcome::Error => self.approval_error.fetch_add(1, Ordering::Relaxed),
        };
    }

    pub fn record_audit_write_error(&self) {
        self.audit_write_errors.fetch_add(1, Ordering::Relaxed);
    }

    /// Incremented once per HTTP `429 Too Many Requests` rate-limit response.
    pub fn record_rate_limited(&self) {
        self.http_rate_limited.fetch_add(1, Ordering::Relaxed);
    }

    /// Incremented once per accept-loop connection rejection from the global
    /// `MAX_CONCURRENT_CONNECTIONS` cap **or** the opt-in per-IP
    /// `--max-connections-per-ip` cap (HTTP `503`). Does **not** count
    /// rate-limit `429`s. No IP labels (low cardinality).
    pub fn record_connection_rejected(&self) {
        self.http_connections_rejected
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_policy_reload(&self, result: PolicyReloadMetric) {
        match result {
            PolicyReloadMetric::Ok => self.policy_reload_ok.fetch_add(1, Ordering::Relaxed),
            PolicyReloadMetric::Error => self.policy_reload_error.fetch_add(1, Ordering::Relaxed),
        };
    }

    pub fn inflight_inc(&self) {
        self.inflight_requests.fetch_add(1, Ordering::SeqCst);
    }

    pub fn inflight_dec(&self) {
        self.inflight_requests.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn inflight(&self) -> usize {
        self.inflight_requests.load(Ordering::SeqCst)
    }

    /// Prometheus text exposition format 0.0.4.
    pub fn render(&self) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str("# HELP weave_mcp_http_requests_total Total HTTP responses by status class.\n");
        out.push_str("# TYPE weave_mcp_http_requests_total counter\n");
        for (label, value) in [
            (HttpStatusClass::S2xx.label(), self.http_2xx.load(Ordering::Relaxed)),
            (HttpStatusClass::S4xx.label(), self.http_4xx.load(Ordering::Relaxed)),
            (HttpStatusClass::S5xx.label(), self.http_5xx.load(Ordering::Relaxed)),
        ] {
            out.push_str(&format!(
                "weave_mcp_http_requests_total{{status=\"{label}\"}} {value}\n"
            ));
        }

        out.push_str(
            "# HELP weave_mcp_policy_decisions_total Policy gate decisions (allowed/denied/error).\n",
        );
        out.push_str("# TYPE weave_mcp_policy_decisions_total counter\n");
        for (label, value) in [
            (
                PolicyDecisionMetric::Allowed.label(),
                self.policy_allowed.load(Ordering::Relaxed),
            ),
            (
                PolicyDecisionMetric::Denied.label(),
                self.policy_denied.load(Ordering::Relaxed),
            ),
            (
                PolicyDecisionMetric::Error.label(),
                self.policy_error.load(Ordering::Relaxed),
            ),
        ] {
            out.push_str(&format!(
                "weave_mcp_policy_decisions_total{{decision=\"{label}\"}} {value}\n"
            ));
        }

        out.push_str(
            "# HELP weave_mcp_approvals_total Approval receipt outcomes (accepted/rejected/replayed/error).\n",
        );
        out.push_str("# TYPE weave_mcp_approvals_total counter\n");
        for (label, value) in [
            (
                ApprovalOutcome::Accepted.label(),
                self.approval_accepted.load(Ordering::Relaxed),
            ),
            (
                ApprovalOutcome::Rejected.label(),
                self.approval_rejected.load(Ordering::Relaxed),
            ),
            (
                ApprovalOutcome::Replayed.label(),
                self.approval_replayed.load(Ordering::Relaxed),
            ),
            (
                ApprovalOutcome::Error.label(),
                self.approval_error.load(Ordering::Relaxed),
            ),
        ] {
            out.push_str(&format!(
                "weave_mcp_approvals_total{{outcome=\"{label}\"}} {value}\n"
            ));
        }

        out.push_str("# HELP weave_mcp_audit_write_errors_total Audit log write/flush failures.\n");
        out.push_str("# TYPE weave_mcp_audit_write_errors_total counter\n");
        out.push_str(&format!(
            "weave_mcp_audit_write_errors_total {}\n",
            self.audit_write_errors.load(Ordering::Relaxed)
        ));

        out.push_str(
            "# HELP weave_mcp_http_rate_limited_total HTTP 429 responses from per-IP rate limiting.\n",
        );
        out.push_str("# TYPE weave_mcp_http_rate_limited_total counter\n");
        out.push_str(&format!(
            "weave_mcp_http_rate_limited_total {}\n",
            self.http_rate_limited.load(Ordering::Relaxed)
        ));

        out.push_str(
            "# HELP weave_mcp_http_connections_rejected_total HTTP 503 accept-loop rejections from global or per-IP concurrent connection caps.\n",
        );
        out.push_str("# TYPE weave_mcp_http_connections_rejected_total counter\n");
        out.push_str(&format!(
            "weave_mcp_http_connections_rejected_total {}\n",
            self.http_connections_rejected.load(Ordering::Relaxed)
        ));

        out.push_str(
            "# HELP weave_mcp_policy_reloads_total SIGHUP policy hot-reload attempts (ok/error).\n",
        );
        out.push_str("# TYPE weave_mcp_policy_reloads_total counter\n");
        for (label, value) in [
            (
                PolicyReloadMetric::Ok.label(),
                self.policy_reload_ok.load(Ordering::Relaxed),
            ),
            (
                PolicyReloadMetric::Error.label(),
                self.policy_reload_error.load(Ordering::Relaxed),
            ),
        ] {
            out.push_str(&format!(
                "weave_mcp_policy_reloads_total{{result=\"{label}\"}} {value}\n"
            ));
        }

        out.push_str("# HELP weave_mcp_inflight_requests In-flight HTTP requests currently being handled.\n");
        out.push_str("# TYPE weave_mcp_inflight_requests gauge\n");
        out.push_str(&format!(
            "weave_mcp_inflight_requests {}\n",
            self.inflight_requests.load(Ordering::SeqCst)
        ));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_help_type_and_labels() {
        let m = Metrics::new();
        m.record_http_status(200);
        m.record_http_status(401);
        m.record_http_status(503);
        m.record_policy_decision(PolicyDecisionMetric::Allowed);
        m.record_approval(ApprovalOutcome::Replayed);
        m.record_approval(ApprovalOutcome::Error);
        m.record_audit_write_error();
        m.record_rate_limited();
        m.record_connection_rejected();
        m.record_policy_reload(PolicyReloadMetric::Ok);
        m.record_policy_reload(PolicyReloadMetric::Error);
        m.inflight_inc();
        let text = m.render();
        assert!(text.contains("# HELP weave_mcp_http_requests_total"));
        assert!(text.contains("# TYPE weave_mcp_http_requests_total counter"));
        assert!(text.contains("weave_mcp_http_requests_total{status=\"2xx\"} 1"));
        assert!(text.contains("weave_mcp_http_requests_total{status=\"4xx\"} 1"));
        assert!(text.contains("weave_mcp_http_requests_total{status=\"5xx\"} 1"));
        assert!(text.contains("weave_mcp_policy_decisions_total{decision=\"allowed\"} 1"));
        assert!(text.contains("weave_mcp_approvals_total{outcome=\"replayed\"} 1"));
        assert!(text.contains("weave_mcp_approvals_total{outcome=\"error\"} 1"));
        assert!(text.contains("weave_mcp_audit_write_errors_total 1"));
        assert!(text.contains("# HELP weave_mcp_http_rate_limited_total"));
        assert!(text.contains("# TYPE weave_mcp_http_rate_limited_total counter"));
        assert!(text.contains("weave_mcp_http_rate_limited_total 1"));
        assert!(text.contains("# HELP weave_mcp_http_connections_rejected_total"));
        assert!(text.contains("# TYPE weave_mcp_http_connections_rejected_total counter"));
        assert!(text.contains("weave_mcp_http_connections_rejected_total 1"));
        assert!(text.contains("weave_mcp_policy_reloads_total{result=\"ok\"} 1"));
        assert!(text.contains("weave_mcp_policy_reloads_total{result=\"error\"} 1"));
        assert!(text.contains("weave_mcp_inflight_requests 1"));
        assert!(!text.contains("signature"));
        assert!(!text.contains("secret"));
    }
}
