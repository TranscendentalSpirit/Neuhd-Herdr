//! Named sidebar groups: projection, collapse, drag targets, menus, persistence, and the
//! guarantee that organizing never asks the server to close, restart, or refocus anything.

use super::super::space_groups::{SpaceGroup, SpaceGroupColor, SpaceGroupDrop, GROUP_PEEK_DWELL};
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
        section: None,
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
    assert_eq!(menu_labels(&state), ["New group…"]);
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
            "Rename group…",
            "Collapse group",
            "Header color…",
            "Add section divider…",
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
    assert_eq!(menu_labels(&state), ["Notes", "New group…"]);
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

#[test]
fn section_dividers_and_colors_decorate_groups_without_new_targets() {
    let mut state = grouped_state(vec![
        group("g1", "Backend", &["ws_1", "ws_2"]),
        group("g2", "Frontend", &["ws_3"]),
    ]);
    let plain = header(&state, "g2");
    let mut requests = 0;

    // Add a labelled divider above the second group.
    state.open_space_group_context_menu(ClientEndpointId::Local, "g2".into(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::EditSpaceGroupSection,
    ));
    requests += server_requests(&type_name(&mut state, "section divider", "  Client\twork "));
    assert_eq!(groups(&state)[1].section.as_deref(), Some("Client work"));
    let frame = state.compose(COLS, ROWS).expect("sectioned frame");
    let rows = frame_rows(&frame);
    let frontend = header(&state, "g2");
    assert_eq!(
        frontend.y,
        plain.y + 2,
        "label and line sit above the header"
    );
    assert!(rows[(frontend.y - 2) as usize].contains("Client work"));
    assert!(rows[(frontend.y - 1) as usize].contains("───"));
    assert!(rows[frontend.y as usize].contains("▾ Frontend"));
    assert_eq!(
        sidebar_order(&state)[..5],
        ["#g1", "ws_1", "ws_2", "#g2", "ws_3"],
        "membership and order stay put"
    );
    for y in [frontend.y - 2, frontend.y - 1] {
        assert_eq!(hits_on_row(&state, y), 0, "the divider takes no clicks");
    }
    // Clicking the label neither toggles the group nor reaches the server.
    requests += press_and_release(&mut state, (frontend.x + 4, frontend.y - 2));
    assert!(!groups(&state)[1].collapsed);
    // The header is still the "join" target.
    let frontend = header(&state, "g2");
    start_space_drag(&mut state, "ws_4", (frontend.x + 4, frontend.y));
    assert_eq!(
        group_drop(&state),
        Some(SpaceGroupDrop::Into {
            group_id: "g2".into()
        })
    );
    release(&mut state, (frontend.x + 4, frontend.y));
    assert_eq!(members(&state, "g2"), ["ws_3", "ws_4"]);

    // Header colors come from a named preset list with a clear default.
    state.open_space_group_context_menu(ClientEndpointId::Local, "g2".into(), 0, 0);
    assert!(menu_labels(&state).contains(&"Edit section divider…".to_owned()));
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::SpaceGroupColorMenu,
    ));
    let labels = menu_labels(&state);
    assert_eq!(labels[0], "✓ Default (theme)");
    assert!(labels.contains(&"  Teal".to_owned()));
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::SetSpaceGroupColor(Some(SpaceGroupColor::Teal)),
    ));
    assert_eq!(groups(&state)[1].color, Some(SpaceGroupColor::Teal));
    state.open_space_group_context_menu(ClientEndpointId::Local, "g2".into(), 0, 0);
    activate(&mut state, ClientContextMenuAction::SpaceGroupColorMenu);
    assert!(menu_labels(&state).contains(&"✓ Teal".to_owned()));
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::SetSpaceGroupColor(None),
    ));
    assert_eq!(groups(&state)[1].color, None);

    // An empty label keeps a plain line; removing the divider restores the default layout.
    state.open_space_group_context_menu(ClientEndpointId::Local, "g2".into(), 0, 0);
    activate(&mut state, ClientContextMenuAction::EditSpaceGroupSection);
    type_name(&mut state, "section divider", "   ");
    state.compose(COLS, ROWS).expect("plain line frame");
    assert_eq!(groups(&state)[1].section.as_deref(), Some(""));
    assert_eq!(header(&state, "g2").y, plain.y + 1);
    state.open_space_group_context_menu(ClientEndpointId::Local, "g2".into(), 0, 0);
    requests += server_requests(&activate(
        &mut state,
        ClientContextMenuAction::RemoveSpaceGroupSection,
    ));
    state.compose(COLS, ROWS).expect("divider removed");
    assert_eq!(groups(&state)[1].section, None);
    assert_eq!(header(&state, "g2").y, plain.y);
    assert_eq!(requests, 0, "decorating never sends a server request");
}

#[test]
fn section_dividers_survive_a_restart_scroll_with_their_group_and_shrink_first() {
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
    assert!(state.set_space_group_color(&local, &id, Some(SpaceGroupColor::Orange)));
    assert!(state.set_space_group_section(&local, &id, Some("Work")));
    state.persist_chrome_preferences(&mut ClientShellInput::default());
    let restored = ClientShellState::new(config());
    let saved = restored.space_groups_for(&local);
    assert_eq!(saved[0].color, Some(SpaceGroupColor::Orange));
    assert_eq!(saved[0].section.as_deref(), Some("Work"));
    std::fs::remove_file(path).expect("remove preferences");

    // Every group carries a divider. Short and scrolled sidebars move it with its group: a
    // drawn header always has its label and line right above it, inside the list body.
    let sectioned = |id: &str, name: &str, members: &[&str]| SpaceGroup {
        section: Some(format!("{name} section")),
        ..group(id, name, members)
    };
    let mut state = grouped_state(vec![
        sectioned("g1", "One", &["ws_1"]),
        sectioned("g2", "Two", &["ws_2"]),
        sectioned("g3", "Three", &["ws_3"]),
    ]);
    let check = |state: &ClientShellState, frame: &FrameData| {
        let text = frame_rows(frame);
        let body = state.hits.workspace_body;
        for hit in &state.hits.space_groups {
            if body.height < 3 {
                continue;
            }
            assert!(hit.rect.y >= body.y + 2, "a divider never leaves the body");
            let label = groups(state)
                .iter()
                .find(|group| group.id == hit.group_id)
                .and_then(|group| group.section.clone())
                .expect("section");
            assert!(text[(hit.rect.y - 2) as usize].contains(&label));
        }
    };
    for rows in [ROWS, 16, 12] {
        let frame = state.compose(COLS, rows).expect("short frame");
        check(&state, &frame);
        let body = state.hits.workspace_body;
        state.handle_raw_events(vec![mouse(MouseEventKind::ScrollDown, body.x + 4, body.y)]);
        let frame = state.compose(COLS, rows).expect("scrolled frame");
        check(&state, &frame);
    }
}

#[test]
fn saved_machines_draw_section_dividers_above_their_groups() {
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
    // One local space keeps the remote machine's rows well inside the list.
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    let mut remote = five_spaces();
    remote.boot_id = "remote-boot".into();
    state.set_endpoint_snapshot(&remote_id, Box::new(remote));
    state.space_groups.by_endpoint.insert(
        remote_id.clone(),
        vec![group("g1", "Remote ops", &["ws_2"])],
    );
    state.compose(COLS, ROWS).expect("machines sidebar");
    let remote_header = |state: &ClientShellState| {
        state
            .hits
            .space_groups
            .iter()
            .find(|hit| hit.endpoint_id == remote_id)
            .expect("remote group header")
            .rect
    };
    let plain = remote_header(&state);

    assert!(state.set_space_group_section(&remote_id, "g1", Some("On call")));
    let frame = state
        .compose(COLS, ROWS)
        .expect("sectioned machines sidebar");
    let rows = frame_rows(&frame);
    let sectioned = remote_header(&state);
    assert_eq!(sectioned.y, plain.y + 2);
    assert!(rows[(sectioned.y - 2) as usize].contains("On call"));
    assert!(rows[(sectioned.y - 1) as usize].contains("───"));
    assert_eq!(hits_on_row(&state, sectioned.y - 2), 0);
    assert_eq!(hits_on_row(&state, sectioned.y - 1), 0);
    let member = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.endpoint_id == remote_id && hit.workspace_id == "ws_2")
        .expect("remote member");
    assert_eq!(member.rect.y, sectioned.y + 1);
    let saved = state.space_groups.remote_preferences();
    assert_eq!(saved[0].groups[0].section.as_deref(), Some("On call"));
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
                        section: None,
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
