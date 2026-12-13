//! The footer: a thin bar along the bottom of the whole window, under the sidebar and the
//! terminal area. One row by default; drag its top edge up to grow it like a console (at most
//! 40% of the screen), or fold/unfold it with the `▴/▾` button or the keybind. Rows below the
//! first are empty space for later widgets.
//!
//! The footer is a row of slots, left to right. Slot 1 is the Claude usage quota
//! (`footer_quota.rs`); the fold button sits at the right edge.
//!
//! Client presentation state only: nothing here reaches the server except the surface resize
//! that follows a height change. A drag previews the bar live and resizes the panes once, on
//! release.

use ratatui::widgets::{Clear, Widget as _};
use serde::{Deserialize, Serialize};
use std::time::Instant;

use super::footer_quota::{self, QuotaCache, QuotaClock, QuotaView};
use super::render::{display_width, put_text};
use super::*;

/// The footer never exceeds this share of the screen height.
const MAX_HEIGHT_PERCENT: u16 = 40;
/// Below this many rows there is no room for tab bar + a pane row + footer.
const MIN_ROWS_FOR_FOOTER: u16 = 3;
/// Height restored by the first unfold, before the user has ever expanded the footer.
pub(super) const DEFAULT_EXPANDED_HEIGHT: u16 = 6;
/// Width of the `▴/▾` button including its padding.
const TOGGLE_WIDTH: u16 = 3;

/// Largest footer height for a screen of `rows` rows (0 when it is too short for a footer).
pub(super) fn max_height(rows: u16) -> u16 {
    if rows < MIN_ROWS_FOR_FOOTER {
        return 0;
    }
    (u32::from(rows) * u32::from(MAX_HEIGHT_PERCENT) / 100).max(1) as u16
}

/// Rows the footer takes on a screen of `rows` rows for a requested height.
pub(super) fn effective_height(visible: bool, requested: u16, rows: u16) -> u16 {
    if !visible {
        return 0;
    }
    requested.max(1).min(max_height(rows))
}

/// Saved form. Every field is optional so older preference files still load.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct FooterPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) visible: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) height: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) expanded_height: Option<u16>,
}

#[derive(Debug)]
pub(super) struct Footer {
    pub(super) visible: bool,
    /// Requested height; the screen may allow less (`effective_height`).
    pub(super) height: u16,
    /// Height the unfold control returns to.
    pub(super) expanded_height: u16,
    pub(super) quota: QuotaCache,
}

impl Footer {
    pub(super) fn from_preferences(
        saved: Option<&FooterPreferences>,
        quota_path: Option<std::path::PathBuf>,
    ) -> Self {
        let saved = saved.cloned().unwrap_or_default();
        Self {
            visible: saved.visible.unwrap_or(true),
            height: saved.height.unwrap_or(1).max(1),
            expanded_height: saved
                .expanded_height
                .unwrap_or(DEFAULT_EXPANDED_HEIGHT)
                .max(2),
            quota: QuotaCache::new(quota_path),
        }
    }

    /// `None` while everything is at its default, so untouched files stay unchanged.
    pub(super) fn to_preferences(&self) -> Option<FooterPreferences> {
        let preferences = FooterPreferences {
            visible: (!self.visible).then_some(false),
            height: (self.height != 1).then_some(self.height),
            expanded_height: (self.expanded_height != DEFAULT_EXPANDED_HEIGHT)
                .then_some(self.expanded_height),
        };
        (preferences != FooterPreferences::default()).then_some(preferences)
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.visible.then(|| self.quota.next_deadline()).flatten()
    }
}

/// A captured drag on the footer's top edge. Only `preview` changes while it runs.
#[derive(Clone, Debug)]
pub(super) struct FooterDrag {
    press_row: u16,
    original: u16,
    pub(super) preview: u16,
    moved: bool,
}

/// Click targets of the footer from the last composed frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct FooterHits {
    pub(super) area: Rect,
    /// Top row except the button: pressing it starts a resize drag.
    pub(super) grip: Rect,
    pub(super) toggle: Rect,
}

/// Draws the footer into `area` (the whole bar, all rows) and returns its click targets.
pub(super) fn render_footer(
    buffer: &mut Buffer,
    area: Rect,
    quota: &QuotaView,
    mouse_capture: bool,
    palette: &Palette,
) -> FooterHits {
    if area.is_empty() {
        return FooterHits::default();
    }
    Clear.render(area, buffer);
    buffer.set_style(area, Style::default().bg(palette.panel_bg));
    let mut hits = FooterHits {
        area,
        ..FooterHits::default()
    };
    let mut right = area.right();
    if mouse_capture && area.width >= TOGGLE_WIDTH {
        let toggle = Rect::new(area.right() - TOGGLE_WIDTH, area.y, TOGGLE_WIDTH, 1);
        let glyph = if area.height > 1 { "▾" } else { "▴" };
        put_text(
            buffer,
            toggle.x + 1,
            toggle.y,
            1,
            glyph,
            Style::default()
                .fg(palette.accent)
                .bg(palette.panel_bg)
                .add_modifier(Modifier::BOLD),
        );
        hits.toggle = toggle;
        hits.grip = Rect::new(area.x, area.y, area.width - TOGGLE_WIDTH, 1);
        right = toggle.x;
    }
    // Slot 1: quota. Later slots start where it ends.
    let slot = Rect::new(
        area.x.saturating_add(1),
        area.y,
        right.saturating_sub(area.x.saturating_add(2)),
        1,
    );
    render_quota_slot(buffer, slot, quota, palette);
    hits
}

/// Draws the quota widget into `slot` and returns the columns it used.
fn render_quota_slot(buffer: &mut Buffer, slot: Rect, quota: &QuotaView, palette: &Palette) -> u16 {
    if slot.width == 0 {
        return 0;
    }
    let mut x = slot.x;
    for (text, style) in footer_quota::quota_segments(quota, slot.width, palette) {
        let remaining = slot.right().saturating_sub(x);
        if remaining == 0 {
            break;
        }
        let width = display_width(&text).min(remaining);
        put_text(buffer, x, slot.y, width, &text, style.bg(palette.panel_bg));
        x += width;
    }
    x - slot.x
}

impl ClientShellState {
    /// Rows the footer takes at the size of the last composed frame.
    pub(super) fn footer_rows(&self) -> u16 {
        self.last_composed_size
            .map_or(0, |(_, rows)| self.footer_rows_for(rows))
    }

    pub(super) fn footer_rows_for(&self, rows: u16) -> u16 {
        effective_height(self.footer.visible, self.footer.height, rows)
    }

    /// Area the footer is drawn into this frame: the laid-out one, or the live drag preview.
    pub(super) fn footer_render_area(&self, layout: &ClientShellLayout, size: (u16, u16)) -> Rect {
        match &self.chrome_drag {
            Some(ClientChromeDrag::Footer(drag)) => {
                let height = drag.preview.min(size.1);
                Rect::new(0, size.1 - height, size.0, height)
            }
            _ => layout.footer,
        }
    }

    /// A height or visibility change: save it and, when the panes' share of the screen moved,
    /// request the one surface resize.
    fn footer_changed(&mut self, rows_before: u16, outcome: &mut ClientShellInput) {
        self.persist_chrome_preferences(outcome);
        if self.footer_rows() != rows_before {
            self.invalidate_pane_surface();
            outcome.resize = true;
        }
        outcome.repaint = true;
    }

    pub(super) fn set_footer_visible(&mut self, visible: bool, outcome: &mut ClientShellInput) {
        if self.footer.visible == visible {
            outcome.repaint = true;
            return;
        }
        let before = self.footer_rows();
        self.footer.visible = visible;
        self.footer_changed(before, outcome);
    }

    pub(super) fn toggle_footer_visible(&mut self, outcome: &mut ClientShellInput) {
        self.set_footer_visible(!self.footer.visible, outcome);
    }

    pub(super) fn set_footer_height(&mut self, height: u16, outcome: &mut ClientShellInput) {
        let before = self.footer_rows();
        self.footer.height = height.max(1);
        if height > 1 {
            self.footer.expanded_height = height;
        }
        self.footer_changed(before, outcome);
    }

    /// Folds an expanded footer to one row, or unfolds it to its last height. A hidden footer
    /// is shown instead.
    pub(super) fn toggle_footer_fold(&mut self, outcome: &mut ClientShellInput) {
        if !self.footer.visible {
            self.set_footer_visible(true, outcome);
        } else if self.footer.height > 1 {
            self.set_footer_height(1, outcome);
        } else {
            self.set_footer_height(self.footer.expanded_height, outcome);
        }
    }

    /// Handles a left press on the footer. Returns whether it was consumed.
    pub(super) fn press_footer(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        if self.overlay.is_some() {
            return false;
        }
        if super::contains(self.hits.footer.toggle, point) {
            self.toggle_footer_fold(outcome);
            return true;
        }
        if super::contains(self.hits.footer.grip, point) {
            let original = self.footer_rows();
            self.chrome_drag = Some(ClientChromeDrag::Footer(FooterDrag {
                press_row: point.1,
                original,
                preview: original,
                moved: false,
            }));
            outcome.repaint = true;
            return true;
        }
        false
    }

    fn footer_drag_height(&self, drag: &FooterDrag, row: u16) -> u16 {
        let rows = self.last_composed_size.map_or(0, |(_, rows)| rows);
        let desired = i32::from(drag.original) + i32::from(drag.press_row) - i32::from(row);
        let limit = i32::from(max_height(rows).max(1));
        desired.clamp(1, limit) as u16
    }

    pub(super) fn drag_footer(&mut self, row: u16, outcome: &mut ClientShellInput) {
        let Some(ClientChromeDrag::Footer(drag)) = self.chrome_drag.as_ref() else {
            return;
        };
        let preview = self.footer_drag_height(drag, row);
        if let Some(ClientChromeDrag::Footer(drag)) = self.chrome_drag.as_mut() {
            drag.moved |= row != drag.press_row;
            drag.preview = preview;
        }
        outcome.repaint = true;
    }

    pub(super) fn release_footer(
        &mut self,
        drag: FooterDrag,
        row: u16,
        outcome: &mut ClientShellInput,
    ) {
        outcome.repaint = true;
        if !drag.moved {
            return;
        }
        let height = self.footer_drag_height(&drag, row);
        if height != drag.original {
            self.set_footer_height(height, outcome);
        }
    }

    /// Reads the quota file when a poll is due; never called from render.
    pub(crate) fn tick_footer(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if !self.footer.visible {
            return;
        }
        if self.footer.quota.tick_if_due(now, QuotaClock::system) {
            outcome.repaint = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_is_capped_at_forty_percent_and_never_below_one() {
        assert_eq!(max_height(2), 0);
        assert_eq!(max_height(3), 1);
        assert_eq!(max_height(4), 1);
        assert_eq!(max_height(12), 4);
        assert_eq!(max_height(30), 12);
        assert_eq!(max_height(100), 40);
        assert_eq!(effective_height(true, 1, 30), 1);
        assert_eq!(effective_height(true, 0, 30), 1);
        assert_eq!(effective_height(true, 50, 30), 12);
        assert_eq!(effective_height(true, 50, 4), 1);
        assert_eq!(effective_height(true, 5, 2), 0);
        assert_eq!(effective_height(false, 5, 30), 0);
    }

    #[test]
    fn defaults_serialize_to_nothing() {
        assert_eq!(Footer::from_preferences(None, None).to_preferences(), None);
    }

    #[test]
    fn preferences_round_trip() {
        let mut footer = Footer::from_preferences(None, None);
        footer.visible = false;
        footer.height = 7;
        footer.expanded_height = 9;
        let json = serde_json::to_string(&footer.to_preferences()).unwrap_or_default();
        let saved: Option<FooterPreferences> = serde_json::from_str(&json).unwrap_or_default();
        let restored = Footer::from_preferences(saved.as_ref(), None);
        assert!(!restored.visible);
        assert_eq!((restored.height, restored.expanded_height), (7, 9));
    }

    #[test]
    fn partial_and_out_of_range_preferences_fill_in_defaults() {
        let saved: FooterPreferences =
            serde_json::from_str(r#"{"height":0,"expanded_height":1}"#).unwrap_or_default();
        let footer = Footer::from_preferences(Some(&saved), None);
        assert!(footer.visible);
        assert_eq!(footer.height, 1);
        assert_eq!(footer.expanded_height, 2);
    }
}
