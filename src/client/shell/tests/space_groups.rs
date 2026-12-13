//! Named sidebar groups: projection, collapse, drag targets, menus, persistence, and the
//! guarantee that organizing never asks the server to close, restart, or refocus anything.

use super::super::space_groups::{
    SpaceGroup, SpaceGroupColor, SpaceGroupDrop, SpaceGroupKind, GROUP_PEEK_DWELL,
};
use super::*;
use crate::api::schema::Method;
use crate::client::endpoint::ProfileId;
use std::time::{Duration, Instant};

const COLS: u16 = 120;
const ROWS: u16 = 30;

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> RawInputEvent {
    RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })
}

fn five_spaces() -> ClientShellSnapshot {
    let mut snapshot = snapshot();
    let template = snapshot.workspaces[0].clone();
    snapshot.workspaces = [
        ("ws_1", "api", AgentStatus::Idle),
        ("ws_2", "worker", AgentStatus::Working),
        ("ws_3", "web", AgentStatus::Blocked),
        ("ws_4", "notes", AgentStatus::Idle),
        ("ws_5", "scratch", AgentStatus::Done),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (id, label, agent_status))| ClientShellWorkspace {
        workspace_id: id.into(),
        number: index + 1,
        label: label.into(),
        branch: None,
        focused: index == 0,
        agent_status,
        ..template.clone()
    })
    .collect();
    snapshot
}

fn group(id: &str, name: &str, members: &[&str]) -> SpaceGroup {
    SpaceGroup {
        id: id.into(),
        name: name.into(),
        collapsed: false,
        members: members.iter().map(|member| (*member).to_owned()).collect(),
        color: None,
        kind: SpaceGroupKind::Group,
    }
}

fn section(id: &str, name: &str, members: &[&str]) -> SpaceGroup {
    SpaceGroup {
        kind: SpaceGroupKind::Section,
        ..group(id, name, members)
    }
}

fn state_with(snapshot: ClientShellSnapshot, groups: Vec<SpaceGroup>) -> ClientShellState {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state
        .space_groups
        .by_endpoint
        .insert(ClientEndpointId::Local, groups);
    state.set_snapshot(Box::new(snapshot));
    state.set_pane_surface(surface());
    state.compose(COLS, ROWS).expect("grouped sidebar");
    state
}

fn grouped_state(groups: Vec<SpaceGroup>) -> ClientShellState {
    state_with(five_spaces(), groups)
}

/// Sidebar rows top to bottom: `#id` for group headers, workspace IDs for spaces.
fn sidebar_order(state: &ClientShellState) -> Vec<String> {
    let mut rows = state
        .hits
        .space_groups
        .iter()
        .map(|hit| (hit.rect.y, format!("#{}", hit.group_id)))
        .chain(
            state
                .hits
                .workspaces
                .iter()
                .map(|hit| (hit.rect.y, hit.workspace_id.clone())),
        )
        .collect::<Vec<_>>();
    rows.sort();
    rows.into_iter().map(|(_, row)| row).collect()
}

fn header(state: &ClientShellState, group_id: &str) -> Rect {
    state
        .hits
        .space_groups
        .iter()
        .find(|hit| hit.group_id == group_id)
        .expect("group header")
        .rect
}

fn space(state: &ClientShellState, workspace_id: &str) -> Rect {
    state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.workspace_id == workspace_id)
        .expect("space row")
        .rect
}

fn groups(state: &ClientShellState) -> &[SpaceGroup] {
    state.space_groups_for(&ClientEndpointId::Local)
}

fn members(state: &ClientShellState, group_id: &str) -> Vec<String> {
    groups(state)
        .iter()
        .find(|group| group.id == group_id)
        .map(|group| group.members.clone())
        .unwrap_or_default()
}

fn moves(outcome: &ClientShellInput) -> Vec<(String, usize)> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => match &request.method {
                Method::WorkspaceMove(params) => {
                    Some((params.workspace_id.clone(), params.insert_index))
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn server_requests(outcome: &ClientShellInput) -> usize {
    outcome
        .actions
        .iter()
        .filter(|action| matches!(action, ClientShellAction::Endpoint { .. }))
        .count()
}

fn menu_actions(state: &ClientShellState) -> Vec<ClientContextMenuAction> {
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("context menu");
    };
    menu.items().iter().map(|item| item.action).collect()
}

fn menu_labels(state: &ClientShellState) -> Vec<String> {
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("context menu");
    };
    menu.items()
        .iter()
        .map(|item| item.label.to_string())
        .collect()
}

fn activate(state: &mut ClientShellState, action: ClientContextMenuAction) -> ClientShellInput {
    let index = menu_actions(state)
        .iter()
        .position(|candidate| *candidate == action)
        .unwrap_or_else(|| panic!("menu entry {action:?}"));
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(index, &mut outcome);
    outcome
}

fn type_name(state: &mut ClientShellState, title: &str, name: &str) -> ClientShellInput {
    let Some(ClientShellOverlay::Rename(rename)) = state.overlay.as_mut() else {
        panic!("name prompt");
    };
    assert_eq!(rename.title, title);
    rename.input = TextEditor::new(name, false);
    let mut outcome = ClientShellInput::default();
    state.save_rename_overlay(&mut outcome);
    outcome
}

fn press_and_release(state: &mut ClientShellState, at: (u16, u16)) -> usize {
    let down = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        at.0,
        at.1,
    )]);
    let up = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        at.0,
        at.1,
    )]);
    state.compose(COLS, ROWS).expect("frame after click");
    server_requests(&down) + server_requests(&up)
}

fn start_space_drag(state: &mut ClientShellState, workspace_id: &str, to: (u16, u16)) {
    let source = space(state, workspace_id);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        source.x + 4,
        source.y,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        to.0,
        to.1,
    )]);
}

fn release(state: &mut ClientShellState, at: (u16, u16)) -> ClientShellInput {
    let outcome = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        at.0,
        at.1,
    )]);
    state.compose(COLS, ROWS).expect("frame after drop");
    outcome
}

fn group_drop(state: &ClientShellState) -> Option<SpaceGroupDrop> {
    match &state.chrome_drag {
        Some(ClientChromeDrag::Workspace { group, .. }) => group.clone(),
        _ => None,
    }
}

#[test]
fn groups_lead_the_sidebar_and_collapse_without_touching_spaces() {
    let mut state = grouped_state(vec![
        group("g1", "Backend", &["ws_1", "ws_2"]),
        group("g2", "Frontend", &["ws_3"]),
    ]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "#g2", "ws_3", "ws_4", "ws_5"]
    );
    let frame = state.compose(COLS, ROWS).expect("grouped frame");
    let rows = frame_rows(&frame);
    let backend = header(&state, "g1");
    assert!(rows[backend.y as usize].contains("▾ Backend"));
    let body = state.hits.workspace_body;
    let (member_x, _) = cell_symbol_position(&frame, body, "worker");
    let (root_x, _) = cell_symbol_position(&frame, body, "notes");
    assert_eq!(member_x, root_x + 2, "group members sit under their header");

    // A click on a header collapses it: its space hides and nothing reaches the server.
    let frontend = header(&state, "g2");
    assert_eq!(
        press_and_release(&mut state, (frontend.x + 6, frontend.y)),
        0
    );
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "#g2", "ws_4", "ws_5"]
    );
    let frame = state.compose(COLS, ROWS).expect("collapsed frame");
    let row = &frame_rows(&frame)[header(&state, "g2").y as usize];
    assert!(row.contains("▸ Frontend"));
    let blocked = status_icon(AgentStatus::Blocked, state.config.status_indicators);
    assert!(
        row.contains(&format!("{blocked} 1")),
        "a collapsed group keeps its most urgent status and member count: {row:?}"
    );

    // Collapsing the group that holds the focused space keeps that space in view.
    let backend = header(&state, "g1");
    assert_eq!(press_and_release(&mut state, (backend.x + 6, backend.y)), 0);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "#g2", "ws_4", "ws_5"]
    );
    assert!(groups(&state).iter().all(|group| group.collapsed));
    assert_eq!(
        state
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_workspace_id.as_deref()),
        Some("ws_1")
    );

    // Expanding restores the members.
    let frontend = header(&state, "g2");
    assert_eq!(
        press_and_release(&mut state, (frontend.x + 6, frontend.y)),
        0
    );
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "#g2", "ws_3", "ws_4", "ws_5"]
    );
}

#[test]
fn dropping_a_space_on_a_header_joins_the_group_and_keeps_its_place() {
    let mut state = grouped_state(vec![group("g1", "Backend", &["ws_1"])]);
    let target = header(&state, "g1");
    start_space_drag(&mut state, "ws_4", (target.x + 4, target.y));
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Into {
            group_id: "g1".into()
        })
    );
    let frame = state.compose(COLS, ROWS).expect("hover frame");
    assert!(frame_rows(&frame)[target.y as usize].contains("move into"));

    let outcome = release(&mut state, (target.x + 4, target.y));
    assert_eq!(
        server_requests(&outcome),
        0,
        "joining keeps the shared order"
    );
    assert_eq!(members(&state, "g1"), ["ws_1", "ws_4"]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_4", "ws_2", "ws_3", "ws_5"]
    );
}

#[test]
fn dropping_between_members_joins_and_uses_the_shared_move() {
    let mut state = grouped_state(vec![group("g1", "Backend", &["ws_1", "ws_2", "ws_3"])]);
    let worker = space(&state, "ws_2");
    start_space_drag(&mut state, "ws_5", (worker.x + 4, worker.y));
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Within {
            group_id: "g1".into(),
            before: Some("ws_2".into()),
        })
    );
    // The insertion line starts inside the group.
    let frame = state.compose(COLS, ROWS).expect("insertion frame");
    let body = state.hits.workspace_body;
    let line = (worker.y - 1) as usize * frame.width as usize;
    assert_ne!(frame.cells[line + body.x as usize].symbol, "─");
    assert_eq!(frame.cells[line + body.x as usize + 2].symbol, "─");

    let outcome = release(&mut state, (worker.x + 4, worker.y));
    assert_eq!(members(&state, "g1"), ["ws_1", "ws_2", "ws_3", "ws_5"]);
    assert_eq!(moves(&outcome), [("ws_5".to_owned(), 1)]);
}

#[test]
fn dropping_among_root_spaces_or_below_the_list_leaves_the_group() {
    let mut state = grouped_state(vec![group("g1", "Backend", &["ws_1", "ws_2"])]);
    let notes = space(&state, "ws_4");
    start_space_drag(&mut state, "ws_2", (notes.x + 4, notes.y));
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Root {
            before: Some("ws_4".into())
        })
    );
    let outcome = release(&mut state, (notes.x + 4, notes.y));
    assert_eq!(members(&state, "g1"), ["ws_1"]);
    assert_eq!(moves(&outcome), [("ws_2".to_owned(), 3)]);

    // With every space grouped, the empty area under the list is still the root.
    let mut state = grouped_state(vec![group(
        "g1",
        "All",
        &["ws_1", "ws_2", "ws_3", "ws_4", "ws_5"],
    )]);
    let last = space(&state, "ws_5");
    let below = (last.x + 4, last.bottom() + 2);
    start_space_drag(&mut state, "ws_3", below);
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Root { before: None })
    );
    let outcome = release(&mut state, below);
    assert_eq!(members(&state, "g1"), ["ws_1", "ws_2", "ws_4", "ws_5"]);
    assert_eq!(moves(&outcome), [("ws_3".to_owned(), 5)]);
}

#[test]
fn hovering_a_collapsed_group_opens_it_only_until_the_drag_ends() {
    let mut collapsed = group("g1", "Backend", &["ws_2", "ws_3"]);
    collapsed.collapsed = true;
    let mut state = grouped_state(vec![collapsed]);
    assert_eq!(sidebar_order(&state), ["#g1", "ws_1", "ws_4", "ws_5"]);
    let target = header(&state, "g1");
    let hover = (target.x + 4, target.y);

    start_space_drag(&mut state, "ws_4", hover);
    assert!(state.space_groups.next_deadline().is_some());
    let mut outcome = ClientShellInput::default();
    state.tick_space_groups(Instant::now(), &mut outcome);
    state.compose(COLS, ROWS).expect("before the dwell");
    assert_eq!(sidebar_order(&state), ["#g1", "ws_1", "ws_4", "ws_5"]);
    state.tick_space_groups(
        Instant::now() + GROUP_PEEK_DWELL + Duration::from_millis(5),
        &mut outcome,
    );
    assert!(outcome.repaint);
    state.compose(COLS, ROWS).expect("opened by hovering");
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_2", "ws_3", "ws_1", "ws_4", "ws_5"]
    );

    // Dropping elsewhere closes it again; nothing records it as expanded.
    let last = space(&state, "ws_5");
    let below = (last.x + 4, last.bottom() + 2);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        below.0,
        below.1,
    )]);
    release(&mut state, below);
    assert!(groups(&state)[0].collapsed);
    assert!(state.space_groups.peeked.is_empty());
    assert_eq!(sidebar_order(&state), ["#g1", "ws_1", "ws_4", "ws_5"]);

    // Dropping into the opened group keeps it open.
    start_space_drag(&mut state, "ws_4", hover);
    state.tick_space_groups(
        Instant::now() + GROUP_PEEK_DWELL + Duration::from_millis(5),
        &mut ClientShellInput::default(),
    );
    state.compose(COLS, ROWS).expect("opened again");
    let web = space(&state, "ws_3");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        web.x + 4,
        web.y,
    )]);
    let outcome = release(&mut state, (web.x + 4, web.y));
    assert!(!groups(&state)[0].collapsed);
    assert_eq!(members(&state, "g1"), ["ws_2", "ws_3", "ws_4"]);
    assert_eq!(moves(&outcome), [("ws_4".to_owned(), 2)]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_2", "ws_3", "ws_4", "ws_1", "ws_5"]
    );
}

#[test]
fn menus_create_rename_fill_and_dissolve_groups_without_server_requests() {
    let mut state = grouped_state(Vec::new());
    let mut requests = 0;

    let notes = space(&state, "ws_4");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        notes.x + 4,
        notes.y,
    )]);
    let actions = menu_actions(&state);
    assert!(actions.contains(&ClientContextMenuAction::MoveToSpaceGroupMenu));
    assert!(actions.contains(&ClientContextMenuAction::MoveSpaceUp));
    assert!(actions.contains(&ClientContextMenuAction::MoveSpaceDown));
    assert!(!actions.contains(&ClientContextMenuAction::RemoveFromSpaceGroup));
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::MoveToSpaceGroupMenu,
    ));
    assert_eq!(menu_labels(&state), ["New group…", "New section…"]);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::NewSpaceGroup,
    ));
    let Some(ClientShellOverlay::Rename(prompt)) = state.overlay.as_ref() else {
        panic!("new group prompt");
    };
    assert_eq!(prompt.input.trim(), "Group 1");
    requests += server_requests(&type_name(&mut state, "new group", "Docs"));
    state.compose(COLS, ROWS).expect("created group");
    assert_eq!(groups(&state)[0].name, "Docs");
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_4", "ws_1", "ws_2", "ws_3", "ws_5"]
    );

    let docs = header(&state, "g1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        docs.x + 4,
        docs.y,
    )]);
    assert_eq!(
        menu_labels(&state),
        [
            "New space here",
            "Rename group…",
            "Collapse group",
            "Header color…",
            "New section above…",
            "Dissolve group (keeps spaces)"
        ]
    );
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::RenameSpaceGroup,
    ));
    requests += server_requests(&type_name(&mut state, "rename group", "  Notes \t"));
    assert_eq!(groups(&state)[0].name, "Notes");

    state.open_workspace_context_menu("ws_5".into(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::MoveToSpaceGroupMenu,
    ));
    assert_eq!(menu_labels(&state), ["Notes", "New group…", "New section…"]);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::MoveToSpaceGroup(0),
    ));
    assert_eq!(members(&state, "g1"), ["ws_4", "ws_5"]);

    state.open_workspace_context_menu("ws_5".into(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::RemoveFromSpaceGroup,
    ));
    assert_eq!(members(&state, "g1"), ["ws_4"]);

    let snapshot_before = state.snapshot.as_deref().cloned().expect("snapshot");
    state.open_space_group_context_menu(ClientEndpointId::Local, "g1".into(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::DissolveSpaceGroup,
    ));
    state.compose(COLS, ROWS).expect("dissolved");
    assert!(groups(&state).is_empty());
    assert_eq!(
        sidebar_order(&state),
        ["ws_1", "ws_2", "ws_3", "ws_4", "ws_5"]
    );
    assert_eq!(requests, 0, "organizing never sends a server request");
    assert_eq!(
        state
            .snapshot
            .as_deref()
            .map(|snapshot| snapshot.workspaces.len()),
        Some(snapshot_before.workspaces.len()),
    );
}

#[test]
fn move_up_and_down_step_within_the_group_through_shared_moves() {
    let mut state = grouped_state(vec![group("g1", "Backend", &["ws_2", "ws_4"])]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_2", "ws_4", "ws_1", "ws_3", "ws_5"]
    );

    state.open_workspace_context_menu("ws_4".into(), 0, 0);
    let actions = menu_actions(&state);
    assert!(actions.contains(&ClientContextMenuAction::MoveSpaceUp));
    assert!(!actions.contains(&ClientContextMenuAction::MoveSpaceDown));
    let outcome = activate(&mut state, ClientContextMenuAction::MoveSpaceUp);
    assert_eq!(moves(&outcome), [("ws_4".to_owned(), 1)]);

    // The last member steps past ws_4 by landing before the next independent space.
    state.open_workspace_context_menu("ws_2".into(), 0, 0);
    let outcome = activate(&mut state, ClientContextMenuAction::MoveSpaceDown);
    assert_eq!(moves(&outcome), [("ws_2".to_owned(), 4)]);

    // Root spaces step among root spaces only.
    state.open_workspace_context_menu("ws_1".into(), 0, 0);
    let actions = menu_actions(&state);
    assert!(!actions.contains(&ClientContextMenuAction::MoveSpaceUp));
    let outcome = activate(&mut state, ClientContextMenuAction::MoveSpaceDown);
    assert_eq!(moves(&outcome), [("ws_1".to_owned(), 4)]);
}

#[test]
fn worktree_families_join_and_leave_groups_together() {
    let mut family = five_spaces();
    for (index, linked) in [(0, false), (1, true)] {
        family.workspaces[index].worktree = Some(ClientShellWorktree {
            key: "repo".into(),
            label: "repo".into(),
            is_linked_worktree: linked,
        });
    }
    let mut state = state_with(family, vec![group("g1", "Repos", &[])]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "ws_3", "ws_4", "ws_5"]
    );

    // Moving the linked worktree brings its whole family.
    state.open_workspace_context_menu("ws_2".into(), 0, 0);
    let actions = menu_actions(&state);
    assert!(!actions.contains(&ClientContextMenuAction::MoveSpaceUp));
    assert!(!actions.contains(&ClientContextMenuAction::MoveSpaceDown));
    activate(&mut state, ClientContextMenuAction::MoveToSpaceGroupMenu);
    activate(&mut state, ClientContextMenuAction::MoveToSpaceGroup(0));
    state.compose(COLS, ROWS).expect("family in group");
    let mut joined = members(&state, "g1");
    joined.sort();
    assert_eq!(joined, ["ws_1", "ws_2"]);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "ws_3", "ws_4", "ws_5"]
    );
    let parent = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.workspace_id == "ws_1")
        .expect("family parent");
    assert!(
        parent.group_toggle.is_some(),
        "the family keeps its own collapse"
    );
    assert_eq!(parent.space_group.as_deref(), Some("g1"));

    // Removing the parent takes the child along.
    assert!(state.assign_space_group(&ClientEndpointId::Local, "ws_1", None));
    assert!(members(&state, "g1").is_empty());
}

#[test]
fn dragging_a_group_header_reorders_groups_locally() {
    let mut state = grouped_state(vec![
        group("g1", "One", &["ws_2"]),
        group("g2", "Two", &["ws_3"]),
        group("g3", "Three", &["ws_4"]),
    ]);
    let three = header(&state, "g3");
    let one = header(&state, "g1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        three.x + 4,
        three.y,
    )]);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        one.x + 4,
        one.y,
    )]);
    assert!(drag.repaint);
    assert_eq!(
        state
            .space_groups
            .drag
            .as_ref()
            .and_then(|drag| drag.target),
        Some((0, one.y - 1))
    );
    let frame = state.compose(COLS, ROWS).expect("reorder frame");
    let line = (one.y - 1) as usize * frame.width as usize;
    assert_eq!(
        frame.cells[line + state.hits.workspace_body.x as usize].symbol,
        "─"
    );
    let outcome = release(&mut state, (one.x + 4, one.y));
    assert_eq!(server_requests(&outcome), 0);
    let order = groups(&state)
        .iter()
        .map(|group| group.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["g3", "g1", "g2"]);
    assert!(
        groups(&state).iter().all(|group| !group.collapsed),
        "a drag is not a click"
    );

    // Right-click cancels a reorder in progress.
    let one = header(&state, "g1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        one.x + 4,
        one.y,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        one.x + 4,
        one.y + 6,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        one.x + 4,
        one.y + 6,
    )]);
    assert!(state.space_groups.drag.is_none());
    release(&mut state, (one.x + 4, one.y + 6));
    let order = groups(&state)
        .iter()
        .map(|group| group.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["g3", "g1", "g2"]);

    // The menu offers the same reordering.
    state.open_space_group_context_menu(ClientEndpointId::Local, "g3".into(), 0, 0);
    assert!(!menu_actions(&state).contains(&ClientContextMenuAction::MoveSpaceGroupUp));
    activate(&mut state, ClientContextMenuAction::MoveSpaceGroupDown);
    let order = groups(&state)
        .iter()
        .map(|group| group.id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["g1", "g3", "g2"]);
}

#[test]
fn keyboard_navigation_follows_the_grouped_sidebar() {
    let mut done = group("g2", "Done", &["ws_5"]);
    done.collapsed = true;
    let mut state = grouped_state(vec![group("g1", "Web", &["ws_3"]), done]);
    let order = |state: &ClientShellState| {
        let snapshot = state.snapshot.as_deref().expect("snapshot");
        state
            .navigation_workspace_entries(snapshot)
            .iter()
            .map(|entry| snapshot.workspaces[entry.index].workspace_id.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(order(&state), ["ws_3", "ws_1", "ws_2", "ws_4"]);
    // The collapsed rail keeps shared order and every space.
    state.sidebar_collapsed = true;
    assert_eq!(order(&state), ["ws_1", "ws_2", "ws_3", "ws_4", "ws_5"]);
}

#[test]
fn closed_spaces_leave_groups_and_organization_survives_a_restart() {
    let path = std::env::temp_dir().join(format!(
        "herdr-space-groups-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let config =
        || ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let local = ClientEndpointId::Local;
    let mut state = ClientShellState::new(config());
    state.set_snapshot(Box::new(five_spaces()));
    state.set_pane_surface(surface());
    let id = state
        .create_space_group(&local, "Backend", "ws_3")
        .expect("group");
    assert!(state.assign_space_group(&local, "ws_5", Some(&id)));
    assert!(state.set_space_group_collapsed(&local, &id, true));
    state.persist_chrome_preferences(&mut ClientShellInput::default());

    let mut closed = five_spaces();
    closed.revision = 2;
    closed
        .workspaces
        .retain(|workspace| workspace.workspace_id != "ws_5");
    state.set_snapshot(Box::new(closed));
    assert_eq!(members(&state, &id), ["ws_3"]);

    // A server that is still restoring reports no spaces; that never wipes membership.
    let mut empty = five_spaces();
    empty.revision = 3;
    empty.workspaces.clear();
    state.set_snapshot(Box::new(empty));
    assert_eq!(members(&state, &id), ["ws_3"]);

    let restored = ClientShellState::new(config());
    let saved = restored.space_groups_for(&local);
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].name, "Backend");
    assert!(saved[0].collapsed);
    assert_eq!(saved[0].members, ["ws_3"]);
    std::fs::remove_file(path).expect("remove preferences");
}

#[test]
fn each_machine_keeps_its_own_groups() {
    let profile = SavedSshEndpoint {
        id: ProfileId::parse("0123456789abcdef0123456789abcdef").expect("profile"),
        label: "Build".into(),
        target: "dev@build.example".into(),
        session: "agents".into(),
        enabled: true,
    };
    let remote_id = ClientEndpointId::Ssh(profile.id.clone());
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.set_snapshot(Box::new(five_spaces()));
    state.set_pane_surface(surface());
    let mut remote = five_spaces();
    remote.boot_id = "remote-boot".into();
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));
    state.space_groups.by_endpoint.insert(
        remote_id.clone(),
        vec![group("g1", "Remote ops", &["ws_2"])],
    );
    state.compose(COLS, ROWS).expect("machines sidebar");

    let remote_header = state
        .hits
        .space_groups
        .iter()
        .find(|hit| hit.endpoint_id == remote_id)
        .expect("remote group header")
        .rect;
    assert!(
        !state
            .hits
            .space_groups
            .iter()
            .any(|hit| hit.endpoint_id.is_local()),
        "the local machine has no groups"
    );
    let remote_member = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "ws_2")
        .expect("remote member");
    assert_eq!(remote_member.space_group.as_deref(), Some("g1"));
    assert_eq!(remote_member.rect.y, remote_header.y + 1);

    // Collapsing a remote group is local presentation: no request reaches either machine.
    assert_eq!(
        press_and_release(&mut state, (remote_header.x + 6, remote_header.y)),
        0
    );
    assert!(state.space_groups_for(&remote_id)[0].collapsed);
    assert!(!state
        .hits
        .workspaces
        .iter()
        .any(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "ws_2"));
    let saved = state.space_groups.remote_preferences();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].groups[0].name, "Remote ops");

    // The machines sidebar prints each space's shared number, so digit shortcuts keep shared
    // order even when the active machine groups its spaces.
    state
        .space_groups
        .by_endpoint
        .insert(ClientEndpointId::Local, vec![group("g1", "Web", &["ws_3"])]);
    state.compose(COLS, ROWS).expect("grouped machines sidebar");
    let local_header = state
        .hits
        .space_groups
        .iter()
        .find(|hit| hit.endpoint_id.is_local())
        .expect("local group header")
        .rect;
    let web = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id.is_local() && hit.workspace_id == "ws_3")
        .expect("local member");
    assert_eq!(
        web.rect.y,
        local_header.y + 1,
        "the group leads its machine"
    );
    let snapshot = state.snapshot.as_deref().expect("snapshot");
    let digits = state
        .navigation_workspace_entries(snapshot)
        .iter()
        .map(|entry| snapshot.workspaces[entry.index].workspace_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(digits, ["ws_1", "ws_2", "ws_3", "ws_4", "ws_5"]);
}

fn hits_on_row(state: &ClientShellState, y: u16) -> usize {
    state
        .hits
        .space_groups
        .iter()
        .map(|hit| hit.rect)
        .chain(state.hits.workspaces.iter().map(|hit| hit.rect))
        .filter(|rect| rect.y <= y && y < rect.bottom())
        .count()
}

fn ids(state: &ClientShellState) -> Vec<String> {
    groups(state).iter().map(|group| group.id.clone()).collect()
}

/// The first empty row of the spaces list, below every header and space.
fn empty_spaces_row(state: &ClientShellState) -> (u16, u16) {
    let body = state.hits.workspace_body;
    let below = state
        .hits
        .space_groups
        .iter()
        .map(|hit| hit.rect.bottom())
        .chain(state.hits.workspaces.iter().map(|hit| hit.rect.bottom()))
        .max()
        .unwrap_or(body.y);
    let y = below + 1;
    assert!(
        y < state.hits.new_workspace.y && y < body.bottom(),
        "room below the list: row {y}, body {body:?}, new {:?}",
        state.hits.new_workspace
    );
    (body.x + 4, y)
}

#[test]
fn sections_hold_spaces_and_groups_and_fold_them_together() {
    let mut state = grouped_state(vec![
        group("g1", "Backend", &["ws_1", "ws_2"]),
        section("s1", "Pool", &["ws_4"]),
        group("g2", "Frontend", &["ws_3"]),
    ]);
    // Spaces in no group sit above the first section, so they never read as its members.
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "ws_5", "#s1", "ws_4", "#g2", "ws_3"]
    );
    let frame = state.compose(COLS, ROWS).expect("sectioned frame");
    let rows = frame_rows(&frame);
    let pool = header(&state, "s1");
    assert!(rows[pool.y as usize].contains("▾ Pool ─"));
    assert!(
        rows[pool.y as usize].contains(" 2"),
        "counts the whole section"
    );
    assert_eq!(hits_on_row(&state, pool.y), 1, "one row, one target");

    // A click folds the section with every group it owns; nothing reaches the server.
    assert_eq!(press_and_release(&mut state, (pool.x + 4, pool.y)), 0);
    assert!(groups(&state)[1].collapsed);
    assert!(
        !groups(&state)[2].collapsed,
        "owned groups keep their own state"
    );
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "ws_5", "#s1"]
    );
    let frame = state.compose(COLS, ROWS).expect("folded frame");
    assert!(frame_rows(&frame)[header(&state, "s1").y as usize].contains("▸ Pool"));
    let pool = header(&state, "s1");
    assert_eq!(press_and_release(&mut state, (pool.x + 4, pool.y)), 0);
    assert_eq!(
        sidebar_order(&state),
        ["#g1", "ws_1", "ws_2", "ws_5", "#s1", "ws_4", "#g2", "ws_3"]
    );

    // Dropping a space on the section header moves it into the section.
    let pool = header(&state, "s1");
    start_space_drag(&mut state, "ws_5", (pool.x + 4, pool.y));
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Into {
            group_id: "s1".into()
        })
    );
    let outcome = release(&mut state, (pool.x + 4, pool.y));
    assert!(members(&state, "s1").contains(&"ws_5".to_owned()));
    assert!(moves(&outcome).iter().all(|(id, _)| id == "ws_5"));
}

#[test]
fn a_folded_section_keeps_the_focused_space_visible() {
    let mut snapshot = five_spaces();
    for workspace in &mut snapshot.workspaces {
        workspace.focused = workspace.workspace_id == "ws_3";
    }
    let mut pool = section("s1", "Pool", &[]);
    pool.collapsed = true;
    let state = state_with(snapshot, vec![pool, group("g2", "Frontend", &["ws_3"])]);
    assert_eq!(
        sidebar_order(&state),
        ["ws_1", "ws_2", "ws_4", "ws_5", "#s1", "ws_3"]
    );
}

#[test]
fn dragging_a_section_moves_it_with_its_groups() {
    let mut state = grouped_state(vec![
        group("g0", "Loose", &["ws_1"]),
        section("s1", "Work", &[]),
        group("g1", "Api", &["ws_2"]),
        section("s2", "Home", &[]),
        group("g2", "Notes", &["ws_4"]),
    ]);
    let home = header(&state, "s2");
    let work = header(&state, "s1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        home.x + 4,
        home.y,
    )]);
    // Over a plain group a section only lands between sections.
    let api = header(&state, "g1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        api.x + 4,
        api.y,
    )]);
    let target = state
        .space_groups
        .drag
        .as_ref()
        .and_then(|drag| drag.target);
    assert!(matches!(target, Some((1, _)) | Some((3, _))), "{target:?}");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        work.x + 4,
        work.y,
    )]);
    assert_eq!(
        state
            .space_groups
            .drag
            .as_ref()
            .and_then(|drag| drag.target),
        Some((1, work.y - 1))
    );
    let outcome = release(&mut state, (work.x + 4, work.y));
    assert_eq!(server_requests(&outcome), 0);
    assert_eq!(ids(&state), ["g0", "s2", "g2", "s1", "g1"]);
    assert!(groups(&state).iter().all(|group| !group.collapsed));

    // A plain group dragged out of a section lands where it is dropped.
    let notes = header(&state, "g2");
    let loose = header(&state, "g0");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        notes.x + 4,
        notes.y,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        loose.x + 4,
        loose.y,
    )]);
    release(&mut state, (loose.x + 4, loose.y));
    assert_eq!(ids(&state), ["g2", "g0", "s2", "s1", "g1"]);

    // The menu moves whole sections, past whole sections.
    state.open_space_group_context_menu(ClientEndpointId::Local, "s1".into(), 0, 0);
    assert!(!menu_actions(&state).contains(&ClientContextMenuAction::MoveSpaceGroupDown));
    activate(&mut state, ClientContextMenuAction::MoveSpaceGroupUp);
    assert_eq!(ids(&state), ["g2", "g0", "s1", "g1", "s2"]);
    state.open_space_group_context_menu(ClientEndpointId::Local, "s1".into(), 0, 0);
    assert!(!menu_actions(&state).contains(&ClientContextMenuAction::MoveSpaceGroupUp));
}

#[test]
fn a_group_dropped_on_a_section_header_moves_into_the_section() {
    for collapsed in [false, true] {
        let mut pool = section("s1", "Pool", &["ws_4"]);
        pool.collapsed = collapsed;
        let mut state = grouped_state(vec![
            group("g0", "Backend", &["ws_1"]),
            pool,
            group("g1", "Frontend", &["ws_3"]),
            section("s2", "Later", &[]),
        ]);
        let backend = header(&state, "g0");
        let pool = header(&state, "s1");
        state.handle_raw_events(vec![mouse(
            MouseEventKind::Down(MouseButton::Left),
            backend.x + 4,
            backend.y,
        )]);
        state.handle_raw_events(vec![mouse(
            MouseEventKind::Drag(MouseButton::Left),
            pool.x + 4,
            pool.y,
        )]);
        let frame = state.compose(COLS, ROWS).expect("drag frame");
        assert!(frame_rows(&frame)[pool.y as usize].contains("move into"));
        assert_eq!(state.space_groups.reorder_indicator_row(), None);

        let outcome = release(&mut state, (pool.x + 4, pool.y));
        assert_eq!(server_requests(&outcome), 0);
        assert_eq!(ids(&state), ["s1", "g1", "g0", "s2"], "folded: {collapsed}");
    }
}

#[test]
fn right_click_menus_create_sections_groups_and_spaces_first() {
    let mut state = grouped_state(vec![group("g1", "Backend", &["ws_1"])]);
    let mut requests = 0;

    // A group's menu starts with "New space here" and can open a section above it.
    let backend = header(&state, "g1");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        backend.x + 4,
        backend.y,
    )]);
    assert_eq!(menu_labels(&state)[0], "New space here");
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::NewSpaceSection,
    ));
    requests += server_requests(&type_name(&mut state, "new section", "Pool"));
    state.compose(COLS, ROWS).expect("section created");
    assert!(groups(&state)[0].is_section());
    assert_eq!(groups(&state)[0].name, "Pool");
    let pool_id = groups(&state)[0].id.clone();
    assert_eq!(
        ids(&state)[1],
        "g1",
        "the section takes in the group below it"
    );

    let pool = header(&state, &pool_id);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        pool.x + 4,
        pool.y,
    )]);
    assert_eq!(
        menu_labels(&state),
        [
            "New space here",
            "New group in section…",
            "Rename section…",
            "Collapse section",
            "Section color…",
            "Remove section (keeps groups and spaces)"
        ]
    );
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::NewGroupInSection,
    ));
    requests += server_requests(&type_name(&mut state, "new group", "Docs"));
    assert_eq!(
        groups(&state)[2].name,
        "Docs",
        "lands at the end of the section"
    );
    assert!(groups(&state)[2].members.is_empty());

    // The empty part of the list offers the same creation entries.
    state.compose(COLS, 50).expect("frame");
    let (x, y) = empty_spaces_row(&state);
    state.handle_raw_events(vec![mouse(MouseEventKind::Down(MouseButton::Right), x, y)]);
    assert_eq!(
        menu_labels(&state),
        ["New space", "New group…", "New section…"]
    );
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::NewEmptySpaceGroup,
    ));
    requests += server_requests(&type_name(&mut state, "new group", "Loose"));
    assert_eq!(groups(&state)[0].name, "Loose", "above every section");
    state.compose(COLS, 50).expect("frame");
    let (x, y) = empty_spaces_row(&state);
    state.handle_raw_events(vec![mouse(MouseEventKind::Down(MouseButton::Right), x, y)]);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::NewSpaceSection,
    ));
    requests += server_requests(&type_name(&mut state, "new section", "  "));
    let last = groups(&state).last().expect("section");
    assert!(last.is_section());
    assert_eq!(last.name, "Section 2");

    // Removing a section keeps its groups and spaces.
    state.open_space_group_context_menu(ClientEndpointId::Local, pool_id.clone(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::DissolveSpaceGroup,
    ));
    assert!(groups(&state).iter().all(|group| group.id != pool_id));
    assert_eq!(members(&state, "g1"), ["ws_1"]);
    assert_eq!(requests, 0, "organizing never sends a server request");
}

#[test]
fn new_space_here_creates_a_space_that_joins_once_listed() {
    let mut state = grouped_state(vec![
        section("s1", "Pool", &[]),
        group("g1", "Backend", &["ws_2"]),
    ]);
    // The section has no own spaces, so the new space starts from its group's space.
    state.open_space_group_context_menu(ClientEndpointId::Local, "s1".into(), 0, 0);
    let outcome = activate(&mut state, ClientContextMenuAction::NewSpaceInGroup);
    let [ClientShellAction::Endpoint { request, .. }] = &outcome.actions[..] else {
        panic!("new space request");
    };
    assert!(matches!(
        &request.method,
        Method::WorkspaceCreate(params) if params.source_workspace_id.as_deref() == Some("ws_2")
    ));

    // The reply can beat the snapshot: the new space waits, then joins when listed.
    let mut outcome = ClientShellInput::default();
    state.note_space_created_in_group(
        ClientEndpointId::Local,
        "s1".into(),
        "ws_6".into(),
        &mut outcome,
    );
    assert!(members(&state, "s1").is_empty());
    let mut snapshot = five_spaces();
    let mut created = snapshot.workspaces[4].clone();
    created.workspace_id = "ws_6".into();
    created.number = 6;
    snapshot.workspaces.push(created);
    state.set_snapshot(Box::new(snapshot));
    assert_eq!(members(&state, "s1"), ["ws_6"]);
    assert!(state.space_groups.pending_joins.is_empty());

    // With the name prompt on, the prompt carries the group through.
    state.config.prompt_new_workspace_name = true;
    state.open_space_group_context_menu(ClientEndpointId::Local, "g1".into(), 0, 0);
    assert!(
        activate(&mut state, ClientContextMenuAction::NewSpaceInGroup)
            .actions
            .is_empty()
    );
    let outcome = type_name(&mut state, "new workspace", "fresh");
    let [ClientShellAction::Endpoint { request, .. }] = &outcome.actions[..] else {
        panic!("named new space request");
    };
    assert!(matches!(
        &request.method,
        Method::WorkspaceCreate(params)
            if params.source_workspace_id.as_deref() == Some("ws_2")
                && params.label.as_deref() == Some("fresh")
    ));
}

#[test]
fn agents_list_shows_a_divider_per_section_and_keys_follow_it() {
    let agent = |pane: &str, workspace: &str| ClientShellAgent {
        pane_id: pane.into(),
        workspace_id: workspace.into(),
        tab_id: "tab_1".into(),
        name: Some(pane.into()),
        display_agent: None,
        agent: None,
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: AgentStatus::Idle,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: false,
    };
    let mut snapshot = five_spaces();
    snapshot.agents = vec![
        agent("pane_a", "ws_3"),
        agent("pane_b", "ws_1"),
        agent("pane_c", "ws_4"),
    ];
    let mut state = state_with(
        snapshot,
        vec![
            section("s1", "Pool", &["ws_3"]),
            group("g1", "Notes", &["ws_4"]),
        ],
    );
    state.footer.visible = false;
    let frame = state.compose(COLS, 40).expect("agents frame");
    let rows = frame_rows(&frame);
    let order = state
        .hits
        .agents
        .iter()
        .map(|(_, pane_id)| pane_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(order, ["pane_b", "pane_a", "pane_c"]);
    let snapshot = state.snapshot.as_deref().expect("snapshot");
    assert_eq!(
        super::super::agent_sidebar::local_agent_pane_ids(
            snapshot,
            state.config.agent_panel_sort,
            groups(&state),
        ),
        order,
        "numbered agent keys match the list"
    );
    // The divider sits between the outside agent and the section's agents.
    let outside = state.hits.agents[0].0;
    let inside = state.hits.agents[1].0;
    let divider = (outside.bottom()..inside.y)
        .find(|y| rows[*y as usize].contains("── Pool ─"))
        .expect("section divider row");
    assert!(state
        .hits
        .agents
        .iter()
        .all(|(rect, _)| !(rect.y <= divider && divider < rect.bottom())));

    // Without sections nothing changes.
    let plain = super::super::agent_sidebar::local_agent_pane_ids(
        snapshot,
        state.config.agent_panel_sort,
        &[group("g1", "Notes", &["ws_4"])],
    );
    assert_eq!(plain, ["pane_a", "pane_b", "pane_c"]);
}

#[test]
fn sections_survive_a_restart_and_machines_draw_them() {
    let path = std::env::temp_dir().join(format!(
        "herdr-space-group-sections-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let config =
        || ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let local = ClientEndpointId::Local;
    let mut state = ClientShellState::new(config());
    state.set_snapshot(Box::new(five_spaces()));
    state.set_pane_surface(surface());
    let id = state
        .create_space_group(&local, "Backend", "ws_3")
        .expect("group");
    let pool = state
        .create_space_section(&local, "Pool", Some(&id), Some("ws_4"))
        .expect("section");
    assert!(state.set_space_group_color(&local, &pool, Some(SpaceGroupColor::Orange)));
    state.persist_chrome_preferences(&mut ClientShellInput::default());
    let restored = ClientShellState::new(config());
    let saved = restored.space_groups_for(&local);
    assert_eq!(saved.len(), 2);
    assert!(saved[0].is_section() && !saved[1].is_section());
    assert_eq!(saved[0].name, "Pool");
    assert_eq!(saved[0].members, ["ws_4"]);
    assert_eq!(saved[0].color, Some(SpaceGroupColor::Orange));
    std::fs::remove_file(path).expect("remove preferences");

    let profile = SavedSshEndpoint {
        id: ProfileId::parse("0123456789abcdef0123456789abcdef").expect("profile"),
        label: "Build".into(),
        target: "dev@build.example".into(),
        session: "agents".into(),
        enabled: true,
    };
    let remote_id = ClientEndpointId::Ssh(profile.id.clone());
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_endpoint_catalog(&[profile]);
    state.set_endpoint_status(&remote_id, ClientEndpointStatus::Online);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let mut remote = five_spaces();
    remote.boot_id = "remote-boot".into();
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));
    state.space_groups.by_endpoint.insert(
        remote_id.clone(),
        vec![
            section("s1", "On call", &[]),
            group("g1", "Remote ops", &["ws_2"]),
        ],
    );
    let frame = state.compose(COLS, ROWS).expect("machines sidebar");
    let rows = frame_rows(&frame);
    let remote_header = |id: &str| {
        state
            .hits
            .space_groups
            .iter()
            .find(|hit| hit.endpoint_id == remote_id && hit.group_id == id)
            .expect("remote header")
            .rect
    };
    let on_call = remote_header("s1");
    assert!(rows[on_call.y as usize].contains("On call ─"));
    assert!(remote_header("g1").y > on_call.y);
    // Remote sections offer no "New space here": new spaces open on the focused machine.
    state.open_space_group_context_menu(remote_id.clone(), "s1".into(), 0, 0);
    assert_eq!(menu_labels(&state)[0], "New group in section…");
}

#[test]
#[ignore = "non-gating fixed-geometry grouped sidebar composition profile"]
fn grouped_sidebar_render_scale_profile() {
    for count in [1usize, 15] {
        for grouped in [false, true] {
            let mut snapshot = five_spaces();
            let template = snapshot.workspaces[0].clone();
            snapshot.workspaces = (0..count)
                .map(|index| ClientShellWorkspace {
                    workspace_id: format!("ws_{}", index + 1),
                    number: index + 1,
                    label: format!("space {}", index + 1),
                    focused: index == 0,
                    ..template.clone()
                })
                .collect();
            let groups = if grouped {
                (0..3)
                    .map(|slot| SpaceGroup {
                        id: format!("g{}", slot + 1),
                        name: format!("Group {}", slot + 1),
                        collapsed: slot == 2,
                        members: (0..count)
                            .filter(|index| index % 3 == slot)
                            .map(|index| format!("ws_{}", index + 1))
                            .collect(),
                        color: None,
                        kind: SpaceGroupKind::Group,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut state = state_with(snapshot, groups);
            let mut samples = Vec::new();
            for _ in 0..400 {
                let started = Instant::now();
                std::hint::black_box(state.compose(COLS, ROWS).expect("frame"));
                samples.push(started.elapsed().as_micros());
            }
            samples.sort_unstable();
            eprintln!(
                "grouped-sidebar spaces={count} grouped={grouped} median_us={} p95_us={}",
                samples[200], samples[380]
            );
        }
    }
}
