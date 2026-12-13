//! Terminal Overview: the Compact view's live monitoring cards.
//!
//! One small interface serves the tab-bar button, the overview toolbar, settings, keyboard, and
//! the renderer:
//! - `set_overview_mode` / `set_overview_lines` / `set_overview_scope` / `set_overview_density`
//!   change presentation and persist it with the client's chrome preferences.
//! - `project_overview` turns the endpoint snapshot into stable, ordered cards.
//! - `activate_overview_card` expands a card into the existing full view by focusing its pane.
//!
//! The client owns mode, row count, scope, density, selection, and card scroll. The server owns
//! terminal contents: this module requests bounded `pane.excerpts` batches for the visible cards
//! only, with at most one request in flight and at most five per second. Compact never resizes a
//! PTY, never changes surface interest, and never sends input to a summarized terminal.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::style::Color;
use serde::{Deserialize, Serialize};

use super::render::{display_width, put_text};
use super::*;

/// Row-count presets offered by the toolbar and context menus.
pub(super) const OVERVIEW_LINE_PRESETS: [u16; 4] = [1, 4, 5, 10];
pub(super) const OVERVIEW_DEFAULT_LINES: u16 = 5;
pub(super) const OVERVIEW_MAX_LINES: u16 = crate::api::schema::PANE_EXCERPTS_MAX_LINES;
/// Busy summaries refresh at most five times per second.
const OVERVIEW_ACTIVE_INTERVAL: Duration = Duration::from_millis(200);
/// Quiet summaries are re-checked less often; any change returns to the active interval.
const OVERVIEW_IDLE_INTERVAL: Duration = Duration::from_millis(500);
const OVERVIEW_RETRY_INTERVAL: Duration = Duration::from_secs(2);
const OVERVIEW_HINT_DURATION: Duration = Duration::from_millis(2600);
const OVERVIEW_DOUBLE_CLICK: Duration = Duration::from_millis(350);
const MIN_CARD_WIDTH: u16 = 56;
const MAX_CARD_COLUMNS: u16 = 3;
/// Defensive bound on one received row; excerpts are short rendered terminal rows.
const MAX_ROW_BYTES: usize = 4096;
const READ_ONLY_HINT: &str = "Compact view is read-only · ↵ opens the terminal · esc full view";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OverviewMode {
    #[default]
    Full,
    Compact,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OverviewScope {
    #[default]
    ThisSpace,
    AllSpaces,
}

impl OverviewScope {
    fn label(self) -> &'static str {
        match self {
            Self::ThisSpace => "this space",
            Self::AllSpaces => "all spaces",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::ThisSpace => Self::AllSpaces,
            Self::AllSpaces => Self::ThisSpace,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum OverviewDensity {
    #[default]
    Minimal,
    Normal,
}

impl OverviewDensity {
    fn label(self) -> &'static str {
        match self {
            Self::Minimal => "minimal",
            Self::Normal => "detailed",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::Minimal => Self::Normal,
            Self::Normal => Self::Minimal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OverviewOptions {
    pub(super) mode: OverviewMode,
    pub(super) lines: u16,
    pub(super) scope: OverviewScope,
    pub(super) density: OverviewDensity,
}

impl Default for OverviewOptions {
    fn default() -> Self {
        Self {
            mode: OverviewMode::Full,
            lines: OVERVIEW_DEFAULT_LINES,
            scope: OverviewScope::ThisSpace,
            density: OverviewDensity::Minimal,
        }
    }
}

impl OverviewOptions {
    pub(super) fn from_preferences(
        saved: Option<&preferences::ClientTerminalOverviewPreferences>,
    ) -> Self {
        let defaults = Self::default();
        let Some(saved) = saved else {
            return defaults;
        };
        Self {
            mode: saved.mode.unwrap_or(defaults.mode),
            lines: saved
                .lines
                .map_or(defaults.lines, |lines| lines.clamp(1, OVERVIEW_MAX_LINES)),
            scope: saved.scope.unwrap_or(defaults.scope),
            density: saved.density.unwrap_or(defaults.density),
        }
    }

    pub(super) fn to_preferences(self) -> preferences::ClientTerminalOverviewPreferences {
        preferences::ClientTerminalOverviewPreferences {
            mode: Some(self.mode),
            lines: Some(self.lines),
            scope: Some(self.scope),
            density: Some(self.density),
        }
    }
}

/// Next row count in the preset ladder (1, 4, 5, 10, then steps of 5 up to the maximum).
pub(super) fn step_overview_lines(current: u16, more: bool) -> u16 {
    let ladder = OVERVIEW_LINE_PRESETS
        .iter()
        .copied()
        .chain((15..=OVERVIEW_MAX_LINES).step_by(5))
        .collect::<Vec<_>>();
    if more {
        ladder
            .iter()
            .copied()
            .find(|lines| *lines > current)
            .unwrap_or(OVERVIEW_MAX_LINES)
    } else {
        ladder
            .iter()
            .rev()
            .copied()
            .find(|lines| *lines < current)
            .unwrap_or(1)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum OverviewCapability {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

#[derive(Clone, Debug)]
struct CachedExcerpt {
    revision: u64,
    lines: u16,
    rows: Vec<String>,
    alternate_screen: bool,
}

impl CachedExcerpt {
    /// The rows a card of `lines` rows would show: the live tail, never more than `lines`.
    fn tail(&self, lines: u16) -> &[String] {
        &self.rows[self.rows.len().saturating_sub(usize::from(lines))..]
    }

    /// Stores a fresh excerpt; returns whether anything visible changed.
    ///
    /// The server bumps its revision on every terminal write, including writes that leave the
    /// last rows untouched (cursor moves, redraws above the tail). A card whose text is
    /// identical keeps its cache and reports no change, so it neither repaints nor speeds up
    /// polling.
    fn refresh(
        &mut self,
        revision: u64,
        lines: u16,
        rows: Vec<String>,
        alternate_screen: bool,
    ) -> bool {
        let same_text = self.tail(lines) == rows.as_slice();
        let changed = !same_text || self.alternate_screen != alternate_screen;
        self.revision = revision;
        self.lines = lines;
        self.alternate_screen = alternate_screen;
        if !same_text {
            self.rows = rows;
        } else if self.rows.len() > rows.len() {
            // Same visible text: keep the allocation and drop rows no longer requested.
            let excess = self.rows.len() - rows.len();
            self.rows.drain(..excess);
        }
        changed
    }
}

/// Row `row` of a card that is always `lines` rows tall: the excerpt's live tail, padded with
/// blank rows when the terminal has fewer rows than the card.
fn card_row(rows: &[String], lines: u16, row: usize) -> &str {
    let tail = &rows[rows.len().saturating_sub(usize::from(lines))..];
    tail.get(row).map_or("", String::as_str)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverviewToolbarAction {
    Full,
    Compact,
    Lines,
    Scope,
    Density,
}

#[derive(Clone, Debug)]
pub(super) struct OverviewCardHit {
    pub(super) rect: Rect,
    pub(super) expand: Rect,
    pub(super) pane_id: String,
}

/// One summarized terminal, in stable snapshot order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverviewCard {
    pub(super) pane_id: String,
    pub(super) title: String,
    pub(super) detail: Option<String>,
    pub(super) status: Option<crate::api::schema::AgentStatus>,
    pub(super) focused: bool,
}

/// Cards of one space; `heading` is set when several spaces are shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OverviewGroup {
    pub(super) workspace_id: String,
    pub(super) heading: Option<String>,
    pub(super) cards: Vec<OverviewCard>,
}

#[derive(Clone, Copy, Debug)]
struct CardSlot {
    group: usize,
    card: usize,
    x: u16,
    y: u32,
    width: u16,
}

#[derive(Clone, Copy, Debug)]
struct HeadingSlot {
    group: usize,
    y: u32,
}

/// Client presentation state of the Compact view.
#[derive(Debug, Default)]
pub(super) struct TerminalOverview {
    pub(super) options: OverviewOptions,
    /// The user changed an overview option, so it is persisted.
    pub(super) manual: bool,
    selected: Option<String>,
    scroll: u32,
    reveal_selected: bool,
    excerpts: HashMap<String, CachedExcerpt>,
    excerpt_boot_id: Option<String>,
    missing: HashSet<String>,
    /// Cards with at least one row on screen in the last composed frame, in order.
    visible: Vec<String>,
    /// Card slots of the last composed frame in virtual rows, for keyboard navigation.
    slots: Vec<(String, u16, u32)>,
    columns: u16,
    viewport_rows: u16,
    card_rows: u16,
    next_poll: Option<Instant>,
    /// When the last excerpt batch was sent; keeps forced refreshes under the 5/sec cap.
    last_request: Option<Instant>,
    refresh_requested: bool,
    capability: OverviewCapability,
    last_error: Option<String>,
    hint: Option<(String, Instant)>,
    last_click: Option<(String, Instant)>,
}

impl TerminalOverview {
    pub(super) fn from_preferences(
        saved: Option<&preferences::ClientTerminalOverviewPreferences>,
    ) -> Self {
        Self {
            options: OverviewOptions::from_preferences(saved),
            manual: saved.is_some(),
            refresh_requested: true,
            ..Self::default()
        }
    }

    /// Forget endpoint-owned data after the active endpoint or its boot changes.
    pub(super) fn reset_endpoint_data(&mut self) {
        self.excerpts.clear();
        self.excerpt_boot_id = None;
        self.missing.clear();
        self.visible.clear();
        self.slots.clear();
        self.selected = None;
        self.scroll = 0;
        self.next_poll = None;
        self.last_request = None;
        self.refresh_requested = true;
        self.capability = OverviewCapability::Unknown;
        self.last_error = None;
        self.last_click = None;
    }

    /// Excerpts belong to one endpoint boot; a different boot starts from an empty cache.
    fn sync_boot(&mut self, boot_id: Option<&str>) {
        if self.excerpt_boot_id.as_deref() != boot_id {
            self.reset_endpoint_data();
            self.excerpt_boot_id = boot_id.map(str::to_owned);
        }
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let compact = self.options.mode == OverviewMode::Compact;
        let poll = compact.then_some(self.next_poll).flatten();
        // A forced refresh held back by the 5/sec cap must still wake the loop once allowed.
        let capped_refresh = (compact && self.refresh_requested)
            .then(|| {
                self.last_request
                    .map(|sent| sent + OVERVIEW_ACTIVE_INTERVAL)
            })
            .flatten();
        poll.into_iter()
            .chain(capped_refresh)
            .chain(self.hint.as_ref().map(|(_, deadline)| *deadline))
            .min()
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn path_basename(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Stable cards for the selected scope: snapshot space order, then tab order, then layout order.
pub(super) fn project_overview(
    snapshot: &ClientShellSnapshot,
    scope: OverviewScope,
    density: OverviewDensity,
) -> Vec<OverviewGroup> {
    let agents = snapshot
        .agents
        .iter()
        .map(|agent| (agent.pane_id.as_str(), agent))
        .collect::<HashMap<_, _>>();
    let workspaces = snapshot.workspaces.iter().filter(|workspace| match scope {
        OverviewScope::ThisSpace => {
            snapshot.focused_workspace_id.as_deref() == Some(workspace.workspace_id.as_str())
        }
        OverviewScope::AllSpaces => true,
    });
    let mut groups = Vec::new();
    for workspace in workspaces {
        let tabs = snapshot
            .tabs
            .iter()
            .filter(|tab| tab.workspace_id == workspace.workspace_id)
            .collect::<Vec<_>>();
        let multiple_tabs = tabs.len() > 1;
        let mut cards = Vec::new();
        for tab in &tabs {
            let panes = snapshot
                .panes
                .iter()
                .filter(|pane| pane.tab_id == tab.tab_id)
                .collect::<Vec<_>>();
            let names = panes
                .iter()
                .map(|pane| {
                    let agent = agents.get(pane.pane_id.as_str()).copied();
                    non_empty(pane.label.as_deref())
                        .map(str::to_owned)
                        .or_else(|| {
                            agent.and_then(|agent| {
                                non_empty(agent.name.as_deref())
                                    .or(non_empty(agent.display_agent.as_deref()))
                                    .or(non_empty(agent.agent.as_deref()))
                                    .map(str::to_owned)
                            })
                        })
                        .or_else(|| {
                            pane.foreground_cwd
                                .as_deref()
                                .or(pane.cwd.as_deref())
                                .and_then(path_basename)
                        })
                        .unwrap_or_else(|| "terminal".to_owned())
                })
                .collect::<Vec<_>>();
            for (index, pane) in panes.iter().enumerate() {
                let agent = agents.get(pane.pane_id.as_str()).copied();
                let mut title = names[index].clone();
                if names.iter().filter(|name| **name == names[index]).count() > 1 {
                    title = format!("{title} · {}", index + 1);
                }
                if multiple_tabs {
                    title = format!("{} / {title}", tab.label);
                }
                let detail = (density == OverviewDensity::Normal)
                    .then(|| {
                        let terminal_title = agent.and_then(|agent| {
                            non_empty(agent.title.as_deref())
                                .or(non_empty(agent.terminal_title_stripped.as_deref()))
                        });
                        let cwd = non_empty(pane.foreground_cwd.as_deref())
                            .or(non_empty(pane.cwd.as_deref()));
                        match (terminal_title, cwd) {
                            (Some(title), Some(cwd)) => Some(format!("{title} · {cwd}")),
                            (Some(title), None) => Some(title.to_owned()),
                            (None, Some(cwd)) => Some(cwd.to_owned()),
                            (None, None) => None,
                        }
                    })
                    .flatten();
                cards.push(OverviewCard {
                    pane_id: pane.pane_id.clone(),
                    title,
                    detail,
                    status: agent
                        .map(|agent| agent.agent_status)
                        .filter(|status| *status != crate::api::schema::AgentStatus::Unknown),
                    focused: snapshot.focused_pane_id.as_deref() == Some(pane.pane_id.as_str()),
                });
            }
        }
        groups.push(OverviewGroup {
            workspace_id: workspace.workspace_id.clone(),
            heading: (scope == OverviewScope::AllSpaces).then(|| workspace.label.clone()),
            cards,
        });
    }
    groups
}

/// Grid placement in virtual rows: headings take one row, cards `1 + lines` rows.
fn layout_overview(
    groups: &[OverviewGroup],
    area: Rect,
    lines: u16,
) -> (Vec<HeadingSlot>, Vec<CardSlot>, u32, u16) {
    let columns = (area.width / MIN_CARD_WIDTH).clamp(1, MAX_CARD_COLUMNS);
    let gap = u16::from(columns > 1);
    let card_width = area
        .width
        .saturating_sub(gap.saturating_mul(columns - 1))
        .checked_div(columns)
        .unwrap_or(area.width);
    let card_height = u32::from(lines) + 1;
    let mut headings = Vec::new();
    let mut cards = Vec::new();
    let mut y = 0u32;
    for (group_index, group) in groups.iter().enumerate() {
        if group.heading.is_some() {
            headings.push(HeadingSlot {
                group: group_index,
                y,
            });
            y += 1;
        }
        for (card_index, _) in group.cards.iter().enumerate() {
            let column = (card_index % usize::from(columns)) as u16;
            if column == 0 && card_index > 0 {
                y += card_height;
            }
            cards.push(CardSlot {
                group: group_index,
                card: card_index,
                x: area.x + column * (card_width + gap),
                y,
                width: card_width,
            });
        }
        if !group.cards.is_empty() {
            y += card_height;
        }
    }
    (headings, cards, y, columns)
}

/// Interpret only SGR styling in an ANSI row; every other escape and control byte is dropped.
pub(super) fn styled_row_segments(row: &str, base: Style) -> Vec<(String, Style)> {
    let mut segments = Vec::new();
    let mut style = base;
    let mut text = String::new();
    let mut chars = row.chars();
    while let Some(character) = chars.next() {
        match character {
            '\u{1b}' => match chars.next() {
                Some('[') => {
                    let mut params = String::new();
                    let mut final_byte = None;
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            final_byte = Some(next);
                            break;
                        }
                        if params.len() < 64 {
                            params.push(next);
                        }
                    }
                    if final_byte == Some('m') {
                        if !text.is_empty() {
                            segments.push((std::mem::take(&mut text), style));
                        }
                        style = apply_sgr(style, base, &params);
                    }
                }
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' {
                            break;
                        }
                        if next == '\u{1b}' {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\t' => text.push(' '),
            character if character.is_control() => {}
            character => text.push(character),
        }
    }
    if !text.is_empty() {
        segments.push((text, style));
    }
    segments
}

fn apply_sgr(mut style: Style, base: Style, params: &str) -> Style {
    let codes = params
        .split([';', ':'])
        .map(|code| code.parse::<u16>().unwrap_or(0))
        .collect::<Vec<_>>();
    let mut index = 0;
    while index < codes.len() {
        let code = codes[index];
        match code {
            0 => style = base,
            1 => style = style.add_modifier(Modifier::BOLD),
            2 => style = style.add_modifier(Modifier::DIM),
            3 => style = style.add_modifier(Modifier::ITALIC),
            4 => style = style.add_modifier(Modifier::UNDERLINED),
            7 => style = style.add_modifier(Modifier::REVERSED),
            9 => style = style.add_modifier(Modifier::CROSSED_OUT),
            22 => style = style.remove_modifier(Modifier::BOLD | Modifier::DIM),
            23 => style = style.remove_modifier(Modifier::ITALIC),
            24 => style = style.remove_modifier(Modifier::UNDERLINED),
            27 => style = style.remove_modifier(Modifier::REVERSED),
            29 => style = style.remove_modifier(Modifier::CROSSED_OUT),
            30..=37 => style = style.fg(Color::Indexed((code - 30) as u8)),
            39 => style.fg = base.fg,
            40..=47 => style = style.bg(Color::Indexed((code - 40) as u8)),
            49 => style.bg = base.bg,
            90..=97 => style = style.fg(Color::Indexed((code - 90 + 8) as u8)),
            100..=107 => style = style.bg(Color::Indexed((code - 100 + 8) as u8)),
            38 | 48 => {
                let color = match codes.get(index + 1) {
                    Some(5) => {
                        let color = codes
                            .get(index + 2)
                            .map(|value| Color::Indexed((*value).min(255) as u8));
                        index += 2;
                        color
                    }
                    Some(2) => {
                        let channel = |offset: usize| {
                            codes
                                .get(index + offset)
                                .map(|value| (*value).min(255) as u8)
                        };
                        let color = match (channel(2), channel(3), channel(4)) {
                            (Some(red), Some(green), Some(blue)) => {
                                Some(Color::Rgb(red, green, blue))
                            }
                            _ => None,
                        };
                        index += 4;
                        color
                    }
                    _ => None,
                };
                if let Some(color) = color {
                    style = if code == 38 {
                        style.fg(color)
                    } else {
                        style.bg(color)
                    };
                }
            }
            _ => {}
        }
        index += 1;
    }
    style
}

fn truncate_row(mut row: String) -> String {
    if row.len() > MAX_ROW_BYTES {
        let mut end = MAX_ROW_BYTES;
        while !row.is_char_boundary(end) {
            end -= 1;
        }
        row.truncate(end);
    }
    row
}

impl ClientShellState {
    /// Compact is presenting cards instead of the active tab's pane surface.
    pub(super) fn overview_presenting(&self) -> bool {
        self.terminal_overview.options.mode == OverviewMode::Compact && self.snapshot.is_some()
    }

    pub(super) fn set_overview_mode(&mut self, mode: OverviewMode, outcome: &mut ClientShellInput) {
        outcome.repaint = true;
        if self.terminal_overview.options.mode == mode {
            return;
        }
        self.terminal_overview.options.mode = mode;
        self.terminal_overview.manual = true;
        if mode == OverviewMode::Compact {
            // Summaries are monitoring surfaces: drop gestures bound to the hidden pane surface.
            if self.copy_mode.is_some() {
                self.exit_copy_mode(false, outcome);
            }
            self.selection = None;
            self.stop_selection_autoscroll();
            self.selection_highlight_clear_deadline = None;
            self.pane_mouse_gesture = None;
            let _ = self.clear_link_hover();
            self.terminal_overview.selected = self
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.focused_pane_id.clone());
            self.terminal_overview.reveal_selected = true;
            self.terminal_overview.refresh_requested = true;
            self.terminal_overview.next_poll = None;
        } else {
            self.terminal_overview.visible.clear();
            self.terminal_overview.slots.clear();
            self.terminal_overview.last_click = None;
        }
        self.persist_chrome_preferences(outcome);
    }

    pub(super) fn toggle_overview_mode(&mut self, outcome: &mut ClientShellInput) {
        let next = match self.terminal_overview.options.mode {
            OverviewMode::Full => OverviewMode::Compact,
            OverviewMode::Compact => OverviewMode::Full,
        };
        self.set_overview_mode(next, outcome);
    }

    pub(super) fn set_overview_lines(&mut self, lines: u16, outcome: &mut ClientShellInput) {
        let lines = lines.clamp(1, OVERVIEW_MAX_LINES);
        outcome.repaint = true;
        self.show_overview_hint(format!(
            "{lines} {} per terminal",
            if lines == 1 { "row" } else { "rows" }
        ));
        if self.terminal_overview.options.lines == lines {
            return;
        }
        self.terminal_overview.options.lines = lines;
        self.terminal_overview.manual = true;
        self.terminal_overview.reveal_selected = true;
        self.terminal_overview.refresh_requested = true;
        self.persist_chrome_preferences(outcome);
    }

    pub(super) fn step_overview_lines(&mut self, more: bool, outcome: &mut ClientShellInput) {
        let next = step_overview_lines(self.terminal_overview.options.lines, more);
        self.set_overview_lines(next, outcome);
    }

    /// Applies a typed row count; returns the inline validation message on failure.
    pub(super) fn set_overview_lines_value(
        &mut self,
        text: &str,
        outcome: &mut ClientShellInput,
    ) -> Result<(), String> {
        let lines = text
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|lines| (1..=OVERVIEW_MAX_LINES).contains(lines))
            .ok_or_else(|| format!("Enter a row count from 1 to {OVERVIEW_MAX_LINES}"))?;
        self.set_overview_lines(lines, outcome);
        Ok(())
    }

    pub(super) fn open_overview_lines_input(&mut self) {
        let current = self.terminal_overview.options.lines.to_string();
        self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
            title: "rows per terminal",
            input: TextEditor::new(&current, true),
            target: ClientRenameTarget::OverviewLines { error: None },
        }));
    }

    pub(super) fn set_overview_scope(
        &mut self,
        scope: OverviewScope,
        outcome: &mut ClientShellInput,
    ) {
        outcome.repaint = true;
        self.show_overview_hint(format!("Showing {}", scope.label()));
        if self.terminal_overview.options.scope == scope {
            return;
        }
        self.terminal_overview.options.scope = scope;
        self.terminal_overview.manual = true;
        self.terminal_overview.scroll = 0;
        self.terminal_overview.reveal_selected = true;
        self.terminal_overview.refresh_requested = true;
        self.persist_chrome_preferences(outcome);
    }

    pub(super) fn set_overview_density(
        &mut self,
        density: OverviewDensity,
        outcome: &mut ClientShellInput,
    ) {
        outcome.repaint = true;
        if self.terminal_overview.options.density == density {
            return;
        }
        self.terminal_overview.options.density = density;
        self.terminal_overview.manual = true;
        self.persist_chrome_preferences(outcome);
    }

    pub(super) fn overview_settings_status(&self) -> String {
        let options = self.terminal_overview.options;
        format!(
            "{} · {} {} · {} · {} headers",
            match options.mode {
                OverviewMode::Full => "full view",
                OverviewMode::Compact => "compact view",
            },
            options.lines,
            if options.lines == 1 { "row" } else { "rows" },
            options.scope.label(),
            options.density.label(),
        )
    }

    fn show_overview_hint(&mut self, text: impl Into<String>) {
        self.terminal_overview.hint = Some((text.into(), Instant::now() + OVERVIEW_HINT_DURATION));
    }

    /// Typing reaches no terminal in Compact; say why instead of dropping input silently.
    pub(super) fn reject_overview_input(&mut self, outcome: &mut ClientShellInput) {
        self.show_overview_hint(READ_ONLY_HINT);
        outcome.repaint = true;
    }

    /// Opens a summarized terminal in the full view: the same live pane, its history and layout.
    pub(super) fn activate_overview_card(
        &mut self,
        pane_id: String,
        outcome: &mut ClientShellInput,
    ) {
        let exists = self
            .snapshot
            .as_deref()
            .is_some_and(|snapshot| snapshot.panes.iter().any(|pane| pane.pane_id == pane_id));
        if !exists {
            self.show_overview_hint("That terminal is no longer open");
            outcome.repaint = true;
            return;
        }
        if self.push_endpoint_method_with_kind(
            crate::api::schema::Method::PaneFocus(crate::api::schema::PaneTarget { pane_id }),
            PendingEndpointKind::Generic,
            outcome,
        ) {
            self.set_overview_mode(OverviewMode::Full, outcome);
        }
    }

    fn overview_cards_in_order(&self) -> Vec<String> {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return Vec::new();
        };
        project_overview(
            snapshot,
            self.terminal_overview.options.scope,
            OverviewDensity::Minimal,
        )
        .into_iter()
        .flat_map(|group| group.cards.into_iter().map(|card| card.pane_id))
        .collect()
    }

    fn select_overview_card(&mut self, pane_id: String, outcome: &mut ClientShellInput) {
        if self.terminal_overview.selected.as_deref() != Some(pane_id.as_str()) {
            self.terminal_overview.selected = Some(pane_id);
            outcome.repaint = true;
        }
        self.terminal_overview.reveal_selected = true;
    }

    /// Moves the selection through the last composed grid; falls back to card order.
    fn move_overview_selection(&mut self, dx: i32, dy: i32, outcome: &mut ClientShellInput) {
        let slots = &self.terminal_overview.slots;
        if slots.is_empty() {
            let order = self.overview_cards_in_order();
            if let Some(first) = order.first().cloned() {
                self.select_overview_card(first, outcome);
            }
            return;
        }
        let current = self
            .terminal_overview
            .selected
            .as_deref()
            .and_then(|selected| slots.iter().position(|(pane_id, _, _)| pane_id == selected))
            .unwrap_or(0);
        let target = if dx != 0 {
            (current as i64 + i64::from(dx)).clamp(0, slots.len() as i64 - 1) as usize
        } else {
            let (_, x, y) = slots[current];
            let candidates =
                slots.iter().enumerate().filter(
                    |(_, (_, _, other_y))| if dy < 0 { *other_y < y } else { *other_y > y },
                );
            let row_y = if dy < 0 {
                candidates.clone().map(|(_, (_, _, y))| *y).max()
            } else {
                candidates.clone().map(|(_, (_, _, y))| *y).min()
            };
            match row_y {
                Some(row_y) => candidates
                    .filter(|(_, (_, _, other_y))| *other_y == row_y)
                    .min_by_key(|(_, (_, other_x, _))| other_x.abs_diff(x))
                    .map_or(current, |(index, _)| index),
                None => current,
            }
        };
        let pane_id = slots[target].0.clone();
        self.select_overview_card(pane_id, outcome);
    }

    fn select_overview_edge(&mut self, last: bool, outcome: &mut ClientShellInput) {
        let order = self.overview_cards_in_order();
        let pane_id = if last { order.last() } else { order.first() }.cloned();
        if let Some(pane_id) = pane_id {
            self.select_overview_card(pane_id, outcome);
        }
    }

    fn scroll_overview(&mut self, delta: i64, outcome: &mut ClientShellInput) {
        let next = (i64::from(self.terminal_overview.scroll) + delta).max(0) as u32;
        if next != self.terminal_overview.scroll {
            self.terminal_overview.scroll = next;
            self.terminal_overview.refresh_requested = true;
            outcome.repaint = true;
        }
    }

    /// Keyboard in Compact: navigation and view options; everything else is explained, not sent.
    /// No printable key leaves Compact: a typed word could otherwise switch to the full view
    /// mid-word and hand its remaining letters to a live terminal. Esc and Enter leave instead.
    pub(super) fn route_overview_key(
        &mut self,
        key: &crate::input::TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        let page = i32::from(
            (self.terminal_overview.viewport_rows / self.terminal_overview.card_rows.max(1)).max(1),
        );
        match key.code {
            KeyCode::Esc => self.set_overview_mode(OverviewMode::Full, outcome),
            KeyCode::Enter => {
                if let Some(pane_id) = self.terminal_overview.selected.clone() {
                    self.activate_overview_card(pane_id, outcome);
                }
            }
            KeyCode::Up => self.move_overview_selection(0, -1, outcome),
            KeyCode::Down => self.move_overview_selection(0, 1, outcome),
            KeyCode::Left => self.move_overview_selection(-1, 0, outcome),
            KeyCode::Right => self.move_overview_selection(1, 0, outcome),
            KeyCode::Home => self.select_overview_edge(false, outcome),
            KeyCode::End => self.select_overview_edge(true, outcome),
            KeyCode::PageUp => {
                for _ in 0..page {
                    self.move_overview_selection(0, -1, outcome);
                }
            }
            KeyCode::PageDown => {
                for _ in 0..page {
                    self.move_overview_selection(0, 1, outcome);
                }
            }
            KeyCode::Char('k') if plain => self.move_overview_selection(0, -1, outcome),
            KeyCode::Char('j') if plain => self.move_overview_selection(0, 1, outcome),
            KeyCode::Char('h') if plain => self.move_overview_selection(-1, 0, outcome),
            KeyCode::Char('l') if plain => self.move_overview_selection(1, 0, outcome),
            KeyCode::Char('+' | '=') if plain => self.step_overview_lines(true, outcome),
            KeyCode::Char('-' | '_') if plain => self.step_overview_lines(false, outcome),
            KeyCode::Char('s') if plain => {
                let scope = self.terminal_overview.options.scope.toggled();
                self.set_overview_scope(scope, outcome);
            }
            KeyCode::Char('d') if plain => {
                let density = self.terminal_overview.options.density.toggled();
                self.set_overview_density(density, outcome);
            }
            _ => self.reject_overview_input(outcome),
        }
    }

    /// Printable keys often arrive as text commits; a single character keeps its shortcut.
    pub(super) fn route_overview_text(&mut self, text: &str, outcome: &mut ClientShellInput) {
        let mut chars = text.chars();
        match (chars.next(), chars.next()) {
            (Some(character), None) => {
                let key =
                    crate::input::TerminalKey::new(KeyCode::Char(character), KeyModifiers::empty());
                self.route_overview_key(&key, outcome);
            }
            _ => self.reject_overview_input(outcome),
        }
    }

    /// Mouse on the Full/Compact control and, in Compact, on the overview. Returns whether the
    /// event was consumed.
    pub(super) fn handle_overview_mouse(
        &mut self,
        mouse: MouseEvent,
        outcome: &mut ClientShellInput,
    ) -> bool {
        let point = (mouse.column, mouse.row);
        if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some(mode) = self
                .hits
                .overview_toggle
                .iter()
                .find(|(rect, _)| super::contains(*rect, point))
                .map(|(_, mode)| *mode)
            {
                self.cancel_sidebar_resize(Instant::now(), Some(outcome));
                self.set_overview_mode(mode, outcome);
                return true;
            }
        }
        if !self.overview_presenting() {
            return false;
        }
        let in_overview = super::contains(self.hits.overview_area, point)
            || self
                .hits
                .overview_toolbar
                .iter()
                .any(|(rect, _)| super::contains(*rect, point));
        let card = self
            .hits
            .overview_cards
            .iter()
            .find(|hit| super::contains(hit.rect, point))
            .cloned();
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if !in_overview {
                    return false;
                }
                self.cancel_sidebar_resize(Instant::now(), Some(outcome));
                if let Some(action) = self
                    .hits
                    .overview_toolbar
                    .iter()
                    .find(|(rect, _)| super::contains(*rect, point))
                    .map(|(_, action)| *action)
                {
                    self.terminal_overview.last_click = None;
                    match action {
                        OverviewToolbarAction::Full => {
                            self.set_overview_mode(OverviewMode::Full, outcome)
                        }
                        OverviewToolbarAction::Compact => outcome.repaint = true,
                        OverviewToolbarAction::Lines => {
                            self.open_overview_lines_menu(
                                mouse.column,
                                mouse.row.saturating_add(1),
                            );
                            outcome.repaint = true;
                        }
                        OverviewToolbarAction::Scope => {
                            let scope = self.terminal_overview.options.scope.toggled();
                            self.set_overview_scope(scope, outcome);
                        }
                        OverviewToolbarAction::Density => {
                            let density = self.terminal_overview.options.density.toggled();
                            self.set_overview_density(density, outcome);
                        }
                    }
                    return true;
                }
                if let Some(card) = card {
                    let now = Instant::now();
                    let double =
                        self.terminal_overview
                            .last_click
                            .as_ref()
                            .is_some_and(|(pane_id, at)| {
                                *pane_id == card.pane_id
                                    && now.duration_since(*at) <= OVERVIEW_DOUBLE_CLICK
                            });
                    if super::contains(card.expand, point) || double {
                        self.terminal_overview.last_click = None;
                        self.activate_overview_card(card.pane_id, outcome);
                    } else {
                        self.terminal_overview.last_click = Some((card.pane_id.clone(), now));
                        self.select_overview_card(card.pane_id, outcome);
                    }
                }
                true
            }
            MouseEventKind::Down(MouseButton::Right) => {
                if !in_overview {
                    return false;
                }
                if let Some(card) = card {
                    self.select_overview_card(card.pane_id.clone(), outcome);
                    self.open_overview_card_menu(card.pane_id, mouse.column, mouse.row);
                    outcome.repaint = true;
                }
                true
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
                if super::contains(self.hits.overview_area, point) =>
            {
                let step = i64::from(self.terminal_overview.card_rows.max(1));
                let delta = if mouse.kind == MouseEventKind::ScrollUp {
                    -step
                } else {
                    step
                };
                self.scroll_overview(delta, outcome);
                true
            }
            MouseEventKind::Down(_)
            | MouseEventKind::Up(_)
            | MouseEventKind::Drag(_)
            | MouseEventKind::Moved
            | MouseEventKind::ScrollLeft
            | MouseEventKind::ScrollRight
            | MouseEventKind::ScrollUp
            | MouseEventKind::ScrollDown => in_overview,
        }
    }

    pub(super) fn open_overview_lines_menu(&mut self, x: u16, y: u16) {
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::OverviewLines,
            x,
            y,
            highlighted: OVERVIEW_LINE_PRESETS
                .iter()
                .position(|lines| *lines == self.terminal_overview.options.lines)
                .unwrap_or(OVERVIEW_LINE_PRESETS.len()),
        }));
    }

    fn open_overview_card_menu(&mut self, pane_id: String, x: u16, y: u16) {
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::OverviewCard {
                pane_id,
                scope: self.terminal_overview.options.scope,
                density: self.terminal_overview.options.density,
            },
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn activate_overview_menu_action(
        &mut self,
        pane_id: Option<String>,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        match action {
            ClientContextMenuAction::OverviewExpand => {
                if let Some(pane_id) = pane_id {
                    self.activate_overview_card(pane_id, outcome);
                }
            }
            ClientContextMenuAction::OverviewLines(lines) => {
                self.set_overview_lines(lines, outcome)
            }
            ClientContextMenuAction::OverviewCustomLines => self.open_overview_lines_input(),
            ClientContextMenuAction::OverviewFewerLines => self.step_overview_lines(false, outcome),
            ClientContextMenuAction::OverviewMoreLines => self.step_overview_lines(true, outcome),
            ClientContextMenuAction::OverviewToggleScope => {
                let scope = self.terminal_overview.options.scope.toggled();
                self.set_overview_scope(scope, outcome);
            }
            ClientContextMenuAction::OverviewToggleDensity => {
                let density = self.terminal_overview.options.density.toggled();
                self.set_overview_density(density, outcome);
            }
            ClientContextMenuAction::OverviewFullView => {
                self.set_overview_mode(OverviewMode::Full, outcome)
            }
            _ => {}
        }
        outcome.repaint = true;
    }

    fn sync_overview_endpoint(&mut self) {
        let boot_id = self
            .snapshot
            .as_deref()
            .map(|snapshot| snapshot.boot_id.clone());
        self.terminal_overview.sync_boot(boot_id.as_deref());
    }

    fn overview_request_in_flight(&self) -> bool {
        let boot_id = self
            .snapshot
            .as_deref()
            .map(|snapshot| snapshot.boot_id.as_str());
        self.pending_requests.values().any(|pending| {
            matches!(pending.kind, PendingEndpointKind::OverviewExcerpts { .. })
                && Some(pending.boot_id.as_str()) == boot_id
        })
    }

    fn overview_excerpts_advertised(&self) -> bool {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == self.active_endpoint_id)
            .and_then(|endpoint| endpoint.methods.as_ref())
            .is_none_or(|methods| methods.contains("pane.excerpts"))
    }

    /// Polls bounded excerpts for visible cards and expires the transient hint.
    pub(crate) fn tick_terminal_overview(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if self
            .terminal_overview
            .hint
            .as_ref()
            .is_some_and(|(_, deadline)| now >= *deadline)
        {
            self.terminal_overview.hint = None;
            outcome.repaint = true;
        }
        if !self.overview_presenting() {
            return;
        }
        self.sync_overview_endpoint();
        if self.overview_request_in_flight() {
            return;
        }
        // A forced refresh (new row count, a card without rows) still honors the 5/sec cap.
        let refresh_allowed = self
            .terminal_overview
            .last_request
            .is_none_or(|sent| now.saturating_duration_since(sent) >= OVERVIEW_ACTIVE_INTERVAL);
        let due = (self.terminal_overview.refresh_requested && refresh_allowed)
            || self
                .terminal_overview
                .next_poll
                .is_none_or(|deadline| now >= deadline);
        if !due || !self.endpoint_is_online(&self.active_endpoint_id) {
            return;
        }
        if !self.overview_excerpts_advertised() {
            if self.terminal_overview.capability != OverviewCapability::Unsupported {
                self.terminal_overview.capability = OverviewCapability::Unsupported;
                outcome.repaint = true;
            }
            self.terminal_overview.next_poll = Some(now + OVERVIEW_RETRY_INTERVAL);
            self.terminal_overview.refresh_requested = false;
            return;
        }
        let mut pane_ids = self.terminal_overview.visible.clone();
        if pane_ids.is_empty() {
            // Nothing composed yet: start with the first cards in order.
            pane_ids = self.overview_cards_in_order();
            pane_ids.truncate(16);
        }
        pane_ids.truncate(crate::api::schema::PANE_EXCERPTS_MAX_PANES);
        self.terminal_overview.refresh_requested = false;
        self.terminal_overview.next_poll = Some(now + OVERVIEW_RETRY_INTERVAL);
        self.terminal_overview.last_request = Some(now);
        if pane_ids.is_empty() {
            return;
        }
        let lines = self.terminal_overview.options.lines;
        let known = pane_ids
            .iter()
            .filter_map(|pane_id| {
                self.terminal_overview
                    .excerpts
                    .get(pane_id)
                    .filter(|cached| cached.lines >= lines)
                    .map(|cached| crate::api::schema::PaneExcerptRevision {
                        pane_id: pane_id.clone(),
                        revision: cached.revision,
                    })
            })
            .collect();
        self.push_endpoint_method_with_kind(
            crate::api::schema::Method::PaneExcerpts(crate::api::schema::PaneExcerptsParams {
                pane_ids,
                lines,
                format: crate::api::schema::ReadFormat::Ansi,
                known,
            }),
            PendingEndpointKind::OverviewExcerpts { lines },
            outcome,
        );
    }

    pub(super) fn complete_overview_excerpts(
        &mut self,
        lines: u16,
        result: Result<crate::api::schema::ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        let now = Instant::now();
        let overview = &mut self.terminal_overview;
        match result {
            Ok(crate::api::schema::ResponseResult::PaneExcerpts { excerpts, missing }) => {
                let mut changed = overview.capability != OverviewCapability::Supported
                    || overview.last_error.take().is_some();
                overview.capability = OverviewCapability::Supported;
                for excerpt in excerpts {
                    changed |= overview.missing.remove(&excerpt.pane_id);
                    if excerpt.unchanged {
                        if let Some(cached) = overview.excerpts.get_mut(&excerpt.pane_id) {
                            changed |= cached.alternate_screen != excerpt.alternate_screen;
                            cached.alternate_screen = excerpt.alternate_screen;
                        }
                        continue;
                    }
                    let start = excerpt.rows.len().saturating_sub(usize::from(lines));
                    let rows = excerpt
                        .rows
                        .into_iter()
                        .skip(start)
                        .map(truncate_row)
                        .collect::<Vec<_>>();
                    match overview.excerpts.get_mut(&excerpt.pane_id) {
                        Some(cached) => {
                            changed |= cached.refresh(
                                excerpt.revision,
                                lines,
                                rows,
                                excerpt.alternate_screen,
                            );
                        }
                        None => {
                            overview.excerpts.insert(
                                excerpt.pane_id,
                                CachedExcerpt {
                                    revision: excerpt.revision,
                                    lines,
                                    rows,
                                    alternate_screen: excerpt.alternate_screen,
                                },
                            );
                            changed = true;
                        }
                    }
                }
                for pane_id in missing {
                    changed |= overview.missing.insert(pane_id);
                }
                overview.next_poll = Some(
                    now + if changed {
                        OVERVIEW_ACTIVE_INTERVAL
                    } else {
                        OVERVIEW_IDLE_INTERVAL
                    },
                );
                (changed, Vec::new())
            }
            Ok(_) => {
                overview.last_error = Some("unexpected server response".to_owned());
                overview.next_poll = Some(now + OVERVIEW_RETRY_INTERVAL);
                (true, Vec::new())
            }
            Err(error) => {
                match error.code.as_deref() {
                    Some("endpoint_cancelled") => {}
                    Some("unknown_method" | "unsupported_method") => {
                        overview.capability = OverviewCapability::Unsupported;
                    }
                    _ => overview.last_error = Some(error.message),
                }
                overview.next_poll = Some(now + OVERVIEW_RETRY_INTERVAL);
                (true, Vec::new())
            }
        }
    }
}

/// Inputs the overview renderer reads; terminal contents come only from the excerpt cache.
pub(super) struct OverviewRenderContext<'a> {
    pub(super) snapshot: &'a ClientShellSnapshot,
    pub(super) palette: &'a Palette,
    pub(super) status_indicators: crate::config::StatusIndicatorStyle,
    pub(super) online: bool,
}

/// Draws the overview into the pane-surface area and records its hits.
pub(super) fn render_terminal_overview(
    buffer: &mut Buffer,
    area: Rect,
    context: OverviewRenderContext<'_>,
    overview: &mut TerminalOverview,
    hits: &mut ShellHitMap,
) {
    {
        let OverviewRenderContext {
            snapshot,
            palette,
            status_indicators: status_style,
            online,
        } = context;
        overview.sync_boot(Some(snapshot.boot_id.as_str()));
        let options = overview.options;
        buffer.set_style(area, Style::default());
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                buffer[(x, y)].reset();
            }
        }
        if area.is_empty() {
            return;
        }
        let groups = project_overview(snapshot, options.scope, options.density);
        let card_count = groups.iter().map(|group| group.cards.len()).sum::<usize>();

        // Toolbar: Full/Compact, row count, scope, header density, status.
        let toolbar_y = area.y;
        let toolbar_bg = palette.panel_bg;
        buffer.set_style(
            Rect::new(area.x, toolbar_y, area.width, 1),
            Style::default().bg(toolbar_bg),
        );
        let mut x = area.x;
        let right = area.right();
        let button = |buffer: &mut Buffer,
                      x: &mut u16,
                      label: &str,
                      style: Style,
                      action: OverviewToolbarAction,
                      hits: &mut ShellHitMap| {
            let width = display_width(label).min(right.saturating_sub(*x));
            if width == 0 {
                return;
            }
            put_text(buffer, *x, toolbar_y, width, label, style);
            hits.overview_toolbar
                .push((Rect::new(*x, toolbar_y, width, 1), action));
            *x = x.saturating_add(width).saturating_add(1).min(right);
        };
        let idle_button = Style::default().fg(palette.overlay1).bg(palette.surface0);
        let active_button = Style::default()
            .fg(panel_contrast_fg(palette))
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD);
        button(
            buffer,
            &mut x,
            " Full view ",
            idle_button,
            OverviewToolbarAction::Full,
            hits,
        );
        button(
            buffer,
            &mut x,
            " Compact ",
            active_button,
            OverviewToolbarAction::Compact,
            hits,
        );
        let lines_label = format!(" Rows: {} ▾ ", options.lines);
        button(
            buffer,
            &mut x,
            &lines_label,
            idle_button,
            OverviewToolbarAction::Lines,
            hits,
        );
        let scope_label = format!(" Scope: {} ", options.scope.label());
        button(
            buffer,
            &mut x,
            &scope_label,
            idle_button,
            OverviewToolbarAction::Scope,
            hits,
        );
        let density_label = format!(" Headers: {} ", options.density.label());
        button(
            buffer,
            &mut x,
            &density_label,
            idle_button,
            OverviewToolbarAction::Density,
            hits,
        );
        let (toolbar_status, toolbar_color) = if !online {
            ("offline · showing last excerpts".to_owned(), palette.red)
        } else if overview.capability == OverviewCapability::Unsupported {
            (
                "live rows unavailable on this server".to_owned(),
                palette.yellow,
            )
        } else if let Some(error) = overview.last_error.as_ref() {
            (format!("excerpts paused: {error}"), palette.yellow)
        } else {
            (
                format!(
                    "{card_count} {} · ↵ open · esc full",
                    if card_count == 1 {
                        "terminal"
                    } else {
                        "terminals"
                    }
                ),
                palette.overlay0,
            )
        };
        let status_width = display_width(&toolbar_status);
        let status_x = right.saturating_sub(status_width.saturating_add(1)).max(x);
        put_text(
            buffer,
            status_x,
            toolbar_y,
            right.saturating_sub(status_x),
            &toolbar_status,
            Style::default().fg(toolbar_color).bg(toolbar_bg),
        );

        // Explain an unavailable capability once, under the toolbar.
        let mut body = Rect::new(
            area.x,
            area.y.saturating_add(1),
            area.width,
            area.height.saturating_sub(1),
        );
        if overview.capability == OverviewCapability::Unsupported && body.height > 1 {
            put_text(
                buffer,
                body.x,
                body.y,
                body.width,
                " This server does not provide terminal excerpts (pane.excerpts). Update and restart it to see live rows; headers stay current.",
                Style::default().fg(palette.yellow),
            );
            body.y += 1;
            body.height -= 1;
        }
        hits.overview_area = body;
        overview.viewport_rows = body.height;
        overview.card_rows = options.lines.saturating_add(1);
        if card_count == 0 {
            put_text(
                buffer,
                body.x.saturating_add(1),
                body.y,
                body.width.saturating_sub(1),
                match options.scope {
                    OverviewScope::ThisSpace => {
                        "No terminals in this space. Press s to show all spaces."
                    }
                    OverviewScope::AllSpaces => "No terminals on this connection.",
                },
                Style::default().fg(palette.overlay0),
            );
            overview.visible.clear();
            overview.slots.clear();
            render_overview_hint(buffer, body, overview, palette);
            return;
        }

        // Keep a valid selection: the previous card, else the focused pane, else the first card.
        let all_cards = groups
            .iter()
            .flat_map(|group| group.cards.iter())
            .collect::<Vec<_>>();
        if !overview
            .selected
            .as_deref()
            .is_some_and(|selected| all_cards.iter().any(|card| card.pane_id == selected))
        {
            overview.selected = all_cards
                .iter()
                .find(|card| card.focused)
                .or_else(|| all_cards.first())
                .map(|card| card.pane_id.clone());
            overview.reveal_selected = true;
        }

        let (headings, slots, total_rows, columns) = layout_overview(&groups, body, options.lines);
        overview.columns = columns;
        let card_height = u32::from(options.lines) + 1;
        let viewport = u32::from(body.height);
        if overview.reveal_selected {
            overview.reveal_selected = false;
            if let Some(slot) = slots.iter().find(|slot| {
                Some(groups[slot.group].cards[slot.card].pane_id.as_str())
                    == overview.selected.as_deref()
            }) {
                let heading_above = u32::from(slot.card < usize::from(columns))
                    * u32::from(groups[slot.group].heading.is_some());
                let top = slot.y.saturating_sub(heading_above);
                if top < overview.scroll {
                    overview.scroll = top;
                } else if slot.y + card_height > overview.scroll + viewport {
                    overview.scroll = (slot.y + card_height).saturating_sub(viewport);
                }
            }
        }
        overview.scroll = overview.scroll.min(total_rows.saturating_sub(viewport));
        let scroll = overview.scroll;
        let row_on_screen = |virtual_row: u32| -> Option<u16> {
            (virtual_row >= scroll && virtual_row < scroll + viewport)
                .then(|| body.y + (virtual_row - scroll) as u16)
        };

        for heading in &headings {
            if let (Some(y), Some(label)) = (
                row_on_screen(heading.y),
                groups[heading.group].heading.as_ref(),
            ) {
                let group = &groups[heading.group];
                let text = format!(
                    "── {label} · {} {}",
                    group.cards.len(),
                    if group.cards.len() == 1 {
                        "terminal"
                    } else {
                        "terminals"
                    }
                );
                put_text(
                    buffer,
                    body.x,
                    y,
                    body.width,
                    &text,
                    Style::default()
                        .fg(palette.overlay1)
                        .add_modifier(Modifier::BOLD),
                );
            }
        }

        overview.visible.clear();
        overview.slots = slots
            .iter()
            .map(|slot| {
                (
                    groups[slot.group].cards[slot.card].pane_id.clone(),
                    slot.x,
                    slot.y,
                )
            })
            .collect();
        for slot in &slots {
            let card = &groups[slot.group].cards[slot.card];
            let first_visible = (0..card_height).find_map(|row| row_on_screen(slot.y + row));
            let Some(first_y) = first_visible else {
                continue;
            };
            let last_y = (0..card_height)
                .rev()
                .find_map(|row| row_on_screen(slot.y + row))
                .unwrap_or(first_y);
            overview.visible.push(card.pane_id.clone());
            let selected = overview.selected.as_deref() == Some(card.pane_id.as_str());
            let cached = overview.excerpts.get(&card.pane_id);
            let unavailable = overview.missing.contains(&card.pane_id);
            let card_rect = Rect::new(slot.x, first_y, slot.width, last_y - first_y + 1);
            let mut expand_rect = Rect::default();

            // Header row.
            if let Some(y) = row_on_screen(slot.y) {
                let header_style = if selected {
                    Style::default()
                        .fg(panel_contrast_fg(palette))
                        .bg(palette.accent)
                } else {
                    Style::default().fg(palette.text).bg(palette.surface0)
                };
                buffer.set_style(Rect::new(slot.x, y, slot.width, 1), header_style);
                let mut right_x = slot.x + slot.width;
                if slot.width >= 30 {
                    let label = " Expand ";
                    let width = display_width(label);
                    right_x = right_x.saturating_sub(width);
                    expand_rect = Rect::new(right_x, y, width, 1);
                    put_text(
                        buffer,
                        right_x,
                        y,
                        width,
                        label,
                        Style::default()
                            .fg(if selected {
                                palette.accent
                            } else {
                                palette.overlay1
                            })
                            .bg(if selected {
                                panel_contrast_fg(palette)
                            } else {
                                palette.surface1
                            })
                            .add_modifier(Modifier::BOLD),
                    );
                }
                let mut tags = Vec::<(String, Style)>::new();
                if unavailable {
                    tags.push((
                        "unavailable".to_owned(),
                        header_style.fg(if selected {
                            panel_contrast_fg(palette)
                        } else {
                            palette.red
                        }),
                    ));
                } else if let Some(status) = card.status {
                    tags.push((
                        format!(
                            "{} {}",
                            status_icon(status, status_style),
                            status_text(status)
                        ),
                        if selected {
                            header_style.add_modifier(Modifier::BOLD)
                        } else {
                            header_style.fg(status_color(status, palette))
                        },
                    ));
                }
                if options.density == OverviewDensity::Normal
                    && cached.is_some_and(|cached| cached.alternate_screen)
                {
                    tags.insert(
                        0,
                        (
                            "screen".to_owned(),
                            header_style.add_modifier(Modifier::DIM),
                        ),
                    );
                }
                for (tag, style) in tags.iter().rev() {
                    let width = display_width(tag).saturating_add(2);
                    if right_x.saturating_sub(slot.x) < width.saturating_add(8) {
                        break;
                    }
                    right_x = right_x.saturating_sub(width);
                    put_text(buffer, right_x + 1, y, width - 1, tag, *style);
                }
                let title_style = if card.focused {
                    header_style.add_modifier(Modifier::BOLD)
                } else {
                    header_style
                };
                let title_width = right_x.saturating_sub(slot.x).saturating_sub(1);
                let title = format!(" {}", card.title);
                put_text(buffer, slot.x, y, title_width, &title, title_style);
                if let Some(detail) = card.detail.as_deref() {
                    let used = display_width(&title).min(title_width);
                    let detail = format!("  {detail}");
                    put_text(
                        buffer,
                        slot.x + used,
                        y,
                        title_width.saturating_sub(used),
                        &detail,
                        header_style.add_modifier(Modifier::DIM),
                    );
                }
            }

            // Content rows: the cached live tail, top-aligned, clipped to the card width.
            let content_x = slot.x.saturating_add(1);
            let content_width = slot.width.saturating_sub(1);
            for row in 0..u32::from(options.lines) {
                let Some(y) = row_on_screen(slot.y + 1 + row) else {
                    continue;
                };
                if selected {
                    put_text(
                        buffer,
                        slot.x,
                        y,
                        1,
                        "▌",
                        Style::default().fg(palette.accent),
                    );
                }
                let base = if unavailable || !online {
                    Style::default().add_modifier(Modifier::DIM)
                } else {
                    Style::default()
                };
                match cached {
                    Some(cached) => {
                        // Blank padding keeps the card `lines` rows tall without drawing.
                        let text = card_row(&cached.rows, options.lines, row as usize);
                        if !text.is_empty() {
                            let mut x = content_x;
                            let end = content_x + content_width;
                            for (segment, style) in styled_row_segments(text, base) {
                                if x >= end {
                                    break;
                                }
                                let (next_x, _) =
                                    buffer.set_stringn(x, y, &segment, usize::from(end - x), style);
                                x = next_x;
                            }
                        }
                    }
                    None if row == 0 => {
                        let text = if overview.capability == OverviewCapability::Unsupported {
                            "live rows unavailable"
                        } else {
                            "…"
                        };
                        put_text(
                            buffer,
                            content_x,
                            y,
                            content_width,
                            text,
                            Style::default().fg(palette.overlay0),
                        );
                    }
                    None => {}
                }
            }
            hits.overview_cards.push(OverviewCardHit {
                rect: card_rect,
                expand: expand_rect,
                pane_id: card.pane_id.clone(),
            });
        }
        // Drop cached rows of terminals that left the snapshot.
        let open = all_cards
            .iter()
            .map(|card| card.pane_id.as_str())
            .collect::<HashSet<_>>();
        overview
            .excerpts
            .retain(|pane_id, _| open.contains(pane_id.as_str()));
        overview
            .missing
            .retain(|pane_id| open.contains(pane_id.as_str()));
        // Only the first batch worth of cards can be answered; asking for more would re-poll.
        if overview
            .visible
            .iter()
            .take(crate::api::schema::PANE_EXCERPTS_MAX_PANES)
            .any(|pane_id| {
                !overview.excerpts.contains_key(pane_id) && !overview.missing.contains(pane_id)
            })
        {
            overview.refresh_requested = true;
        }
        render_overview_hint(buffer, body, overview, palette);
    }
}

/// Transient feedback (row count, scope, read-only notice) as a badge on the bottom row.
fn render_overview_hint(
    buffer: &mut Buffer,
    body: Rect,
    overview: &TerminalOverview,
    palette: &Palette,
) {
    let Some((hint, _)) = overview.hint.as_ref() else {
        return;
    };
    if body.is_empty() {
        return;
    }
    let text = format!(" {hint} ");
    let width = display_width(&text).min(body.width);
    let x = body.x + (body.width - width) / 2;
    put_text(
        buffer,
        x,
        body.bottom() - 1,
        width,
        &text,
        Style::default()
            .fg(panel_contrast_fg(palette))
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD),
    );
}

/// The Full/Compact segmented control drawn at the right of the tab bar.
pub(super) fn render_overview_toggle(
    buffer: &mut Buffer,
    area: Rect,
    mode: OverviewMode,
    palette: &Palette,
    hits: &mut ShellHitMap,
) {
    let active = Style::default()
        .fg(panel_contrast_fg(palette))
        .bg(palette.accent)
        .add_modifier(Modifier::BOLD);
    let idle = Style::default().fg(palette.overlay1).bg(palette.surface0);
    let mut x = area.x;
    for (label, segment_mode) in [
        (" Full ", OverviewMode::Full),
        (" Compact ", OverviewMode::Compact),
    ] {
        let width = display_width(label).min(area.right().saturating_sub(x));
        if width == 0 {
            break;
        }
        put_text(
            buffer,
            x,
            area.y,
            width,
            label,
            if segment_mode == mode { active } else { idle },
        );
        hits.overview_toggle
            .push((Rect::new(x, area.y, width, 1), segment_mode));
        x = x.saturating_add(width);
    }
}

/// Width of the Full/Compact control in the tab bar.
pub(super) const OVERVIEW_TOGGLE_WIDTH: u16 = 15;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_steps_follow_presets_then_bounded_steps() {
        assert_eq!(OVERVIEW_LINE_PRESETS, [1, 4, 5, 10]);
        assert_eq!(OVERVIEW_DEFAULT_LINES, 5);
        assert_eq!(step_overview_lines(1, true), 4);
        assert_eq!(step_overview_lines(4, true), 5);
        assert_eq!(step_overview_lines(5, true), 10);
        assert_eq!(step_overview_lines(10, true), 15);
        assert_eq!(step_overview_lines(15, true), 20);
        assert_eq!(step_overview_lines(20, true), 20);
        assert_eq!(step_overview_lines(10, false), 5);
        assert_eq!(step_overview_lines(5, false), 4);
        assert_eq!(step_overview_lines(4, false), 1);
        assert_eq!(step_overview_lines(1, false), 1);
        // Old saved values sit between presets and still step sanely.
        assert_eq!(step_overview_lines(8, true), 10);
        assert_eq!(step_overview_lines(8, false), 5);
        assert_eq!(step_overview_lines(12, true), 15);
        assert_eq!(step_overview_lines(12, false), 10);
    }

    fn rows(texts: &[&str]) -> Vec<String> {
        texts.iter().map(|text| (*text).to_owned()).collect()
    }

    fn cached(texts: &[&str], lines: u16) -> CachedExcerpt {
        CachedExcerpt {
            revision: 1,
            lines,
            rows: rows(texts),
            alternate_screen: false,
        }
    }

    #[test]
    fn card_rows_are_padded_to_the_fixed_height() {
        let short = rows(&["a", "b"]);
        let shown = (0..5)
            .map(|row| card_row(&short, 5, row))
            .collect::<Vec<_>>();
        assert_eq!(shown, ["a", "b", "", "", ""]);
        let long = rows(&["1", "2", "3", "4", "5", "6"]);
        let shown = (0..4)
            .map(|row| card_row(&long, 4, row))
            .collect::<Vec<_>>();
        assert_eq!(shown, ["3", "4", "5", "6"]);
        assert_eq!(card_row(&[], 5, 0), "");
    }

    #[test]
    fn unchanged_text_does_not_replace_the_cache_or_report_a_change() {
        let mut cache = cached(&["one", "two"], 5);
        assert!(!cache.refresh(2, 5, rows(&["one", "two"]), false));
        assert_eq!(cache.revision, 2, "the new revision is still remembered");
        assert_eq!(cache.rows, rows(&["one", "two"]));

        assert!(cache.refresh(3, 5, rows(&["one", "three"]), false));
        assert_eq!(cache.rows, rows(&["one", "three"]));

        // Growing the card over a terminal with the same text only widens what is known.
        assert!(!cache.refresh(4, 10, rows(&["one", "three"]), false));
        assert_eq!(cache.lines, 10);
        // Shrinking keeps the visible tail and drops the surplus.
        let mut cache = cached(&["1", "2", "3", "4", "5"], 5);
        assert!(!cache.refresh(5, 2, rows(&["4", "5"]), false));
        assert_eq!((cache.lines, cache.rows.len()), (2, 2));
        // The screen-mode tag is visible content too.
        assert!(cache.refresh(6, 2, rows(&["4", "5"]), true));
    }

    #[test]
    fn sgr_styling_is_interpreted_and_other_controls_are_dropped() {
        let segments = styled_row_segments(
            "\u{1b}[0m\u{1b}[38;5;1mred\u{1b}[0m and \u{1b}[1mbold\u{1b}]8;;x\u{7}\u{1b}[2Jtail\u{7}\u{8}",
            Style::default(),
        );
        let text = segments
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<String>();
        assert_eq!(text, "red and boldtail");
        assert_eq!(segments[0].1.fg, Some(Color::Indexed(1)));
        assert_eq!(segments[1].1, Style::default());
        assert!(segments[2].1.add_modifier.contains(Modifier::BOLD));
        let rgb = styled_row_segments("\u{1b}[48;2;1;2;3mx", Style::default());
        assert_eq!(rgb[0].1.bg, Some(Color::Rgb(1, 2, 3)));
    }

    #[test]
    fn preferences_round_trip_and_clamp_rows() {
        let options = OverviewOptions {
            mode: OverviewMode::Compact,
            lines: 10,
            scope: OverviewScope::AllSpaces,
            density: OverviewDensity::Normal,
        };
        assert_eq!(
            OverviewOptions::from_preferences(Some(&options.to_preferences())),
            options
        );
        let saved = preferences::ClientTerminalOverviewPreferences {
            lines: Some(99),
            ..Default::default()
        };
        assert_eq!(OverviewOptions::from_preferences(Some(&saved)).lines, 20);
        for old in [8, 12] {
            let saved = preferences::ClientTerminalOverviewPreferences {
                lines: Some(old),
                ..Default::default()
            };
            assert_eq!(OverviewOptions::from_preferences(Some(&saved)).lines, old);
        }
        assert_eq!(OverviewOptions::from_preferences(None).lines, 5);
        assert_eq!(
            OverviewOptions::from_preferences(None),
            OverviewOptions::default()
        );
    }
}
