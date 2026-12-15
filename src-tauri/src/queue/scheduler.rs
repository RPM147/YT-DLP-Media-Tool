use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{
    DateTime, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, TimeZone, Utc,
};
use serde::{Deserialize, Serialize};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::error::{AppError, AppResult};

/// Maximum single sleep slice inside the scheduler loop so system sleep/hibernation
/// cannot cause multi-hour monotonic-clock drift.
const MAX_WAIT_SLICE: Duration = Duration::from_secs(30);

/// Serializable snapshot of the active queue schedule.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct ScheduleStatus {
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_iso: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_local: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_input: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remaining_seconds: Option<u64>,
}

/// Parses a user schedule string into an absolute target `DateTime<Tz>`.
///
/// Supported formats:
/// - `HH:mm` (24-hour clock): scheduled for today if strictly after `now`, otherwise
///   automatically wrapped to tomorrow at the same local time.
/// - `YYYY-MM-DD HH:mm`: scheduled for the exact local date/time; must be strictly
///   after `now`.
pub fn parse_schedule_target<Tz: TimeZone>(
    raw: &str,
    now: DateTime<Tz>,
) -> AppResult<DateTime<Tz>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "Schedule time cannot be empty (expected HH:mm or YYYY-MM-DD HH:mm)".to_string(),
        ));
    }

    if let Some((date_part, time_part)) = split_date_and_time(trimmed) {
        let date = parse_strict_date(date_part, raw)?;
        let time = parse_strict_time(time_part, raw)?;
        let naive = NaiveDateTime::new(date, time);
        let target = resolve_local_datetime(&now.timezone(), naive, raw)?;
        if target <= now {
            return Err(AppError::Validation(format!(
                "Scheduled date/time '{trimmed}' must be in the future"
            )));
        }
        return Ok(target);
    }

    let time = parse_strict_time(trimmed, raw)?;
    let today_naive = NaiveDateTime::new(now.date_naive(), time);
    match now.timezone().from_local_datetime(&today_naive) {
        LocalResult::Single(today_target) | LocalResult::Ambiguous(today_target, _) => {
            if today_target > now {
                return Ok(today_target);
            }
        }
        LocalResult::None => {
            // Only error if the non-existent DST gap is still ahead of `now` today;
            // if that local time is already in the past, wrap cleanly to tomorrow.
            if today_naive > now.naive_local() {
                return Err(AppError::Validation(format!(
                    "Scheduled local time '{raw}' falls in a non-existent daylight saving gap"
                )));
            }
        }
    }

    let tomorrow = now
        .date_naive()
        .succ_opt()
        .ok_or_else(|| AppError::Validation("Date overflow computing tomorrow".to_string()))?;
    let tomorrow_naive = NaiveDateTime::new(tomorrow, time);
    resolve_local_datetime(&now.timezone(), tomorrow_naive, raw)
}

fn split_date_and_time(input: &str) -> Option<(&str, &str)> {
    let mut parts = input.split_whitespace();
    let first = parts.next()?;
    let second = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((first, second))
}

fn parse_strict_date(part: &str, raw: &str) -> AppResult<NaiveDate> {
    let segs: Vec<&str> = part.split('-').collect();
    if segs.len() != 3 || segs[0].len() != 4 || segs[1].len() != 2 || segs[2].len() != 2 {
        return Err(AppError::Validation(format!(
            "Invalid schedule date in '{raw}' (expected YYYY-MM-DD HH:mm)"
        )));
    }
    if !segs.iter().all(|s| s.bytes().all(|b| b.is_ascii_digit())) {
        return Err(AppError::Validation(format!(
            "Invalid numeric date in '{raw}' (expected YYYY-MM-DD HH:mm)"
        )));
    }

    let year: i32 = segs[0]
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid year in '{raw}'")))?;
    let month: u32 = segs[1]
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid month in '{raw}'")))?;
    let day: u32 = segs[2]
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid day in '{raw}'")))?;

    NaiveDate::from_ymd_opt(year, month, day).ok_or_else(|| {
        AppError::Validation(format!("Calendar date '{part}' does not exist in '{raw}'"))
    })
}

fn parse_strict_time(part: &str, raw: &str) -> AppResult<NaiveTime> {
    let segs: Vec<&str> = part.split(':').collect();
    if segs.len() != 2 || segs[0].len() != 2 || segs[1].len() != 2 {
        return Err(AppError::Validation(format!(
            "Invalid schedule time '{raw}' (expected HH:mm or YYYY-MM-DD HH:mm)"
        )));
    }
    if !segs.iter().all(|s| s.bytes().all(|b| b.is_ascii_digit())) {
        return Err(AppError::Validation(format!(
            "Invalid numeric time in '{raw}' (expected HH:mm or YYYY-MM-DD HH:mm)"
        )));
    }

    let hour: u32 = segs[0]
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid hour in '{raw}'")))?;
    let minute: u32 = segs[1]
        .parse()
        .map_err(|_| AppError::Validation(format!("Invalid minute in '{raw}'")))?;

    NaiveTime::from_hms_opt(hour, minute, 0).ok_or_else(|| {
        AppError::Validation(format!(
            "Time '{part}' out of range in '{raw}' (expected 00:00..23:59)"
        ))
    })
}

fn resolve_local_datetime<Tz: TimeZone>(
    tz: &Tz,
    naive: NaiveDateTime,
    raw: &str,
) -> AppResult<DateTime<Tz>> {
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Ok(dt),
        LocalResult::Ambiguous(earliest, _latest) => Ok(earliest),
        LocalResult::None => Err(AppError::Validation(format!(
            "Scheduled local time '{raw}' falls in a non-existent daylight saving gap"
        ))),
    }
}

struct ActiveSchedule {
    _sleep_guard: Option<crate::power::SleepGuard>,
    id: String,
    target_utc: DateTime<Utc>,
    display_local: String,
    raw_input: String,
    cancel: CancellationToken,
    task: JoinHandle<()>,
}

/// Manages a single cancellable asynchronous schedule trigger for the download queue.
pub struct QueueScheduler {
    inhibitor: Option<Arc<crate::power::SleepInhibitor>>,
    active: Arc<Mutex<Option<ActiveSchedule>>>,
}

impl Default for QueueScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl QueueScheduler {
    pub fn new() -> Self {
        Self {
            active: Arc::new(Mutex::new(None)),
            inhibitor: None,
        }
    }

    pub(super) fn with_inhibitor(inhibitor: Arc<crate::power::SleepInhibitor>) -> Self {
        let mut scheduler = Self::new();
        scheduler.inhibitor = Some(inhibitor);
        scheduler
    }

    /// Returns the current schedule status with live `remaining_seconds`.
    pub fn status(&self) -> ScheduleStatus {
        let Ok(guard) = self.active.lock() else {
            return ScheduleStatus::default();
        };
        match guard.as_ref() {
            Some(entry) => build_status(entry, Utc::now()),
            None => ScheduleStatus::default(),
        }
    }

    /// Parses `raw_input` (`HH:mm` or `YYYY-MM-DD HH:mm`) relative to `Local::now()`
    /// and schedules an async cancellable trigger. Replaces any previously active schedule.
    pub fn schedule<F, Fut>(&self, raw_input: &str, on_trigger: F) -> AppResult<ScheduleStatus>
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let now = Local::now();
        let target_local = parse_schedule_target(raw_input, now)?;
        let display_local = target_local.format("%Y-%m-%d %H:%M").to_string();
        let target_utc = target_local.with_timezone(&Utc);
        self.schedule_at_utc(
            target_utc,
            display_local,
            raw_input.trim().to_string(),
            on_trigger,
        )
    }

    /// Schedules an async trigger at an exact UTC timestamp (also used by deterministic tests).
    pub fn schedule_at_utc<F, Fut>(
        &self,
        target_utc: DateTime<Utc>,
        display_local: String,
        raw_input: String,
        on_trigger: F,
    ) -> AppResult<ScheduleStatus>
    where
        F: FnOnce(String) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if target_utc <= Utc::now() {
            return Err(AppError::Validation(
                "Scheduled time must be in the future".to_string(),
            ));
        }

        let schedule_id = Uuid::new_v4().to_string();
        let cancel = CancellationToken::new();
        let cancel_clone = cancel.clone();
        let active_ref = Arc::clone(&self.active);
        let id_for_task = schedule_id.clone();

        // Hold `self.active` across task spawn and installation so the spawned task can
        // never reach the completion check before `ActiveSchedule` is installed.
        let mut guard = self
            .active
            .lock()
            .map_err(|_| AppError::Internal("Scheduler lock poisoned".to_string()))?;

        let task = tokio::spawn(async move {
            loop {
                let now = Utc::now();
                if now >= target_utc {
                    break;
                }
                let remaining = (target_utc - now)
                    .to_std()
                    .unwrap_or_else(|_| Duration::from_millis(0));
                let slice = remaining.min(MAX_WAIT_SLICE);

                tokio::select! {
                    biased;
                    _ = cancel_clone.cancelled() => return,
                    _ = tokio::time::sleep(slice) => {}
                }
            }

            if cancel_clone.is_cancelled() {
                return;
            }

            // Clear active slot only if this schedule is still the installed one.
            let still_active = if let Ok(mut guard) = active_ref.lock() {
                if guard.as_ref().is_some_and(|s| s.id == id_for_task) {
                    guard.take();
                    true
                } else {
                    false
                }
            } else {
                false
            };

            if still_active {
                on_trigger(id_for_task).await;
            }
        });

        let entry = ActiveSchedule {
            _sleep_guard: self.inhibitor.as_ref().map(|power| power.acquire()),
            id: schedule_id,
            target_utc,
            display_local,
            raw_input,
            cancel,
            task,
        };
        let status = build_status(&entry, Utc::now());

        if let Some(previous) = guard.replace(entry) {
            previous.cancel.cancel();
            previous.task.abort();
        }

        Ok(status)
    }

    /// Cancels the active schedule if any. Returns `true` if a schedule was active.
    pub fn cancel(&self) -> bool {
        let Ok(mut guard) = self.active.lock() else {
            return false;
        };
        if let Some(entry) = guard.take() {
            entry.cancel.cancel();
            entry.task.abort();
            true
        } else {
            false
        }
    }
}

impl Drop for QueueScheduler {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn build_status(entry: &ActiveSchedule, now: DateTime<Utc>) -> ScheduleStatus {
    let remaining = (entry.target_utc - now).num_seconds().max(0) as u64;
    ScheduleStatus {
        active: true,
        schedule_id: Some(entry.id.clone()),
        target_iso: Some(entry.target_utc.to_rfc3339_opts(SecondsFormat::Secs, true)),
        display_local: Some(entry.display_local.clone()),
        raw_input: Some(entry.raw_input.clone()),
        remaining_seconds: Some(remaining),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::FixedOffset;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn fixed_dt(year: i32, month: u32, day: u32, h: u32, m: u32, s: u32) -> DateTime<FixedOffset> {
        let tz = FixedOffset::east_opt(3 * 3600).expect("UTC+3");
        tz.with_ymd_and_hms(year, month, day, h, m, s)
            .single()
            .expect("valid fixed dt")
    }

    #[test]
    fn hh_mm_schedules_today_when_future_and_wraps_to_tomorrow_when_past_or_equal() {
        let now = fixed_dt(2026, 7, 10, 14, 30, 0);

        // Strictly later today -> stays on 2026-07-10
        let future_today = parse_schedule_target("14:31", now).expect("future today");
        assert_eq!(future_today, fixed_dt(2026, 7, 10, 14, 31, 0));

        // Equal to now -> wraps to tomorrow
        let equal_now = parse_schedule_target("14:30", now).expect("equal wraps tomorrow");
        assert_eq!(equal_now, fixed_dt(2026, 7, 11, 14, 30, 0));

        // Earlier than now -> wraps to tomorrow
        let earlier = parse_schedule_target("03:00", now).expect("earlier wraps tomorrow");
        assert_eq!(earlier, fixed_dt(2026, 7, 11, 3, 0, 0));

        // Seconds past the minute -> wraps to tomorrow
        let now_with_secs = fixed_dt(2026, 7, 10, 14, 30, 15);
        let past_by_secs =
            parse_schedule_target("14:30", now_with_secs).expect("past by seconds wraps");
        assert_eq!(past_by_secs, fixed_dt(2026, 7, 11, 14, 30, 0));
    }

    #[test]
    fn hh_mm_handles_year_end_and_leap_year_rollovers() {
        let new_years_eve = fixed_dt(2026, 12, 31, 23, 55, 0);
        let wrapped_year = parse_schedule_target("00:10", new_years_eve).expect("year wrap");
        assert_eq!(wrapped_year, fixed_dt(2027, 1, 1, 0, 10, 0));

        let leap_eve = fixed_dt(2024, 2, 28, 23, 0, 0);
        let wrapped_leap = parse_schedule_target("01:00", leap_eve).expect("leap day wrap");
        assert_eq!(wrapped_leap, fixed_dt(2024, 2, 29, 1, 0, 0));
    }

    #[test]
    fn full_datetime_accepts_future_and_rejects_past_equal_or_invalid() {
        let now = fixed_dt(2026, 7, 10, 14, 30, 0);

        let valid = parse_schedule_target("2026-07-10 14:31", now).expect("future full dt");
        assert_eq!(valid, fixed_dt(2026, 7, 10, 14, 31, 0));

        let valid_padded =
            parse_schedule_target("  2026-08-01   09:05  ", now).expect("trimmed full dt");
        assert_eq!(valid_padded, fixed_dt(2026, 8, 1, 9, 5, 0));

        for bad in [
            "",
            "   ",
            "2026-07-10 14:30", // equal to now
            "2026-07-09 23:59", // in the past
            "2026-02-30 10:00", // non-existent calendar date
            "2026-13-01 10:00", // invalid month
            "2026-7-10 15:00",  // non-2-digit month
            "25:00",            // invalid hour
            "12:60",            // invalid minute
            "9:30",             // non-2-digit hour
            "12:5",             // non-2-digit minute
            "not-a-time",
            "2026-07-10 15:00 extra",
        ] {
            let err = parse_schedule_target(bad, now).expect_err(&format!("must reject '{bad}'"));
            assert_eq!(err.code(), "VALIDATION_ERROR", "input: {bad}");
        }
    }

    #[tokio::test]
    async fn async_scheduler_fires_on_time_and_clears_active_state() {
        let scheduler = QueueScheduler::new();
        assert!(!scheduler.status().active);

        let triggered = Arc::new(AtomicUsize::new(0));
        let triggered_cb = Arc::clone(&triggered);
        let notify = Arc::new(tokio::sync::Notify::new());
        let notify_cb = Arc::clone(&notify);

        let target = Utc::now() + chrono::Duration::milliseconds(80);
        let status = scheduler
            .schedule_at_utc(
                target,
                "test-target".to_string(),
                "00:01".to_string(),
                move |_id| async move {
                    triggered_cb.fetch_add(1, Ordering::SeqCst);
                    notify_cb.notify_one();
                },
            )
            .expect("schedule succeeds");

        assert!(status.active);
        assert!(status.schedule_id.is_some());
        assert!(scheduler.status().active);

        tokio::time::timeout(Duration::from_secs(2), notify.notified())
            .await
            .expect("scheduler must trigger within 2s");

        assert_eq!(triggered.load(Ordering::SeqCst), 1);
        assert!(!scheduler.status().active);
    }

    #[tokio::test]
    async fn cancelling_or_replacing_schedule_prevents_old_trigger_from_firing() {
        let scheduler = QueueScheduler::new();
        let old_count = Arc::new(AtomicUsize::new(0));
        let new_count = Arc::new(AtomicUsize::new(0));
        let new_done = Arc::new(tokio::sync::Notify::new());

        let old_cb = Arc::clone(&old_count);
        scheduler
            .schedule_at_utc(
                Utc::now() + chrono::Duration::milliseconds(100),
                "old".into(),
                "old".into(),
                move |_| async move {
                    old_cb.fetch_add(1, Ordering::SeqCst);
                },
            )
            .expect("schedule old");

        // Replace with a later schedule; old must never fire.
        let new_cb = Arc::clone(&new_count);
        let done_cb = Arc::clone(&new_done);
        scheduler
            .schedule_at_utc(
                Utc::now() + chrono::Duration::milliseconds(150),
                "new".into(),
                "new".into(),
                move |_| async move {
                    new_cb.fetch_add(1, Ordering::SeqCst);
                    done_cb.notify_one();
                },
            )
            .expect("schedule replacement");

        tokio::time::timeout(Duration::from_secs(2), new_done.notified())
            .await
            .expect("replacement should trigger");

        assert_eq!(old_count.load(Ordering::SeqCst), 0);
        assert_eq!(new_count.load(Ordering::SeqCst), 1);

        // Schedule another and cancel immediately -> must never fire.
        let cancelled_count = Arc::new(AtomicUsize::new(0));
        let cancelled_cb = Arc::clone(&cancelled_count);
        scheduler
            .schedule_at_utc(
                Utc::now() + chrono::Duration::milliseconds(80),
                "cancel-me".into(),
                "cancel-me".into(),
                move |_| async move {
                    cancelled_cb.fetch_add(1, Ordering::SeqCst);
                },
            )
            .expect("schedule cancel-me");

        assert!(scheduler.cancel());
        assert!(!scheduler.cancel());
        assert!(!scheduler.status().active);

        tokio::time::sleep(Duration::from_millis(160)).await;
        assert_eq!(cancelled_count.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn hh_mm_wraps_past_dst_spring_forward_gap_to_tomorrow_but_rejects_upcoming_gap() {
        /// Synthetic timezone with a spring-forward gap on 2026-03-08 02:00..02:59
        /// (UTC-5 before 02:00, UTC-4 from 03:00 onward).
        #[derive(Clone, Copy, Debug)]
        struct SpringForwardTz;

        impl TimeZone for SpringForwardTz {
            type Offset = FixedOffset;

            fn from_offset(_offset: &Self::Offset) -> Self {
                Self
            }

            fn offset_from_local_date(&self, _local: &NaiveDate) -> LocalResult<Self::Offset> {
                LocalResult::Single(FixedOffset::west_opt(5 * 3600).unwrap())
            }

            fn offset_from_local_datetime(
                &self,
                local: &NaiveDateTime,
            ) -> LocalResult<Self::Offset> {
                let gap_start = NaiveDate::from_ymd_opt(2026, 3, 8)
                    .unwrap()
                    .and_hms_opt(2, 0, 0)
                    .unwrap();
                let gap_end = NaiveDate::from_ymd_opt(2026, 3, 8)
                    .unwrap()
                    .and_hms_opt(3, 0, 0)
                    .unwrap();
                if *local < gap_start {
                    LocalResult::Single(FixedOffset::west_opt(5 * 3600).unwrap())
                } else if *local < gap_end {
                    LocalResult::None
                } else {
                    LocalResult::Single(FixedOffset::west_opt(4 * 3600).unwrap())
                }
            }

            fn offset_from_utc_date(&self, _utc: &NaiveDate) -> Self::Offset {
                FixedOffset::west_opt(5 * 3600).unwrap()
            }

            fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> Self::Offset {
                let switch_utc = NaiveDate::from_ymd_opt(2026, 3, 8)
                    .unwrap()
                    .and_hms_opt(7, 0, 0)
                    .unwrap();
                if *utc < switch_utc {
                    FixedOffset::west_opt(5 * 3600).unwrap()
                } else {
                    FixedOffset::west_opt(4 * 3600).unwrap()
                }
            }
        }

        // At 14:00 on DST spring-forward day, "02:30" is in the past -> must wrap to tomorrow!
        let afternoon = SpringForwardTz
            .with_ymd_and_hms(2026, 3, 8, 14, 0, 0)
            .single()
            .unwrap();
        let wrapped =
            parse_schedule_target("02:30", afternoon).expect("past DST gap must wrap to tomorrow");
        assert_eq!(
            wrapped.date_naive(),
            NaiveDate::from_ymd_opt(2026, 3, 9).unwrap()
        );
        assert_eq!(wrapped.time(), NaiveTime::from_hms_opt(2, 30, 0).unwrap());

        // At 01:30 on DST spring-forward day, "02:30" is an upcoming non-existent gap -> error!
        let before_gap = SpringForwardTz
            .with_ymd_and_hms(2026, 3, 8, 1, 30, 0)
            .single()
            .unwrap();
        let err = parse_schedule_target("02:30", before_gap)
            .expect_err("upcoming DST gap must return validation error");
        assert_eq!(err.code(), "VALIDATION_ERROR");
    }

    #[tokio::test]
    async fn near_immediate_schedule_always_fires_and_never_leaves_stale_active_slot() {
        let scheduler = QueueScheduler::new();
        for _ in 0..10 {
            let notify = Arc::new(tokio::sync::Notify::new());
            let notify_cb = Arc::clone(&notify);
            let target = Utc::now() + chrono::Duration::milliseconds(2);
            scheduler
                .schedule_at_utc(target, "imm".into(), "imm".into(), move |_| async move {
                    notify_cb.notify_one();
                })
                .expect("schedule");

            tokio::time::timeout(Duration::from_secs(2), notify.notified())
                .await
                .expect("near-immediate schedule must always trigger");
            assert!(!scheduler.status().active);
        }
    }
}
