//! Status message model (port of the notifier contract from the plan):
//! Info expires after 5 s, Warning/Error after 8 s; messages are dropped
//! while the chrome is hidden (Minimal/Fullscreen).

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

impl Severity {
    pub fn ttl(&self) -> Duration {
        match self {
            Severity::Info => Duration::from_secs(5),
            Severity::Warning | Severity::Error => Duration::from_secs(8),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Notification {
    pub id: u64,
    pub severity: Severity,
    pub message: String,
    pub created_at: Instant,
}

#[derive(Debug, Default)]
pub struct NotificationCenter {
    messages: Vec<Notification>,
    next_id: u64,
    hidden: bool,
}

impl NotificationCenter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, message: impl Into<String>, severity: Severity, now: Instant) {
        self.messages.push(Notification {
            id: self.next_id,
            severity,
            message: message.into(),
            created_at: now,
        });
        self.next_id += 1;
    }

    /// Drop expired messages. `now` is passed in so expiry is unit-testable
    /// without sleeping.
    pub fn expire(&mut self, now: Instant) {
        self.messages.retain(|message| {
            now.duration_since(message.created_at) < message.severity.ttl()
        });
    }

    /// Chrome visibility (Minimal/Fullscreen hides it): when hidden, all
    /// messages are dropped.
    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        if hidden {
            self.messages.clear();
        }
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    pub fn active(&self) -> &[Notification] {
        &self.messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_ttls() {
        assert_eq!(Severity::Info.ttl(), Duration::from_secs(5));
        assert_eq!(Severity::Warning.ttl(), Duration::from_secs(8));
        assert_eq!(Severity::Error.ttl(), Duration::from_secs(8));
    }

    #[test]
    fn info_expires_after_five_seconds() {
        let start = Instant::now();
        let mut center = NotificationCenter::new();
        center.push("hello", Severity::Info, start);
        center.expire(start + Duration::from_secs(4));
        assert_eq!(center.active().len(), 1);
        center.expire(start + Duration::from_secs(5));
        assert!(center.active().is_empty());
    }

    #[test]
    fn warning_and_error_expire_after_eight_seconds() {
        let start = Instant::now();
        let mut center = NotificationCenter::new();
        center.push("warn", Severity::Warning, start);
        center.push("error", Severity::Error, start);
        center.expire(start + Duration::from_secs(7));
        assert_eq!(center.active().len(), 2);
        center.expire(start + Duration::from_secs(8));
        assert!(center.active().is_empty());
    }

    #[test]
    fn hidden_chrome_drops_messages() {
        let mut center = NotificationCenter::new();
        center.push("hello", Severity::Info, Instant::now());
        center.set_hidden(true);
        assert!(center.is_hidden());
        assert!(center.active().is_empty());
        center.set_hidden(false);
        assert!(center.active().is_empty());
    }

    #[test]
    fn ids_are_monotonic() {
        let start = Instant::now();
        let mut center = NotificationCenter::new();
        center.push("a", Severity::Info, start);
        center.push("b", Severity::Error, start);
        let ids: Vec<u64> = center.active().iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![0, 1]);
    }
}
