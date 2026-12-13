//! Sidebar sizing.
//!
//! This module owns the sidebar's two resize grips (the vertical width grip and the horizontal
//! Spaces/Agents grip) and every non-pointer size control. Its interface is small:
//!
//! - pointer gestures: `press_sidebar_width_grip` / `drag_sidebar_width` /
//!   `release_sidebar_width`, the matching `*_sidebar_section` functions, and
//!   `cancel_sidebar_resize` for Escape, focus loss, or a lost release;
//! - discrete controls: `step_sidebar_width`, `set_sidebar_width_value`,
//!   `reset_sidebar_width`, `step_sidebar_section`, `reset_sidebar_section`;
//! - `tick_sidebar_resize` flushes a coalesced surface resize and expires feedback.
//!
//! Width math, configured and window limits, limit feedback, double-click recognition, and
//! resize coalescing stay behind that interface, so the mouse handler, menus, settings, and the
//! renderer share one set of semantics.

use super::render::{display_width, put_text};
use super::*;
use std::time::{Duration, Instant};

/// Columns added or removed by one narrower/wider step.
pub(super) const SIDEBAR_WIDTH_STEP: u16 = 2;
/// Terminal columns a pointer resize always leaves for pane content.
pub(super) const MIN_MAIN_CONTENT_COLUMNS: u16 = 20;
/// Columns reserved inside the expanded sidebar for the width grip (grip column + separator).
pub(super) const SIDEBAR_GRIP_COLUMNS: u16 = 2;
const SECTION_STEP: f32 = 0.05;
/// Minimum spacing of surface resize requests while a width drag is in flight. Pointer events
/// arrive per cell; coalescing keeps PTY resizes from following raw mouse frequency.
pub(super) const SIDEBAR_RESIZE_INTERVAL: Duration = Duration::from_millis(50);
const DOUBLE_CLICK_INTERVAL: Duration = Duration::from_millis(350);
const FEEDBACK_DURATION: Duration = Duration::from_millis(2200);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SidebarGrip {
    Width,
    Section,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SidebarWidthLimit {
    Minimum(u16),
    Maximum(u16),
    /// The window leaves no more room; the terminal keeps `MIN_MAIN_CONTENT_COLUMNS`.
    Window(u16),
}

impl SidebarWidthLimit {
    pub(super) fn message(self) -> String {
        match self {
            Self::Minimum(min) => format!("Minimum {min} columns · change in settings"),
            Self::Maximum(max) => format!("Maximum {max} columns · change in settings"),
            Self::Window(width) => format!(
                "Window limit {width} columns · terminal keeps {MIN_MAIN_CONTENT_COLUMNS} columns"
            ),
        }
    }
}

/// A captured width-grip gesture. The pointer-to-separator offset recorded at press keeps the
/// width from jumping when the inner grip column is grabbed.
#[derive(Clone, Debug)]
pub(super) struct SidebarWidthDrag {
    pub(super) grab_offset: i32,
    pub(super) original_width: u16,
    pub(super) original_manual: bool,
    pub(super) press_column: u16,
    pub(super) press_row: u16,
    pub(super) pointer_row: u16,
    pub(super) moved: bool,
    /// Width most recently sent to the server during this gesture, if any.
    pub(super) sent_width: Option<u16>,
    pub(super) limit: Option<SidebarWidthLimit>,
}

impl SidebarWidthDrag {
    /// The width the server's surface geometry currently reflects.
    fn server_width(&self) -> u16 {
        self.sent_width.unwrap_or(self.original_width)
    }
}

#[derive(Clone, Debug)]
pub(super) struct SidebarSectionDrag {
    pub(super) grab_offset: i32,
    pub(super) original_split: f32,
    pub(super) original_manual: bool,
    pub(super) moved: bool,
    pub(super) pointer_column: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SidebarFeedback {
    pub(super) text: String,
    pub(super) grip: SidebarGrip,
    pub(super) deadline: Instant,
}

/// Presentation-only sizing state: hover emphasis, transient feedback, the last completed grip
/// click (for double-click reset), and the resize coalescer.
#[derive(Debug, Default)]
pub(super) struct SidebarSizing {
    pub(super) hover: Option<(SidebarGrip, u16, u16)>,
    pub(super) feedback: Option<SidebarFeedback>,
    last_click: Option<Instant>,
    resize_pending: bool,
    last_resize_at: Option<Instant>,
    flush_deadline: Option<Instant>,
}

impl SidebarSizing {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.flush_deadline
            .into_iter()
            .chain(self.feedback.as_ref().map(|feedback| feedback.deadline))
            .min()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum GripEmphasis {
    #[default]
    Idle,
    Hover,
    Active,
}

/// Grip emphasis passed to the sidebar renderers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SidebarGripPresentation {
    /// Pointer resizing applies: mouse capture is on and the sidebar is expanded.
    pub(super) enabled: bool,
    pub(super) width: GripEmphasis,
    pub(super) section: GripEmphasis,
}

/// Splits an expanded sidebar into its content area and the reserved width-grip gutter.
/// Without pointer resizing (no mouse capture, or a collapsed sidebar drawn by the expanded
/// renderer) no gutter is reserved.
pub(super) fn expanded_sidebar_content(area: Rect, resizable: bool) -> (Rect, Rect) {
    if !resizable || area.width <= SIDEBAR_GRIP_COLUMNS * 4 {
        return (area, Rect::default());
    }
    // `crate::ui::expanded_sidebar_sections` reserves the separator column itself, so the
    // content passed on is one column narrower than the sidebar.
    let content = Rect {
        width: area.width - 1,
        ..area
    };
    let gutter = Rect::new(
        area.right() - SIDEBAR_GRIP_COLUMNS,
        area.y,
        SIDEBAR_GRIP_COLUMNS,
        area.height,
    );
    (content, gutter)
}

/// Draws the persistent grip and its hover/drag emphasis.
pub(super) fn render_sidebar_grips(
    buffer: &mut Buffer,
    area: Rect,
    gutter: Rect,
    section_divider: Rect,
    presentation: SidebarGripPresentation,
    palette: &Palette,
) {
    if !gutter.is_empty() {
        let separator_x = area.right().saturating_sub(1);
        let grip_x = gutter.x;
        if presentation.width != GripEmphasis::Idle {
            let color = if presentation.width == GripEmphasis::Active {
                palette.accent
            } else {
                palette.overlay1
            };
            for y in area.y..area.bottom() {
                if let Some(cell) = buffer.cell_mut((separator_x, y)) {
                    cell.set_symbol("┃");
                    cell.set_style(Style::default().fg(color).bg(palette.sidebar_bg));
                }
            }
        }
        let grip_rows = 3.min(area.height);
        let grip_top = area.y + area.height.saturating_sub(grip_rows) / 2;
        let grip_color = match presentation.width {
            GripEmphasis::Idle => palette.overlay0,
            GripEmphasis::Hover | GripEmphasis::Active => palette.accent,
        };
        for y in grip_top..grip_top + grip_rows {
            if let Some(cell) = buffer.cell_mut((grip_x, y)) {
                cell.set_symbol("┆");
                cell.set_style(Style::default().fg(grip_color).bg(palette.sidebar_bg));
            }
        }
    }
    if !section_divider.is_empty() {
        let color = match presentation.section {
            GripEmphasis::Idle => palette.overlay0,
            GripEmphasis::Hover => palette.overlay1,
            GripEmphasis::Active => palette.accent,
        };
        if presentation.section != GripEmphasis::Idle {
            put_line(
                buffer,
                section_divider,
                "━",
                Style::default().fg(color).bg(palette.sidebar_bg),
            );
        }
        let grip_width = 3.min(section_divider.width);
        let grip_x = section_divider.x + section_divider.width.saturating_sub(grip_width) / 2;
        let grip = Rect::new(grip_x, section_divider.y, grip_width, 1);
        put_line(
            buffer,
            grip,
            "┅",
            Style::default()
                .fg(if presentation.section == GripEmphasis::Idle {
                    palette.overlay0
                } else {
                    palette.accent
                })
                .bg(palette.sidebar_bg),
        );
    }
}

fn put_line(buffer: &mut Buffer, rect: Rect, symbol: &str, style: Style) {
    for x in rect.x..rect.right() {
        if let Some(cell) = buffer.cell_mut((x, rect.y)) {
            cell.set_symbol(symbol);
            cell.set_style(style);
        }
    }
}

/// Draws a one-row feedback badge beside the grip, clipped to `bounds`.
pub(super) fn render_sidebar_badge(
    buffer: &mut Buffer,
    bounds: Rect,
    x: u16,
    y: u16,
    text: &str,
    palette: &Palette,
) -> Rect {
    if bounds.is_empty() || y < bounds.y || y >= bounds.bottom() || x >= bounds.right() {
        return Rect::default();
    }
    let label = format!(" {text} ");
    let width = display_width(&label).min(bounds.right().saturating_sub(x));
    if width == 0 {
        return Rect::default();
    }
    let rect = Rect::new(x, y, width, 1);
    let style = Style::default()
        .fg(match palette.panel_bg {
            ratatui::style::Color::Reset => palette.surface_dim,
            color => color,
        })
        .bg(palette.accent)
        .add_modifier(Modifier::BOLD);
    buffer.set_style(rect, style);
    put_text(buffer, rect.x, rect.y, rect.width, &label, style);
    rect
}

impl ClientShellState {
    pub(super) fn sidebar_width_bounds(&self) -> (u16, u16) {
        crate::config::validated_sidebar_bounds(
            self.config.sidebar_min_width,
            self.config.sidebar_max_width,
        )
        .unwrap_or((18, 36))
    }

    /// Clamps a desired width to the configured limits and, for pointer resizing, to the
    /// window, reporting which limit (if any) was reached.
    pub(super) fn clamp_sidebar_width(
        &self,
        desired: i32,
        window_limited: bool,
    ) -> (u16, Option<SidebarWidthLimit>) {
        let (min, max) = self.sidebar_width_bounds();
        let window_max = window_limited
            .then_some(self.last_composed_size)
            .flatten()
            .map(|(cols, _)| cols.saturating_sub(MIN_MAIN_CONTENT_COLUMNS).max(min));
        let (effective_max, max_limit) = match window_max {
            Some(window) if window < max => (window, SidebarWidthLimit::Window(window)),
            _ => (max, SidebarWidthLimit::Maximum(max)),
        };
        if desired <= i32::from(min) {
            let limit = (desired < i32::from(min) || min == effective_max)
                .then_some(SidebarWidthLimit::Minimum(min));
            (min, limit)
        } else if desired >= i32::from(effective_max) {
            let limit = (desired > i32::from(effective_max)).then_some(max_limit);
            (effective_max, limit)
        } else {
            (u16::try_from(desired).unwrap_or(effective_max), None)
        }
    }

    pub(super) fn sidebar_width_applicability(&self) -> Option<&'static str> {
        let cols = self.last_composed_size.map(|(cols, _)| cols);
        if cols.is_some_and(|cols| cols <= self.config.mobile_width_threshold) {
            Some("mobile layout hides the sidebar · width applies on wider windows")
        } else if self.sidebar_collapsed {
            Some("sidebar collapsed · width applies when expanded")
        } else {
            None
        }
    }

    fn sidebar_width_visible(&self) -> bool {
        self.sidebar_width_applicability().is_none()
    }

    pub(super) fn show_sidebar_feedback(&mut self, grip: SidebarGrip, text: impl Into<String>) {
        self.sidebar_sizing.feedback = Some(SidebarFeedback {
            text: text.into(),
            grip,
            deadline: Instant::now() + FEEDBACK_DURATION,
        });
    }

    fn send_sidebar_surface_resize(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        self.sidebar_sizing.resize_pending = false;
        self.sidebar_sizing.flush_deadline = None;
        self.sidebar_sizing.last_resize_at = Some(now);
        let width = self.sidebar_width;
        if let Some(ClientChromeDrag::SidebarWidth(drag)) = self.chrome_drag.as_mut() {
            drag.sent_width = Some(width);
        }
        self.invalidate_pane_surface();
        outcome.repaint = true;
        outcome.resize = true;
    }

    /// Requests a surface resize, coalescing requests closer than `SIDEBAR_RESIZE_INTERVAL`.
    /// A coalesced request leaves the current surface visible until the trailing flush.
    fn request_sidebar_surface_resize(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        let due = self
            .sidebar_sizing
            .last_resize_at
            .map_or(now, |last| last + SIDEBAR_RESIZE_INTERVAL);
        if now >= due {
            self.send_sidebar_surface_resize(now, outcome);
        } else {
            self.sidebar_sizing.resize_pending = true;
            self.sidebar_sizing.flush_deadline = Some(due);
        }
    }

    /// Schedules a resize for the next tick when no input outcome is available.
    fn schedule_sidebar_surface_resize(&mut self, now: Instant) {
        self.invalidate_pane_surface();
        self.sidebar_sizing.resize_pending = true;
        self.sidebar_sizing.flush_deadline = Some(now);
    }

    pub(crate) fn tick_sidebar_resize(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if self
            .sidebar_sizing
            .flush_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            if self.sidebar_sizing.resize_pending {
                self.send_sidebar_surface_resize(now, outcome);
            } else {
                self.sidebar_sizing.flush_deadline = None;
            }
        }
        if self
            .sidebar_sizing
            .feedback
            .as_ref()
            .is_some_and(|feedback| now >= feedback.deadline)
        {
            self.sidebar_sizing.feedback = None;
            outcome.repaint = true;
        }
    }

    pub(super) fn sidebar_resize_active(&self) -> bool {
        matches!(
            self.chrome_drag,
            Some(ClientChromeDrag::SidebarWidth(_) | ClientChromeDrag::SidebarSection(_))
        )
    }

    pub(super) fn sidebar_grip_presentation(&self) -> SidebarGripPresentation {
        let hover = self.sidebar_sizing.hover.map(|(grip, _, _)| grip);
        let emphasis = |grip: SidebarGrip, active: bool| {
            if active {
                GripEmphasis::Active
            } else if hover == Some(grip) && self.chrome_drag.is_none() {
                GripEmphasis::Hover
            } else {
                GripEmphasis::Idle
            }
        };
        SidebarGripPresentation {
            enabled: self.config.mouse_capture && !self.sidebar_collapsed,
            width: emphasis(
                SidebarGrip::Width,
                matches!(self.chrome_drag, Some(ClientChromeDrag::SidebarWidth(_))),
            ),
            section: emphasis(
                SidebarGrip::Section,
                matches!(self.chrome_drag, Some(ClientChromeDrag::SidebarSection(_))),
            ),
        }
    }

    /// Updates grip hover emphasis from pointer motion. Returns whether a repaint is needed.
    pub(super) fn update_sidebar_grip_hover(&mut self, point: (u16, u16)) -> bool {
        let hover = if super::contains(self.hits.sidebar_resize_gutter, point) {
            Some((SidebarGrip::Width, point.0, point.1))
        } else if super::contains(self.hits.sidebar_section_divider, point) {
            Some((SidebarGrip::Section, point.0, point.1))
        } else {
            None
        };
        let changed = hover.map(|(grip, _, row)| (grip, row))
            != self.sidebar_sizing.hover.map(|(grip, _, row)| (grip, row));
        self.sidebar_sizing.hover = hover;
        changed
    }

    pub(super) fn press_sidebar_width_grip(
        &mut self,
        column: u16,
        row: u16,
        now: Instant,
        outcome: &mut ClientShellInput,
    ) {
        let double_click = self
            .sidebar_sizing
            .last_click
            .take()
            .is_some_and(|last| now.duration_since(last) <= DOUBLE_CLICK_INTERVAL);
        if double_click {
            self.reset_sidebar_width(outcome);
            return;
        }
        let separator_x = self.hits.sidebar_divider.x;
        self.chrome_drag = Some(ClientChromeDrag::SidebarWidth(SidebarWidthDrag {
            grab_offset: i32::from(column) - i32::from(separator_x),
            original_width: self.sidebar_width,
            original_manual: self.sidebar_width_manual,
            press_column: column,
            press_row: row,
            pointer_row: row,
            moved: false,
            sent_width: None,
            limit: None,
        }));
        self.sidebar_sizing.feedback = None;
        outcome.repaint = true;
    }

    pub(super) fn drag_sidebar_width(
        &mut self,
        column: u16,
        row: u16,
        now: Instant,
        outcome: &mut ClientShellInput,
    ) {
        let Some(ClientChromeDrag::SidebarWidth(drag)) = self.chrome_drag.as_mut() else {
            return;
        };
        if (column, row) != (drag.press_column, drag.press_row) {
            drag.moved = true;
        }
        drag.pointer_row = row;
        // The sidebar starts at column zero, so its width is the separator column plus one.
        let desired = i32::from(column) - drag.grab_offset + 1;
        let moved = drag.moved;
        let (width, limit) = self.clamp_sidebar_width(desired, true);
        if let Some(ClientChromeDrag::SidebarWidth(drag)) = self.chrome_drag.as_mut() {
            drag.limit = limit;
        }
        outcome.repaint = true;
        if moved && width != self.sidebar_width {
            self.sidebar_width = width;
            self.sidebar_width_manual = true;
            self.request_sidebar_surface_resize(now, outcome);
        }
    }

    pub(super) fn release_sidebar_width(
        &mut self,
        drag: SidebarWidthDrag,
        column: u16,
        row: u16,
        now: Instant,
        outcome: &mut ClientShellInput,
    ) {
        let moved = drag.moved || (column, row) != (drag.press_column, drag.press_row);
        if moved {
            let desired = i32::from(column) - drag.grab_offset + 1;
            let (width, _) = self.clamp_sidebar_width(desired, true);
            self.sidebar_width = width;
            if width == drag.original_width {
                self.sidebar_width_manual = drag.original_manual;
            } else {
                self.sidebar_width_manual = true;
            }
            if width != drag.server_width() {
                self.send_sidebar_surface_resize(now, outcome);
            } else {
                self.sidebar_sizing.resize_pending = false;
                self.sidebar_sizing.flush_deadline = None;
            }
            if width != drag.original_width || self.sidebar_width_manual != drag.original_manual {
                self.persist_chrome_preferences(outcome);
            }
            self.sidebar_sizing.last_click = None;
        } else {
            // A completed click without movement is a double-click candidate; a drag never is.
            self.sidebar_sizing.last_click = Some(now);
        }
        outcome.repaint = true;
    }

    pub(super) fn press_sidebar_section_grip(
        &mut self,
        column: u16,
        row: u16,
        outcome: &mut ClientShellInput,
    ) {
        let divider = self.hits.sidebar_section_divider;
        self.chrome_drag = Some(ClientChromeDrag::SidebarSection(SidebarSectionDrag {
            grab_offset: i32::from(row) - i32::from(divider.y),
            original_split: self.sidebar_section_split,
            original_manual: self.sidebar_section_split_manual,
            moved: false,
            pointer_column: column,
        }));
        self.sidebar_sizing.feedback = None;
        outcome.repaint = true;
    }

    fn sidebar_section_split_for_row(&self, row: u16, grab_offset: i32) -> Option<f32> {
        let sidebar = self.hits.sidebar_divider;
        if sidebar.height == 0 {
            return None;
        }
        let divider_row = i32::from(row) - grab_offset - i32::from(sidebar.y);
        let ratio = divider_row.max(0) as f32 / f32::from(sidebar.height);
        Some(ratio.clamp(0.1, 0.9))
    }

    pub(super) fn drag_sidebar_section(
        &mut self,
        column: u16,
        row: u16,
        outcome: &mut ClientShellInput,
    ) {
        let Some(ClientChromeDrag::SidebarSection(drag)) = self.chrome_drag.as_ref() else {
            return;
        };
        let grab_offset = drag.grab_offset;
        let Some(ratio) = self.sidebar_section_split_for_row(row, grab_offset) else {
            return;
        };
        if let Some(ClientChromeDrag::SidebarSection(drag)) = self.chrome_drag.as_mut() {
            drag.moved = true;
            drag.pointer_column = column;
        }
        outcome.repaint = true;
        if (self.sidebar_section_split - ratio).abs() > f32::EPSILON {
            self.sidebar_section_split = ratio;
            self.sidebar_section_split_manual = true;
        }
    }

    pub(super) fn release_sidebar_section(
        &mut self,
        drag: SidebarSectionDrag,
        row: u16,
        outcome: &mut ClientShellInput,
    ) {
        if let Some(ratio) = self.sidebar_section_split_for_row(row, drag.grab_offset) {
            if drag.moved {
                self.sidebar_section_split = ratio;
            }
        }
        if (self.sidebar_section_split - drag.original_split).abs() <= f32::EPSILON {
            self.sidebar_section_split = drag.original_split;
            self.sidebar_section_split_manual = drag.original_manual;
        } else {
            self.sidebar_section_split_manual = true;
            self.persist_chrome_preferences(outcome);
        }
        outcome.repaint = true;
    }

    /// Cancels an in-flight sidebar resize, restoring the prior width or split and geometry.
    /// Returns whether a sidebar gesture was cancelled. Without an outcome (for example when an
    /// endpoint projection resets), a needed surface resize is flushed by the next tick.
    pub(super) fn cancel_sidebar_resize(
        &mut self,
        now: Instant,
        outcome: Option<&mut ClientShellInput>,
    ) -> bool {
        match self.chrome_drag.take() {
            Some(ClientChromeDrag::SidebarWidth(drag)) => {
                self.sidebar_width = drag.original_width;
                self.sidebar_width_manual = drag.original_manual;
                self.sidebar_sizing.last_click = None;
                if drag.server_width() != drag.original_width {
                    match outcome {
                        Some(outcome) => self.send_sidebar_surface_resize(now, outcome),
                        None => self.schedule_sidebar_surface_resize(now),
                    }
                } else {
                    // The server never saw the dragged width; the current surface still matches.
                    self.sidebar_sizing.resize_pending = false;
                    self.sidebar_sizing.flush_deadline = None;
                    if let Some(outcome) = outcome {
                        outcome.repaint = true;
                    }
                }
                true
            }
            Some(ClientChromeDrag::SidebarSection(drag)) => {
                self.sidebar_section_split = drag.original_split;
                self.sidebar_section_split_manual = drag.original_manual;
                if let Some(outcome) = outcome {
                    outcome.repaint = true;
                }
                true
            }
            // A footer drag only previews; the panes were never resized, so there is nothing
            // to restore.
            Some(ClientChromeDrag::Footer(_)) => {
                if let Some(outcome) = outcome {
                    outcome.repaint = true;
                }
                true
            }
            other => {
                self.chrome_drag = other;
                false
            }
        }
    }

    /// Drops any chrome drag; sidebar gestures are cancelled rather than silently kept.
    pub(super) fn abandon_chrome_drag(&mut self) {
        if !self.cancel_sidebar_resize(Instant::now(), None) {
            self.chrome_drag = None;
        }
    }

    fn apply_discrete_sidebar_width(
        &mut self,
        width: u16,
        manual: bool,
        outcome: &mut ClientShellInput,
    ) {
        let changed = width != self.sidebar_width;
        self.sidebar_width = width;
        self.sidebar_width_manual = manual;
        if changed && self.sidebar_width_visible() {
            self.send_sidebar_surface_resize(Instant::now(), outcome);
        }
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
    }

    fn sidebar_width_feedback(&self, width: u16, limit: Option<SidebarWidthLimit>) -> String {
        let base = match limit {
            Some(limit) => limit.message(),
            None => format!("Sidebar {width} columns"),
        };
        match self.sidebar_width_applicability() {
            Some(note) => format!("{base} · {note}"),
            None => base,
        }
    }

    /// Narrower/wider control. Configured limits apply; the window does not limit a discrete
    /// step because the layout already keeps one terminal column.
    pub(super) fn step_sidebar_width(&mut self, delta: i32, outcome: &mut ClientShellInput) {
        if self.sidebar_resize_active() {
            return;
        }
        let desired = i32::from(self.sidebar_width) + delta;
        let (width, limit) = self.clamp_sidebar_width(desired, false);
        self.apply_discrete_sidebar_width(width, true, outcome);
        let feedback = self.sidebar_width_feedback(width, limit);
        self.show_sidebar_feedback(SidebarGrip::Width, feedback.clone());
        self.set_settings_notice(feedback);
    }

    /// Numeric width entry; returns a validation message when the value is rejected.
    pub(super) fn set_sidebar_width_value(
        &mut self,
        text: &str,
        outcome: &mut ClientShellInput,
    ) -> Result<(), String> {
        let (min, max) = self.sidebar_width_bounds();
        let width = text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|width| (min..=max).contains(width))
            .ok_or_else(|| format!("Enter a width from {min} to {max} columns"))?;
        self.apply_discrete_sidebar_width(width, true, outcome);
        let feedback = self.sidebar_width_feedback(width, None);
        self.show_sidebar_feedback(SidebarGrip::Width, feedback.clone());
        self.set_settings_notice(feedback);
        Ok(())
    }

    /// `Reset sidebar size`: return to the configured default width.
    pub(super) fn reset_sidebar_width(&mut self, outcome: &mut ClientShellInput) {
        if self.sidebar_resize_active() {
            return;
        }
        let (min, max) = self.sidebar_width_bounds();
        let width = self.config.sidebar_width.clamp(min, max);
        self.apply_discrete_sidebar_width(width, false, outcome);
        self.sidebar_sizing.last_click = None;
        let base = format!("Sidebar reset to {width} columns");
        let feedback = match self.sidebar_width_applicability() {
            Some(note) => format!("{base} · {note}"),
            None => base,
        };
        self.show_sidebar_feedback(SidebarGrip::Width, feedback.clone());
        self.set_settings_notice(feedback);
    }

    pub(super) fn step_sidebar_section(&mut self, delta: f32, outcome: &mut ClientShellInput) {
        if self.sidebar_resize_active() {
            return;
        }
        let split = (self.sidebar_section_split + delta).clamp(0.1, 0.9);
        let limited = (self.sidebar_section_split + delta - split).abs() > f32::EPSILON;
        self.sidebar_section_split = split;
        self.sidebar_section_split_manual = true;
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
        let percent = (split * 100.0).round() as u16;
        let feedback = if limited {
            format!(
                "Spaces {percent}% · Agents {}% · limit reached",
                100u16.saturating_sub(percent)
            )
        } else {
            format!(
                "Spaces {percent}% · Agents {}%",
                100u16.saturating_sub(percent)
            )
        };
        self.show_sidebar_feedback(SidebarGrip::Section, feedback.clone());
        self.set_settings_notice(feedback);
    }

    pub(super) fn step_sidebar_section_toward_spaces(&mut self, outcome: &mut ClientShellInput) {
        self.step_sidebar_section(SECTION_STEP, outcome);
    }

    pub(super) fn step_sidebar_section_toward_agents(&mut self, outcome: &mut ClientShellInput) {
        self.step_sidebar_section(-SECTION_STEP, outcome);
    }

    pub(super) fn reset_sidebar_section(&mut self, outcome: &mut ClientShellInput) {
        if self.sidebar_resize_active() {
            return;
        }
        self.sidebar_section_split = 0.5;
        self.sidebar_section_split_manual = false;
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
        self.show_sidebar_feedback(SidebarGrip::Section, "Spaces / Agents split reset");
        self.set_settings_notice("Spaces / Agents split reset");
    }

    pub(super) fn open_sidebar_width_input(&mut self) {
        let (min, max) = self.sidebar_width_bounds();
        self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
            title: "sidebar width (columns)",
            input: TextEditor::new(&self.sidebar_width.to_string(), true),
            target: ClientRenameTarget::SidebarWidth {
                min,
                max,
                error: None,
            },
        }));
    }

    pub(super) fn open_sidebar_bound_input(&mut self, bound: SidebarBound) {
        let (min, max) = self.sidebar_width_bounds();
        let (title, value) = match bound {
            SidebarBound::Minimum => ("minimum sidebar width (columns)", min),
            SidebarBound::Maximum => ("maximum sidebar width (columns)", max),
        };
        self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
            title,
            input: TextEditor::new(&value.to_string(), true),
            target: ClientRenameTarget::SidebarBound {
                bound,
                min,
                max,
                error: None,
            },
        }));
    }

    /// Validates and writes a configured width limit. Returns a validation message on failure.
    pub(super) fn save_sidebar_bound(
        &mut self,
        bound: SidebarBound,
        text: &str,
        outcome: &mut ClientShellInput,
    ) -> Result<(), String> {
        let (min, max) = self.sidebar_width_bounds();
        let value = text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|value| (4..=200).contains(value))
            .ok_or_else(|| "Enter a whole number of columns from 4 to 200".to_owned())?;
        let (next_min, next_max) = match bound {
            SidebarBound::Minimum => (value, max),
            SidebarBound::Maximum => (min, value),
        };
        if next_min > next_max {
            return Err(match bound {
                SidebarBound::Minimum => format!("Minimum must not exceed the maximum ({max})"),
                SidebarBound::Maximum => format!("Maximum must not be below the minimum ({min})"),
            });
        }
        crate::config::write_edit(crate::config::ConfigEdit::SidebarWidthBounds {
            min: next_min,
            max: next_max,
        })?;
        self.config.sidebar_min_width = next_min;
        self.config.sidebar_max_width = next_max;
        let clamped = self.sidebar_width.clamp(next_min, next_max);
        if clamped != self.sidebar_width {
            self.apply_discrete_sidebar_width(clamped, self.sidebar_width_manual, outcome);
        }
        self.push_endpoint_method_with_kind(
            crate::api::schema::Method::ServerReloadConfig(
                crate::api::schema::EmptyParams::default(),
            ),
            PendingEndpointKind::ReloadConfig,
            outcome,
        );
        let feedback = format!("Sidebar limits {next_min}–{next_max} columns saved");
        self.show_sidebar_feedback(SidebarGrip::Width, feedback.clone());
        self.set_settings_notice(feedback);
        outcome.repaint = true;
        Ok(())
    }

    pub(super) fn sidebar_settings_status(&self) -> String {
        let (min, max) = self.sidebar_width_bounds();
        let default = self.config.sidebar_width.clamp(min, max);
        let mut status = format!(
            "width {} · limits {min}–{max} · default {default}",
            self.sidebar_width
        );
        if self.config.sidebar_min_width > self.config.sidebar_max_width {
            status.push_str(" · configured limits are inverted; defaults apply");
        } else if min == max {
            status.push_str(" · limits fix the width; widen them to resize");
        }
        if let Some(note) = self.sidebar_width_applicability() {
            status.push_str(" · ");
            status.push_str(note);
        }
        status
    }

    fn set_settings_notice(&mut self, notice: impl Into<String>) {
        let Some(section) = self.overlay.as_ref().and_then(|overlay| match overlay {
            ClientShellOverlay::Settings(settings) => Some(settings.section),
            _ => None,
        }) else {
            return;
        };
        let status = self.settings_section_status(section);
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.notice = Some(notice.into());
            settings.section_status = status;
        }
    }

    /// Feedback text to show for the current gesture or recent sizing action.
    pub(super) fn sidebar_feedback_text(&self) -> Option<(SidebarGrip, String, Option<u16>)> {
        match self.chrome_drag.as_ref() {
            Some(ClientChromeDrag::SidebarWidth(drag)) => {
                let text = match drag.limit {
                    Some(limit) => limit.message(),
                    None => format!("{} columns · Esc cancels", self.sidebar_width),
                };
                return Some((SidebarGrip::Width, text, Some(drag.pointer_row)));
            }
            Some(ClientChromeDrag::SidebarSection(_)) => {
                let percent = (self.sidebar_section_split * 100.0).round() as u16;
                return Some((
                    SidebarGrip::Section,
                    format!(
                        "Spaces {percent}% · Agents {}% · Esc cancels",
                        100u16.saturating_sub(percent)
                    ),
                    None,
                ));
            }
            _ => {}
        }
        if let Some(feedback) = self.sidebar_sizing.feedback.as_ref() {
            return Some((feedback.grip, feedback.text.clone(), None));
        }
        match self.sidebar_sizing.hover {
            Some((SidebarGrip::Width, _, row)) if self.chrome_drag.is_none() => Some((
                SidebarGrip::Width,
                "↔ Resize sidebar · double-click resets · right-click for sizes".to_owned(),
                Some(row),
            )),
            Some((SidebarGrip::Section, _, _)) if self.chrome_drag.is_none() => Some((
                SidebarGrip::Section,
                "↕ Resize spaces / agents · right-click for sizes".to_owned(),
                None,
            )),
            _ => None,
        }
    }

    /// Renders grip feedback over the composed frame, beside the separator when visible.
    /// Returns the badge rectangle so callers can occlude graphics beneath it.
    pub(super) fn render_sidebar_feedback(
        &self,
        buffer: &mut Buffer,
        layout: ClientShellLayout,
    ) -> Rect {
        let Some((grip, text, row)) = self.sidebar_feedback_text() else {
            return Rect::default();
        };
        let bounds = buffer.area;
        let separator = self.hits.sidebar_divider;
        let (x, y) = if separator.width > 0 && layout.sidebar.width > 0 {
            let x = separator.right();
            let y = match (grip, row) {
                (_, Some(row)) => row,
                (SidebarGrip::Section, None) if self.hits.sidebar_section_divider.height > 0 => {
                    self.hits.sidebar_section_divider.y
                }
                _ => separator.y + separator.height / 2,
            };
            (x, y)
        } else {
            (layout.pane_surface.x, layout.pane_surface.y)
        };
        render_sidebar_badge(buffer, bounds, x, y, &text, &self.config.palette)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SidebarBound {
    Minimum,
    Maximum,
}
