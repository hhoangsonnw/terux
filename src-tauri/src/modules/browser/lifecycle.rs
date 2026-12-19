//! Pure browser lifecycle policy: media suspension on hide, idle/pressure tab
//! sleeping eligibility, and LRU reclamation ordering.

use std::time::{Duration, Instant};

use super::SubTabKey;

pub const IDLE_SLEEP_AFTER: Duration = Duration::from_secs(10 * 60);
pub const REAPER_POLL_INTERVAL: Duration = Duration::from_secs(60);
pub const WARN_PRESSURE_MIN_HIDDEN: Duration = Duration::from_secs(30);

const MIN_IDLE_SLEEP_OVERRIDE_SECS: u64 = 5;
const MIN_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Resolve idle sleep threshold from an optional seconds override (`>= 5s` required).
pub fn resolve_idle_sleep_after(override_secs: Option<u64>) -> Duration {
    match override_secs {
        Some(secs) if secs >= MIN_IDLE_SLEEP_OVERRIDE_SECS => Duration::from_secs(secs),
        _ => IDLE_SLEEP_AFTER,
    }
}

/// Choose reaper poll cadence matching the active idle timeout.
pub fn resolve_reaper_poll_interval(idle_after: Duration) -> Duration {
    if idle_after < REAPER_POLL_INTERVAL {
        (idle_after / 2).max(MIN_POLL_INTERVAL)
    } else {
        REAPER_POLL_INTERVAL
    }
}

/// Read runtime idle sleep timeout, honoring `TETRA_BROWSER_IDLE_SLEEP_SECS` if valid.
pub fn configured_idle_sleep_after() -> Duration {
    let parsed = std::env::var("TETRA_BROWSER_IDLE_SLEEP_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok());
    resolve_idle_sleep_after(parsed)
}

/// Decision for whether a webview's active media playback should change on visibility updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaSuspensionAction {
    Suspend,
    Resume,
    PreserveActiveCapture,
}

/// System memory pressure severity derived from macOS GCD memory-pressure flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPressureLevel {
    Warn,
    Critical,
}

/// Runtime WebKit capture/playback state queried before committing an idle sleep.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LiveMediaFlags {
    pub camera_or_mic_active: bool,
    pub media_playing: bool,
}

/// Snapshot of sub-tab metadata used to evaluate sleep eligibility without side effects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SleepCandidate {
    pub key: SubTabKey,
    pub visible: bool,
    pub sleeping: bool,
    pub has_restorable_url: bool,
    pub devtools_open: bool,
    pub is_popup_related: bool,
    pub has_live_popup_child: bool,
    pub has_active_download: bool,
    pub hidden_for: Option<Duration>,
    pub last_active_at: Instant,
}

/// Decide whether hiding/showing a sub-tab should suspend or resume WebKit media playback.
pub fn decide_media_suspension(visible: bool, camera_or_mic_active: bool) -> MediaSuspensionAction {
    if visible {
        MediaSuspensionAction::Resume
    } else if camera_or_mic_active {
        MediaSuspensionAction::PreserveActiveCapture
    } else {
        MediaSuspensionAction::Suspend
    }
}

/// Static metadata gate before querying WebKit for live capture/playback activity.
pub fn is_base_sleep_eligible(candidate: &SleepCandidate) -> bool {
    !candidate.visible
        && !candidate.sleeping
        && candidate.has_restorable_url
        && !candidate.devtools_open
        && !candidate.is_popup_related
        && !candidate.has_live_popup_child
        && !candidate.has_active_download
}

/// Returns true only when neither camera/microphone capture nor audible/video playback is active.
pub fn is_live_media_sleep_safe(flags: LiveMediaFlags) -> bool {
    !flags.camera_or_mic_active && !flags.media_playing
}

fn sorted_eligible_keys<'a>(
    candidates: impl Iterator<Item = &'a SleepCandidate>,
) -> Vec<SubTabKey> {
    let mut rows: Vec<(Instant, SubTabKey)> = candidates
        .map(|c| (c.last_active_at, c.key))
        .collect();
    rows.sort_unstable();
    rows.into_iter().map(|(_, key)| key).collect()
}

/// Select hidden sub-tabs that have stayed idle for at least `idle_after`, ordered LRU first.
pub fn select_idle_sleep_keys(
    candidates: &[SleepCandidate],
    idle_after: Duration,
) -> Vec<SubTabKey> {
    sorted_eligible_keys(
        candidates
            .iter()
            .filter(|c| is_base_sleep_eligible(c) && c.hidden_for.is_some_and(|d| d >= idle_after)),
    )
}

/// Select hidden sub-tabs to reclaim under macOS memory pressure, ordered LRU first.
pub fn select_pressure_sleep_keys(
    candidates: &[SleepCandidate],
    level: MemoryPressureLevel,
    warn_min_hidden: Duration,
) -> Vec<SubTabKey> {
    match level {
        MemoryPressureLevel::Warn => {
            let mut keys = sorted_eligible_keys(candidates.iter().filter(|c| {
                is_base_sleep_eligible(c) && c.hidden_for.is_some_and(|d| d >= warn_min_hidden)
            }));
            let keep = keys.len().div_ceil(2);
            keys.truncate(keep);
            keys
        }
        MemoryPressureLevel::Critical => {
            sorted_eligible_keys(candidates.iter().filter(|c| is_base_sleep_eligible(c)))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        IDLE_SLEEP_AFTER, LiveMediaFlags, MediaSuspensionAction, MemoryPressureLevel,
        REAPER_POLL_INTERVAL, SleepCandidate, WARN_PRESSURE_MIN_HIDDEN, decide_media_suspension,
        is_base_sleep_eligible, is_live_media_sleep_safe, resolve_idle_sleep_after,
        resolve_reaper_poll_interval, select_idle_sleep_keys, select_pressure_sleep_keys,
    };

    fn make_candidate(
        tab_id: u32,
        sub_tab_id: u32,
        hidden_secs: Option<u64>,
        last_active_at: Instant,
    ) -> SleepCandidate {
        SleepCandidate {
            key: (tab_id, sub_tab_id),
            visible: hidden_secs.is_none(),
            sleeping: false,
            has_restorable_url: true,
            devtools_open: false,
            is_popup_related: false,
            has_live_popup_child: false,
            has_active_download: false,
            hidden_for: hidden_secs.map(Duration::from_secs),
            last_active_at,
        }
    }

    #[test]
    fn suspends_hidden_media_unless_camera_or_mic_is_active() {
        assert_eq!(
            decide_media_suspension(false, false),
            MediaSuspensionAction::Suspend
        );
        assert_eq!(
            decide_media_suspension(false, true),
            MediaSuspensionAction::PreserveActiveCapture
        );
        assert_eq!(
            decide_media_suspension(true, false),
            MediaSuspensionAction::Resume
        );
        assert_eq!(
            decide_media_suspension(true, true),
            MediaSuspensionAction::Resume
        );
    }

    #[test]
    fn idle_sleep_selects_only_long_hidden_eligible_tabs_in_lru_order() {
        let base = Instant::now();
        let candidates = vec![
            make_candidate(1, 1, None, base),
            make_candidate(1, 2, Some(599), base - Duration::from_secs(599)),
            make_candidate(1, 3, Some(620), base - Duration::from_secs(620)),
            make_candidate(2, 1, Some(900), base - Duration::from_secs(900)),
        ];

        assert_eq!(
            select_idle_sleep_keys(&candidates, IDLE_SLEEP_AFTER),
            vec![(2, 1), (1, 3)]
        );
    }

    #[test]
    fn sleep_guards_protect_calls_popups_downloads_devtools_and_blank_tabs() {
        let now = Instant::now();
        let old = now - Duration::from_secs(1200);

        let mut popup = make_candidate(1, 1_000_000, Some(1200), old);
        popup.is_popup_related = true;
        assert!(!is_base_sleep_eligible(&popup));

        let mut opener_with_popup = make_candidate(1, 2, Some(1200), old);
        opener_with_popup.has_live_popup_child = true;
        assert!(!is_base_sleep_eligible(&opener_with_popup));

        let mut downloading = make_candidate(1, 3, Some(1200), old);
        downloading.has_active_download = true;
        assert!(!is_base_sleep_eligible(&downloading));

        let mut devtools = make_candidate(1, 4, Some(1200), old);
        devtools.devtools_open = true;
        assert!(!is_base_sleep_eligible(&devtools));

        let mut blank = make_candidate(1, 5, Some(1200), old);
        blank.has_restorable_url = false;
        assert!(!is_base_sleep_eligible(&blank));

        let mut already_sleeping = make_candidate(1, 6, Some(1200), old);
        already_sleeping.sleeping = true;
        assert!(!is_base_sleep_eligible(&already_sleeping));

        assert!(!is_live_media_sleep_safe(LiveMediaFlags {
            camera_or_mic_active: true,
            media_playing: false,
        }));
        assert!(!is_live_media_sleep_safe(LiveMediaFlags {
            camera_or_mic_active: false,
            media_playing: true,
        }));
        assert!(is_live_media_sleep_safe(LiveMediaFlags::default()));
    }

    #[test]
    fn memory_pressure_warn_sleeps_oldest_half_and_critical_sleeps_all_eligible() {
        let now = Instant::now();
        let candidates = vec![
            make_candidate(1, 1, Some(10), now - Duration::from_secs(10)),
            make_candidate(1, 2, Some(45), now - Duration::from_secs(45)),
            make_candidate(1, 3, Some(120), now - Duration::from_secs(120)),
            make_candidate(1, 4, Some(300), now - Duration::from_secs(300)),
        ];

        assert_eq!(
            select_pressure_sleep_keys(
                &candidates,
                MemoryPressureLevel::Warn,
                WARN_PRESSURE_MIN_HIDDEN,
            ),
            vec![(1, 4), (1, 3)]
        );
        assert_eq!(
            select_pressure_sleep_keys(
                &candidates,
                MemoryPressureLevel::Critical,
                WARN_PRESSURE_MIN_HIDDEN,
            ),
            vec![(1, 4), (1, 3), (1, 2), (1, 1)]
        );
    }

    #[test]
    fn resolves_idle_sleep_and_poll_overrides() {
        assert_eq!(resolve_idle_sleep_after(None), IDLE_SLEEP_AFTER);
        assert_eq!(resolve_idle_sleep_after(Some(1)), IDLE_SLEEP_AFTER);
        assert_eq!(
            resolve_reaper_poll_interval(IDLE_SLEEP_AFTER),
            REAPER_POLL_INTERVAL
        );

        let fast = resolve_idle_sleep_after(Some(20));
        assert_eq!(fast, Duration::from_secs(20));
        assert_eq!(resolve_reaper_poll_interval(fast), Duration::from_secs(10));

        let min_fast = resolve_idle_sleep_after(Some(5));
        assert_eq!(min_fast, Duration::from_secs(5));
        assert_eq!(
            resolve_reaper_poll_interval(min_fast),
            Duration::from_millis(2500)
        );
    }
}
