//! Claude usage quota shown in the footer's first slot.
//!
//! A Claude Code status-line script merges the rate-limit fields of its stdin JSON into
//! `~/.cache/herdr/quota.json` (see `plan/scripts/herdr-quota.sh`). The client reads that file
//! from its timer tick at most every `QUOTA_POLL_INTERVAL` and caches a ready-to-draw view;
//! rendering only reads the cache and never touches the file system or the clock.
//!
//! File format (every field optional, unknown fields ignored):
//!
//! ```json
//! {"five_hour":{"pct":48.0,"resets_at":1765000000},
//!  "seven_day":{"pct":22.0,"resets_at":1765400000},
//!  "updated_at":1765000000}
//! ```

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::render::display_width;
use super::*;

/// Minimum spacing between reads of the quota file.
pub(super) const QUOTA_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// A file not updated for this long is shown grey and marked stale.
pub(super) const QUOTA_STALE_AFTER_SECS: i64 = 10 * 60;
/// The file is tiny; anything bigger is not ours and is only read up to this many bytes.
const QUOTA_MAX_BYTES: u64 = 64 * 1024;

/// Location: `$HERDR_QUOTA_FILE`, else `~/.cache/herdr/quota.json`.
///
/// `XDG_CACHE_HOME` is deliberately ignored: herdr sessions set it per instance, so the
/// writer (a Claude Code status line inside some pane) and this reader would disagree.
pub(super) fn default_quota_path() -> Option<PathBuf> {
    quota_path_from(
        std::env::var_os("HERDR_QUOTA_FILE"),
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")),
    )
}

fn quota_path_from(
    override_file: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    let absolute = |value: Option<std::ffi::OsString>| {
        value
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && !path.as_os_str().is_empty())
    };
    absolute(override_file)
        .or_else(|| absolute(home).map(|home| home.join(".cache").join("herdr").join("quota.json")))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct QuotaWindow {
    pub(super) percent: f64,
    pub(super) resets_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct QuotaReading {
    pub(super) five_hour: Option<QuotaWindow>,
    pub(super) seven_day: Option<QuotaWindow>,
    pub(super) updated_at: Option<i64>,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite())
}

fn window(value: Option<&Value>) -> Option<QuotaWindow> {
    let object = value?.as_object()?;
    let percent = number(object.get("pct")?)?.clamp(0.0, 100.0);
    let resets_at = object
        .get("resets_at")
        .and_then(number)
        .map(|seconds| seconds as i64);
    Some(QuotaWindow { percent, resets_at })
}

/// Reads the file contents. `None` when the text is not a JSON object or carries no window at
/// all; windows with a missing or malformed `pct` are skipped on their own.
pub(super) fn parse_quota(text: &str) -> Option<QuotaReading> {
    let value: Value = serde_json::from_str(text).ok()?;
    let object = value.as_object()?;
    let reading = QuotaReading {
        five_hour: window(object.get("five_hour")),
        seven_day: window(object.get("seven_day")),
        updated_at: object
            .get("updated_at")
            .and_then(number)
            .map(|seconds| seconds as i64),
    };
    (reading.five_hour.is_some() || reading.seven_day.is_some()).then_some(reading)
}

/// Wall-clock facts for one refresh, injected so tests do not depend on the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct QuotaClock {
    pub(super) now_epoch: i64,
    /// Seconds east of UTC for the local zone.
    pub(super) utc_offset_secs: i32,
}

impl QuotaClock {
    pub(super) fn system() -> Self {
        let now = time::OffsetDateTime::now_utc();
        // The platform layer only exposes the local wall clock; the difference to UTC is the
        // zone offset, rounded to the quarter hour so the two reads need not be simultaneous.
        let utc_offset_secs = crate::platform::local_datetime()
            .map(|local| {
                let utc = time::PrimitiveDateTime::new(now.date(), now.time());
                let seconds = (local - utc).whole_seconds();
                (((seconds as f64) / 900.0).round() as i64 * 900).clamp(-86_400, 86_400) as i32
            })
            .unwrap_or(0);
        Self {
            now_epoch: now.unix_timestamp(),
            utc_offset_secs,
        }
    }
}

/// `HH:MM` when the moment falls on today's local date, the weekday (`Mon`) otherwise.
pub(super) fn format_reset(resets_at: i64, clock: QuotaClock) -> Option<String> {
    let offset = time::UtcOffset::from_whole_seconds(clock.utc_offset_secs).ok()?;
    let reset = time::OffsetDateTime::from_unix_timestamp(resets_at)
        .ok()?
        .to_offset(offset);
    let today = time::OffsetDateTime::from_unix_timestamp(clock.now_epoch)
        .ok()?
        .to_offset(offset)
        .date();
    if reset.date() == today {
        Some(format!("{:02}:{:02}", reset.hour(), reset.minute()))
    } else {
        let name = reset.weekday().to_string();
        Some(name.chars().take(3).collect())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WindowView {
    pub(super) percent: u8,
    pub(super) reset: Option<String>,
    /// The reset moment has passed, so the number belongs to the previous window.
    pub(super) outdated: bool,
}

fn window_view(window: &QuotaWindow, clock: QuotaClock) -> WindowView {
    let outdated = window
        .resets_at
        .is_some_and(|resets_at| resets_at <= clock.now_epoch);
    WindowView {
        percent: window.percent.round().clamp(0.0, 100.0) as u8,
        reset: window
            .resets_at
            .filter(|_| !outdated)
            .and_then(|resets_at| format_reset(resets_at, clock)),
        outdated,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum QuotaView {
    /// No file, unreadable, or nothing usable in it.
    #[default]
    Unavailable,
    Ready {
        five_hour: Option<WindowView>,
        seven_day: Option<WindowView>,
        stale: bool,
    },
}

pub(super) fn quota_view(reading: &QuotaReading, clock: QuotaClock) -> QuotaView {
    let stale = reading
        .updated_at
        .is_some_and(|updated| clock.now_epoch.saturating_sub(updated) > QUOTA_STALE_AFTER_SECS);
    QuotaView::Ready {
        five_hour: reading.five_hour.as_ref().map(|w| window_view(w, clock)),
        seven_day: reading.seven_day.as_ref().map(|w| window_view(w, clock)),
        stale,
    }
}

fn read_limited(path: &Path) -> Option<(String, Option<i64>)> {
    let file = std::fs::File::open(path).ok()?;
    let modified = file
        .metadata()
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .and_then(|age| i64::try_from(age.as_secs()).ok());
    let mut text = String::new();
    file.take(QUOTA_MAX_BYTES).read_to_string(&mut text).ok()?;
    Some((text, modified))
}

/// Cached quota view plus the poll schedule. The path is injected for tests.
#[derive(Debug)]
pub(super) struct QuotaCache {
    path: Option<PathBuf>,
    pub(super) view: QuotaView,
    next_poll: Option<Instant>,
}

impl QuotaCache {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            view: QuotaView::Unavailable,
            next_poll: None,
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        // Before the first poll the next timer tick reads the file; no deadline is needed.
        self.next_poll
    }

    /// Like `tick`, but only asks for the clock when a poll is actually due.
    pub(super) fn tick_if_due(&mut self, now: Instant, clock: impl FnOnce() -> QuotaClock) -> bool {
        if self.next_poll.is_some_and(|due| now < due) {
            return false;
        }
        self.tick(now, clock())
    }

    /// Reads the file when a poll is due. Returns whether the cached view changed.
    pub(super) fn tick(&mut self, now: Instant, clock: QuotaClock) -> bool {
        if self.next_poll.is_some_and(|due| now < due) {
            return false;
        }
        self.next_poll = Some(now + QUOTA_POLL_INTERVAL);
        let view = self
            .path
            .as_deref()
            .and_then(read_limited)
            .and_then(|(text, modified)| {
                let mut reading = parse_quota(&text)?;
                // Without its own timestamp the file's modification time says how fresh it is.
                reading.updated_at = reading.updated_at.or(modified);
                Some(quota_view(&reading, clock))
            })
            .unwrap_or(QuotaView::Unavailable);
        let changed = view != self.view;
        self.view = view;
        changed
    }
}

const BAR_FILLED: &str = "▓";
const BAR_EMPTY: &str = "░";

fn bar(percent: u8, cells: u16) -> (String, String) {
    let filled =
        ((u32::from(percent) * u32::from(cells) + 50) / 100).min(u32::from(cells)) as usize;
    (
        BAR_FILLED.repeat(filled),
        BAR_EMPTY.repeat(usize::from(cells) - filled),
    )
}

fn percent_color(percent: u8, palette: &Palette) -> ratatui::style::Color {
    match percent {
        0..=59 => palette.green,
        60..=84 => palette.yellow,
        _ => palette.red,
    }
}

/// How much of the widget to draw; the renderer picks the richest that fits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Detail {
    bar_cells: u16,
    resets: bool,
}

const DETAILS: [Detail; 4] = [
    Detail {
        bar_cells: 8,
        resets: true,
    },
    Detail {
        bar_cells: 8,
        resets: false,
    },
    Detail {
        bar_cells: 4,
        resets: false,
    },
    Detail {
        bar_cells: 0,
        resets: false,
    },
];

type Segments = Vec<(String, Style)>;

fn window_segments(
    label: &str,
    view: Option<&WindowView>,
    dim: bool,
    detail: Detail,
    palette: &Palette,
) -> Segments {
    let grey = Style::default().fg(palette.overlay0);
    let label_style = if dim {
        grey
    } else {
        Style::default().fg(palette.subtext0)
    };
    let mut segments: Segments = vec![(label.to_owned(), label_style)];
    let Some(view) = view else {
        if detail.bar_cells > 0 {
            segments.push((
                format!(" {}", BAR_EMPTY.repeat(usize::from(detail.bar_cells))),
                grey,
            ));
        }
        segments.push((" --".to_owned(), grey));
        return segments;
    };
    let dim = dim || view.outdated;
    let accent = if dim {
        grey
    } else {
        Style::default().fg(percent_color(view.percent, palette))
    };
    if detail.bar_cells > 0 {
        let (filled, empty) = bar(view.percent, detail.bar_cells);
        segments.push((" ".to_owned(), grey));
        segments.push((filled, accent));
        segments.push((empty, grey));
    }
    segments.push((format!(" {}%", view.percent), accent));
    if detail.resets {
        if let Some(reset) = &view.reset {
            segments.push((format!(" · {reset}"), grey));
        }
    }
    segments
}

fn segments_width(segments: &Segments) -> u16 {
    segments
        .iter()
        .map(|(text, _)| display_width(text))
        .fold(0, u16::saturating_add)
}

/// Builds the widget for `width` columns, richest detail first.
pub(super) fn quota_segments(view: &QuotaView, width: u16, palette: &Palette) -> Segments {
    let grey = Style::default().fg(palette.overlay0);
    let (five_hour, seven_day, stale) = match view {
        QuotaView::Unavailable => return vec![("quota: n/a".to_owned(), grey)],
        QuotaView::Ready {
            five_hour,
            seven_day,
            stale,
        } => (five_hour, seven_day, *stale),
    };
    let build = |detail: Detail, week_label: &str, tag: bool| {
        let mut segments = window_segments("5h", five_hour.as_ref(), stale, detail, palette);
        segments.push(("   ".to_owned(), grey));
        segments.extend(window_segments(
            week_label,
            seven_day.as_ref(),
            stale,
            detail,
            palette,
        ));
        if stale && tag {
            segments.push((" stale".to_owned(), grey));
        }
        segments
    };
    for detail in DETAILS {
        let segments = build(detail, "week", true);
        if segments_width(&segments) <= width {
            return segments;
        }
    }
    // Very narrow: shorter label, no tag; the caller clips whatever still does not fit.
    build(DETAILS[3], "wk", false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(now_epoch: i64, utc_offset_secs: i32) -> QuotaClock {
        QuotaClock {
            now_epoch,
            utc_offset_secs,
        }
    }

    // 2025-11-24 (a Monday) 12:00:00 UTC.
    const NOON: i64 = 1_763_985_600;

    #[test]
    fn quota_path_is_the_override_or_home_cache_never_xdg() {
        assert_eq!(
            quota_path_from(Some("/tmp/q.json".into()), Some("/home/u".into())),
            Some(PathBuf::from("/tmp/q.json"))
        );
        assert_eq!(
            quota_path_from(None, Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.cache/herdr/quota.json"))
        );
        assert_eq!(
            quota_path_from(Some("relative.json".into()), Some("/home/u".into())),
            Some(PathBuf::from("/home/u/.cache/herdr/quota.json"))
        );
        assert_eq!(quota_path_from(None, None), None);
    }

    #[test]
    fn parses_a_full_file() {
        let reading = parse_quota(
            r#"{"five_hour":{"pct":48.0,"resets_at":1763989200},
                "seven_day":{"pct":22,"resets_at":1764400000},"updated_at":1763985000,"extra":1}"#,
        )
        .expect("reading");
        assert_eq!(
            reading.five_hour,
            Some(QuotaWindow {
                percent: 48.0,
                resets_at: Some(1_763_989_200)
            })
        );
        assert_eq!(reading.seven_day.map(|w| w.percent), Some(22.0));
        assert_eq!(reading.updated_at, Some(1_763_985_000));
    }

    #[test]
    fn tolerates_missing_and_malformed_fields() {
        let only_week = parse_quota(r#"{"seven_day":{"pct":10}}"#).expect("reading");
        assert_eq!(only_week.five_hour, None);
        assert_eq!(
            only_week.seven_day,
            Some(QuotaWindow {
                percent: 10.0,
                resets_at: None
            })
        );
        assert_eq!(only_week.updated_at, None);
        // A window without a usable pct is skipped, the other one survives.
        let mixed =
            parse_quota(r#"{"five_hour":{"pct":"lots"},"seven_day":{"pct":150}}"#).expect("mix");
        assert_eq!(mixed.five_hour, None);
        assert_eq!(mixed.seven_day.map(|w| w.percent), Some(100.0));
        for bad in [
            "",
            "{",
            "[]",
            "null",
            r#"{"updated_at":1}"#,
            r#"{"five_hour":3}"#,
        ] {
            assert_eq!(parse_quota(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn reset_is_clock_time_today_and_weekday_otherwise() {
        // UTC+2: noon UTC is 14:00 local, still Monday.
        let local = clock(NOON, 2 * 3600);
        assert_eq!(
            format_reset(NOON + 20 * 60, local).as_deref(),
            Some("14:20")
        );
        assert_eq!(format_reset(NOON + 86_400, local).as_deref(), Some("Tue"));
        // Local date, not UTC date: 23:00 UTC Monday is already Tuesday at UTC+2.
        assert_eq!(
            format_reset(NOON + 11 * 3600, local).as_deref(),
            Some("Tue")
        );
        // UTC-5: noon UTC is 07:00 Monday; 04:00 UTC Tuesday is 23:00 Monday.
        let west = clock(NOON, -5 * 3600);
        assert_eq!(
            format_reset(NOON + 16 * 3600, west).as_deref(),
            Some("23:00")
        );
    }

    #[test]
    fn stale_after_ten_minutes_and_outdated_windows_are_flagged() {
        let reading = QuotaReading {
            five_hour: Some(QuotaWindow {
                percent: 48.4,
                resets_at: Some(NOON + 1200),
            }),
            seven_day: Some(QuotaWindow {
                percent: 22.0,
                resets_at: Some(NOON - 5),
            }),
            updated_at: Some(NOON - QUOTA_STALE_AFTER_SECS),
        };
        let QuotaView::Ready {
            five_hour,
            seven_day,
            stale,
        } = quota_view(&reading, clock(NOON, 0))
        else {
            panic!("ready");
        };
        assert!(!stale, "exactly ten minutes is still fresh");
        let five_hour = five_hour.expect("5h");
        assert_eq!(
            (five_hour.percent, five_hour.reset.as_deref()),
            (48, Some("12:20"))
        );
        let seven_day = seven_day.expect("week");
        assert!(seven_day.outdated && seven_day.reset.is_none());

        let later = QuotaReading {
            updated_at: Some(NOON - QUOTA_STALE_AFTER_SECS - 1),
            ..reading
        };
        assert!(matches!(
            quota_view(&later, clock(NOON, 0)),
            QuotaView::Ready { stale: true, .. }
        ));
    }

    fn temp_file(name: &str, text: Option<&str>) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("herdr-quota-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("quota.json");
        if let Some(text) = text {
            std::fs::write(&path, text).expect("write");
        }
        path
    }

    #[test]
    fn cache_reads_at_most_every_five_seconds() {
        let path = temp_file("poll", Some(r#"{"five_hour":{"pct":30}}"#));
        let mut cache = QuotaCache::new(Some(path.clone()));
        let start = Instant::now();
        let at = clock(NOON, 0);
        assert!(cache.tick(start, at), "first tick reads the file");
        assert!(matches!(cache.view, QuotaView::Ready { .. }));

        std::fs::write(&path, r#"{"five_hour":{"pct":31}}"#).expect("rewrite");
        assert!(!cache.tick(start + Duration::from_secs(4), at), "too early");
        assert!(matches!(
            &cache.view,
            QuotaView::Ready { five_hour: Some(w), .. } if w.percent == 30
        ));
        assert!(cache.tick(start + Duration::from_secs(5), at));
        assert!(matches!(
            &cache.view,
            QuotaView::Ready { five_hour: Some(w), .. } if w.percent == 31
        ));
        assert_eq!(cache.next_deadline(), Some(start + Duration::from_secs(10)));

        std::fs::remove_file(&path).expect("remove");
        assert!(cache.tick(start + Duration::from_secs(10), at));
        assert_eq!(cache.view, QuotaView::Unavailable);
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    #[test]
    fn missing_or_invalid_file_is_unavailable() {
        let missing = temp_file("missing", None);
        let mut cache = QuotaCache::new(Some(missing.clone()));
        assert!(!cache.tick(Instant::now(), clock(NOON, 0)));
        assert_eq!(cache.view, QuotaView::Unavailable);
        std::fs::write(&missing, "not json").expect("write");
        let mut cache = QuotaCache::new(Some(missing.clone()));
        cache.tick(Instant::now(), clock(NOON, 0));
        assert_eq!(cache.view, QuotaView::Unavailable);
        assert_eq!(QuotaCache::new(None).next_deadline(), None);
        let _ = std::fs::remove_dir_all(missing.parent().expect("dir"));
    }

    #[test]
    fn file_mtime_stands_in_for_a_missing_updated_at() {
        let path = temp_file("mtime", Some(r#"{"five_hour":{"pct":30}}"#));
        let mut cache = QuotaCache::new(Some(path.clone()));
        // The file was just written, so a clock an hour later sees it as stale.
        let mtime = std::fs::metadata(&path)
            .and_then(|meta| meta.modified())
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_secs() as i64;
        cache.tick(Instant::now(), clock(mtime + 3600, 0));
        assert!(matches!(cache.view, QuotaView::Ready { stale: true, .. }));
        let _ = std::fs::remove_dir_all(path.parent().expect("dir"));
    }

    fn text(segments: &Segments) -> String {
        segments.iter().map(|(text, _)| text.as_str()).collect()
    }

    fn ready(stale: bool) -> QuotaView {
        QuotaView::Ready {
            five_hour: Some(WindowView {
                percent: 48,
                reset: Some("14:20".into()),
                outdated: false,
            }),
            seven_day: Some(WindowView {
                percent: 22,
                reset: Some("Mon".into()),
                outdated: false,
            }),
            stale,
        }
    }

    #[test]
    fn widget_shrinks_to_fit_the_width() {
        let palette = Palette::catppuccin();
        let full = quota_segments(&ready(false), 80, &palette);
        assert_eq!(
            text(&full),
            "5h ▓▓▓▓░░░░ 48% · 14:20   week ▓▓░░░░░░ 22% · Mon"
        );
        let no_resets = quota_segments(&ready(false), 40, &palette);
        assert_eq!(text(&no_resets), "5h ▓▓▓▓░░░░ 48%   week ▓▓░░░░░░ 22%");
        let short_bars = quota_segments(&ready(false), 30, &palette);
        assert_eq!(text(&short_bars), "5h ▓▓░░ 48%   week ▓░░░ 22%");
        let bare = quota_segments(&ready(false), 20, &palette);
        assert_eq!(text(&bare), "5h 48%   week 22%");
        let narrowest = quota_segments(&ready(false), 10, &palette);
        assert_eq!(text(&narrowest), "5h 48%   wk 22%");
    }

    #[test]
    fn stale_widget_is_grey_and_tagged() {
        let palette = Palette::catppuccin();
        let stale = quota_segments(&ready(true), 80, &palette);
        assert!(text(&stale).ends_with(" stale"));
        assert!(stale
            .iter()
            .all(|(_, style)| style.fg == Some(palette.overlay0)));
        let fresh = quota_segments(&ready(false), 80, &palette);
        assert!(fresh
            .iter()
            .any(|(_, style)| style.fg == Some(palette.green)));
    }

    #[test]
    fn missing_window_and_unavailable_render_placeholders() {
        let palette = Palette::catppuccin();
        assert_eq!(
            text(&quota_segments(&QuotaView::Unavailable, 80, &palette)),
            "quota: n/a"
        );
        let partial = QuotaView::Ready {
            five_hour: None,
            seven_day: Some(WindowView {
                percent: 100,
                reset: None,
                outdated: false,
            }),
            stale: false,
        };
        assert_eq!(
            text(&quota_segments(&partial, 80, &palette)),
            "5h ░░░░░░░░ --   week ▓▓▓▓▓▓▓▓ 100%"
        );
    }
}
