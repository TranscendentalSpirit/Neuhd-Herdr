//! Named sidebar groups: client-owned organization of spaces.
//!
//! A group is presentation state for one endpoint. It records stable workspace IDs, never
//! labels or row positions, and it never touches terminals: collapsing hides rows, dissolving
//! returns every space to the root, and neither sends anything to the server. Worktree
//! families join and leave a group as one unit and keep their own collapse and close
//! behavior; a group never creates or removes a worktree relationship.
//!
//! Layout: groups come first, in their saved order, each followed by its spaces in shared
//! order; ungrouped spaces follow at the root, also in shared order. A collapsed group keeps
//! its focused space visible, like a collapsed worktree family. Group order is local to this
//! client. Placing a space between two others still uses the shared workspace move commands,
//! so every client sees the same space order.

use super::render::{display_width, put_text};
use super::*;
use crate::api::schema::AgentStatus;
use crossterm::event::{MouseButton, MouseEventKind};
use serde::Deserialize;
use std::time::{Duration, Instant};

/// Longest group name kept, in characters.
pub(super) const GROUP_NAME_MAX_CHARS: usize = 40;
/// Groups kept per endpoint.
const MAX_GROUPS: usize = 64;
/// Spaces kept per group.
const MAX_MEMBERS: usize = 512;
/// How long a space drag rests on a collapsed group before the group opens for the drop.
pub(super) const GROUP_PEEK_DWELL: Duration = Duration::from_millis(450);
/// Columns that nest a space under its group header.
const GROUP_INDENT: u16 = 2;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct SpaceGroup {
    pub(super) id: String,
    pub(super) name: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) collapsed: bool,
    /// Workspace IDs. Display order comes from the shared workspace order, not this list.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) members: Vec<String>,
    /// Header color; `None` keeps the theme's default group colors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) color: Option<SpaceGroupColor>,
    /// A decorative divider drawn above the header: `Some("")` is a plain line, any other
    /// text is a label over the line. It moves with the group and never takes input.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) section: Option<String>,
}

/// Preset group header colors. Each one names a theme palette role, so it follows the theme.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum SpaceGroupColor {
    Blue,
    Teal,
    Green,
    Yellow,
    Orange,
    Red,
    Purple,
}

impl SpaceGroupColor {
    pub(super) const ALL: [Self; 7] = [
        Self::Blue,
        Self::Teal,
        Self::Green,
        Self::Yellow,
        Self::Orange,
        Self::Red,
        Self::Purple,
    ];

    /// The saved identifier; it matches the serialized form.
    fn id(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Teal => "teal",
            Self::Green => "green",
            Self::Yellow => "yellow",
            Self::Orange => "orange",
            Self::Red => "red",
            Self::Purple => "purple",
        }
    }

    /// Unknown identifiers, for example from a newer client, fall back to the default color.
    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|color| color.id() == id)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Teal => "Teal",
            Self::Green => "Green",
            Self::Yellow => "Yellow",
            Self::Orange => "Orange",
            Self::Red => "Red",
            Self::Purple => "Purple",
        }
    }

    pub(super) fn color(self, palette: &Palette) -> ratatui::style::Color {
        match self {
            Self::Blue => palette.blue,
            Self::Teal => palette.teal,
            Self::Green => palette.green,
            Self::Yellow => palette.yellow,
            Self::Orange => palette.peach,
            Self::Red => palette.red,
            Self::Purple => palette.mauve,
        }
    }
}

/// Reads saved groups without trusting them: malformed entries are skipped and the rest
/// survive, so one bad value never discards the user's organization.
pub(super) fn deserialize_groups<'de, D>(deserializer: D) -> Result<Vec<SpaceGroup>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_array()
        .map(|entries| sanitize_groups(entries.iter().filter_map(group_from_value).collect()))
        .unwrap_or_default())
}

fn group_from_value(value: &serde_json::Value) -> Option<SpaceGroup> {
    let object = value.as_object()?;
    let name = object.get("name")?.as_str()?;
    Some(SpaceGroup {
        id: object
            .get("id")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        name: name.to_owned(),
        collapsed: object
            .get("collapsed")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        members: object
            .get("members")
            .and_then(serde_json::Value::as_array)
            .map(|members| {
                members
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        color: object
            .get("color")
            .and_then(serde_json::Value::as_str)
            .and_then(SpaceGroupColor::from_id),
        section: object
            .get("section")
            .and_then(serde_json::Value::as_str)
            .map(clean_section_label),
    })
}

/// Enforces the invariants the rest of the module relies on: readable names, unique IDs,
/// and each space in at most one group.
pub(super) fn sanitize_groups(groups: Vec<SpaceGroup>) -> Vec<SpaceGroup> {
    let mut claimed = HashSet::new();
    let mut result: Vec<SpaceGroup> = Vec::new();
    for mut group in groups.into_iter().take(MAX_GROUPS) {
        group.name =
            clean_group_name(&group.name).unwrap_or_else(|| default_group_name(result.len() + 1));
        group.section = group.section.as_deref().map(clean_section_label);
        group
            .members
            .retain(|member| !member.is_empty() && claimed.insert(member.clone()));
        group.members.truncate(MAX_MEMBERS);
        result.push(group);
    }
    let mut seen = HashSet::new();
    for index in 0..result.len() {
        if result[index].id.is_empty() || !seen.insert(result[index].id.clone()) {
            let id = fresh_group_id(&result);
            seen.insert(id.clone());
            result[index].id = id;
        }
    }
    result
}

/// A single-line, bounded name, or `None` when nothing printable remains.
pub(super) fn clean_group_name(name: &str) -> Option<String> {
    let printable = name
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>();
    let trimmed = printable.trim();
    (!trimmed.is_empty()).then(|| {
        trimmed
            .chars()
            .take(GROUP_NAME_MAX_CHARS)
            .collect::<String>()
            .trim_end()
            .to_owned()
    })
}

/// A section label bounded like a group name; an empty result means a plain line.
pub(super) fn clean_section_label(label: &str) -> String {
    clean_group_name(label).unwrap_or_default()
}

pub(super) fn default_group_name(number: usize) -> String {
    format!("Group {number}")
}

fn fresh_group_id(groups: &[SpaceGroup]) -> String {
    let next = groups
        .iter()
        .filter_map(|group| group.id.strip_prefix('g')?.parse::<u64>().ok())
        .max()
        .map_or(1, |max| max.saturating_add(1));
    format!("g{next}")
}

/// Every workspace that moves with `workspace_id`: its worktree family when the family is
/// shown as one (a parent with linked worktrees), otherwise the space alone.
pub(super) fn family_ids(snapshot: &ClientShellSnapshot, workspace_id: &str) -> Vec<String> {
    let alone = || vec![workspace_id.to_owned()];
    let Some(key) = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == workspace_id)
        .and_then(|workspace| workspace.worktree.as_ref())
        .map(|worktree| worktree.key.as_str())
    else {
        return alone();
    };
    let family = snapshot
        .workspaces
        .iter()
        .filter(|workspace| {
            workspace
                .worktree
                .as_ref()
                .is_some_and(|worktree| worktree.key == key)
        })
        .collect::<Vec<_>>();
    let linked = |wanted: bool| {
        family.iter().any(|workspace| {
            workspace
                .worktree
                .as_ref()
                .is_some_and(|worktree| worktree.is_linked_worktree == wanted)
        })
    };
    if !(linked(true) && linked(false)) {
        return alone();
    }
    family
        .into_iter()
        .map(|workspace| workspace.workspace_id.clone())
        .collect()
}

#[derive(Debug)]
pub(super) struct GroupPress {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) group_id: String,
    pub(super) start: (u16, u16),
}

#[derive(Debug)]
pub(super) struct GroupDrag {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) group_id: String,
    /// Insertion index among the endpoint's groups, and the indicator row.
    pub(super) target: Option<(usize, u16)>,
}

#[derive(Default)]
pub(super) struct SpaceGroupsState {
    pub(super) by_endpoint: HashMap<ClientEndpointId, Vec<SpaceGroup>>,
    /// A press on a group header; it becomes a toggle on release or a reorder drag on motion.
    pub(super) press: Option<GroupPress>,
    pub(super) drag: Option<GroupDrag>,
    /// Collapsed groups a space drag has opened by resting on them. They close again when
    /// the drag ends unless the space lands in them.
    pub(super) peeked: Vec<String>,
    peek_pending: Option<(String, Instant)>,
}

impl SpaceGroupsState {
    pub(super) fn from_preferences(
        local: Vec<SpaceGroup>,
        remote: Vec<super::preferences::ClientRemoteSpaceGroups>,
    ) -> Self {
        let mut by_endpoint = HashMap::new();
        let local = sanitize_groups(local);
        if !local.is_empty() {
            by_endpoint.insert(ClientEndpointId::Local, local);
        }
        for saved in remote {
            let Ok(profile_id) = crate::client::endpoint::ProfileId::parse(saved.profile_id) else {
                continue;
            };
            let groups = sanitize_groups(saved.groups);
            if !groups.is_empty() {
                by_endpoint.insert(ClientEndpointId::Ssh(profile_id), groups);
            }
        }
        Self {
            by_endpoint,
            ..Self::default()
        }
    }

    pub(super) fn remote_preferences(&self) -> Vec<super::preferences::ClientRemoteSpaceGroups> {
        let mut saved = self
            .by_endpoint
            .iter()
            .filter_map(|(endpoint_id, groups)| {
                let ClientEndpointId::Ssh(profile_id) = endpoint_id else {
                    return None;
                };
                (!groups.is_empty()).then(|| super::preferences::ClientRemoteSpaceGroups {
                    profile_id: profile_id.to_string(),
                    groups: groups.clone(),
                })
            })
            .collect::<Vec<_>>();
        saved.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
        saved
    }

    pub(super) fn next_deadline(&self) -> Option<Instant> {
        self.peek_pending
            .as_ref()
            .map(|(_, since)| *since + GROUP_PEEK_DWELL)
    }

    pub(super) fn reorder_indicator_row(&self) -> Option<u16> {
        self.drag
            .as_ref()
            .and_then(|drag| drag.target)
            .map(|(_, row)| row)
    }

    fn clear_peek(&mut self) -> bool {
        let had_peek = !self.peeked.is_empty() || self.peek_pending.is_some();
        self.peeked.clear();
        self.peek_pending = None;
        had_peek
    }
}

/// What the sidebar renderer needs to draw groups for one frame.
#[derive(Clone, Copy)]
pub(super) struct SpaceGroupPresentation<'a> {
    groups: &'a HashMap<ClientEndpointId, Vec<SpaceGroup>>,
    active_endpoint_id: &'a ClientEndpointId,
    /// Collapsed groups a space drag has opened; they belong to the active endpoint.
    pub(super) peeked: &'a [String],
    drop_into: Option<&'a str>,
    dragged: Option<(&'a ClientEndpointId, &'a str)>,
    nested_indicator: bool,
}

/// Built from fields rather than `&ClientShellState` so composition can still borrow the
/// scroll state mutably.
pub(super) fn presentation<'a>(
    state: &'a SpaceGroupsState,
    chrome_drag: &'a Option<ClientChromeDrag>,
    active_endpoint_id: &'a ClientEndpointId,
) -> SpaceGroupPresentation<'a> {
    let (space_drag, drop) = match chrome_drag {
        Some(ClientChromeDrag::Workspace { group, .. }) => (true, group.as_ref()),
        _ => (false, None),
    };
    SpaceGroupPresentation {
        groups: &state.by_endpoint,
        active_endpoint_id,
        peeked: if space_drag {
            state.peeked.as_slice()
        } else {
            &[]
        },
        drop_into: match drop {
            Some(SpaceGroupDrop::Into { group_id }) => Some(group_id.as_str()),
            _ => None,
        },
        dragged: state
            .drag
            .as_ref()
            .map(|drag| (&drag.endpoint_id, drag.group_id.as_str())),
        nested_indicator: matches!(drop, Some(SpaceGroupDrop::Within { .. })),
    }
}

impl<'a> SpaceGroupPresentation<'a> {
    pub(super) fn groups_for(&self, endpoint_id: &ClientEndpointId) -> &'a [SpaceGroup] {
        self.groups.get(endpoint_id).map_or(&[], Vec::as_slice)
    }

    pub(super) fn header_look(
        &self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        dim: bool,
    ) -> GroupHeaderLook {
        GroupHeaderLook {
            drop_into: endpoint_id == self.active_endpoint_id && self.drop_into == Some(group_id),
            dragged: self
                .dragged
                .is_some_and(|(endpoint, id)| endpoint == endpoint_id && id == group_id),
            dim,
        }
    }

    /// Insertion lines inside a group start under its members.
    pub(super) fn indicator_indent(&self) -> u16 {
        if self.nested_indicator {
            GROUP_INDENT
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct GroupRow {
    /// Index into the endpoint's groups.
    pub(super) group: usize,
    /// Spaces in the group on this endpoint, hidden worktree children included.
    pub(super) members: usize,
    /// The most urgent status among the members.
    pub(super) status: AgentStatus,
    /// Members are hidden; a group opened by a drag reports open.
    pub(super) collapsed: bool,
    pub(super) holds_focus: bool,
}

#[derive(Clone, Copy)]
pub(super) enum SpaceRow {
    Group(GroupRow),
    Space(WorkspaceEntry),
}

pub(super) struct GroupedUnits {
    /// Units per group, aligned with the group slice, each in shared order.
    pub(super) groups: Vec<Vec<sidebar::WorkspaceUnit>>,
    pub(super) root: Vec<sidebar::WorkspaceUnit>,
}

/// Splits the sidebar's units between groups and the root. A unit belongs to the first group
/// that lists its parent, or failing that any of its members, so a family never splits.
pub(super) fn grouped_units(
    snapshot: &ClientShellSnapshot,
    worktree_collapsed: &HashSet<String>,
    groups: &[SpaceGroup],
) -> GroupedUnits {
    let units = sidebar::workspace_units(snapshot, worktree_collapsed);
    let mut owner = HashMap::<&str, usize>::new();
    for (index, group) in groups.iter().enumerate() {
        for member in &group.members {
            owner.entry(member.as_str()).or_insert(index);
        }
    }
    let mut grouped = (0..groups.len()).map(|_| Vec::new()).collect::<Vec<_>>();
    let mut root = Vec::new();
    for unit in units {
        let anchor = unit.entries.first().map(|entry| entry.index);
        let group = anchor
            .into_iter()
            .chain(unit.members.iter().copied())
            .find_map(|index| {
                snapshot
                    .workspaces
                    .get(index)
                    .and_then(|workspace| owner.get(workspace.workspace_id.as_str()).copied())
            });
        match group.and_then(|group| grouped.get_mut(group)) {
            Some(units) => units.push(unit),
            None => root.push(unit),
        }
    }
    GroupedUnits {
        groups: grouped,
        root,
    }
}

/// The sidebar's rows for one endpoint: group headers with their spaces, then the root.
/// Without groups this is exactly the worktree-aware projection.
pub(super) fn space_rows(
    snapshot: &ClientShellSnapshot,
    worktree_collapsed: &HashSet<String>,
    groups: &[SpaceGroup],
    peeked: &[String],
) -> Vec<SpaceRow> {
    if groups.is_empty() {
        return sidebar::workspace_entries(snapshot, worktree_collapsed)
            .into_iter()
            .map(SpaceRow::Space)
            .collect();
    }
    let grouped = grouped_units(snapshot, worktree_collapsed, groups);
    let mut rows = Vec::with_capacity(snapshot.workspaces.len() + groups.len());
    for (index, (group, units)) in groups.iter().zip(&grouped.groups).enumerate() {
        let mut members = 0usize;
        let mut status: Option<AgentStatus> = None;
        let mut focused = None;
        for member in units.iter().flat_map(|unit| unit.members.iter().copied()) {
            let Some(workspace) = snapshot.workspaces.get(member) else {
                continue;
            };
            members += 1;
            if status.is_none_or(|current| {
                status_priority(workspace.agent_status) > status_priority(current)
            }) {
                status = Some(workspace.agent_status);
            }
            if workspace.focused && focused.is_none() {
                focused = Some(member);
            }
        }
        let open = !group.collapsed || peeked.contains(&group.id);
        rows.push(SpaceRow::Group(GroupRow {
            group: index,
            members,
            status: status.unwrap_or(AgentStatus::Unknown),
            collapsed: !open,
            holds_focus: focused.is_some(),
        }));
        if open {
            rows.extend(
                units
                    .iter()
                    .flat_map(|unit| unit.entries.iter())
                    .map(|entry| {
                        SpaceRow::Space(WorkspaceEntry {
                            space_group: Some(index),
                            ..*entry
                        })
                    }),
            );
        } else if let Some(focused) = focused {
            // Collapsing never hides where the user is working.
            rows.push(SpaceRow::Space(WorkspaceEntry {
                index: focused,
                indented: false,
                last_child: false,
                space_group: Some(index),
            }));
        }
    }
    rows.extend(
        grouped
            .root
            .into_iter()
            .flat_map(|unit| unit.entries)
            .map(SpaceRow::Space),
    );
    rows
}

/// Blank rows after each row: groups are set apart, a header hugs its first space, and
/// worktree children hug their parent.
pub(super) fn row_gaps(rows: &[SpaceRow], row_gap: u16) -> Vec<u16> {
    rows.iter()
        .enumerate()
        .map(|(index, row)| match (row, rows.get(index + 1)) {
            (_, None) => 0,
            (_, Some(SpaceRow::Group(_))) => row_gap,
            (SpaceRow::Group(_), Some(SpaceRow::Space(_))) => 0,
            (SpaceRow::Space(_), Some(SpaceRow::Space(next))) => {
                u16::from(!next.indented) * row_gap
            }
        })
        .collect()
}

/// Rows a group header takes, its section divider included: a label over a line, a bare
/// line, or just the header.
pub(super) fn group_row_height(group: Option<&SpaceGroup>) -> u16 {
    1 + match group.and_then(|group| group.section.as_deref()) {
        None => 0,
        Some("") => 1,
        Some(_) => 2,
    }
}

/// Splits a group row drawn at `y` with `height` rows into its section area and its header
/// row. The header is always the last row, so a row cut short by a tiny sidebar drops the
/// section first and the header stays clickable.
pub(super) fn split_group_row(x: u16, y: u16, width: u16, height: u16) -> (Rect, Rect) {
    let section = height.saturating_sub(1);
    (
        Rect::new(x, y, width, section),
        Rect::new(x, y.saturating_add(section), width, 1),
    )
}

pub(super) fn nested_rect(rect: Rect, nested: bool) -> Rect {
    if !nested {
        return rect;
    }
    let indent = GROUP_INDENT.min(rect.width);
    Rect::new(rect.x + indent, rect.y, rect.width - indent, rect.height)
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct GroupHeaderLook {
    /// A dragged space would join this group.
    pub(super) drop_into: bool,
    /// This header is being dragged to a new position.
    pub(super) dragged: bool,
    /// The endpoint is offline.
    pub(super) dim: bool,
}

/// Draws `▾ name … count`; a collapsed group adds its most urgent status before the count.
/// The whole row is the click target, so the chevron is only a cue.
pub(super) fn render_group_header(
    buffer: &mut Buffer,
    rect: Rect,
    group: &SpaceGroup,
    row: &GroupRow,
    look: GroupHeaderLook,
    indicators: crate::config::StatusIndicatorStyle,
    palette: &Palette,
) {
    if rect.width < 2 || rect.height == 0 {
        return;
    }
    if look.drop_into || look.dragged {
        buffer.set_style(rect, Style::default().bg(palette.surface1));
    }
    let color = group.color.map(|color| color.color(palette));
    put_text(
        buffer,
        rect.x + 1,
        rect.y,
        1,
        if row.collapsed { "▸" } else { "▾" },
        Style::default().fg(color.unwrap_or(palette.accent)),
    );
    let name_x = rect.x.saturating_add(3);
    let mut right = rect.right().saturating_sub(1);
    if look.drop_into {
        let label = "move into";
        let width = display_width(label);
        if right.saturating_sub(width) > name_x {
            right -= width;
            put_text(
                buffer,
                right,
                rect.y,
                width,
                label,
                Style::default()
                    .fg(palette.accent)
                    .add_modifier(Modifier::BOLD),
            );
        }
    } else {
        let count = row.members.to_string();
        let width = display_width(&count);
        if right.saturating_sub(width) > name_x {
            right -= width;
            put_text(
                buffer,
                right,
                rect.y,
                width,
                &count,
                Style::default().fg(palette.overlay0),
            );
        }
        if row.collapsed && row.members > 0 {
            let icon = status_icon(row.status, indicators);
            let width = display_width(icon);
            if right.saturating_sub(width + 1) > name_x {
                right -= width + 1;
                put_text(
                    buffer,
                    right,
                    rect.y,
                    width,
                    icon,
                    Style::default().fg(status_color(row.status, palette)),
                );
            }
        }
    }
    let highlighted = look.drop_into || (row.collapsed && row.holds_focus);
    // A chosen color wins over the focus highlight; drop feedback still wins over both.
    let name_color = match color {
        Some(color) if !look.drop_into => color,
        _ if highlighted => palette.text,
        _ => palette.subtext0,
    };
    put_text(
        buffer,
        name_x,
        rect.y,
        right.saturating_sub(1).saturating_sub(name_x),
        &group.name,
        Style::default().fg(name_color).add_modifier(Modifier::BOLD),
    );
    if look.dim {
        buffer.set_style(
            rect,
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::DIM),
        );
    }
}

/// Draws a group's section divider in `rect`, the rows above its header: the clipped label,
/// then a plain line. It is decoration only and records no hit target. With one row only the
/// line is drawn.
pub(super) fn render_group_section(
    buffer: &mut Buffer,
    rect: Rect,
    group: &SpaceGroup,
    dim: bool,
    palette: &Palette,
) {
    let Some(label) = group.section.as_deref() else {
        return;
    };
    if rect.width < 3 || rect.height == 0 {
        return;
    }
    let color = group.color.map(|color| color.color(palette));
    // Same columns as the header: one in from the left, one short of the right.
    let x = rect.x + 1;
    let width = rect.width - 2;
    if !label.is_empty() && rect.height >= 2 {
        put_text(
            buffer,
            x,
            rect.y,
            width,
            label,
            Style::default()
                .fg(color.unwrap_or(palette.overlay1))
                .add_modifier(Modifier::BOLD),
        );
    }
    put_text(
        buffer,
        x,
        rect.bottom() - 1,
        width,
        &"─".repeat(usize::from(width)),
        Style::default().fg(color.unwrap_or(palette.surface1)),
    );
    if dim {
        buffer.set_style(
            rect,
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::DIM),
        );
    }
}

#[derive(Clone, Debug)]
pub(super) struct SpaceGroupHit {
    pub(super) rect: Rect,
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) group_id: String,
}

/// The sidebar-group effect of dropping a dragged space.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SpaceGroupDrop {
    /// On a group header: join the group and keep the space's shared position.
    Into { group_id: String },
    /// An insertion line inside a group: join it and land before `before`, or after the
    /// group's last space.
    Within {
        group_id: String,
        before: Option<String>,
    },
    /// An insertion line at the root: leave any group and land before `before`, or last.
    Root { before: Option<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DropItemKind {
    Header {
        group_id: String,
    },
    /// A space or worktree family; `anchor` is its first visible space.
    Unit {
        group: Option<String>,
        anchor: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct DropItem {
    pub(super) rect: Rect,
    pub(super) kind: DropItemKind,
}

fn before_unit(items: &[DropItem], index: usize) -> Option<(SpaceGroupDrop, Option<u16>)> {
    let item = items.get(index)?;
    let DropItemKind::Unit { group, anchor } = &item.kind else {
        return None;
    };
    let drop = match group {
        Some(group_id) => SpaceGroupDrop::Within {
            group_id: group_id.clone(),
            before: Some(anchor.clone()),
        },
        None => SpaceGroupDrop::Root {
            before: Some(anchor.clone()),
        },
    };
    Some((drop, Some(item.rect.y.saturating_sub(1))))
}

fn after_unit(items: &[DropItem], index: usize) -> Option<(SpaceGroupDrop, Option<u16>)> {
    let item = items.get(index)?;
    let DropItemKind::Unit { group, .. } = &item.kind else {
        return None;
    };
    let next = items.get(index + 1);
    if next.is_some_and(|next| {
        matches!(&next.kind, DropItemKind::Unit { group: next_group, .. } if next_group == group)
    }) {
        return before_unit(items, index + 1);
    }
    // The end of this group or of the root. Draw in the free row below when there is one.
    let bottom = item.rect.bottom();
    let row = if next.is_some_and(|next| next.rect.y <= bottom) {
        bottom.saturating_sub(1)
    } else {
        bottom
    };
    let drop = match group {
        Some(group_id) => SpaceGroupDrop::Within {
            group_id: group_id.clone(),
            before: None,
        },
        None => SpaceGroupDrop::Root { before: None },
    };
    Some((drop, Some(row)))
}

/// Resolves a pointer row against the visible sidebar items. A header means "join"; the
/// upper half of a space inserts before it and the lower half after it, within the same
/// group or root; anything below the list is the root's end.
pub(super) fn resolve_space_drop(
    items: &[DropItem],
    y: u16,
) -> Option<(SpaceGroupDrop, Option<u16>)> {
    let into = |group_id: &String| {
        Some((
            SpaceGroupDrop::Into {
                group_id: group_id.clone(),
            },
            None,
        ))
    };
    let first = items.first()?;
    if let Some(index) = items
        .iter()
        .position(|item| y >= item.rect.y && y < item.rect.bottom())
    {
        let item = &items[index];
        return match &item.kind {
            DropItemKind::Header { group_id } => into(group_id),
            DropItemKind::Unit { .. } => {
                if u32::from(y - item.rect.y) * 2 < u32::from(item.rect.height) {
                    before_unit(items, index)
                } else {
                    after_unit(items, index)
                }
            }
        };
    }
    if y < first.rect.y {
        return match &first.kind {
            DropItemKind::Header { group_id } => into(group_id),
            DropItemKind::Unit { .. } => before_unit(items, 0),
        };
    }
    let index = items.iter().rposition(|item| item.rect.bottom() <= y)?;
    let item = &items[index];
    match (&item.kind, items.get(index + 1)) {
        (DropItemKind::Unit { .. }, Some(_)) => after_unit(items, index),
        (DropItemKind::Header { group_id }, Some(next)) => match &next.kind {
            DropItemKind::Unit {
                group: Some(next_group),
                ..
            } if next_group == group_id => before_unit(items, index + 1),
            _ => into(group_id),
        },
        (DropItemKind::Unit { group: Some(_), .. }, None) if y == item.rect.bottom() => {
            after_unit(items, index)
        }
        (_, None) => Some((
            SpaceGroupDrop::Root { before: None },
            Some(item.rect.bottom()),
        )),
    }
}

fn unit_holds_any(
    snapshot: &ClientShellSnapshot,
    unit: &sidebar::WorkspaceUnit,
    ids: &[String],
) -> bool {
    unit.members.iter().any(|member| {
        snapshot
            .workspaces
            .get(*member)
            .is_some_and(|workspace| ids.contains(&workspace.workspace_id))
    })
}

fn unit_anchor(snapshot: &ClientShellSnapshot, unit: &sidebar::WorkspaceUnit) -> Option<String> {
    let index = unit.entries.first()?.index;
    snapshot
        .workspaces
        .get(index)
        .map(|workspace| workspace.workspace_id.clone())
}

/// The first independent space after `unit` in shared order, skipping the moving family.
/// Landing before it puts a space right after `unit` wherever `unit` is shown.
fn server_successor(
    snapshot: &ClientShellSnapshot,
    unit: &sidebar::WorkspaceUnit,
    moving: &[String],
) -> Option<String> {
    let start = unit.members.iter().copied().min()?;
    snapshot
        .workspaces
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(index, workspace)| {
            !unit.members.contains(index)
                && !moving.contains(&workspace.workspace_id)
                && !workspace
                    .worktree
                    .as_ref()
                    .is_some_and(|worktree| worktree.is_linked_worktree)
        })
        .map(|(_, workspace)| workspace.workspace_id.clone())
}

fn unit_position(grouped: &GroupedUnits, workspace_index: usize) -> Option<(Option<usize>, usize)> {
    for (group, units) in grouped.groups.iter().enumerate() {
        if let Some(position) = units
            .iter()
            .position(|unit| unit.members.contains(&workspace_index))
        {
            return Some((Some(group), position));
        }
    }
    grouped
        .root
        .iter()
        .position(|unit| unit.members.contains(&workspace_index))
        .map(|position| (None, position))
}

fn container(grouped: &GroupedUnits, group: Option<usize>) -> &[sidebar::WorkspaceUnit] {
    match group {
        Some(group) => grouped.groups.get(group).map_or(&[], Vec::as_slice),
        None => &grouped.root,
    }
}

/// Facts a space's context menu needs: its group, and whether it can step up or down.
pub(super) struct SpaceMenuFacts {
    pub(super) space_group: Option<String>,
    pub(super) can_move_up: bool,
    pub(super) can_move_down: bool,
}

impl ClientShellState {
    pub(super) fn space_groups_for(&self, endpoint_id: &ClientEndpointId) -> &[SpaceGroup] {
        self.space_groups
            .by_endpoint
            .get(endpoint_id)
            .map_or(&[], Vec::as_slice)
    }

    fn group_endpoint_snapshot(
        &self,
        endpoint_id: &ClientEndpointId,
    ) -> Option<&ClientShellSnapshot> {
        if endpoint_id == &self.active_endpoint_id {
            return self.snapshot.as_deref();
        }
        self.endpoints
            .iter()
            .find(|endpoint| &endpoint.endpoint_id == endpoint_id)
            .and_then(|endpoint| endpoint.snapshot.as_deref())
    }

    fn grouped_units_for_active(&self) -> Option<GroupedUnits> {
        let snapshot = self.snapshot.as_deref()?;
        let empty = HashSet::new();
        let collapsed = self
            .collapsed_groups_for_endpoint(&self.active_endpoint_id)
            .unwrap_or(&empty);
        Some(grouped_units(
            snapshot,
            collapsed,
            self.space_groups_for(&self.active_endpoint_id),
        ))
    }

    /// Puts a space and its worktree family in `group_id`, or at the root for `None`.
    /// Returns whether membership changed.
    pub(super) fn assign_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        workspace_id: &str,
        group_id: Option<&str>,
    ) -> bool {
        let family = self.group_endpoint_snapshot(endpoint_id).map_or_else(
            || vec![workspace_id.to_owned()],
            |snapshot| family_ids(snapshot, workspace_id),
        );
        let Some(groups) = self.space_groups.by_endpoint.get_mut(endpoint_id) else {
            return false;
        };
        if group_id.is_some_and(|id| !groups.iter().any(|group| group.id == id)) {
            return false;
        }
        let settled = family.iter().all(|member| {
            groups
                .iter()
                .find(|group| group.members.contains(member))
                .map(|group| group.id.as_str())
                == group_id
        });
        if settled {
            return false;
        }
        for group in groups.iter_mut() {
            group.members.retain(|member| !family.contains(member));
        }
        if let Some(group) = group_id.and_then(|id| groups.iter_mut().find(|group| group.id == id))
        {
            for member in family {
                if group.members.len() < MAX_MEMBERS {
                    group.members.push(member);
                }
            }
        }
        true
    }

    /// Creates a group at the end of the group list holding `workspace_id`.
    pub(super) fn create_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        name: &str,
        workspace_id: &str,
    ) -> Option<String> {
        let groups = self
            .space_groups
            .by_endpoint
            .entry(endpoint_id.clone())
            .or_default();
        if groups.len() >= MAX_GROUPS {
            return None;
        }
        let id = fresh_group_id(groups);
        let name = clean_group_name(name).unwrap_or_else(|| default_group_name(groups.len() + 1));
        groups.push(SpaceGroup {
            id: id.clone(),
            name,
            collapsed: false,
            members: Vec::new(),
            color: None,
            section: None,
        });
        self.assign_space_group(endpoint_id, workspace_id, Some(&id));
        Some(id)
    }

    /// Sets or resets (`None`) the group's header color.
    pub(super) fn set_space_group_color(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        color: Option<SpaceGroupColor>,
    ) -> bool {
        match self.space_group_mut(endpoint_id, group_id) {
            Some(group) if group.color != color => {
                group.color = color;
                true
            }
            _ => false,
        }
    }

    /// Sets the divider above the group (empty text keeps a plain line) or removes it.
    pub(super) fn set_space_group_section(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        label: Option<&str>,
    ) -> bool {
        let section = label.map(clean_section_label);
        match self.space_group_mut(endpoint_id, group_id) {
            Some(group) if group.section != section => {
                group.section = section;
                true
            }
            _ => false,
        }
    }

    pub(super) fn rename_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        name: &str,
    ) -> bool {
        let Some(name) = clean_group_name(name) else {
            return false;
        };
        let Some(group) = self.space_group_mut(endpoint_id, group_id) else {
            return false;
        };
        if group.name == name {
            return false;
        }
        group.name = name;
        true
    }

    fn space_group_mut(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
    ) -> Option<&mut SpaceGroup> {
        self.space_groups
            .by_endpoint
            .get_mut(endpoint_id)?
            .iter_mut()
            .find(|group| group.id == group_id)
    }

    pub(super) fn set_space_group_collapsed(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        collapsed: bool,
    ) -> bool {
        match self.space_group_mut(endpoint_id, group_id) {
            Some(group) if group.collapsed != collapsed => {
                group.collapsed = collapsed;
                true
            }
            _ => false,
        }
    }

    pub(super) fn toggle_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
    ) -> bool {
        let Some(group) = self.space_group_mut(endpoint_id, group_id) else {
            return false;
        };
        group.collapsed = !group.collapsed;
        true
    }

    /// Moves a group so it lands before the group now at `insert_index`.
    pub(super) fn move_space_group_to(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        insert_index: usize,
    ) -> bool {
        let Some(groups) = self.space_groups.by_endpoint.get_mut(endpoint_id) else {
            return false;
        };
        let Some(from) = groups.iter().position(|group| group.id == group_id) else {
            return false;
        };
        let to = if insert_index > from {
            insert_index - 1
        } else {
            insert_index
        }
        .min(groups.len() - 1);
        if to == from {
            return false;
        }
        let group = groups.remove(from);
        groups.insert(to, group);
        true
    }

    fn step_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
        delta: isize,
    ) -> bool {
        let Some(from) = self
            .space_groups_for(endpoint_id)
            .iter()
            .position(|group| group.id == group_id)
        else {
            return false;
        };
        let insert_index = if delta < 0 {
            from.saturating_sub(1)
        } else {
            from + 2
        };
        self.move_space_group_to(endpoint_id, group_id, insert_index)
    }

    /// Removes the group; its spaces return to the root and keep running.
    pub(super) fn dissolve_space_group(
        &mut self,
        endpoint_id: &ClientEndpointId,
        group_id: &str,
    ) -> bool {
        let Some(groups) = self.space_groups.by_endpoint.get_mut(endpoint_id) else {
            return false;
        };
        let before = groups.len();
        groups.retain(|group| group.id != group_id);
        groups.len() != before
    }

    /// Forgets spaces that closed. Runs only against a live, non-empty snapshot so a
    /// reconnecting or still-loading endpoint cannot wipe the organization.
    pub(super) fn prune_space_groups(&mut self, endpoint_id: &ClientEndpointId) -> bool {
        let Some(endpoint) = self
            .endpoints
            .iter()
            .find(|endpoint| &endpoint.endpoint_id == endpoint_id)
        else {
            return false;
        };
        if endpoint.status != ClientEndpointStatus::Online {
            return false;
        }
        let Some(snapshot) = endpoint.snapshot.as_deref() else {
            return false;
        };
        if snapshot.workspaces.is_empty() {
            return false;
        }
        let Some(groups) = self.space_groups.by_endpoint.get_mut(endpoint_id) else {
            return false;
        };
        let mut changed = false;
        for group in groups.iter_mut() {
            let before = group.members.len();
            group.members.retain(|member| {
                snapshot
                    .workspaces
                    .iter()
                    .any(|workspace| &workspace.workspace_id == member)
            });
            changed |= group.members.len() != before;
        }
        changed
    }

    pub(super) fn space_menu_facts(&self, workspace_id: &str) -> SpaceMenuFacts {
        let none = SpaceMenuFacts {
            space_group: None,
            can_move_up: false,
            can_move_down: false,
        };
        let (Some(snapshot), Some(grouped)) =
            (self.snapshot.as_deref(), self.grouped_units_for_active())
        else {
            return none;
        };
        let Some(index) = snapshot
            .workspaces
            .iter()
            .position(|workspace| workspace.workspace_id == workspace_id)
        else {
            return none;
        };
        let Some((group, position)) = unit_position(&grouped, index) else {
            return none;
        };
        let movable = !snapshot.workspaces[index]
            .worktree
            .as_ref()
            .is_some_and(|worktree| worktree.is_linked_worktree);
        SpaceMenuFacts {
            space_group: group
                .and_then(|group| self.space_groups_for(&self.active_endpoint_id).get(group))
                .map(|group| group.id.clone()),
            can_move_up: movable && position > 0,
            can_move_down: movable && position + 1 < container(&grouped, group).len(),
        }
    }

    /// Steps a space past its neighbor within its group or the root, using the shared
    /// workspace move so every client sees the new order.
    pub(super) fn move_space_step(
        &mut self,
        workspace_id: &str,
        delta: isize,
        outcome: &mut ClientShellInput,
    ) {
        let before = (|| {
            let snapshot = self.snapshot.as_deref()?;
            let grouped = self.grouped_units_for_active()?;
            let index = snapshot
                .workspaces
                .iter()
                .position(|workspace| workspace.workspace_id == workspace_id)?;
            let (group, position) = unit_position(&grouped, index)?;
            let siblings = container(&grouped, group);
            if delta < 0 {
                let previous = siblings.get(position.checked_sub(1)?)?;
                return Some(Some(unit_anchor(snapshot, previous)?));
            }
            let next = siblings.get(position + 1)?;
            Some(match siblings.get(position + 2) {
                Some(after) => Some(unit_anchor(snapshot, after)?),
                None => server_successor(snapshot, next, &family_ids(snapshot, workspace_id)),
            })
        })();
        let Some(before) = before else {
            return;
        };
        if let Some(method) = self.workspace_move_method(workspace_id, before.as_deref()) {
            self.push_endpoint_method(method, outcome);
        }
    }

    /// The visible rows of the active endpoint as drop items, worktree families merged.
    fn space_drop_items(&self) -> Vec<DropItem> {
        let endpoint_id = &self.active_endpoint_id;
        let Some(snapshot) = self.snapshot.as_deref() else {
            return Vec::new();
        };
        let mut coherent = HashMap::<&str, (bool, bool)>::new();
        for workspace in &snapshot.workspaces {
            if let Some(worktree) = &workspace.worktree {
                let entry = coherent.entry(worktree.key.as_str()).or_default();
                if worktree.is_linked_worktree {
                    entry.0 = true;
                } else {
                    entry.1 = true;
                }
            }
        }
        let family_key = |workspace_id: &str| {
            snapshot
                .workspaces
                .iter()
                .find(|workspace| workspace.workspace_id == workspace_id)
                .and_then(|workspace| workspace.worktree.as_ref())
                .map(|worktree| worktree.key.as_str())
                .filter(|key| {
                    coherent
                        .get(key)
                        .is_some_and(|(linked, parent)| *linked && *parent)
                })
        };
        enum Visible<'a> {
            Header(&'a SpaceGroupHit),
            Space(&'a WorkspaceHit),
        }
        let mut visible = self
            .hits
            .space_groups
            .iter()
            .filter(|hit| &hit.endpoint_id == endpoint_id)
            .map(Visible::Header)
            .chain(
                self.hits
                    .workspaces
                    .iter()
                    .filter(|hit| &hit.endpoint_id == endpoint_id)
                    .map(Visible::Space),
            )
            .collect::<Vec<_>>();
        visible.sort_by_key(|row| match row {
            Visible::Header(hit) => hit.rect.y,
            Visible::Space(hit) => hit.rect.y,
        });
        let mut items: Vec<DropItem> = Vec::new();
        let mut last_family = None;
        for row in visible {
            match row {
                Visible::Header(hit) => {
                    items.push(DropItem {
                        rect: hit.rect,
                        kind: DropItemKind::Header {
                            group_id: hit.group_id.clone(),
                        },
                    });
                    last_family = None;
                }
                Visible::Space(hit) => {
                    let family = family_key(&hit.workspace_id);
                    let continues = matches!(
                        items.last(),
                        Some(DropItem { kind: DropItemKind::Unit { group, .. }, .. })
                            if *group == hit.space_group
                    ) && (hit.indented
                        || (family.is_some() && family == last_family));
                    match items.last_mut() {
                        Some(last) if continues => last.rect = last.rect.union(hit.rect),
                        _ => items.push(DropItem {
                            rect: hit.rect,
                            kind: DropItemKind::Unit {
                                group: hit.space_group.clone(),
                                anchor: hit.workspace_id.clone(),
                            },
                        }),
                    }
                    last_family = family;
                }
            }
        }
        items
    }

    /// Where a dragged space would land when the endpoint has groups, with the insertion
    /// line's row when the drop has one.
    pub(super) fn space_group_drop_at(
        &self,
        point: (u16, u16),
    ) -> Option<(SpaceGroupDrop, Option<u16>)> {
        let body = self.hits.workspace_body;
        let elsewhere = self.hits.workspaces.iter().any(|hit| {
            hit.endpoint_id != self.active_endpoint_id && super::contains(hit.rect, point)
        }) || self.hits.space_groups.iter().any(|hit| {
            hit.endpoint_id != self.active_endpoint_id && super::contains(hit.rect, point)
        }) || self
            .hits
            .machines
            .iter()
            .any(|hit| super::contains(hit.rect, point));
        if body.height == 0
            || point.1 < body.y.saturating_sub(1)
            || point.1 >= self.hits.new_workspace.y
            || elsewhere
        {
            return None;
        }
        let (drop, row) = resolve_space_drop(&self.space_drop_items(), point.1)?;
        Some((drop, row.filter(|row| *row < self.hits.new_workspace.y)))
    }

    /// Notes that a space drag rests on `drop`; a collapsed group opens after a short dwell.
    pub(super) fn note_space_drag_hover(&mut self, drop: Option<&SpaceGroupDrop>, now: Instant) {
        let waiting = match drop {
            Some(SpaceGroupDrop::Into { group_id })
                if !self.space_groups.peeked.contains(group_id)
                    && self
                        .space_groups_for(&self.active_endpoint_id)
                        .iter()
                        .any(|group| group.id == *group_id && group.collapsed) =>
            {
                Some(group_id.clone())
            }
            _ => None,
        };
        match waiting {
            Some(group_id) => {
                if self
                    .space_groups
                    .peek_pending
                    .as_ref()
                    .is_none_or(|(pending, _)| *pending != group_id)
                {
                    self.space_groups.peek_pending = Some((group_id, now));
                }
            }
            None => self.space_groups.peek_pending = None,
        }
    }

    /// Commits a space drop onto the group structure: membership first, then the shared
    /// position when the drop names one.
    pub(super) fn drop_space_on_groups(
        &mut self,
        source_workspace_id: &str,
        drop: SpaceGroupDrop,
        outcome: &mut ClientShellInput,
    ) {
        let endpoint_id = self.active_endpoint_id.clone();
        let method = self
            .space_drop_placement(source_workspace_id, &drop)
            .and_then(|before| self.workspace_move_method(source_workspace_id, before.as_deref()));
        let group_id = match &drop {
            SpaceGroupDrop::Into { group_id } | SpaceGroupDrop::Within { group_id, .. } => {
                Some(group_id.as_str())
            }
            SpaceGroupDrop::Root { .. } => None,
        };
        let mut changed = self.assign_space_group(&endpoint_id, source_workspace_id, group_id);
        // A group opened by hovering stays open once the space lands in it.
        if let Some(group_id) = group_id {
            if self.space_groups.peeked.iter().any(|id| id == group_id) {
                changed |= self.set_space_group_collapsed(&endpoint_id, group_id, false);
            }
        }
        self.space_groups.clear_peek();
        if let Some(method) = method {
            self.push_endpoint_method(method, outcome);
        }
        if changed {
            self.persist_chrome_preferences(outcome);
        }
        outcome.repaint = true;
    }

    /// Where the space lands in shared order: `None` keeps it in place, `Some(before)` moves
    /// it before that space, and `Some(None)` moves it last.
    fn space_drop_placement(
        &self,
        source_workspace_id: &str,
        drop: &SpaceGroupDrop,
    ) -> Option<Option<String>> {
        match drop {
            SpaceGroupDrop::Into { .. } => None,
            SpaceGroupDrop::Root { before } => Some(before.clone()),
            SpaceGroupDrop::Within {
                before: Some(before),
                ..
            } => Some(Some(before.clone())),
            SpaceGroupDrop::Within {
                group_id,
                before: None,
            } => {
                let snapshot = self.snapshot.as_deref()?;
                let index = self
                    .space_groups_for(&self.active_endpoint_id)
                    .iter()
                    .position(|group| group.id == *group_id)?;
                let grouped = self.grouped_units_for_active()?;
                let moving = family_ids(snapshot, source_workspace_id);
                let last = grouped
                    .groups
                    .get(index)?
                    .iter()
                    .rev()
                    .find(|unit| !unit_holds_any(snapshot, unit, &moving))?;
                Some(server_successor(snapshot, last, &moving))
            }
        }
    }

    /// Ends hover-opened groups once no space drag is running.
    pub(crate) fn tick_space_groups(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if !matches!(self.chrome_drag, Some(ClientChromeDrag::Workspace { .. })) {
            outcome.repaint |= self.space_groups.clear_peek();
            return;
        }
        let ready = self
            .space_groups
            .peek_pending
            .as_ref()
            .is_some_and(|(_, since)| now.saturating_duration_since(*since) >= GROUP_PEEK_DWELL);
        if ready {
            if let Some((group_id, _)) = self.space_groups.peek_pending.take() {
                if !self.space_groups.peeked.contains(&group_id) {
                    self.space_groups.peeked.push(group_id);
                }
                outcome.repaint = true;
            }
        }
    }

    pub(super) fn end_space_drag_peek(&mut self) {
        self.space_groups.clear_peek();
    }

    pub(super) fn space_group_hit_at(&self, point: (u16, u16)) -> Option<&SpaceGroupHit> {
        self.hits
            .space_groups
            .iter()
            .find(|hit| super::contains(hit.rect, point))
    }

    /// Starts a header press. Returns whether the point was on a group header.
    pub(super) fn press_space_group(&mut self, point: (u16, u16)) -> bool {
        let Some(hit) = self.space_group_hit_at(point) else {
            return false;
        };
        self.space_groups.press = Some(GroupPress {
            endpoint_id: hit.endpoint_id.clone(),
            group_id: hit.group_id.clone(),
            start: point,
        });
        true
    }

    /// Motion and release for a header press: a click toggles the group, a drag reorders it.
    /// Right-click cancels a reorder drag.
    pub(super) fn handle_space_group_drag(
        &mut self,
        mouse: crossterm::event::MouseEvent,
        outcome: &mut ClientShellInput,
    ) -> bool {
        let point = (mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(press) = self.space_groups.press.take() {
                    if press.start == point {
                        self.space_groups.press = Some(press);
                        return true;
                    }
                    let target = self.space_group_reorder_target(&press.endpoint_id, point);
                    self.space_groups.drag = Some(GroupDrag {
                        endpoint_id: press.endpoint_id,
                        group_id: press.group_id,
                        target,
                    });
                    outcome.repaint = true;
                    return true;
                }
                let Some(endpoint_id) = self
                    .space_groups
                    .drag
                    .as_ref()
                    .map(|drag| drag.endpoint_id.clone())
                else {
                    return false;
                };
                let target = self.space_group_reorder_target(&endpoint_id, point);
                if let Some(drag) = self.space_groups.drag.as_mut() {
                    if drag.target != target {
                        drag.target = target;
                        outcome.repaint = true;
                    }
                }
                true
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some(drag) = self.space_groups.drag.take() {
                    if let Some((index, _)) = drag.target {
                        if self.move_space_group_to(&drag.endpoint_id, &drag.group_id, index) {
                            self.persist_chrome_preferences(outcome);
                        }
                    }
                    outcome.repaint = true;
                    return true;
                }
                if let Some(press) = self.space_groups.press.take() {
                    if self.toggle_space_group(&press.endpoint_id, &press.group_id) {
                        self.persist_chrome_preferences(outcome);
                    }
                    outcome.repaint = true;
                    return true;
                }
                false
            }
            MouseEventKind::Down(MouseButton::Right) if self.space_groups.drag.is_some() => {
                self.space_groups.drag = None;
                self.space_groups.press = None;
                outcome.repaint = true;
                true
            }
            _ => false,
        }
    }

    /// Where a dragged group header would land: before the block under the upper half of
    /// the pointer's group, after it for the lower half, last below every group.
    fn space_group_reorder_target(
        &self,
        endpoint_id: &ClientEndpointId,
        point: (u16, u16),
    ) -> Option<(usize, u16)> {
        let body = self.hits.workspace_body;
        if body.height == 0
            || point.0 < body.x
            || point.0 >= body.right()
            || point.1 < body.y.saturating_sub(1)
            || point.1 >= self.hits.new_workspace.y
        {
            return None;
        }
        let groups = self.space_groups_for(endpoint_id);
        let blocks = self
            .hits
            .space_groups
            .iter()
            .filter(|hit| &hit.endpoint_id == endpoint_id)
            .filter_map(|hit| {
                let index = groups.iter().position(|group| group.id == hit.group_id)?;
                let bottom = self
                    .hits
                    .workspaces
                    .iter()
                    .filter(|space| {
                        &space.endpoint_id == endpoint_id
                            && space.space_group.as_deref() == Some(hit.group_id.as_str())
                    })
                    .map(|space| space.rect.bottom())
                    .fold(hit.rect.bottom(), u16::max);
                Some((index, hit.rect.y, bottom))
            })
            .collect::<Vec<_>>();
        let &(first_index, first_top, _) = blocks.first()?;
        let &(last_index, _, last_bottom) = blocks.last()?;
        let y = point.1;
        if y < first_top {
            return Some((first_index, first_top.saturating_sub(1)));
        }
        for (position, &(index, top, bottom)) in blocks.iter().enumerate() {
            if y >= bottom {
                continue;
            }
            if y < top || u32::from(y - top) * 2 < u32::from(bottom - top) {
                return Some((index, top.saturating_sub(1)));
            }
            return Some(match blocks.get(position + 1) {
                Some(&(next_index, next_top, _)) => (next_index, next_top.saturating_sub(1)),
                None => (index + 1, bottom),
            });
        }
        Some((last_index + 1, last_bottom))
    }

    pub(super) fn open_space_group_context_menu(
        &mut self,
        endpoint_id: ClientEndpointId,
        group_id: String,
        x: u16,
        y: u16,
    ) {
        let groups = self.space_groups_for(&endpoint_id);
        let Some(position) = groups.iter().position(|group| group.id == group_id) else {
            return;
        };
        let target = ClientContextMenuTarget::SpaceGroup {
            collapsed: groups[position].collapsed,
            has_section: groups[position].section.is_some(),
            first: position == 0,
            last: position + 1 == groups.len(),
            endpoint_id,
            group_id,
        };
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target,
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn open_space_group_picker(&mut self, workspace_id: String, x: u16, y: u16) {
        let current = self.space_menu_facts(&workspace_id).space_group;
        let choices = self
            .space_groups_for(&self.active_endpoint_id)
            .iter()
            .filter(|group| current.as_deref() != Some(group.id.as_str()))
            .map(|group| (group.id.clone(), group.name.clone()))
            .collect();
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::SpaceGroupPicker {
                workspace_id,
                choices,
            },
            x,
            y,
            highlighted: 0,
        }));
    }

    /// Group actions offered on a space row.
    pub(super) fn activate_space_row_group_action(
        &mut self,
        workspace_id: String,
        action: ClientContextMenuAction,
        (x, y): (u16, u16),
        outcome: &mut ClientShellInput,
    ) {
        let endpoint_id = self.active_endpoint_id.clone();
        match action {
            ClientContextMenuAction::MoveToSpaceGroupMenu => {
                self.open_space_group_picker(workspace_id, x, y)
            }
            ClientContextMenuAction::RemoveFromSpaceGroup => {
                if self.assign_space_group(&endpoint_id, &workspace_id, None) {
                    self.persist_chrome_preferences(outcome);
                }
            }
            ClientContextMenuAction::MoveSpaceUp => {
                self.move_space_step(&workspace_id, -1, outcome)
            }
            ClientContextMenuAction::MoveSpaceDown => {
                self.move_space_step(&workspace_id, 1, outcome)
            }
            _ => {}
        }
    }

    pub(super) fn activate_space_group_picker_action(
        &mut self,
        workspace_id: String,
        choices: Vec<(String, String)>,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        let endpoint_id = self.active_endpoint_id.clone();
        match action {
            ClientContextMenuAction::MoveToSpaceGroup(index) => {
                let Some((group_id, _)) = choices.get(index) else {
                    return;
                };
                if self.assign_space_group(&endpoint_id, &workspace_id, Some(group_id)) {
                    self.persist_chrome_preferences(outcome);
                }
            }
            ClientContextMenuAction::NewSpaceGroup => {
                let suggested = default_group_name(self.space_groups_for(&endpoint_id).len() + 1);
                self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                    title: "new group",
                    input: TextEditor::new(&suggested, false),
                    target: ClientRenameTarget::NewSpaceGroup {
                        endpoint_id,
                        workspace_id,
                    },
                }));
            }
            _ => {}
        }
    }

    pub(super) fn activate_space_group_action(
        &mut self,
        endpoint_id: ClientEndpointId,
        group_id: String,
        action: ClientContextMenuAction,
        (x, y): (u16, u16),
        outcome: &mut ClientShellInput,
    ) {
        let changed = match action {
            ClientContextMenuAction::SpaceGroupColorMenu => {
                let Some(current) = self
                    .space_groups_for(&endpoint_id)
                    .iter()
                    .find(|group| group.id == group_id)
                    .map(|group| group.color)
                else {
                    return;
                };
                self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
                    target: ClientContextMenuTarget::SpaceGroupColorPicker {
                        endpoint_id,
                        group_id,
                        current,
                    },
                    x,
                    y,
                    highlighted: 0,
                }));
                false
            }
            ClientContextMenuAction::EditSpaceGroupSection => {
                let Some(label) = self
                    .space_groups_for(&endpoint_id)
                    .iter()
                    .find(|group| group.id == group_id)
                    .map(|group| group.section.clone().unwrap_or_default())
                else {
                    return;
                };
                self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                    title: "section divider",
                    input: TextEditor::new(&label, false),
                    target: ClientRenameTarget::SpaceGroupSection {
                        endpoint_id,
                        group_id,
                    },
                }));
                false
            }
            ClientContextMenuAction::RemoveSpaceGroupSection => {
                self.set_space_group_section(&endpoint_id, &group_id, None)
            }
            ClientContextMenuAction::RenameSpaceGroup => {
                let Some(name) = self
                    .space_groups_for(&endpoint_id)
                    .iter()
                    .find(|group| group.id == group_id)
                    .map(|group| group.name.clone())
                else {
                    return;
                };
                self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                    title: "rename group",
                    input: TextEditor::new(&name, false),
                    target: ClientRenameTarget::SpaceGroup {
                        endpoint_id,
                        group_id,
                    },
                }));
                false
            }
            ClientContextMenuAction::ToggleSpaceGroup => {
                self.toggle_space_group(&endpoint_id, &group_id)
            }
            ClientContextMenuAction::MoveSpaceGroupUp => {
                self.step_space_group(&endpoint_id, &group_id, -1)
            }
            ClientContextMenuAction::MoveSpaceGroupDown => {
                self.step_space_group(&endpoint_id, &group_id, 1)
            }
            ClientContextMenuAction::DissolveSpaceGroup => {
                self.dissolve_space_group(&endpoint_id, &group_id)
            }
            _ => false,
        };
        if changed {
            self.persist_chrome_preferences(outcome);
        }
    }

    pub(super) fn activate_space_group_color_action(
        &mut self,
        endpoint_id: ClientEndpointId,
        group_id: String,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        if let ClientContextMenuAction::SetSpaceGroupColor(color) = action {
            if self.set_space_group_color(&endpoint_id, &group_id, color) {
                self.persist_chrome_preferences(outcome);
            }
        }
    }

    /// Saves the name typed for a new or renamed group, or the label of its divider.
    pub(super) fn save_space_group_name(
        &mut self,
        target: &ClientRenameTarget,
        name: &str,
        outcome: &mut ClientShellInput,
    ) {
        let changed = match target {
            ClientRenameTarget::NewSpaceGroup {
                endpoint_id,
                workspace_id,
            } => self
                .create_space_group(endpoint_id, name, workspace_id)
                .is_some(),
            ClientRenameTarget::SpaceGroup {
                endpoint_id,
                group_id,
            } => self.rename_space_group(endpoint_id, group_id, name),
            ClientRenameTarget::SpaceGroupSection {
                endpoint_id,
                group_id,
            } => self.set_space_group_section(endpoint_id, group_id, Some(name)),
            _ => false,
        };
        if changed {
            self.persist_chrome_preferences(outcome);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(y: u16, height: u16, group: Option<&str>, anchor: &str) -> DropItem {
        DropItem {
            rect: Rect::new(0, y, 20, height),
            kind: DropItemKind::Unit {
                group: group.map(str::to_owned),
                anchor: anchor.to_owned(),
            },
        }
    }

    fn header(y: u16, group_id: &str) -> DropItem {
        DropItem {
            rect: Rect::new(0, y, 20, 1),
            kind: DropItemKind::Header {
                group_id: group_id.to_owned(),
            },
        }
    }

    fn within(group_id: &str, before: Option<&str>) -> SpaceGroupDrop {
        SpaceGroupDrop::Within {
            group_id: group_id.to_owned(),
            before: before.map(str::to_owned),
        }
    }

    fn root(before: Option<&str>) -> SpaceGroupDrop {
        SpaceGroupDrop::Root {
            before: before.map(str::to_owned),
        }
    }

    #[test]
    fn drop_rows_resolve_headers_halves_and_the_root_end() {
        // y2 header "g1"; y3-4 "a"; y5-6 "b" (both in g1); y7 header "g2" (collapsed);
        // y8-9 root "c"; nothing below.
        let items = [
            header(2, "g1"),
            unit(3, 2, Some("g1"), "a"),
            unit(5, 2, Some("g1"), "b"),
            header(7, "g2"),
            unit(8, 2, None, "c"),
        ];
        let resolve = |y| resolve_space_drop(&items, y).map(|(drop, _)| drop);
        assert_eq!(
            resolve(2),
            Some(SpaceGroupDrop::Into {
                group_id: "g1".into()
            })
        );
        assert_eq!(resolve(3), Some(within("g1", Some("a"))));
        assert_eq!(resolve(4), Some(within("g1", Some("b"))));
        assert_eq!(resolve(6), Some(within("g1", None)));
        assert_eq!(
            resolve(7),
            Some(SpaceGroupDrop::Into {
                group_id: "g2".into()
            })
        );
        assert_eq!(resolve(8), Some(root(Some("c"))));
        assert_eq!(resolve(9), Some(root(None)));
        assert_eq!(resolve(14), Some(root(None)));
        // Above the list: the first header still means "join".
        assert_eq!(
            resolve(1),
            Some(SpaceGroupDrop::Into {
                group_id: "g1".into()
            })
        );
    }

    #[test]
    fn groups_without_root_spaces_still_offer_the_root_below_them() {
        let items = [header(2, "g1"), unit(3, 2, Some("g1"), "a")];
        // The free row right below the last space ends the group; further down is the root.
        assert_eq!(
            resolve_space_drop(&items, 5),
            Some((within("g1", None), Some(5)))
        );
        assert_eq!(resolve_space_drop(&items, 6), Some((root(None), Some(5))));
    }

    #[test]
    fn insertion_lines_avoid_covering_the_next_row() {
        let items = [unit(2, 2, Some("g1"), "a"), header(4, "g2")];
        // The group ends where the next header begins, so the line uses the last row.
        assert_eq!(
            resolve_space_drop(&items, 3),
            Some((within("g1", None), Some(3)))
        );
    }

    #[test]
    fn sanitizing_keeps_names_bounded_and_ids_unique() {
        let groups = sanitize_groups(vec![
            SpaceGroup {
                id: "g2".into(),
                name: "a\u{7}b\n".into(),
                collapsed: false,
                members: vec!["w1".into(), "w1".into()],
                color: None,
                section: Some(" \u{7} ".into()),
            },
            SpaceGroup {
                id: "g2".into(),
                name: "x".repeat(100),
                collapsed: true,
                members: vec!["w1".into(), "w2".into()],
                color: Some(SpaceGroupColor::Teal),
                section: Some("y".repeat(100)),
            },
        ]);
        assert_eq!(groups[0].name, "a b");
        assert_eq!(groups[0].members, ["w1"]);
        assert_eq!(groups[0].section.as_deref(), Some(""));
        assert_eq!(groups[1].name.chars().count(), GROUP_NAME_MAX_CHARS);
        assert_eq!(groups[1].members, ["w2"]);
        assert_eq!(groups[1].id, "g3");
        assert_eq!(
            groups[1]
                .section
                .as_deref()
                .map(|label| label.chars().count()),
            Some(GROUP_NAME_MAX_CHARS)
        );
        assert_eq!(fresh_group_id(&groups), "g4");
    }

    #[test]
    fn section_rows_sit_above_the_header_and_shrink_first() {
        let mut group = SpaceGroup {
            id: "g1".into(),
            name: "Ops".into(),
            collapsed: false,
            members: Vec::new(),
            color: None,
            section: None,
        };
        assert_eq!(group_row_height(None), 1);
        assert_eq!(group_row_height(Some(&group)), 1);
        group.section = Some(String::new());
        assert_eq!(group_row_height(Some(&group)), 2);
        group.section = Some("Work".into());
        assert_eq!(group_row_height(Some(&group)), 3);

        let (section, header) = split_group_row(4, 10, 20, 3);
        assert_eq!(section, Rect::new(4, 10, 20, 2));
        assert_eq!(header, Rect::new(4, 12, 20, 1));
        // A one-row sidebar keeps only the header.
        let (section, header) = split_group_row(4, 10, 20, 1);
        assert!(section.is_empty());
        assert_eq!(header, Rect::new(4, 10, 20, 1));
    }

    #[test]
    fn saved_colors_use_stable_ids_and_ignore_unknown_values() {
        for color in SpaceGroupColor::ALL {
            let encoded = serde_json::to_value(color).expect("encode color");
            assert_eq!(encoded.as_str(), Some(color.id()));
            assert_eq!(SpaceGroupColor::from_id(color.id()), Some(color));
        }
        let saved = serde_json::json!([
            {"name": "A", "color": "teal", "section": "Work"},
            {"name": "B", "color": "chartreuse", "section": 7},
            {"name": "C", "color": 3, "section": ""}
        ]);
        let groups = sanitize_groups(
            saved
                .as_array()
                .expect("array")
                .iter()
                .filter_map(group_from_value)
                .collect(),
        );
        assert_eq!(groups[0].color, Some(SpaceGroupColor::Teal));
        assert_eq!(groups[0].section.as_deref(), Some("Work"));
        assert_eq!(groups[1].color, None);
        assert_eq!(groups[1].section, None);
        assert_eq!(groups[2].color, None);
        assert_eq!(groups[2].section.as_deref(), Some(""));
        // Defaults stay out of the saved file.
        let plain = serde_json::to_value(&groups[1]).expect("encode group");
        assert!(plain.get("color").is_none() && plain.get("section").is_none());
    }
}
