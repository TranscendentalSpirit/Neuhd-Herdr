mod tokens;

use ratatui::{
    layout::Rect,
    style::{Modifier, Style},
    text::Span,
};

pub(crate) use self::tokens::{
    agent_rows as sidebar_agent_rows, space_rows as sidebar_space_rows, AgentTokenContext,
    ResolvedToken, ResolvedTokenKind, SpaceTokenContext,
};
use super::text::{display_width, truncate_end};
use crate::app::state::Palette;
use crate::app::AppState;
use crate::detect::AgentState;
use crate::terminal::TerminalRuntimeRegistry;

pub(crate) struct AgentPanelEntry {
    pub ws_idx: usize,
    pub tab_idx: usize,
    pub pane_id: crate::layout::PaneId,
    pub agent_kind_label: Option<String>,
    pub state: AgentState,
    pub seen: bool,
    pub last_agent_state_change_seq: Option<u64>,
    pub tokens: std::collections::HashMap<String, String>,
}

/// How the lower (agents) section of the expanded sidebar is laid out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AgentsSectionMode {
    /// Divider, header and list.
    #[default]
    Open,
    /// One header row, plus the shared bottom chrome row.
    Collapsed,
    /// No rows: the spaces section takes the full height.
    Hidden,
}

impl AgentsSectionMode {
    /// Hidden wins over collapsed: a hidden section has no rows left to fold.
    pub(crate) fn from_flags(hidden: bool, collapsed: bool) -> Self {
        if hidden {
            Self::Hidden
        } else if collapsed {
            Self::Collapsed
        } else {
            Self::Open
        }
    }
}

impl AgentsSectionMode {
    /// A sidebar too short to fold keeps its section open.
    pub(crate) fn for_height(self, content_height: u16) -> Self {
        if self == Self::Collapsed && content_height < 6 {
            Self::Open
        } else {
            self
        }
    }
}

/// Rows a collapsed lower section takes: its header and the shared bottom chrome row.
const COLLAPSED_SECTION_ROWS: u16 = 2;

fn sidebar_section_heights(
    total_height: u16,
    split_ratio: f32,
    mode: AgentsSectionMode,
) -> (u16, u16) {
    if total_height == 0 {
        return (0, 0);
    }
    if mode == AgentsSectionMode::Hidden {
        return (total_height, 0);
    }
    if mode == AgentsSectionMode::Collapsed && total_height >= 6 {
        return (
            total_height - COLLAPSED_SECTION_ROWS,
            COLLAPSED_SECTION_ROWS,
        );
    }
    if total_height < 6 {
        let workspace_height = total_height.div_ceil(2);
        return (
            workspace_height,
            total_height.saturating_sub(workspace_height),
        );
    }

    let workspace_height = ((total_height as f32) * split_ratio.clamp(0.1, 0.9)).round() as u16;
    let workspace_height = workspace_height.clamp(3, total_height.saturating_sub(3));
    (
        workspace_height,
        total_height.saturating_sub(workspace_height),
    )
}

pub(crate) fn expanded_sidebar_sections(
    area: Rect,
    split_ratio: f32,
    mode: AgentsSectionMode,
) -> (Rect, Rect) {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return (Rect::default(), Rect::default());
    }

    let (workspace_height, detail_height) =
        sidebar_section_heights(content.height, split_ratio, mode);
    (
        Rect::new(content.x, content.y, content.width, workspace_height),
        Rect::new(
            content.x,
            content.y + workspace_height,
            content.width,
            detail_height,
        ),
    )
}

/// The draggable divider row; only an open lower section has one.
pub(crate) fn sidebar_section_divider_rect(
    area: Rect,
    split_ratio: f32,
    mode: AgentsSectionMode,
) -> Rect {
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if mode != AgentsSectionMode::Open || content.width == 0 || content.height < 6 {
        return Rect::default();
    }

    let (workspace_height, _) = sidebar_section_heights(content.height, split_ratio, mode);
    Rect::new(content.x, content.y + workspace_height, content.width, 1)
}

pub(crate) fn agent_panel_entries_from(
    app: &AppState,
    _terminal_runtimes: &TerminalRuntimeRegistry,
) -> Vec<AgentPanelEntry> {
    let mut entries = app
        .workspaces
        .iter()
        .enumerate()
        .flat_map(|(ws_idx, workspace)| {
            workspace
                .pane_details(&app.terminals)
                .into_iter()
                .map(move |detail| AgentPanelEntry {
                    ws_idx,
                    tab_idx: detail.tab_idx,
                    pane_id: detail.pane_id,
                    agent_kind_label: detail.agent_kind_label,
                    state: detail.state,
                    seen: detail.seen,
                    last_agent_state_change_seq: detail.last_agent_state_change_seq,
                    tokens: detail.tokens,
                })
        })
        .collect();
    crate::app::agent_view::apply_agent_view(app, &mut entries);
    entries
}

pub(crate) fn resolved_token_spans(
    resolved: &[ResolvedToken],
    state_icon: (&str, Style),
    state_text_style: Style,
    workspace_style: Style,
    secondary_style: Style,
    custom_style: Style,
    palette: &Palette,
    max_width: usize,
) -> Vec<Span<'static>> {
    let fixed_widths = resolved
        .iter()
        .map(|token| match &token.kind {
            ResolvedTokenKind::StateIcon => display_width(state_icon.0),
            ResolvedTokenKind::GitStatus { ahead, behind } => {
                usize::from(*ahead > 0) * display_width(&format!("↑{ahead}"))
                    + usize::from(*behind > 0) * display_width(&format!("↓{behind}"))
                    + usize::from(*ahead > 0 && *behind > 0)
            }
            _ => 0,
        })
        .collect::<Vec<_>>();
    let flexible_widths = resolved
        .iter()
        .map(|token| match &token.kind {
            ResolvedTokenKind::StateText(text)
            | ResolvedTokenKind::Machine(text)
            | ResolvedTokenKind::Workspace(text)
            | ResolvedTokenKind::Tab(text)
            | ResolvedTokenKind::Pane(text)
            | ResolvedTokenKind::Agent(text)
            | ResolvedTokenKind::TerminalTitle(text)
            | ResolvedTokenKind::Branch(text)
            | ResolvedTokenKind::Custom(text) => display_width(text),
            _ => 0,
        })
        .collect::<Vec<_>>();
    let minimum_width = |active: &[bool]| {
        let indices = active
            .iter()
            .enumerate()
            .filter_map(|(index, active)| active.then_some(index))
            .collect::<Vec<_>>();
        let content = indices
            .iter()
            .map(|index| fixed_widths[*index] + usize::from(flexible_widths[*index] > 0))
            .sum::<usize>();
        let separators = indices
            .windows(2)
            .map(|pair| display_width(tokens::separator(&resolved[pair[0]], &resolved[pair[1]])))
            .sum::<usize>();
        content + separators
    };
    let mut active = resolved.iter().map(|_| true).collect::<Vec<_>>();
    if minimum_width(&active) > max_width {
        for (index, width) in flexible_widths.iter().enumerate() {
            if *width > 0 {
                active[index] = false;
            }
        }
        for index in (0..resolved.len()).rev() {
            if flexible_widths[index] == 0 {
                continue;
            }
            active[index] = true;
            if minimum_width(&active) > max_width {
                active[index] = false;
            }
        }
    }
    let visible_indices = active
        .iter()
        .enumerate()
        .filter_map(|(index, active)| active.then_some(index))
        .collect::<Vec<_>>();
    let separator_width = visible_indices
        .windows(2)
        .map(|pair| display_width(tokens::separator(&resolved[pair[0]], &resolved[pair[1]])))
        .sum::<usize>();
    let fixed_width = visible_indices
        .iter()
        .map(|index| fixed_widths[*index])
        .sum::<usize>();
    let mut budgets = flexible_widths
        .iter()
        .enumerate()
        .map(|(index, width)| usize::from(active[index] && *width > 0))
        .collect::<Vec<_>>();
    let minimum = budgets.iter().sum::<usize>();
    let mut remaining = max_width
        .saturating_sub(separator_width + fixed_width)
        .saturating_sub(minimum);
    while remaining > 0 {
        let mut grew = false;
        for (budget, width) in budgets.iter_mut().zip(&flexible_widths) {
            if *budget > 0 && *budget < *width {
                *budget += 1;
                remaining -= 1;
                grew = true;
                if remaining == 0 {
                    break;
                }
            }
        }
        if !grew {
            break;
        }
    }

    let mut spans = Vec::new();
    for (position, index) in visible_indices.iter().copied().enumerate() {
        let token = &resolved[index];
        if position > 0 {
            let previous = &resolved[visible_indices[position - 1]];
            spans.push(Span::styled(
                tokens::separator(previous, token),
                Style::default().fg(palette.overlay0),
            ));
        }
        match &token.kind {
            ResolvedTokenKind::StateIcon => spans.push(Span::styled(
                state_icon.0.to_string(),
                apply_token_style(state_icon.1, token.style),
            )),
            ResolvedTokenKind::StateText(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(state_text_style, token.style),
            )),
            ResolvedTokenKind::Workspace(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(workspace_style, token.style),
            )),
            ResolvedTokenKind::Machine(text)
            | ResolvedTokenKind::Tab(text)
            | ResolvedTokenKind::Pane(text)
            | ResolvedTokenKind::Agent(text)
            | ResolvedTokenKind::Branch(text) => spans.push(Span::styled(
                truncate_end(text, budgets[index]),
                apply_token_style(secondary_style, token.style),
            )),
            ResolvedTokenKind::GitStatus { ahead, behind } => {
                if *ahead > 0 {
                    spans.push(Span::styled(
                        format!("↑{ahead}"),
                        apply_token_style(Style::default().fg(palette.green), token.style),
                    ));
                }
                if *ahead > 0 && *behind > 0 {
                    spans.push(Span::styled(
                        " ",
                        apply_token_style(Style::default(), token.style),
                    ));
                }
                if *behind > 0 {
                    spans.push(Span::styled(
                        format!("↓{behind}"),
                        apply_token_style(Style::default().fg(palette.red), token.style),
                    ));
                }
            }
            ResolvedTokenKind::TerminalTitle(text) | ResolvedTokenKind::Custom(text) => {
                spans.push(Span::styled(
                    truncate_end(text, budgets[index]),
                    apply_token_style(custom_style, token.style),
                ));
            }
        }
    }
    spans
}

fn apply_token_style(mut style: Style, patch: crate::config::SidebarTokenStyle) -> Style {
    if let Some(foreground) = patch.fg {
        style = style.fg(foreground.ratatui());
    }
    if let Some(bold) = patch.bold {
        style = if bold {
            style.add_modifier(Modifier::BOLD)
        } else {
            style.remove_modifier(Modifier::BOLD)
        };
    }
    if let Some(dim) = patch.dim {
        style = if dim {
            style.add_modifier(Modifier::DIM)
        } else {
            style.remove_modifier(Modifier::DIM)
        };
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPLIT: f32 = 0.5;

    fn area(height: u16) -> Rect {
        Rect::new(0, 0, 26, height)
    }

    #[test]
    fn open_sections_keep_the_split() {
        let (spaces, agents) = expanded_sidebar_sections(area(30), SPLIT, AgentsSectionMode::Open);
        assert_eq!(spaces.height, 15);
        assert_eq!(agents.height, 15);
        assert_eq!(
            sidebar_section_divider_rect(area(30), SPLIT, AgentsSectionMode::Open),
            Rect::new(0, 15, 25, 1)
        );
    }

    #[test]
    fn hidden_section_gives_spaces_the_full_height() {
        let (spaces, agents) =
            expanded_sidebar_sections(area(30), SPLIT, AgentsSectionMode::Hidden);
        assert_eq!(spaces, Rect::new(0, 0, 25, 30));
        assert_eq!(agents.height, 0);
        assert_eq!(
            sidebar_section_divider_rect(area(30), SPLIT, AgentsSectionMode::Hidden),
            Rect::default()
        );
    }

    #[test]
    fn collapsed_section_is_one_header_row_plus_the_bottom_row() {
        let (spaces, agents) =
            expanded_sidebar_sections(area(30), SPLIT, AgentsSectionMode::Collapsed);
        assert_eq!(agents.height, COLLAPSED_SECTION_ROWS);
        assert_eq!(spaces.height, 30 - COLLAPSED_SECTION_ROWS);
        assert_eq!(spaces.bottom(), agents.y);
        assert_eq!(agents.bottom(), 30);
        // The header is a toggle, not a drag handle.
        assert_eq!(
            sidebar_section_divider_rect(area(30), SPLIT, AgentsSectionMode::Collapsed),
            Rect::default()
        );
    }

    #[test]
    fn tiny_heights_ignore_collapsing() {
        let open = expanded_sidebar_sections(area(5), SPLIT, AgentsSectionMode::Open);
        let collapsed = expanded_sidebar_sections(area(5), SPLIT, AgentsSectionMode::Collapsed);
        assert_eq!(open, collapsed);
    }

    #[test]
    fn hidden_wins_over_collapsed_in_all_four_combinations() {
        for (hidden, collapsed, expected) in [
            (false, false, AgentsSectionMode::Open),
            (false, true, AgentsSectionMode::Collapsed),
            (true, false, AgentsSectionMode::Hidden),
            (true, true, AgentsSectionMode::Hidden),
        ] {
            let mode = AgentsSectionMode::from_flags(hidden, collapsed);
            assert_eq!(mode, expected);
            let (spaces, agents) = expanded_sidebar_sections(area(24), SPLIT, mode);
            assert_eq!(spaces.height + agents.height, 24);
            match mode {
                AgentsSectionMode::Hidden => assert_eq!(agents.height, 0),
                AgentsSectionMode::Collapsed => {
                    assert_eq!(agents.height, COLLAPSED_SECTION_ROWS)
                }
                AgentsSectionMode::Open => assert!(agents.height > COLLAPSED_SECTION_ROWS),
            }
        }
    }
}
