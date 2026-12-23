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
            Self::Disconnected => "未接続",
            Self::NeedsUser => "本人の認証待ち",
            Self::Forbidden => "アクセス拒否・権限を確認",
            Self::RateLimited { .. } => "レート制限",
            Self::RuntimeUnavailable => "WebView2を起動できません",
            Self::Network => "Pinterestに接続できません",
            Self::NoRelated => "表示できる関連ピンが見つかりません",
            Self::PinChanged => "別のピンに移動 · E で別の起点へ",
            Self::Home => "ホームに移動 · E で別の起点へ",
            Self::NonPin => "ピン以外のページ · E で別の起点へ",
            Self::UnknownOrigin => "移動先のドメインを確認できません",
            Self::TooSmall => "候補がサイズ条件未満 · F2 で変更",
            Self::PageTimeout => "読み込みがタイムアウト · R で再試行",
            Self::PageCanceled => "読み込みが中断 · R で再試行",
            Self::Http(404 | 410) => "ピンが見つかりません · E で別の起点へ",
            Self::Http(code) => return format!("ページ取得失敗 (HTTP {code}) · R で再試行"),
            Self::WebError(code) => return format!("通信エラー (WebView2: {code}) · R で再試行"),
            Self::ImageUnavailable => "関連画像を読み込めません",
            Self::OtherFailure => "取得失敗 · R で再試行",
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
