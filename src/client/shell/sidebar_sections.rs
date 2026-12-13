//! Client-only presentation of the expanded sidebar's lower (agents) section: hide it, fold it
//! to one header row, and how much air the spaces list gets. Saved with the chrome preferences.

use serde::{Deserialize, Serialize};

use super::render::{display_width, put_text};
use super::space_groups::SpaceRow;
use super::*;
use crate::api::schema::AgentStatus;
use crate::ui::AgentsSectionMode;

/// Below this many sidebar rows comfy spacing falls back to compact so nothing is cut off.
pub(super) const COMFY_MIN_ROWS: u16 = 20;

/// Width of the `● agents` hint shown on the bottom row while the section is hidden.
const HINT_TEXT: &str = "● agents";
const HINT_SHORT: &str = "●";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum SidebarSpacing {
    #[default]
    Comfy,
    Compact,
}

impl SidebarSpacing {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Comfy => "comfy",
            Self::Compact => "compact",
        }
    }

    /// Comfy only applies when the sidebar is tall enough to afford the extra rows.
    pub(super) fn effective(self, sidebar_rows: u16) -> Self {
        if self == Self::Comfy && sidebar_rows < COMFY_MIN_ROWS {
            Self::Compact
        } else {
            self
        }
    }
}

/// Saved form. Every field is optional so older preference files still load.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct SidebarSectionPreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) agents_hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) agents_section_collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) spacing: Option<SidebarSpacing>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SidebarSections {
    pub(super) agents_hidden: bool,
    pub(super) agents_collapsed: bool,
    pub(super) spacing: SidebarSpacing,
}

impl SidebarSections {
    pub(super) fn from_preferences(saved: Option<&SidebarSectionPreferences>) -> Self {
        let Some(saved) = saved else {
            return Self::default();
        };
        Self {
            agents_hidden: saved.agents_hidden.unwrap_or(false),
            agents_collapsed: saved.agents_section_collapsed.unwrap_or(false),
            spacing: saved.spacing.unwrap_or_default(),
        }
    }

    /// `None` while everything is at its default, so untouched files stay unchanged.
    pub(super) fn to_preferences(self) -> Option<SidebarSectionPreferences> {
        (self != Self::default()).then(|| SidebarSectionPreferences {
            agents_hidden: self.agents_hidden.then_some(true),
            agents_section_collapsed: self.agents_collapsed.then_some(true),
            spacing: (self.spacing != SidebarSpacing::default()).then_some(self.spacing),
        })
    }

    pub(super) fn mode(self) -> AgentsSectionMode {
        AgentsSectionMode::from_flags(self.agents_hidden, self.agents_collapsed)
    }
}

/// Raises the blank rows after each row for comfy spacing: a group is always set apart, and so
/// are the loose spaces after the last group. Compact leaves the configured gaps untouched.
pub(super) fn apply_spacing(
    gaps: &mut [u16],
    rows: &[SpaceRow],
    spacing: SidebarSpacing,
    sidebar_rows: u16,
) {
    if spacing.effective(sidebar_rows) != SidebarSpacing::Comfy {
        return;
    }
    for (index, gap) in gaps.iter_mut().enumerate() {
        let separated = match (rows.get(index), rows.get(index + 1)) {
            (_, Some(SpaceRow::Group(_))) => true,
            (Some(SpaceRow::Space(current)), Some(SpaceRow::Space(next))) => {
                current.space_group.is_some() && next.space_group.is_none() && !next.indented
            }
            _ => false,
        };
        if separated {
            *gap = (*gap).max(1);
        }
    }
}

/// Agent count and most urgent status, for the collapsed header.
pub(super) fn agents_summary(
    statuses: impl IntoIterator<Item = AgentStatus>,
) -> (usize, Option<AgentStatus>) {
    statuses
        .into_iter()
        .fold((0, None), |(count, urgent), status| {
            let urgent = match urgent {
                Some(current) if status_priority(current) >= status_priority(status) => current,
                _ => status,
            };
            (count + 1, Some(urgent))
        })
}

/// Agents that want the user: blocked, or finished and waiting.
pub(super) fn needs_attention(status: AgentStatus) -> bool {
    matches!(status, AgentStatus::Blocked | AgentStatus::Done)
}

/// Draws the fold arrow into the divider row. Returns its click target; the rest of the
/// divider keeps dragging.
pub(super) fn render_divider_arrow(buffer: &mut Buffer, divider: Rect, palette: &Palette) -> Rect {
    if divider.width < 3 || divider.height == 0 {
        return Rect::default();
    }
    put_text(
        buffer,
        divider.x + 1,
        divider.y,
        1,
        "▾",
        Style::default().fg(palette.accent),
    );
    Rect::new(divider.x, divider.y, 3, 1)
}

/// Draws the folded section: `▸ agents … ● count`, the whole row a toggle. Returns that row.
pub(super) fn render_collapsed_header(
    buffer: &mut Buffer,
    area: Rect,
    summary: (usize, Option<AgentStatus>),
    indicators: crate::config::StatusIndicatorStyle,
    palette: &Palette,
) -> Rect {
    if area.width < 4 || area.height == 0 {
        return Rect::default();
    }
    let rect = Rect::new(area.x, area.y, area.width, 1);
    put_text(
        buffer,
        rect.x + 1,
        rect.y,
        1,
        "▸",
        Style::default().fg(palette.accent),
    );
    let name_x = rect.x + 3;
    let mut right = rect.right().saturating_sub(1);
    let (count, urgent) = summary;
    let count_text = count.to_string();
    let count_width = display_width(&count_text);
    if right.saturating_sub(count_width) > name_x {
        right -= count_width;
        put_text(
            buffer,
            right,
            rect.y,
            count_width,
            &count_text,
            Style::default().fg(palette.overlay0),
        );
    }
    if let Some(status) = urgent {
        let icon = status_icon(status, indicators);
        let width = display_width(icon);
        if right.saturating_sub(width + 1) > name_x {
            right -= width + 1;
            put_text(
                buffer,
                right,
                rect.y,
                width,
                icon,
                Style::default().fg(status_color(status, palette)),
            );
        }
    }
    put_text(
        buffer,
        name_x,
        rect.y,
        right.saturating_sub(1).saturating_sub(name_x),
        "agents",
        Style::default()
            .fg(if urgent.is_some_and(needs_attention) {
                palette.text
            } else {
                palette.subtext0
            })
            .add_modifier(Modifier::BOLD),
    );
    rect
}

/// Where the bottom row's controls go: `new` (when it shares the row), the attention hint,
/// the menu launcher, and the sidebar toggle, left to right.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct BottomRow {
    pub(super) launcher: Rect,
    pub(super) hint: Rect,
    pub(super) hint_text: &'static str,
    /// Columns the `new` label may use before the hint or launcher.
    pub(super) new_width: u16,
}

pub(super) struct BottomRowInput {
    /// Leftmost column of the row's content.
    pub(super) left: u16,
    pub(super) y: u16,
    pub(super) toggle_x: u16,
    pub(super) menu_attention: bool,
    /// The hidden agents section wants the user.
    pub(super) agents_hint: bool,
    /// Natural width of the `new` label when it sits on this row.
    pub(super) new_label_width: Option<u16>,
}

pub(super) fn layout_bottom_row(input: &BottomRowInput) -> BottomRow {
    let launcher_width: u16 = if input.menu_attention { 8 } else { 6 };
    let right = input.toggle_x.saturating_sub(1).max(input.left);
    let launcher_x = right.saturating_sub(launcher_width).max(input.left);
    let launcher = Rect::new(launcher_x, input.y, right - launcher_x, 1);
    let new_label = input.new_label_width.unwrap_or(0);
    let free = launcher.x.saturating_sub(input.left);
    let mut hint = Rect::default();
    let mut hint_text = "";
    if input.agents_hint {
        let (text, width) = if free >= new_label + 1 + display_width(HINT_TEXT) {
            (HINT_TEXT, display_width(HINT_TEXT))
        } else if free >= new_label.min(5) + 1 + display_width(HINT_SHORT) {
            (HINT_SHORT, display_width(HINT_SHORT))
        } else {
            ("", 0)
        };
        if width > 0 {
            // Hug the menu so the label on the left keeps its natural place.
            let x = launcher.x.saturating_sub(width + 1).max(input.left);
            hint = Rect::new(x, input.y, width, 1);
            hint_text = text;
        }
    }
    let limit = if hint.width > 0 { hint.x } else { launcher.x };
    BottomRow {
        launcher,
        hint,
        hint_text,
        new_width: limit.saturating_sub(input.left).saturating_sub(1).max(1),
    }
}

/// Draws the hint and launcher of a laid out bottom row.
pub(super) fn render_bottom_row(
    buffer: &mut Buffer,
    row: &BottomRow,
    menu_attention: bool,
    palette: &Palette,
) {
    if row.hint.width > 0 {
        put_text(
            buffer,
            row.hint.x,
            row.hint.y,
            row.hint.width,
            row.hint_text,
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        );
    }
    if row.launcher.width == 0 {
        return;
    }
    let text = if menu_attention { "● menu" } else { "menu" };
    let width = display_width(text).min(row.launcher.width);
    let x = row.launcher.right().saturating_sub(width);
    if menu_attention {
        put_text(
            buffer,
            x,
            row.launcher.y,
            2,
            "● ",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        );
        put_text(
            buffer,
            x.saturating_add(2),
            row.launcher.y,
            width.saturating_sub(2),
            "menu",
            Style::default().fg(palette.overlay0),
        );
    } else {
        put_text(
            buffer,
            x,
            row.launcher.y,
            width,
            text,
            Style::default().fg(palette.overlay0),
        );
    }
}

impl ClientShellState {
    pub(super) fn set_agents_hidden(&mut self, hidden: bool, outcome: &mut ClientShellInput) {
        if self.sidebar_sections.agents_hidden != hidden {
            self.sidebar_sections.agents_hidden = hidden;
            self.agent_scroll = 0;
            self.persist_chrome_preferences(outcome);
        }
        outcome.repaint = true;
    }

    pub(super) fn toggle_agents_hidden(&mut self, outcome: &mut ClientShellInput) {
        self.set_agents_hidden(!self.sidebar_sections.agents_hidden, outcome);
    }

    pub(super) fn toggle_agents_collapsed(&mut self, outcome: &mut ClientShellInput) {
        self.sidebar_sections.agents_collapsed = !self.sidebar_sections.agents_collapsed;
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
    }

    pub(super) fn set_sidebar_spacing(
        &mut self,
        spacing: SidebarSpacing,
        outcome: &mut ClientShellInput,
    ) {
        if self.sidebar_sections.spacing != spacing {
            self.sidebar_sections.spacing = spacing;
            self.persist_chrome_preferences(outcome);
        }
        outcome.repaint = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_serialize_to_nothing() {
        assert_eq!(SidebarSections::default().to_preferences(), None);
    }

    #[test]
    fn preferences_round_trip() {
        let sections = SidebarSections {
            agents_hidden: true,
            agents_collapsed: true,
            spacing: SidebarSpacing::Compact,
        };
        let json = serde_json::to_string(&sections.to_preferences()).unwrap_or_default();
        let saved: Option<SidebarSectionPreferences> =
            serde_json::from_str(&json).unwrap_or_default();
        assert_eq!(SidebarSections::from_preferences(saved.as_ref()), sections);
    }

    #[test]
    fn partial_preferences_fill_in_defaults() {
        let saved: SidebarSectionPreferences =
            serde_json::from_str(r#"{"agents_hidden":true}"#).unwrap_or_default();
        let sections = SidebarSections::from_preferences(Some(&saved));
        assert!(sections.agents_hidden);
        assert!(!sections.agents_collapsed);
        assert_eq!(sections.spacing, SidebarSpacing::Comfy);
    }

    #[test]
    fn comfy_falls_back_to_compact_on_short_sidebars() {
        assert_eq!(
            SidebarSpacing::Comfy.effective(COMFY_MIN_ROWS - 1),
            SidebarSpacing::Compact
        );
        assert_eq!(
            SidebarSpacing::Comfy.effective(COMFY_MIN_ROWS),
            SidebarSpacing::Comfy
        );
        assert_eq!(
            SidebarSpacing::Compact.effective(100),
            SidebarSpacing::Compact
        );
    }

    #[test]
    fn summary_reports_the_most_urgent_status() {
        assert_eq!(agents_summary([]), (0, None));
        assert_eq!(
            agents_summary([AgentStatus::Idle, AgentStatus::Blocked, AgentStatus::Done]),
            (3, Some(AgentStatus::Blocked))
        );
    }

    #[test]
    fn bottom_row_keeps_everything_inside_a_narrow_sidebar() {
        let input = |agents_hint, menu_attention| BottomRowInput {
            left: 0,
            y: 9,
            toggle_x: 15,
            menu_attention,
            agents_hint,
            new_label_width: Some(5),
        };
        let plain = layout_bottom_row(&input(false, false));
        assert_eq!(plain.launcher, Rect::new(8, 9, 6, 1));
        assert_eq!(plain.hint.width, 0);

        let hinted = layout_bottom_row(&input(true, false));
        assert_eq!(hinted.hint_text, "●");
        assert!(hinted.hint.right() < hinted.launcher.x);
        assert!(hinted.hint.x >= 5);

        let both = layout_bottom_row(&input(true, true));
        assert_eq!(both.launcher.width, 8);
        assert!(both.launcher.right() < 15);
    }

    #[test]
    fn bottom_row_writes_the_full_hint_when_wide_enough() {
        let row = layout_bottom_row(&BottomRowInput {
            left: 0,
            y: 0,
            toggle_x: 30,
            menu_attention: false,
            agents_hint: true,
            new_label_width: Some(5),
        });
        assert_eq!(row.hint_text, "● agents");
        assert_eq!(row.hint.width, 8);
        assert!(row.hint.right() < row.launcher.x);
    }
}
