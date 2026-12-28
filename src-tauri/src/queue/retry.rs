//! Decides which failed downloads are worth repeating without the user.

use std::sync::OnceLock;

use regex::Regex;

use crate::error::AppError;

pub const MAX_RETRIES: u32 = 3;
/// yt-dlp has already repeated the request several times when a download fails.
const DELAYS: [u32; MAX_RETRIES as usize] = [30, 2 * 60, 10 * 60];
const RATE_LIMIT_DELAYS: [u32; MAX_RETRIES as usize] = [5 * 60, 15 * 60, 30 * 60];

struct Patterns {
    /// Links and quoted file paths can contain any words, such as a video title.
    ignored: Regex,
    permanent: Regex,
    rate_limit: Regex,
    temporary: Regex,
}

/// The wording follows `src/lib/utils/errorHints.ts`. Keep both in step.
fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| Patterns {
        ignored: Regex::new(r#"(?i)https?://\S+|"(?:[a-z]:|\\\\).*?"|'(?:[a-z]:|\\\\).*?'"#)
            .expect("valid ignored text regex"),
        permanent: Regex::new(concat!(
            r"(?i)no space left on device|errno 28\b|errno 13\b|(winerror|os error) (5|32|112)\b",
            r"|proxyerror|socks[45]error|tunnel connection failed|proxy connect aborted",
            r"|(unable to|cannot) connect to proxy|connect tunnel failed",
            r"|private video|video is private|\bsign in\b|\blog(ged)?[ -]?in(to)?\b|--cookies|captcha",
            r"|video unavailable|has been removed|http error 40[0-79]\b|http error 410\b",
        ))
        .expect("valid permanent failure regex"),
        rate_limit: Regex::new(r"(?i)http error 429|too many requests|rate.?limit")
            .expect("valid rate limit regex"),
        temporary: Regex::new(concat!(
            r"(?i)http error (408|5\d\d)\b|getaddrinfo failed|failed to resolve|could not resolve host",
            r"|name resolution|connection (refused|reset|aborted|timed out)|remote end closed connection",
            r"|timed out|network is unreachable|no route to host",
            r"|(winerror|errno) (10051|10053|10054|10060|10061|10065|11001)\b",
            r"|\d+ bytes read|content too short|did not get any data blocks|unexpected_eof|invalid_session_id",
        ))
        .expect("valid temporary failure regex"),
    })
}

/// Seconds to wait before the next attempt, or `None` when the failure is final.
pub fn delay_seconds(err: &AppError, previous_retries: u32) -> Option<u32> {
    let (AppError::Process(message) | AppError::Network(message)) = err else {
        return None;
    };
    let patterns = patterns();
    let text = patterns.ignored.replace_all(message, "");
    let delays = if patterns.rate_limit.is_match(&text) {
        &RATE_LIMIT_DELAYS
    } else if !patterns.permanent.is_match(&text) && patterns.temporary.is_match(&text) {
        &DELAYS
    } else {
        return None;
    };
    delays.get(previous_retries as usize).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delay(message: &str, previous: u32) -> Option<u32> {
        delay_seconds(&AppError::Process(format!("ERROR: {message}")), previous)
    }

    #[test]
    fn temporary_failures_back_off_and_then_stop() {
        for message in [
            "unable to download video data: HTTP Error 503: Service Unavailable",
            "[youtube] abc: Unable to download API page: [Errno 11001] getaddrinfo failed (caused by TransportError)",
            "unable to download video data: ('Connection aborted.', ConnectionResetError(10054))",
            "[download] Got error: 1048576 bytes read, 2097152 more expected. Giving up after 10 retries",
            "[download] Got error: The read operation timed out",
            "content too short (expected 10 bytes and served 5)",
            "[download] Got error: [SSL: INVALID_SESSION_ID] invalid session id (_ssl.c:1087). Giving up after 10 retries",
        ] {
            let waits: Vec<_> = (0..4).map(|n| delay(message, n)).collect();
            assert_eq!(waits, [Some(30), Some(120), Some(600), None], "{message}");
        }
    }

    #[test]
    fn rate_limits_wait_longer_even_when_a_sign_in_is_suggested() {
        for message in [
            "[youtube] abc: HTTP Error 429: Too Many Requests",
            "[youtube] abc: This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour. Sign in to raise it.",
        ] {
            assert_eq!(delay(message, 0), Some(300), "{message}");
            assert_eq!(delay(message, 2), Some(1800), "{message}");
            assert_eq!(delay(message, 3), None, "{message}");
        }
    }

    #[test]
    fn failures_that_need_the_user_are_final() {
        for message in [
            "unable to download video data: HTTP Error 403: Forbidden",
            "[generic] Unable to download webpage: HTTP Error 404: Not Found",
            "[youtube] abc: Private video. Sign in if you've been granted access to this video",
            "Unable to connect to proxy: connection timed out",
            "unable to write data: [Errno 28] No space left on device",
            "Unsupported URL: https://example.org/connection-timed-out",
            "[generic] abc: Unsupported file 'C:\\Videos\\Connection reset.mp4'",
            "ffmpeg exited with code 1",
            "Requested format is not available",
        ] {
            assert_eq!(delay(message, 0), None, "{message}");
        }
        assert_eq!(delay_seconds(&AppError::Cancelled, 0), None);
        assert_eq!(
            delay_seconds(&AppError::Validation("timed out".into()), 0),
            None
        );
    }
}
