//! Display and retry policy, separate from the browser transport.
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessStop {
    Disconnected,
    NeedsUser,
    Forbidden,
    RateLimited { not_before: Option<Instant> },
    RuntimeUnavailable,
    Network,
    NoRelated,
    PinChanged,
    Home,
    NonPin,
    UnknownOrigin,
    PageTimeout,
    PageCanceled,
    Http(u16),
    WebError(i32),
    TooSmall,
    ImageUnavailable,
    OtherFailure,
}

impl AccessStop {
    pub fn label(self) -> String {
        match self {
            Self::Disconnected => "Not connected",
            Self::NeedsUser => "Sign-in required",
            Self::Forbidden => "Access denied · Check permissions",
            Self::RateLimited { .. } => "Rate limited",
            Self::RuntimeUnavailable => "WebView2 could not start",
            Self::Network => "Cannot reach Pinterest",
            Self::NoRelated => "No related pins available",
            Self::PinChanged => "Pin changed · E to switch",
            Self::Home => "Home feed · E to switch",
            Self::NonPin => "Not a pin · E to switch",
            Self::UnknownOrigin => "Untrusted destination",
            Self::TooSmall => "Images too small · F2 for settings",
            Self::PageTimeout => "Timed out · R to retry",
            Self::PageCanceled => "Load canceled · R to retry",
            Self::Http(404 | 410) => "Pin not found · E to switch",
            Self::Http(code) => return format!("HTTP {code} · R to retry"),
            Self::WebError(code) => return format!("WebView2 error {code} · R to retry"),
            Self::ImageUnavailable => "Cannot load the related image",
            Self::OtherFailure => "Load failed · R to retry",
        }
        .to_owned()
    }

    /// `requires_user` must come from a documented provider signal, never page heuristics.
    pub fn response(status: u16, requires_user: bool, not_before: Option<Instant>) -> Self {
        match status {
            429 => Self::RateLimited { not_before },
            401 => Self::NeedsUser,
            _ if requires_user => Self::NeedsUser,
            403 => Self::Forbidden,
            _ => Self::OtherFailure,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PausedPin {
    seed: String,
    stop: AccessStop,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Resume {
    UserConfirmed,
    AccessReapproved,
    UserRetry,
}

impl PausedPin {
    pub fn new(seed: String, stop: AccessStop) -> Self {
        Self { seed, stop }
    }

    /// An explicit user action is required even after the retry deadline. A 429
    /// without a known safe deadline is held until access is explicitly reapproved.
    pub fn resume(&self, action: Resume, now: Instant) -> Option<&str> {
        use AccessStop::*;
        let ok = match (self.stop, action) {
            (NeedsUser, Resume::UserConfirmed)
            | (Forbidden, Resume::AccessReapproved)
            | (OtherFailure, Resume::UserRetry) => true,
            (RateLimited { not_before: None }, Resume::AccessReapproved) => true,
            (
                RateLimited {
                    not_before: Some(t),
                },
                Resume::UserRetry,
            ) => now >= t,
            _ => false,
        };
        ok.then_some(self.seed.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn distinct_stop_reasons_and_no_offline_retry() {
        let now = Instant::now();
        let pin = |reason| PausedPin::new("173".into(), reason);
        assert_eq!(
            pin(AccessStop::Disconnected).resume(Resume::UserConfirmed, now),
            None
        );
        let auth = pin(AccessStop::response(401, false, None));
        assert_eq!(auth.resume(Resume::UserRetry, now), None);
        assert_eq!(auth.resume(Resume::UserConfirmed, now), Some("173"));
        let denied = pin(AccessStop::response(403, false, None));
        assert_eq!(denied.resume(Resume::UserConfirmed, now), None);
        assert_eq!(denied.resume(Resume::AccessReapproved, now), Some("173"));
        assert_eq!(AccessStop::response(403, true, None), AccessStop::NeedsUser);
        assert_eq!(
            AccessStop::response(503, false, None),
            AccessStop::OtherFailure
        );
        let later = now + Duration::from_secs(60);
        let limited = pin(AccessStop::response(429, false, Some(later)));
        assert_eq!(limited.resume(Resume::UserRetry, now), None);
        assert_eq!(limited.resume(Resume::UserRetry, later), Some("173"));
        assert_eq!(
            pin(AccessStop::response(429, false, None)).resume(Resume::UserRetry, later),
            None
        );
    }
}
