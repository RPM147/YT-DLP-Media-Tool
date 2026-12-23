//! Reads the videos of a channel or playlist through yt-dlp.

use std::time::Duration;

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{AppError, AppResult};
use crate::storage::watches::ListedVideo;
use crate::ytdlp::ResolvedYtDlpRuntime;
use crate::ytdlp::args::validate_media_url;
use crate::ytdlp::models::CookieSource;

use super::WatchTab;

/// Codes that the UI turns into localized text.
pub const ERR_NOT_A_LIST: &str = "WATCH_NOT_A_LIST";
pub const ERR_MIX: &str = "WATCH_MIX";
pub const ERR_EMPTY: &str = "WATCH_EMPTY";
pub const ERR_DUPLICATE: &str = "WATCH_DUPLICATE";

const LISTING_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchUrl {
    pub url: String,
    /// YouTube channel tabs start with the newest video. New videos of a playlist can be anywhere,
    /// most often at the end.
    pub newest_first: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listing {
    pub title: Option<String>,
    pub videos: Vec<ListedVideo>,
}

/// Turns every form of a channel address into one tab, and a video opened from a playlist into
/// that playlist.
pub fn normalize_watch_url(raw: &str, tab: Option<WatchTab>) -> AppResult<WatchUrl> {
    let valid = validate_media_url(raw)?;
    let mut url = url::Url::parse(&valid)
        .map_err(|err| AppError::Validation(format!("Invalid URL: {err}")))?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let host = host.strip_prefix("m.").unwrap_or(host);
    if matches!(host, "youtube.com" | "youtu.be") {
        let list = url
            .query_pairs()
            .find(|(key, _)| key == "list")
            .map(|(_, value)| value.into_owned());
        if let Some(list) = list {
            // Mixes are generated anew for every viewer.
            if list.starts_with("RD") {
                return Err(AppError::Validation(ERR_MIX.into()));
            }
            url.set_path("/playlist");
            let _ = url.set_host(Some("www.youtube.com"));
            url.set_fragment(None);
            url.query_pairs_mut().clear().append_pair("list", &list);
            return Ok(WatchUrl {
                url: url.into(),
                newest_first: false,
            });
        }
        let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
        let name_length = match segments.first() {
            Some(first) if first.starts_with('@') => 1,
            Some(&("channel" | "c" | "user")) if segments.len() > 1 => 2,
            _ => 0,
        };
        if name_length > 0 {
            let tab = tab
                .or_else(|| {
                    segments
                        .get(name_length)
                        .and_then(|tab| WatchTab::from_path(tab))
                })
                .unwrap_or_default();
            return Ok(WatchUrl {
                url: format!(
                    "https://www.youtube.com/{}/{}",
                    segments[..name_length].join("/"),
                    tab.as_path()
                ),
                newest_first: true,
            });
        }
    }
    url.set_fragment(None);
    Ok(WatchUrl {
        url: url.into(),
        newest_first: false,
    })
}

pub async fn fetch_listing(
    url: &str,
    limit: u32,
    cookies: &CookieSource,
    runtime: &ResolvedYtDlpRuntime,
    cancel: CancellationToken,
) -> AppResult<Listing> {
    let root =
        crate::ytdlp::get_flat_listing(url, limit, cookies, runtime, LISTING_TIMEOUT, cancel)
            .await?;
    parse_listing(&root, *cookies != CookieSource::None)
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn parse_listing(root: &Value, signed_in: bool) -> AppResult<Listing> {
    let entries = root
        .get("entries")
        .and_then(Value::as_array)
        .ok_or_else(|| AppError::Validation(ERR_NOT_A_LIST.into()))?;
    let videos = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| is_ready(entry, signed_in))
        .filter_map(|(index, entry)| crate::ytdlp::parse_playlist_entry(entry, index + 1))
        .filter(|entry| validate_media_url(&entry.url).is_ok())
        .map(|entry| ListedVideo {
            video_id: if entry.id.is_empty() {
                entry.url.clone()
            } else {
                entry.id
            },
            title: entry.title,
            url: entry.url,
            duration: entry.duration,
        })
        .collect();
    // An empty reply is more often a site problem than a list that lost all its videos.
    if entries.is_empty() {
        return Err(AppError::Validation(ERR_EMPTY.into()));
    }
    let title = text(root, "title").trim();
    Ok(Listing {
        title: (!title.is_empty()).then(|| title.to_string()),
        videos,
    })
}

/// Skipped entries stay unknown, so a later check finds them once they can be downloaded.
fn is_ready(entry: &Value, signed_in: bool) -> bool {
    let nested = entry.get("entries").is_some()
        || text(entry, "_type") == "playlist"
        || text(entry, "ie_key") == "YoutubeTab";
    let live = matches!(
        text(entry, "live_status"),
        "is_live" | "is_upcoming" | "post_live"
    );
    let hidden = matches!(text(entry, "title"), "[Private video]" | "[Deleted video]");
    let restricted = matches!(
        text(entry, "availability"),
        "private" | "premium_only" | "subscriber_only" | "needs_auth"
    );
    !nested && !live && !hidden && (signed_in || !restricted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn channel_and_playlist_addresses_become_one_form() {
        let ok = |raw: &str, tab| normalize_watch_url(raw, tab).unwrap();
        for raw in [
            "https://www.youtube.com/@Blender",
            "https://youtube.com/@Blender/",
            "https://m.youtube.com/@Blender/featured?si=abc#x",
            "https://www.youtube.com/@Blender/videos?view=0",
        ] {
            let url = ok(raw, None);
            assert_eq!(url.url, "https://www.youtube.com/@Blender/videos");
            assert!(url.newest_first);
        }
        assert_eq!(
            ok("https://www.youtube.com/channel/UC1/shorts", None).url,
            "https://www.youtube.com/channel/UC1/shorts"
        );
        assert_eq!(
            ok(
                "https://www.youtube.com/c/Name/shorts",
                Some(WatchTab::Streams)
            )
            .url,
            "https://www.youtube.com/c/Name/streams"
        );
        for raw in [
            "https://www.youtube.com/watch?v=abc&list=PL1&index=3",
            "https://youtu.be/abc?list=PL1",
            "https://www.youtube.com/playlist?list=PL1&si=x",
        ] {
            let url = ok(raw, Some(WatchTab::Shorts));
            assert_eq!(url.url, "https://www.youtube.com/playlist?list=PL1");
            assert!(!url.newest_first);
        }
        assert_eq!(
            ok("https://soundcloud.com/artist/tracks#top", None),
            WatchUrl {
                url: "https://soundcloud.com/artist/tracks".into(),
                newest_first: false
            }
        );
        let mix = normalize_watch_url("https://www.youtube.com/watch?v=a&list=RDa", None);
        assert!(matches!(mix, Err(AppError::Validation(code)) if code == ERR_MIX));
        assert!(normalize_watch_url("file:///c:/x", None).is_err());
    }

    #[test]
    fn listing_leaves_out_entries_that_cannot_be_downloaded_yet() {
        let entry = |id: &str, extra: Value| {
            let mut entry = json!({
                "_type": "url", "id": id, "title": id, "ie_key": "Youtube",
                "url": format!("https://www.youtube.com/watch?v={id}")
            });
            entry
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            entry
        };
        let root = json!({"title": " Demo - Videos ", "entries": [
            entry("ready", json!({"duration": 12.5})),
            entry("was_live", json!({"live_status": "was_live"})),
            entry("live", json!({"live_status": "is_live"})),
            entry("soon", json!({"live_status": "is_upcoming"})),
            entry("processing", json!({"live_status": "post_live"})),
            entry("private", json!({"title": "[Private video]"})),
            entry("members", json!({"availability": "subscriber_only"})),
            entry("list", json!({"ie_key": "YoutubeTab"})),
            {"_type": "playlist", "id": "tab", "entries": []},
            null,
        ]});
        let ids = |signed_in| -> Vec<String> {
            parse_listing(&root, signed_in)
                .unwrap()
                .videos
                .into_iter()
                .map(|video| video.video_id)
                .collect()
        };
        assert_eq!(ids(false), ["ready", "was_live"]);
        assert_eq!(ids(true), ["ready", "was_live", "members"]);
        let listing = parse_listing(&root, false).unwrap();
        assert_eq!(listing.title.as_deref(), Some("Demo - Videos"));
        assert_eq!(listing.videos[0].duration, Some(12.5));

        for (root, code) in [
            (
                json!({"id": "single", "title": "One video"}),
                ERR_NOT_A_LIST,
            ),
            (json!({"title": "Empty", "entries": []}), ERR_EMPTY),
        ] {
            let error = parse_listing(&root, false).unwrap_err();
            assert!(matches!(error, AppError::Validation(found) if found == code));
        }
    }
}
