//! Visual docking: move a pane, or a whole tab with its internal splits, beside another pane,
//! onto a side of the visible view, into another space, a new tab, or a new space.
//!
//! Every entry point shares one gesture:
//! - dragging a pane's grip (`⠿` on its top border),
//! - dragging a tab out of the tab strip into the pane area or the sidebar,
//! - menus ("Dock pane…", "Dock tab into view…", "Dock active view…"), which start a placement
//!   that follows the pointer and the keyboard until a click or Enter.
//!
//! The server owns layout. While a gesture is live the client asks `layout.dock` for dry runs
//! sized to its pane surface and draws the returned tiles as the exact preview. Releasing (or
//! Enter) commits the previewed plan, guarded by the dry run's fingerprints and an idempotency
//! key, as one atomic operation. Esc, right-click, focus loss, a vanished source, or a rejected
//! plan end the gesture with the layout untouched; spaces and tabs opened by hovering during the
//! gesture are restored when it is cancelled.

use std::time::{Duration, Instant};

use crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::render::{display_width, put_text};
use super::*;
use crate::api::schema::{
    DockArea, DockEdge, DockSource, DockTarget, LayoutDockParams, LayoutDockResult, Method,
    ResponseResult, TabTarget, WorkspaceTarget,
};

/// Holding the pointer over a space row or a tab this long opens it during a gesture.
const DOCK_DWELL: Duration = Duration::from_millis(450);
const DOCK_HINT_DURATION: Duration = Duration::from_millis(2800);
const GRIP_SYMBOL: &str = "⠿";
/// Width of the ` ⠿ ` grip drawn on a pane's top border.
const GRIP_WIDTH: u16 = 3;
/// Narrower panes get no grip; their border title needs the room.
const GRIP_MIN_PANE_WIDTH: u16 = 14;
/// Bands along the visible view's outer edges dock beside the whole tab.
const VIEW_EDGE_COLUMNS: u16 = 2;
const VIEW_EDGE_ROWS: u16 = 1;
/// Inside a pane, a side is chosen only within this fraction of the nearest edge; the middle
/// docks nowhere, so a hesitant pointer never commits a surprise layout.
const PANE_EDGE_REACH: f32 = 0.3;
const HOVER_HINT: &str = "Drag to dock · right-click for more";
const DRAG_HELP: &str = "release to dock · Esc or right-click cancels";
const PLACEMENT_HELP: &str = "←↑→↓ side · Tab next target · t new tab · n new space · ↵ dock · Esc";

/// Docking presentation and the live gesture; owned by the client, never by the server.
#[derive(Default)]
pub(super) struct DockState {
    pub(super) gesture: Option<DockGesture>,
    /// The pane whose grip the pointer rests on.
    pub(super) hover_grip: Option<String>,
    hint: Option<DockHint>,
    next_gesture_id: u64,
    next_request_key: u64,
    /// Distinguishes this client's idempotency keys from other clients of the same server.
    session_tag: String,
}

struct DockHint {
    text: String,
    error: bool,
    deadline: Instant,
}

impl DockState {
    pub(super) fn next_deadline(&self) -> Option<Instant> {
        let dwell = self
            .gesture
            .as_ref()
            .and_then(|gesture| gesture.dwell.as_ref())
            .map(|dwell| dwell.due);
        self.hint
            .as_ref()
            .map(|hint| hint.deadline)
            .into_iter()
            .chain(dwell)
            .min()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DockOrigin {
    /// A pane grip or a tab is being dragged: releasing drops it.
    Drag { from_tab_strip: bool },
    /// Started from a menu: the pointer or the keyboard aims, a click or Enter drops.
    Placement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DwellTarget {
    Workspace(String),
    Tab(String),
}

struct DockDwell {
    target: DwellTarget,
    due: Instant,
}

/// What the keyboard aims at during a placement.
#[derive(Clone, Debug, PartialEq, Eq)]
enum KeyTarget {
    View,
    Pane(String),
    NewTab,
    NewSpace,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DockCandidate {
    target: DockTarget,
    edge: Option<DockEdge>,
    /// Local estimate of where the content lands, drawn until the server's plan arrives.
    region: Option<Rect>,
    /// The sidebar row or tab-bar control that receives the drop.
    highlight: Option<Rect>,
    /// Where the content goes, as a phrase ("left of “api”").
    label: String,
    /// Identifies one plan: gesture, target, side, area, visible tab, and layout topology.
    key: String,
}

enum DockPlan {
    Ready(Box<LayoutDockResult>),
    Invalid(String),
}

pub(super) struct DockGesture {
    id: u64,
    source: DockSource,
    source_workspace_id: String,
    source_tab_id: String,
    origin: DockOrigin,
    /// Short description of what moves, shown in the preview and the pointer badge.
    badge: String,
    start: Option<(u16, u16)>,
    /// A press becomes a drag only after the pointer leaves its starting cell.
    armed: bool,
    pointer: Option<(u16, u16)>,
    candidate: Option<DockCandidate>,
    /// Why the pointer's position docks nowhere.
    blocked: Option<String>,
    plan: Option<(String, DockPlan)>,
    plan_in_flight: Option<String>,
    /// Released before the plan arrived: commit it as soon as it does.
    commit_when_ready: bool,
    /// The tab shown when the gesture began; hover-opened spaces return to it on cancel.
    origin_tab_id: Option<String>,
    navigated: bool,
    dwell: Option<DockDwell>,
    key_target: Option<KeyTarget>,
    key_edge: DockEdge,
}

enum PointerTarget {
    Candidate(DockCandidate),
    Blocked(String),
    /// A dragged tab is back over its own tab strip: reorder instead.
    TabStrip(usize),
    Nothing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BadgeTone {
    Accent,
    Error,
    Quiet,
}

fn edge_phrase(edge: DockEdge) -> &'static str {
    match edge {
        DockEdge::Left => "left of",
        DockEdge::Right => "right of",
        DockEdge::Top => "above",
        DockEdge::Bottom => "below",
    }
}

fn view_edge_phrase(edge: DockEdge) -> &'static str {
    match edge {
        DockEdge::Left => "on the left of the whole view",
        DockEdge::Right => "on the right of the whole view",
        DockEdge::Top => "above the whole view",
        DockEdge::Bottom => "below the whole view",
    }
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Uppercases the first letter of a server message for display.
fn sentence(message: &str) -> String {
    let mut chars = message.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

fn truncated(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short = text.chars().take(max.saturating_sub(1)).collect::<String>();
    short.push('…');
    short
}

fn tab_pane_count(snapshot: &ClientShellSnapshot, tab_id: &str) -> usize {
    snapshot
        .panes
        .iter()
        .filter(|pane| pane.tab_id == tab_id)
        .count()
}

/// A recognizable name for a pane: its label, its agent, or its directory.
fn pane_display_name(snapshot: &ClientShellSnapshot, pane_id: &str) -> String {
    let pane = snapshot.panes.iter().find(|pane| pane.pane_id == pane_id);
    if let Some(label) = pane
        .and_then(|pane| pane.label.as_deref())
        .map(str::trim)
        .filter(|label| !label.is_empty())
    {
        return truncated(label, 24);
    }
    if let Some(agent) = snapshot
        .agents
        .iter()
        .find(|agent| agent.pane_id == pane_id)
        .and_then(|agent| agent.display_agent.as_deref().or(agent.agent.as_deref()))
    {
        return truncated(agent, 24);
    }
    pane.and_then(|pane| pane.foreground_cwd.as_deref().or(pane.cwd.as_deref()))
        .and_then(|cwd| cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next())
        .filter(|name| !name.is_empty())
        .map(|name| truncated(name, 24))
        .unwrap_or_else(|| "terminal".to_owned())
}

fn tab_label(snapshot: &ClientShellSnapshot, tab_id: &str) -> String {
    snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_id == tab_id)
        .map(|tab| truncated(&tab.label, 20))
        .unwrap_or_else(|| "tab".to_owned())
}

fn dock_source_badge(snapshot: &ClientShellSnapshot, source: &DockSource) -> String {
    match source {
        DockSource::Pane { pane_id } => format!("“{}”", pane_display_name(snapshot, pane_id)),
        DockSource::Tab { tab_id } => format!(
            "tab “{}” · {}",
            tab_label(snapshot, tab_id),
            plural(tab_pane_count(snapshot, tab_id), "pane")
        ),
    }
}

/// The source and badge of a space's "Dock active view": its active tab, what it holds, and
/// what stays behind.
fn active_view_source(
    snapshot: &ClientShellSnapshot,
    workspace_id: &str,
) -> Option<(DockSource, String)> {
    let workspace = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == workspace_id)?;
    let tab = snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_id == workspace.active_tab_id)?;
    let tabs = snapshot
        .tabs
        .iter()
        .filter(|candidate| candidate.workspace_id == workspace_id)
        .count();
    let rest = match tabs.saturating_sub(1) {
        0 => "the space closes".to_owned(),
        1 => "1 tab stays".to_owned(),
        stay => format!("{stay} tabs stay"),
    };
    Some((
        DockSource::Tab {
            tab_id: tab.tab_id.clone(),
        },
        format!(
            "“{}” view · tab “{}” · {} · {rest}",
            truncated(&workspace.label, 20),
            truncated(&tab.label, 16),
            plural(tab_pane_count(snapshot, &tab.tab_id), "pane")
        ),
    ))
}

/// Half of `rect` on `edge`: the local estimate of where docked content lands.
fn half(rect: Rect, edge: DockEdge) -> Rect {
    match edge {
        DockEdge::Left => Rect::new(rect.x, rect.y, (rect.width / 2).max(1), rect.height),
        DockEdge::Right => {
            let width = (rect.width / 2).max(1);
            Rect::new(rect.right() - width, rect.y, width, rect.height)
        }
        DockEdge::Top => Rect::new(rect.x, rect.y, rect.width, (rect.height / 2).max(1)),
        DockEdge::Bottom => {
            let height = (rect.height / 2).max(1);
            Rect::new(rect.x, rect.bottom() - height, rect.width, height)
        }
    }
}

fn view_edge_band(view: Rect, point: (u16, u16)) -> Option<DockEdge> {
    if point.0 < view.x.saturating_add(VIEW_EDGE_COLUMNS) {
        Some(DockEdge::Left)
    } else if point.0 >= view.right().saturating_sub(VIEW_EDGE_COLUMNS) {
        Some(DockEdge::Right)
    } else if point.1 < view.y.saturating_add(VIEW_EDGE_ROWS) {
        Some(DockEdge::Top)
    } else if point.1 >= view.bottom().saturating_sub(VIEW_EDGE_ROWS) {
        Some(DockEdge::Bottom)
    } else {
        None
    }
}

/// The side of `rect` nearest to `point`, or `None` in the pane's middle.
fn pane_edge_at(rect: Rect, point: (u16, u16)) -> Option<DockEdge> {
    let fx = (f32::from(point.0.saturating_sub(rect.x)) + 0.5) / f32::from(rect.width.max(1));
    let fy = (f32::from(point.1.saturating_sub(rect.y)) + 0.5) / f32::from(rect.height.max(1));
    [
        (fx, DockEdge::Left),
        (1.0 - fx, DockEdge::Right),
        (fy, DockEdge::Top),
        (1.0 - fy, DockEdge::Bottom),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))
    .filter(|(distance, _)| *distance <= PANE_EDGE_REACH)
    .map(|(_, edge)| edge)
}

fn grip_rect(hit: &PaneHit) -> Option<Rect> {
    (hit.inner_rect.y > hit.rect.y && hit.rect.width >= GRIP_MIN_PANE_WIDTH).then(|| {
        Rect::new(
            hit.rect.right().saturating_sub(GRIP_WIDTH + 2),
            hit.rect.y,
            GRIP_WIDTH,
            1,
        )
    })
}

/// The grip only replaces plain border line cells, never a border title.
fn cells_are_border_line(frame: &FrameData, rect: Rect) -> bool {
    if rect.bottom() > frame.height || rect.right() > frame.width {
        return false;
    }
    let width = usize::from(frame.width);
    (rect.x..rect.right()).all(|x| {
        frame
            .cells
            .get(usize::from(rect.y) * width + usize::from(x))
            .is_some_and(|cell| {
                !cell.symbol.is_empty()
                    && cell
                        .symbol
                        .chars()
                        .all(|ch| ('\u{2500}'..='\u{257F}').contains(&ch))
            })
    })
}

fn set_cell(buffer: &mut Buffer, x: u16, y: u16, symbol: &str, style: Style) {
    if let Some(cell) = buffer.cell_mut((x, y)) {
        cell.set_symbol(symbol);
        cell.set_style(style);
    }
}

fn fill_rect(buffer: &mut Buffer, rect: Rect, style: Style) {
    for y in rect.y..rect.bottom() {
        for x in rect.x..rect.right() {
            set_cell(buffer, x, y, " ", style);
        }
    }
}

/// A single-line box with an optional title on its top edge.
fn draw_box(buffer: &mut Buffer, rect: Rect, style: Style, title: Option<&str>) {
    if rect.width < 2 || rect.height < 2 {
        buffer.set_style(rect, style.add_modifier(Modifier::REVERSED));
        return;
    }
    let right = rect.right() - 1;
    let bottom = rect.bottom() - 1;
    for x in rect.x..=right {
        let (top, low) = if x == rect.x {
            ("┌", "└")
        } else if x == right {
            ("┐", "┘")
        } else {
            ("─", "─")
        };
        set_cell(buffer, x, rect.y, top, style);
        set_cell(buffer, x, bottom, low, style);
    }
    for y in rect.y + 1..bottom {
        set_cell(buffer, rect.x, y, "│", style);
        set_cell(buffer, right, y, "│", style);
    }
    if let Some(title) = title.filter(|_| rect.width > 4) {
        let text = format!(" {title} ");
        let width = display_width(&text).min(rect.width - 2);
        put_text(buffer, rect.x + 1, rect.y, width, &text, style);
    }
}

fn badge_style(tone: BadgeTone, palette: &Palette) -> Style {
    match tone {
        BadgeTone::Accent => Style::default()
            .fg(panel_contrast_fg(palette))
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD),
        BadgeTone::Error => Style::default()
            .fg(panel_contrast_fg(palette))
            .bg(palette.red)
            .add_modifier(Modifier::BOLD),
        BadgeTone::Quiet => Style::default().fg(palette.text).bg(palette.surface0),
    }
}

/// A one-row badge centered on row `y` of `area`.
fn render_centered_badge(
    buffer: &mut Buffer,
    area: Rect,
    y: u16,
    text: &str,
    tone: BadgeTone,
    palette: &Palette,
) -> Rect {
    if area.is_empty() || y < area.y || y >= area.bottom() {
        return Rect::default();
    }
    let label = format!(" {text} ");
    let width = display_width(&label).min(area.width);
    let rect = Rect::new(area.x + (area.width - width) / 2, y, width, 1);
    let style = badge_style(tone, palette);
    buffer.set_style(rect, style);
    put_text(buffer, rect.x, rect.y, rect.width, &label, style);
    rect
}

impl ClientShellState {
    /// The active server advertises `layout.dock` (or advertises nothing, like this build).
    pub(super) fn docking_advertised(&self) -> bool {
        self.endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == self.active_endpoint_id)
            .and_then(|endpoint| endpoint.methods.as_ref())
            .is_none_or(|methods| methods.contains("layout.dock"))
    }

    /// Pane grips are drawn and pressable.
    fn dock_grips_apply(&self) -> bool {
        self.config.mouse_capture
            && self.mode == ClientShellMode::Terminal
            && self.overlay.is_none()
            && self.popup_terminal_id.is_none()
            && !self.overview_presenting()
            && !self.mobile_layout_active()
            && self.docking_advertised()
    }

    /// A dragged tab leaving its tab row can become a dock gesture here.
    pub(super) fn tab_drag_can_dock(&self, point: (u16, u16)) -> bool {
        let Some((cols, rows)) = self.last_composed_size else {
            return false;
        };
        let layout = self.layout(cols, rows);
        self.config.mouse_capture
            && !self.overview_presenting()
            && !self.mobile_layout_active()
            && self.docking_advertised()
            && !super::contains(layout.tab_bar, point)
            && (super::contains(layout.pane_surface, point)
                || super::contains(layout.sidebar, point))
    }

    fn show_dock_hint(&mut self, text: impl Into<String>, error: bool) {
        self.dock.hint = Some(DockHint {
            text: text.into(),
            error,
            deadline: Instant::now() + DOCK_HINT_DURATION,
        });
    }

    /// The pane surface size the server plans against, as last composed.
    fn dock_area(&self) -> Option<DockArea> {
        let (cols, rows) = self.last_composed_size?;
        let surface = self.layout(cols, rows).pane_surface;
        (!surface.is_empty()).then_some(DockArea {
            width: surface.width,
            height: surface.height,
        })
    }

    /// The visible view: the focused tab's pane area, while panes are on screen.
    fn dock_view(&self) -> Option<Rect> {
        let (cols, rows) = self.last_composed_size?;
        let view = self.layout(cols, rows).pane_surface;
        (!view.is_empty() && !self.hits.panes.is_empty()).then_some(view)
    }

    fn next_dock_request_key(&mut self) -> String {
        if self.dock.session_tag.is_empty() {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default();
            self.dock.session_tag = format!("{:x}-{:x}", std::process::id(), nanos);
        }
        self.dock.next_request_key += 1;
        format!(
            "client-dock-{}-{}",
            self.dock.session_tag, self.dock.next_request_key
        )
    }

    /// Starts a gesture. Returns whether it started; refusals explain themselves in a hint.
    pub(super) fn begin_dock(
        &mut self,
        source: DockSource,
        origin: DockOrigin,
        badge: Option<String>,
        pointer: Option<(u16, u16)>,
        outcome: &mut ClientShellInput,
    ) -> bool {
        outcome.repaint = true;
        if self.overview_presenting() {
            self.show_dock_hint(
                "Docking works in the full view — switch to Full first",
                true,
            );
            return false;
        }
        if self.mode == ClientShellMode::Copy {
            self.show_dock_hint("Leave copy mode before docking", true);
            return false;
        }
        if self.mobile_layout_active() || self.popup_terminal_id.is_some() || self.popup_pending {
            return false;
        }
        if !self.docking_advertised() {
            self.show_dock_hint(
                "This server can't dock yet — update and restart it to enable docking",
                true,
            );
            return false;
        }
        if !self.endpoint_is_online(&self.active_endpoint_id) {
            let label = self.active_endpoint_label().to_owned();
            self.show_dock_hint(format!("{label} is not ready"), true);
            return false;
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        let located = match &source {
            DockSource::Pane { pane_id } => snapshot
                .panes
                .iter()
                .find(|pane| pane.pane_id == *pane_id)
                .map(|pane| (pane.workspace_id.clone(), pane.tab_id.clone())),
            DockSource::Tab { tab_id } => snapshot
                .tabs
                .iter()
                .find(|tab| tab.tab_id == *tab_id)
                .map(|tab| (tab.workspace_id.clone(), tab.tab_id.clone())),
        };
        let Some((source_workspace_id, source_tab_id)) = located else {
            return false;
        };
        if snapshot
            .tabs
            .iter()
            .any(|tab| tab.tab_id == source_tab_id && tab.zoomed)
        {
            self.show_dock_hint("Unzoom the tab before docking from it", true);
            return false;
        }
        let badge = badge.unwrap_or_else(|| dock_source_badge(snapshot, &source));
        let origin_tab_id = snapshot.focused_tab_id.clone();

        // One gesture at a time: drop everything bound to the previous pointer state.
        self.cancel_sidebar_resize(Instant::now(), Some(outcome));
        self.chrome_drag = None;
        self.tab_press = None;
        self.workspace_press = None;
        self.pane_mouse_gesture = None;
        self.word_selection_gesture = None;
        self.selection = None;
        self.stop_selection_autoscroll();
        self.selection_highlight_clear_deadline = None;
        let _ = self.clear_link_hover();
        self.mode = ClientShellMode::Terminal;
        self.navigate_workspace_id = None;
        self.dock.hover_grip = None;
        self.dock.hint = None;
        self.dock.next_gesture_id += 1;
        let placement = origin == DockOrigin::Placement;
        self.dock.gesture = Some(DockGesture {
            id: self.dock.next_gesture_id,
            source,
            source_workspace_id,
            source_tab_id,
            origin,
            badge,
            start: pointer,
            armed: !matches!(
                origin,
                DockOrigin::Drag {
                    from_tab_strip: false
                }
            ),
            pointer,
            candidate: None,
            blocked: None,
            plan: None,
            plan_in_flight: None,
            commit_when_ready: false,
            origin_tab_id,
            navigated: false,
            dwell: None,
            key_target: None,
            key_edge: DockEdge::Right,
        });
        if placement {
            let target = self.initial_key_target();
            if let Some(gesture) = self.dock.gesture.as_mut() {
                gesture.pointer = None;
                gesture.key_target = Some(target);
            }
            self.refresh_dock_candidate(outcome);
        } else if let Some(point) = pointer {
            self.update_dock_pointer(point, outcome);
        }
        true
    }

    /// Converts a tab-strip drag that left the tab row into a dock gesture.
    pub(super) fn begin_tab_strip_dock(
        &mut self,
        tab_id: String,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        self.begin_dock(
            DockSource::Tab { tab_id },
            DockOrigin::Drag {
                from_tab_strip: true,
            },
            None,
            Some(point),
            outcome,
        )
    }

    /// "Dock active view…" from a space's menu.
    pub(super) fn begin_dock_active_view(
        &mut self,
        workspace_id: &str,
        outcome: &mut ClientShellInput,
    ) {
        let Some((source, badge)) = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| active_view_source(snapshot, workspace_id))
        else {
            return;
        };
        self.begin_dock(source, DockOrigin::Placement, Some(badge), None, outcome);
    }

    /// Menu moves with a fixed destination ("Move pane to new space"): one commit, no preview.
    pub(super) fn dock_directly(
        &mut self,
        source: DockSource,
        target: DockTarget,
        label: &str,
        outcome: &mut ClientShellInput,
    ) {
        outcome.repaint = true;
        if !self.docking_advertised() {
            self.show_dock_hint(
                "This server can't dock yet — update and restart it to enable docking",
                true,
            );
            return;
        }
        let Some(badge) = self
            .snapshot
            .as_deref()
            .map(|snapshot| dock_source_badge(snapshot, &source))
        else {
            return;
        };
        let request_key = self.next_dock_request_key();
        let params = LayoutDockParams {
            source,
            target,
            edge: None,
            ratio: None,
            area: self.dock_area(),
            dry_run: false,
            expected: None,
            request_key: Some(request_key),
            focus: true,
        };
        self.push_endpoint_method_with_kind(
            Method::LayoutDock(params),
            PendingEndpointKind::DockCommit {
                label: format!("{badge} {label}"),
            },
            outcome,
        );
    }

    fn dock_candidate(
        &self,
        gesture_id: u64,
        target: DockTarget,
        edge: Option<DockEdge>,
        region: Option<Rect>,
        highlight: Option<Rect>,
        label: String,
    ) -> DockCandidate {
        let area = self
            .dock_area()
            .map(|area| (area.width, area.height))
            .unwrap_or_default();
        let focused_tab = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_tab_id.as_deref())
            .unwrap_or_default();
        let topology = self
            .pane_surface
            .as_ref()
            .map(pane_surface_topology_signature)
            .unwrap_or_default();
        let key = format!(
            "{gesture_id}|{target:?}|{edge:?}|{}x{}|{focused_tab}|{topology:x}",
            area.0, area.1
        );
        DockCandidate {
            target,
            edge,
            region,
            highlight,
            label,
            key,
        }
    }

    /// Why the visible tab cannot receive the gesture's source, if it cannot.
    fn visible_tab_blocked(&self, gesture: &DockGesture) -> Option<String> {
        let snapshot = self.snapshot.as_deref()?;
        let focused_tab = snapshot.focused_tab_id.as_deref()?;
        match &gesture.source {
            DockSource::Tab { tab_id } if tab_id == focused_tab => Some(
                "This is the tab being moved — open another tab or space, then drop".to_owned(),
            ),
            DockSource::Pane { .. }
                if gesture.source_tab_id == focused_tab
                    && tab_pane_count(snapshot, focused_tab) <= 1 =>
            {
                Some("This pane fills its tab — open another tab or space, then drop".to_owned())
            }
            _ => None,
        }
    }

    fn view_target(&self, gesture: &DockGesture, view: Rect, edge: DockEdge) -> PointerTarget {
        if let Some(reason) = self.visible_tab_blocked(gesture) {
            return PointerTarget::Blocked(reason);
        }
        let Some(tab_id) = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_tab_id.clone())
        else {
            return PointerTarget::Nothing;
        };
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::Tab { tab_id },
            Some(edge),
            Some(half(view, edge)),
            None,
            view_edge_phrase(edge).to_owned(),
        ))
    }

    fn pane_target(
        &self,
        gesture: &DockGesture,
        pane_id: &str,
        rect: Rect,
        edge: DockEdge,
    ) -> PointerTarget {
        if let Some(reason) = self.visible_tab_blocked(gesture) {
            return PointerTarget::Blocked(reason);
        }
        if matches!(&gesture.source, DockSource::Pane { pane_id: source } if source == pane_id) {
            return PointerTarget::Blocked("Drop beside another pane".to_owned());
        }
        let Some(snapshot) = self.snapshot.as_deref() else {
            return PointerTarget::Nothing;
        };
        let name = pane_display_name(snapshot, pane_id);
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::Pane {
                pane_id: pane_id.to_owned(),
            },
            Some(edge),
            Some(half(rect, edge)),
            None,
            format!("{} “{name}”", edge_phrase(edge)),
        ))
    }

    /// Would leave the source exactly where it is when it becomes its space's own new tab.
    fn already_own_tab(&self, gesture: &DockGesture, workspace_id: &str) -> Option<String> {
        if workspace_id != gesture.source_workspace_id {
            return None;
        }
        let snapshot = self.snapshot.as_deref()?;
        match gesture.source {
            DockSource::Tab { .. } => Some("Already a tab of this space".to_owned()),
            DockSource::Pane { .. } if tab_pane_count(snapshot, &gesture.source_tab_id) <= 1 => {
                Some("This pane already fills its own tab in this space".to_owned())
            }
            DockSource::Pane { .. } => None,
        }
    }

    fn new_tab_target(&self, gesture: &DockGesture, highlight: Option<Rect>) -> PointerTarget {
        let Some(workspace_id) = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_workspace_id.clone())
        else {
            return PointerTarget::Nothing;
        };
        if let Some(reason) = self.already_own_tab(gesture, &workspace_id) {
            return PointerTarget::Blocked(reason);
        }
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::NewTab {
                workspace_id: Some(workspace_id),
                label: None,
            },
            None,
            None,
            highlight,
            "into a new tab".to_owned(),
        ))
    }

    fn new_space_target(&self, gesture: &DockGesture) -> PointerTarget {
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::NewWorkspace { label: None },
            None,
            None,
            (!self.hits.new_workspace.is_empty()).then_some(self.hits.new_workspace),
            "into a new space".to_owned(),
        ))
    }

    fn tab_target(&self, gesture: &DockGesture, tab_id: &str, rect: Rect) -> PointerTarget {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return PointerTarget::Nothing;
        };
        match &gesture.source {
            DockSource::Tab { tab_id: source } if source == tab_id => {
                return PointerTarget::Blocked("This is the tab being moved".to_owned());
            }
            DockSource::Pane { .. }
                if gesture.source_tab_id == tab_id && tab_pane_count(snapshot, tab_id) <= 1 =>
            {
                return PointerTarget::Blocked("This pane already fills that tab".to_owned());
            }
            _ => {}
        }
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::Tab {
                tab_id: tab_id.to_owned(),
            },
            Some(DockEdge::Right),
            None,
            Some(rect),
            format!("onto tab “{}” (right side)", tab_label(snapshot, tab_id)),
        ))
    }

    fn space_target(&self, gesture: &DockGesture, workspace_id: &str, rect: Rect) -> PointerTarget {
        if let Some(reason) = self.already_own_tab(gesture, workspace_id) {
            return PointerTarget::Blocked(reason);
        }
        let Some(label) = self.snapshot.as_deref().and_then(|snapshot| {
            snapshot
                .workspaces
                .iter()
                .find(|workspace| workspace.workspace_id == workspace_id)
                .map(|workspace| truncated(&workspace.label, 24))
        }) else {
            return PointerTarget::Nothing;
        };
        PointerTarget::Candidate(self.dock_candidate(
            gesture.id,
            DockTarget::NewTab {
                workspace_id: Some(workspace_id.to_owned()),
                label: None,
            },
            None,
            None,
            Some(rect),
            format!("into “{label}” as a new tab"),
        ))
    }

    /// What the pointer at `point` would dock onto, and what hovering there opens.
    fn dock_pointer_target(&self, point: (u16, u16)) -> (PointerTarget, Option<DwellTarget>) {
        let (Some(gesture), Some(snapshot)) =
            (self.dock.gesture.as_ref(), self.snapshot.as_deref())
        else {
            return (PointerTarget::Nothing, None);
        };
        let focused_ws = snapshot.focused_workspace_id.as_deref();
        let focused_tab = snapshot.focused_tab_id.as_deref();
        if matches!(
            gesture.origin,
            DockOrigin::Drag {
                from_tab_strip: true
            }
        ) && focused_ws == Some(gesture.source_workspace_id.as_str())
            && !super::contains(self.hits.new_tab, point)
        {
            if let Some(index) = self.tab_drop_index_at(point) {
                return (PointerTarget::TabStrip(index), None);
            }
        }
        if super::contains(self.hits.new_tab, point) {
            return (self.new_tab_target(gesture, Some(self.hits.new_tab)), None);
        }
        if let Some((rect, tab_id)) = self
            .hits
            .tabs
            .iter()
            .find(|(rect, _)| super::contains(*rect, point))
        {
            let dwell =
                (Some(tab_id.as_str()) != focused_tab).then(|| DwellTarget::Tab(tab_id.clone()));
            return (self.tab_target(gesture, tab_id, *rect), dwell);
        }
        if super::contains(self.hits.new_workspace, point) {
            return (self.new_space_target(gesture), None);
        }
        if let Some(hit) = self
            .hits
            .workspaces
            .iter()
            .find(|hit| super::contains(hit.rect, point))
        {
            if hit.endpoint_id != self.active_endpoint_id {
                return (
                    PointerTarget::Blocked("Docking moves terminals within one server".to_owned()),
                    None,
                );
            }
            let dwell = (focused_ws != Some(hit.workspace_id.as_str()))
                .then(|| DwellTarget::Workspace(hit.workspace_id.clone()));
            return (
                self.space_target(gesture, &hit.workspace_id, hit.rect),
                dwell,
            );
        }
        let Some(view) = self
            .dock_view()
            .filter(|view| super::contains(*view, point))
        else {
            return (PointerTarget::Nothing, None);
        };
        if let Some(edge) = view_edge_band(view, point) {
            return (self.view_target(gesture, view, edge), None);
        }
        let Some(hit) = self
            .hits
            .panes
            .iter()
            .find(|hit| super::contains(hit.rect, point))
        else {
            return (PointerTarget::Nothing, None);
        };
        match pane_edge_at(hit.rect, point) {
            Some(edge) => (
                self.pane_target(gesture, &hit.pane_id, hit.rect, edge),
                None,
            ),
            None => match self.pane_target(gesture, &hit.pane_id, hit.rect, DockEdge::Right) {
                blocked @ PointerTarget::Blocked(_) => (blocked, None),
                _ => (
                    PointerTarget::Blocked("Move toward a side of this pane".to_owned()),
                    None,
                ),
            },
        }
    }

    /// Keyboard targets in visiting order: the whole view, visible panes, new tab, new space.
    fn dock_key_targets(&self) -> Vec<KeyTarget> {
        let mut panes = self.hits.panes.iter().collect::<Vec<_>>();
        panes.sort_by_key(|hit| (hit.rect.y, hit.rect.x));
        let source_pane = match self.dock.gesture.as_ref().map(|gesture| &gesture.source) {
            Some(DockSource::Pane { pane_id }) => Some(pane_id.as_str()),
            _ => None,
        };
        std::iter::once(KeyTarget::View)
            .chain(
                panes
                    .into_iter()
                    .filter(|hit| Some(hit.pane_id.as_str()) != source_pane)
                    .map(|hit| KeyTarget::Pane(hit.pane_id.clone())),
            )
            .chain([KeyTarget::NewTab, KeyTarget::NewSpace])
            .collect()
    }

    fn key_target_lookup(&self, target: &KeyTarget, edge: DockEdge) -> PointerTarget {
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return PointerTarget::Nothing;
        };
        match target {
            KeyTarget::View => match self.dock_view() {
                Some(view) => self.view_target(gesture, view, edge),
                None => PointerTarget::Nothing,
            },
            KeyTarget::Pane(pane_id) => {
                match self.hits.panes.iter().find(|hit| hit.pane_id == *pane_id) {
                    Some(hit) => self.pane_target(gesture, pane_id, hit.rect, edge),
                    None => PointerTarget::Nothing,
                }
            }
            KeyTarget::NewTab => self.new_tab_target(
                gesture,
                (!self.hits.new_tab.is_empty()).then_some(self.hits.new_tab),
            ),
            KeyTarget::NewSpace => self.new_space_target(gesture),
        }
    }

    /// The focused pane when it can receive the source, else the first target that can.
    fn initial_key_target(&self) -> KeyTarget {
        let edge = DockEdge::Right;
        let focused = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_pane_id.clone())
            .map(KeyTarget::Pane);
        focused
            .into_iter()
            .chain(self.dock_key_targets())
            .find(|target| {
                matches!(
                    self.key_target_lookup(target, edge),
                    PointerTarget::Candidate(_)
                )
            })
            .unwrap_or(KeyTarget::NewSpace)
    }

    fn set_dock_candidate(
        &mut self,
        target: PointerTarget,
        dwell: Option<DwellTarget>,
        outcome: &mut ClientShellInput,
    ) {
        let (candidate, blocked) = match target {
            PointerTarget::Candidate(candidate) => (Some(candidate), None),
            PointerTarget::Blocked(reason) => (None, Some(reason)),
            PointerTarget::TabStrip(_) | PointerTarget::Nothing => (None, None),
        };
        let now = Instant::now();
        let Some(gesture) = self.dock.gesture.as_mut() else {
            return;
        };
        match dwell {
            Some(target)
                if gesture
                    .dwell
                    .as_ref()
                    .is_some_and(|dwell| dwell.target == target) => {}
            Some(target) => {
                gesture.dwell = Some(DockDwell {
                    target,
                    due: now + DOCK_DWELL,
                })
            }
            None => gesture.dwell = None,
        }
        let changed = gesture.candidate.as_ref().map(|candidate| &candidate.key)
            != candidate.as_ref().map(|candidate| &candidate.key)
            || gesture.blocked != blocked;
        if !changed {
            return;
        }
        gesture.candidate = candidate;
        gesture.blocked = blocked;
        outcome.repaint = true;
        self.request_dock_plan(outcome);
    }

    fn update_dock_pointer(&mut self, point: (u16, u16), outcome: &mut ClientShellInput) {
        let Some(gesture) = self.dock.gesture.as_mut() else {
            return;
        };
        if gesture.commit_when_ready {
            return;
        }
        let moved = gesture.pointer != Some(point);
        gesture.pointer = Some(point);
        gesture.key_target = None;
        if !gesture.armed {
            if gesture.start == Some(point) {
                return;
            }
            gesture.armed = true;
        }
        let (target, dwell) = self.dock_pointer_target(point);
        if let PointerTarget::TabStrip(index) = target {
            self.return_dock_to_tab_strip(index, outcome);
            return;
        }
        self.set_dock_candidate(target, dwell, outcome);
        // The pointer badge follows the pointer outside the pane area.
        if moved
            && self
                .dock_view()
                .is_none_or(|view| !super::contains(view, point))
        {
            outcome.repaint = true;
        }
    }

    fn return_dock_to_tab_strip(&mut self, index: usize, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.dock.gesture.take() else {
            return;
        };
        if let DockSource::Tab { tab_id } = gesture.source {
            self.chrome_drag = Some(ClientChromeDrag::Tab {
                tab_id,
                workspace_id: gesture.source_workspace_id,
                insert_index: Some(index),
            });
        }
        outcome.repaint = true;
    }

    /// Re-resolves the target after the view changed (a space opened, panes resized).
    fn refresh_dock_candidate(&mut self, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        if gesture.commit_when_ready {
            self.request_dock_plan(outcome);
            return;
        }
        if let Some(point) = gesture.pointer.filter(|_| gesture.armed) {
            self.update_dock_pointer(point, outcome);
        } else if let Some(target) = gesture.key_target.clone() {
            let lookup = self.key_target_lookup(&target, gesture.key_edge);
            self.set_dock_candidate(lookup, None, outcome);
        }
        self.request_dock_plan(outcome);
    }

    /// Asks for a dry run of the current target unless one is known or already in flight.
    fn request_dock_plan(&mut self, outcome: &mut ClientShellInput) {
        let Some(area) = self.dock_area() else {
            return;
        };
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        let Some(candidate) = gesture.candidate.as_ref() else {
            return;
        };
        if gesture.plan_in_flight.is_some()
            || gesture
                .plan
                .as_ref()
                .is_some_and(|(key, _)| *key == candidate.key)
        {
            return;
        }
        let key = candidate.key.clone();
        let params = LayoutDockParams {
            source: gesture.source.clone(),
            target: candidate.target.clone(),
            edge: candidate.edge,
            ratio: None,
            area: Some(area),
            dry_run: true,
            expected: None,
            request_key: None,
            focus: true,
        };
        if self.push_endpoint_method_with_kind(
            Method::LayoutDock(params),
            PendingEndpointKind::DockPlan { key: key.clone() },
            outcome,
        ) {
            if let Some(gesture) = self.dock.gesture.as_mut() {
                gesture.plan_in_flight = Some(key);
            }
        } else {
            // Offline or unsupported (the notice says which): nothing can dock right now.
            self.cancel_dock(false, outcome);
        }
    }

    pub(super) fn complete_dock_plan(
        &mut self,
        key: String,
        result: Result<ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        let mut outcome = ClientShellInput::default();
        let Some(gesture) = self.dock.gesture.as_mut() else {
            return (false, Vec::new());
        };
        if gesture.plan_in_flight.as_deref() == Some(key.as_str()) {
            gesture.plan_in_flight = None;
        }
        let plan = match result {
            Ok(ResponseResult::LayoutDock { dock }) => DockPlan::Ready(dock),
            Ok(_) => DockPlan::Invalid("The server returned an unexpected answer".to_owned()),
            Err(error) => match error.code.as_deref() {
                Some("unknown_method" | "unsupported_method") => {
                    self.dock.gesture = None;
                    self.show_dock_hint(
                        "This server can't dock yet — update and restart it to enable docking",
                        true,
                    );
                    return (true, Vec::new());
                }
                _ => DockPlan::Invalid(sentence(&error.message)),
            },
        };
        let current = gesture
            .candidate
            .as_ref()
            .is_some_and(|candidate| candidate.key == key);
        gesture.plan = Some((key, plan));
        if current && gesture.commit_when_ready {
            self.commit_dock(&mut outcome);
        } else if !current {
            self.request_dock_plan(&mut outcome);
        }
        (true, outcome.actions)
    }

    /// Commits the current target's previewed plan, or arranges to once it arrives.
    fn commit_dock(&mut self, outcome: &mut ClientShellInput) {
        outcome.repaint = true;
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        let Some(candidate) = gesture.candidate.clone() else {
            self.cancel_dock(true, outcome);
            return;
        };
        let plan = gesture
            .plan
            .as_ref()
            .filter(|(key, _)| *key == candidate.key)
            .map(|(_, plan)| match plan {
                DockPlan::Ready(result) => Ok(result.expected.clone()),
                DockPlan::Invalid(message) => Err(message.clone()),
            });
        match plan {
            Some(Ok(expected)) => {
                let request_key = self.next_dock_request_key();
                let area = self.dock_area();
                let Some(gesture) = self.dock.gesture.take() else {
                    return;
                };
                let label = format!("{} {}", gesture.badge, candidate.label);
                let params = LayoutDockParams {
                    source: gesture.source.clone(),
                    target: candidate.target,
                    edge: candidate.edge,
                    ratio: None,
                    area,
                    dry_run: false,
                    expected: Some(expected),
                    request_key: Some(request_key),
                    focus: true,
                };
                if !self.push_endpoint_method_with_kind(
                    Method::LayoutDock(params),
                    PendingEndpointKind::DockCommit { label },
                    outcome,
                ) {
                    self.restore_dock_navigation(&gesture, outcome);
                }
            }
            Some(Err(message)) => {
                if let Some(gesture) = self.dock.gesture.take() {
                    self.restore_dock_navigation(&gesture, outcome);
                }
                self.show_dock_hint(format!("{message} — nothing moved"), true);
            }
            None => {
                if let Some(gesture) = self.dock.gesture.as_mut() {
                    gesture.commit_when_ready = true;
                }
                self.request_dock_plan(outcome);
            }
        }
    }

    pub(super) fn complete_dock_commit(
        &mut self,
        label: String,
        result: Result<ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        match result {
            Ok(ResponseResult::LayoutDock { dock }) if dock.changed => {
                self.show_dock_hint(format!("Docked {label}"), false);
            }
            Ok(ResponseResult::LayoutDock { .. }) => self.show_dock_hint("Nothing changed", false),
            Ok(_) => self.show_dock_hint("The server returned an unexpected answer", true),
            Err(error) => {
                let message = match error.code.as_deref() {
                    Some("layout_changed") => {
                        "The layout changed during the drag — nothing moved. Try again.".to_owned()
                    }
                    Some("unknown_method" | "unsupported_method") => {
                        "This server can't dock yet — update and restart it to enable docking"
                            .to_owned()
                    }
                    Some(
                        "invalid_params"
                        | "source_not_found"
                        | "target_not_found"
                        | "invalid_relationship"
                        | "no_change"
                        | "zoomed_tab"
                        | "unsupported_source"
                        | "worktree_parent_source"
                        | "too_small",
                    ) => format!("{} — nothing moved", sentence(&error.message)),
                    _ => sentence(&error.message),
                };
                self.show_dock_hint(message, true);
            }
        }
        (true, Vec::new())
    }

    fn restore_dock_navigation(&mut self, gesture: &DockGesture, outcome: &mut ClientShellInput) {
        if !gesture.navigated {
            return;
        }
        let Some(tab_id) = gesture.origin_tab_id.clone() else {
            return;
        };
        let restore = self.snapshot.as_deref().is_some_and(|snapshot| {
            snapshot.focused_tab_id.as_deref() != Some(tab_id.as_str())
                && snapshot.tabs.iter().any(|tab| tab.tab_id == tab_id)
        });
        if restore {
            self.push_endpoint_method(Method::TabFocus(TabTarget { tab_id }), outcome);
        }
    }

    /// Ends the gesture with nothing moved. Returns whether one was live.
    pub(super) fn cancel_dock(&mut self, announce: bool, outcome: &mut ClientShellInput) -> bool {
        let Some(gesture) = self.dock.gesture.take() else {
            return false;
        };
        self.restore_dock_navigation(&gesture, outcome);
        if announce {
            self.show_dock_hint("Docking cancelled — nothing moved", false);
        }
        outcome.repaint = true;
        true
    }

    fn release_dock(&mut self, point: (u16, u16), outcome: &mut ClientShellInput) {
        let armed = self
            .dock
            .gesture
            .as_ref()
            .is_some_and(|gesture| gesture.armed || gesture.start != Some(point));
        if !armed {
            // A click on the grip, not a drag: teach the gesture instead of docking.
            self.dock.gesture = None;
            self.show_dock_hint(
                "Drag the grip onto a side of another pane, a space, or a tab",
                false,
            );
            outcome.repaint = true;
            return;
        }
        self.update_dock_pointer(point, outcome);
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        if gesture.candidate.is_some() {
            self.commit_dock(outcome);
            return;
        }
        let reason = gesture.blocked.clone();
        if let Some(gesture) = self.dock.gesture.take() {
            self.restore_dock_navigation(&gesture, outcome);
        }
        self.show_dock_hint(
            reason.map_or_else(
                || "Nothing moved".to_owned(),
                |reason| format!("{reason} — nothing moved"),
            ),
            false,
        );
        outcome.repaint = true;
    }

    fn click_dock_placement(&mut self, point: (u16, u16), outcome: &mut ClientShellInput) {
        self.update_dock_pointer(point, outcome);
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        if gesture.candidate.is_some() {
            self.commit_dock(outcome);
        } else if gesture.blocked.is_none() {
            // A click away from every target ends the placement.
            self.cancel_dock(true, outcome);
        }
    }

    /// The pane whose grip is under `point`.
    fn dock_grip_pane_at(&self, point: (u16, u16)) -> Option<String> {
        self.hits
            .dock_grips
            .iter()
            .find(|(rect, _)| super::contains(*rect, point))
            .and_then(|(_, index)| self.hits.panes.get(*index))
            .map(|hit| hit.pane_id.clone())
    }

    fn update_dock_grip_hover(&mut self, point: (u16, u16)) -> bool {
        let hover = self.dock_grip_pane_at(point);
        let changed = hover != self.dock.hover_grip;
        self.dock.hover_grip = hover;
        changed
    }

    /// Clears grip hover when the pointer leaves the window.
    pub(super) fn clear_dock_hover(&mut self) -> bool {
        self.dock.hover_grip.take().is_some()
    }

    /// Mouse input for docking: grips when idle, everything while a gesture is live. Returns
    /// whether the event was consumed.
    pub(super) fn handle_dock_mouse(
        &mut self,
        mouse: MouseEvent,
        outcome: &mut ClientShellInput,
    ) -> bool {
        let point = (mouse.column, mouse.row);
        let Some(origin) = self.dock.gesture.as_ref().map(|gesture| gesture.origin) else {
            let grip = || self.dock_grip_pane_at(point);
            return match mouse.kind {
                MouseEventKind::Moved => {
                    outcome.repaint |= self.update_dock_grip_hover(point);
                    false
                }
                MouseEventKind::Down(MouseButton::Left) if self.dock_grips_apply() => {
                    let Some(pane_id) = grip() else {
                        return false;
                    };
                    self.begin_dock(
                        DockSource::Pane { pane_id },
                        DockOrigin::Drag {
                            from_tab_strip: false,
                        },
                        None,
                        Some(point),
                        outcome,
                    );
                    true
                }
                MouseEventKind::Down(MouseButton::Right) if self.dock_grips_apply() => {
                    let Some(pane_id) = grip() else {
                        return false;
                    };
                    self.open_pane_context_menu(pane_id, mouse.column, mouse.row);
                    outcome.repaint = true;
                    true
                }
                _ => false,
            };
        };
        if self.overlay.is_some() {
            self.cancel_dock(false, outcome);
            return false;
        }
        match (origin, mouse.kind) {
            (_, MouseEventKind::Down(MouseButton::Right | MouseButton::Middle)) => {
                self.cancel_dock(true, outcome);
            }
            (
                DockOrigin::Drag { .. },
                MouseEventKind::Drag(MouseButton::Left) | MouseEventKind::Moved,
            ) => self.update_dock_pointer(point, outcome),
            (DockOrigin::Drag { .. }, MouseEventKind::Up(MouseButton::Left)) => {
                self.release_dock(point, outcome);
            }
            (DockOrigin::Drag { .. }, MouseEventKind::Down(MouseButton::Left)) => {
                // A press during a drag means the release was lost.
                self.cancel_dock(true, outcome);
            }
            (DockOrigin::Placement, MouseEventKind::Moved | MouseEventKind::Drag(_)) => {
                self.update_dock_pointer(point, outcome);
            }
            (DockOrigin::Placement, MouseEventKind::Down(MouseButton::Left)) => {
                self.click_dock_placement(point, outcome);
            }
            _ => {}
        }
        true
    }

    fn set_dock_key_target(
        &mut self,
        target: KeyTarget,
        edge: DockEdge,
        outcome: &mut ClientShellInput,
    ) {
        if let Some(gesture) = self.dock.gesture.as_mut() {
            gesture.pointer = None;
            gesture.dwell = None;
            gesture.key_target = Some(target.clone());
            gesture.key_edge = edge;
        }
        let lookup = self.key_target_lookup(&target, edge);
        self.set_dock_candidate(lookup, None, outcome);
        outcome.repaint = true;
    }

    fn cycle_dock_key_target(&mut self, step: isize, outcome: &mut ClientShellInput) {
        let targets = self.dock_key_targets();
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        let edge = gesture.key_edge;
        let current = gesture
            .key_target
            .as_ref()
            .and_then(|target| targets.iter().position(|candidate| candidate == target));
        let len = targets.len() as isize;
        if len == 0 {
            return;
        }
        let next = match current {
            Some(index) => (index as isize + step).rem_euclid(len),
            None if step > 0 => 0,
            None => len - 1,
        };
        if let Some(target) = targets.get(next as usize).cloned() {
            self.set_dock_key_target(target, edge, outcome);
        }
    }

    fn set_dock_key_edge(&mut self, edge: DockEdge, outcome: &mut ClientShellInput) {
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        let target = match gesture.key_target.clone() {
            Some(target @ (KeyTarget::View | KeyTarget::Pane(_))) => target,
            _ => self
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.focused_pane_id.clone())
                .map(KeyTarget::Pane)
                .unwrap_or(KeyTarget::View),
        };
        self.set_dock_key_target(target, edge, outcome);
    }

    /// Keys while a gesture is live. Nothing reaches a terminal until it ends.
    pub(super) fn route_dock_key(
        &mut self,
        key: &crate::input::TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        if key.code == KeyCode::Esc {
            self.cancel_dock(true, outcome);
            return;
        }
        let placement = self
            .dock
            .gesture
            .as_ref()
            .is_some_and(|gesture| gesture.origin == DockOrigin::Placement);
        if !placement {
            return;
        }
        let plain = key.modifiers.difference(KeyModifiers::SHIFT).is_empty();
        match key.code {
            KeyCode::Left => self.set_dock_key_edge(DockEdge::Left, outcome),
            KeyCode::Right => self.set_dock_key_edge(DockEdge::Right, outcome),
            KeyCode::Up => self.set_dock_key_edge(DockEdge::Top, outcome),
            KeyCode::Down => self.set_dock_key_edge(DockEdge::Bottom, outcome),
            KeyCode::Char('h') if plain => self.set_dock_key_edge(DockEdge::Left, outcome),
            KeyCode::Char('l') if plain => self.set_dock_key_edge(DockEdge::Right, outcome),
            KeyCode::Char('k') if plain => self.set_dock_key_edge(DockEdge::Top, outcome),
            KeyCode::Char('j') if plain => self.set_dock_key_edge(DockEdge::Bottom, outcome),
            KeyCode::BackTab => self.cycle_dock_key_target(-1, outcome),
            KeyCode::Tab if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.cycle_dock_key_target(-1, outcome)
            }
            KeyCode::Tab => self.cycle_dock_key_target(1, outcome),
            KeyCode::Char('t') if plain => {
                let edge = self
                    .dock
                    .gesture
                    .as_ref()
                    .map_or(DockEdge::Right, |gesture| gesture.key_edge);
                self.set_dock_key_target(KeyTarget::NewTab, edge, outcome);
            }
            KeyCode::Char('n') if plain => {
                let edge = self
                    .dock
                    .gesture
                    .as_ref()
                    .map_or(DockEdge::Right, |gesture| gesture.key_edge);
                self.set_dock_key_target(KeyTarget::NewSpace, edge, outcome);
            }
            KeyCode::Enter => {
                let has_target = self
                    .dock
                    .gesture
                    .as_ref()
                    .is_some_and(|gesture| gesture.candidate.is_some());
                if has_target {
                    self.commit_dock(outcome);
                } else {
                    self.show_dock_hint("Pick a target first: Tab cycles through them", true);
                    outcome.repaint = true;
                }
            }
            _ => {}
        }
    }

    /// Committed text during a gesture: single characters act as placement keys.
    pub(super) fn route_dock_text(&mut self, text: &str, outcome: &mut ClientShellInput) {
        let mut chars = text.chars();
        if let (Some(character), None) = (chars.next(), chars.next()) {
            let key =
                crate::input::TerminalKey::new(KeyCode::Char(character), KeyModifiers::empty());
            self.route_dock_key(&key, outcome);
        }
    }

    /// Expires the hint, opens hovered spaces and tabs, follows layout changes, and ends a
    /// gesture whose source or context disappeared.
    pub(crate) fn tick_docking(&mut self, now: Instant, outcome: &mut ClientShellInput) {
        if self
            .dock
            .hint
            .as_ref()
            .is_some_and(|hint| now >= hint.deadline)
        {
            self.dock.hint = None;
            outcome.repaint = true;
        }
        let Some(gesture) = self.dock.gesture.as_ref() else {
            return;
        };
        let source_alive = self
            .snapshot
            .as_deref()
            .is_some_and(|snapshot| match &gesture.source {
                DockSource::Pane { pane_id } => {
                    snapshot.panes.iter().any(|pane| pane.pane_id == *pane_id)
                }
                DockSource::Tab { tab_id } => snapshot.tabs.iter().any(|tab| tab.tab_id == *tab_id),
            });
        if !source_alive {
            let badge = sentence(&gesture.badge);
            self.dock.gesture = None;
            self.show_dock_hint(format!("{badge} closed — nothing moved"), true);
            outcome.repaint = true;
            return;
        }
        if self.overlay.is_some()
            || self.overview_presenting()
            || self.mobile_layout_active()
            || self.popup_terminal_id.is_some()
            || !self.endpoint_is_online(&self.active_endpoint_id)
        {
            self.cancel_dock(false, outcome);
            return;
        }
        let due = gesture
            .dwell
            .as_ref()
            .filter(|dwell| now >= dwell.due)
            .map(|dwell| dwell.target.clone());
        if let Some(target) = due {
            if let Some(gesture) = self.dock.gesture.as_mut() {
                gesture.dwell = None;
                gesture.navigated = true;
            }
            let method = match target {
                DwellTarget::Workspace(workspace_id) => {
                    Method::WorkspaceFocus(WorkspaceTarget { workspace_id })
                }
                DwellTarget::Tab(tab_id) => Method::TabFocus(TabTarget { tab_id }),
            };
            self.push_endpoint_method(method, outcome);
            outcome.repaint = true;
        }
        self.refresh_dock_candidate(outcome);
    }

    /// Draws ` ⠿ ` grips over plain top-border cells of panes and returns their hit rects.
    pub(super) fn render_dock_grips(
        &self,
        frame: &mut FrameData,
        occlusion: &mut crate::kitty_graphics::surface::Occlusion,
    ) -> Vec<(Rect, usize)> {
        if self.dock.gesture.is_some() || !self.dock_grips_apply() {
            return Vec::new();
        }
        let palette = &self.config.palette;
        let width = usize::from(frame.width);
        let mut grips = Vec::new();
        for (pane_index, hit) in self.hits.panes.iter().enumerate() {
            let Some(rect) = grip_rect(hit).filter(|rect| cells_are_border_line(frame, *rect))
            else {
                continue;
            };
            let hovered = self.dock.hover_grip.as_deref() == Some(hit.pane_id.as_str());
            let fg = if hovered {
                panel_contrast_fg(palette)
            } else {
                palette.accent
            };
            for (offset, symbol) in [" ", GRIP_SYMBOL, " "].into_iter().enumerate() {
                let index = usize::from(rect.y) * width + usize::from(rect.x) + offset;
                if let Some(cell) = frame.cells.get_mut(index) {
                    cell.symbol.clear();
                    cell.symbol.push_str(symbol);
                    cell.fg = crate::protocol::color_to_u32(fg);
                    if hovered {
                        cell.bg = crate::protocol::color_to_u32(palette.accent);
                    }
                    cell.modifier = Modifier::BOLD.bits();
                    cell.skip = false;
                    cell.hyperlink = None;
                }
            }
            occlusion.cover(rect);
            grips.push((rect, pane_index));
        }
        grips
    }

    pub(super) fn dock_overlay_visible(&self) -> bool {
        self.dock.gesture.is_some()
            || self.dock.hint.is_some()
            || (self.dock.hover_grip.is_some() && !self.hits.dock_grips.is_empty())
    }

    /// Draws the live preview, target highlight, status, and hints. Returns covered rects.
    pub(super) fn render_dock_overlay(
        &self,
        buffer: &mut Buffer,
        layout: ClientShellLayout,
    ) -> Vec<Rect> {
        let palette = &self.config.palette;
        let view = layout.pane_surface;
        let mut covered = Vec::new();
        let Some(gesture) = self.dock.gesture.as_ref() else {
            if let Some((grip, _)) = self.dock.hover_grip.as_deref().and_then(|pane_id| {
                self.hits.dock_grips.iter().find(|(_, index)| {
                    self.hits
                        .panes
                        .get(*index)
                        .is_some_and(|hit| hit.pane_id == pane_id)
                })
            }) {
                let text = format!(" {HOVER_HINT} ");
                let width = display_width(&text).min(grip.x.saturating_sub(view.x));
                let rect = Rect::new(grip.x.saturating_sub(width), grip.y, width, 1);
                let style = badge_style(BadgeTone::Accent, palette);
                buffer.set_style(rect, style);
                put_text(buffer, rect.x, rect.y, rect.width, &text, style);
                covered.push(rect);
            }
            if let Some(hint) = self.dock.hint.as_ref() {
                let tone = if hint.error {
                    BadgeTone::Error
                } else {
                    BadgeTone::Accent
                };
                covered.push(render_centered_badge(
                    buffer,
                    view,
                    view.bottom().saturating_sub(1),
                    &hint.text,
                    tone,
                    palette,
                ));
            }
            return covered;
        };
        let snapshot = self.snapshot.as_deref();
        let plan = gesture.candidate.as_ref().and_then(|candidate| {
            gesture
                .plan
                .as_ref()
                .filter(|(key, _)| *key == candidate.key)
                .map(|(_, plan)| plan)
        });
        let invalid = matches!(plan, Some(DockPlan::Invalid(_)));
        match (gesture.candidate.as_ref(), plan) {
            (Some(_), Some(DockPlan::Ready(result))) => {
                buffer.set_style(
                    view,
                    Style::default()
                        .fg(palette.overlay0)
                        .add_modifier(Modifier::DIM),
                );
                for pane in &result.panes {
                    let rect = Rect::new(
                        view.x.saturating_add(pane.rect.x),
                        view.y.saturating_add(pane.rect.y),
                        pane.rect.width,
                        pane.rect.height,
                    )
                    .intersection(view);
                    if rect.is_empty() {
                        continue;
                    }
                    let name = snapshot
                        .map(|snapshot| pane_display_name(snapshot, &pane.pane_id))
                        .unwrap_or_else(|| "terminal".to_owned());
                    // Labels sit in the tile's middle row, clear of the status on the top row.
                    let label_row = rect.y + rect.height / 2;
                    if pane.moved {
                        let style = Style::default()
                            .fg(palette.accent)
                            .bg(palette.surface1)
                            .add_modifier(Modifier::BOLD);
                        fill_rect(buffer, rect, style);
                        draw_box(buffer, rect, style, None);
                        render_centered_badge(
                            buffer,
                            rect,
                            label_row,
                            &format!("{GRIP_SYMBOL} {name}"),
                            BadgeTone::Accent,
                            palette,
                        );
                    } else {
                        let style = Style::default().fg(palette.overlay1);
                        draw_box(buffer, rect, style, None);
                        let width = display_width(&name).min(rect.width.saturating_sub(2));
                        put_text(
                            buffer,
                            rect.x + (rect.width.saturating_sub(width)) / 2,
                            label_row,
                            width,
                            &name,
                            style,
                        );
                    }
                }
                covered.push(view);
            }
            (Some(candidate), _) => {
                if let Some(region) = candidate.region {
                    let (style, title) = if invalid {
                        (
                            Style::default()
                                .fg(palette.red)
                                .add_modifier(Modifier::BOLD),
                            None,
                        )
                    } else {
                        (Style::default().fg(palette.accent), Some("…"))
                    };
                    draw_box(buffer, region, style, title);
                    covered.push(region);
                }
            }
            (None, _) => {}
        }
        if let Some(highlight) = gesture
            .candidate
            .as_ref()
            .and_then(|candidate| candidate.highlight)
        {
            let tone = if invalid {
                BadgeTone::Error
            } else {
                BadgeTone::Accent
            };
            buffer.set_style(highlight, badge_style(tone, palette));
            covered.push(highlight);
        }
        let (status, tone) = match (gesture.candidate.as_ref(), plan) {
            (Some(_), Some(DockPlan::Invalid(message))) => (message.clone(), BadgeTone::Error),
            (Some(candidate), Some(DockPlan::Ready(_))) => (
                format!("Dock {} {}", gesture.badge, candidate.label),
                BadgeTone::Accent,
            ),
            (Some(candidate), None) => (
                format!("Dock {} {} …", gesture.badge, candidate.label),
                BadgeTone::Accent,
            ),
            (None, _) => match gesture.blocked.as_ref() {
                Some(reason) => (reason.clone(), BadgeTone::Quiet),
                None => (
                    format!(
                        "Dock {} — drop on a side of a pane, a space, or a tab",
                        gesture.badge
                    ),
                    BadgeTone::Quiet,
                ),
            },
        };
        covered.push(render_centered_badge(
            buffer, view, view.y, &status, tone, palette,
        ));
        let help = match gesture.origin {
            DockOrigin::Drag { .. } => DRAG_HELP,
            DockOrigin::Placement => PLACEMENT_HELP,
        };
        covered.push(render_centered_badge(
            buffer,
            view,
            view.bottom().saturating_sub(1),
            help,
            BadgeTone::Quiet,
            palette,
        ));
        if let Some(point) = gesture
            .pointer
            .filter(|point| !super::contains(view, *point))
        {
            covered.push(super::sidebar_resize::render_sidebar_badge(
                buffer,
                buffer.area,
                point.0.saturating_add(2),
                point.1,
                &format!("{GRIP_SYMBOL} {}", gesture.badge),
                palette,
            ));
        }
        covered
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_sides_follow_the_nearest_edge_and_the_middle_docks_nowhere() {
        let rect = Rect::new(10, 5, 40, 20);
        assert_eq!(pane_edge_at(rect, (11, 15)), Some(DockEdge::Left));
        assert_eq!(pane_edge_at(rect, (48, 15)), Some(DockEdge::Right));
        assert_eq!(pane_edge_at(rect, (30, 5)), Some(DockEdge::Top));
        assert_eq!(pane_edge_at(rect, (30, 24)), Some(DockEdge::Bottom));
        assert_eq!(pane_edge_at(rect, (30, 15)), None);
    }

    #[test]
    fn view_bands_cover_only_the_outer_cells() {
        let view = Rect::new(20, 1, 80, 20);
        assert_eq!(view_edge_band(view, (20, 10)), Some(DockEdge::Left));
        assert_eq!(view_edge_band(view, (21, 10)), Some(DockEdge::Left));
        assert_eq!(view_edge_band(view, (22, 10)), None);
        assert_eq!(view_edge_band(view, (99, 10)), Some(DockEdge::Right));
        assert_eq!(view_edge_band(view, (50, 1)), Some(DockEdge::Top));
        assert_eq!(view_edge_band(view, (50, 20)), Some(DockEdge::Bottom));
    }

    #[test]
    fn halves_split_toward_the_chosen_side() {
        let rect = Rect::new(0, 0, 40, 10);
        assert_eq!(half(rect, DockEdge::Left), Rect::new(0, 0, 20, 10));
        assert_eq!(half(rect, DockEdge::Right), Rect::new(20, 0, 20, 10));
        assert_eq!(half(rect, DockEdge::Top), Rect::new(0, 0, 40, 5));
        assert_eq!(half(rect, DockEdge::Bottom), Rect::new(0, 5, 40, 5));
    }

    #[test]
    fn server_messages_read_as_sentences() {
        assert_eq!(sentence("not enough room"), "Not enough room");
        assert_eq!(sentence(""), "");
        assert_eq!(truncated("abcdef", 4), "abc…");
        assert_eq!(truncated("abc", 4), "abc");
    }
}
