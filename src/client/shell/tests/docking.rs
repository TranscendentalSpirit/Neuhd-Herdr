//! Visual docking: grips, tab drags, menus, exact previews from server dry runs, guarded
//! commits, cancellation that moves nothing, and honest capability fallbacks.

use super::*;
use crate::api::schema::{
    DockArea, DockEdge, DockExpectation, DockPlannedPane, DockSource, DockTarget, LayoutDockParams,
    LayoutDockResult, Method, PaneLayoutRect, ResponseResult,
};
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

fn key(code: KeyCode) -> RawInputEvent {
    RawInputEvent::Key(crate::input::TerminalKey::new(code, KeyModifiers::empty()))
}

fn pane(pane_id: &str, workspace_id: &str, tab_id: &str, label: &str) -> ClientShellPane {
    ClientShellPane {
        pane_id: pane_id.into(),
        workspace_id: workspace_id.into(),
        tab_id: tab_id.into(),
        label: Some(label.into()),
        cwd: Some("/repo".into()),
        foreground_cwd: Some("/repo".into()),
        focused: false,
        right_click_passthrough: false,
    }
}

/// Space `client-shell`: tab 1 holds `editor` and `api`, tab 2 holds `tests`.
/// Space `deploy`: one tab with `site`.
fn dock_snapshot() -> ClientShellSnapshot {
    let mut snapshot = snapshot();
    snapshot.panes[0].label = Some("editor".into());
    snapshot.panes.push(pane("pane_2", "ws_1", "tab_1", "api"));
    snapshot.tabs.push(ClientShellTab {
        tab_id: "tab_2".into(),
        workspace_id: "ws_1".into(),
        number: 2,
        label: "tests".into(),
        custom_label: true,
        zoomed: false,
        focused: false,
        agent_status: AgentStatus::Idle,
    });
    snapshot
        .panes
        .push(pane("pane_3", "ws_1", "tab_2", "tests"));
    let mut deploy = snapshot.workspaces[0].clone();
    deploy.workspace_id = "ws_2".into();
    deploy.active_tab_id = "tab_3".into();
    deploy.number = 2;
    deploy.label = "deploy".into();
    deploy.focused = false;
    snapshot.workspaces.push(deploy);
    snapshot.tabs.push(ClientShellTab {
        tab_id: "tab_3".into(),
        workspace_id: "ws_2".into(),
        number: 1,
        label: "1".into(),
        custom_label: false,
        zoomed: false,
        focused: false,
        agent_status: AgentStatus::Idle,
    });
    snapshot.panes.push(pane("pane_4", "ws_2", "tab_3", "site"));
    snapshot
}

fn draw_border(buffer: &mut Buffer, rect: Rect) {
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
        buffer[(x, rect.y)].set_symbol(top);
        buffer[(x, bottom)].set_symbol(low);
    }
    for y in rect.y + 1..bottom {
        buffer[(rect.x, y)].set_symbol("│");
        buffer[(right, y)].set_symbol("│");
    }
}

/// The visible tab as the server projects it: `editor` | `api`, both bordered.
fn bordered_surface(view: Rect) -> PaneSurfaceFrame {
    let area = Rect::new(0, 0, view.width, view.height);
    let left = Rect::new(0, 0, view.width / 2, view.height);
    let right = Rect::new(left.right(), 0, view.width - left.width, view.height);
    let mut buffer = Buffer::empty(area);
    draw_border(&mut buffer, left);
    draw_border(&mut buffer, right);
    let surface_rect = |rect: Rect| SurfaceRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    };
    let pane = |pane_id: &str, rect: Rect, focused: bool| PaneSurfacePane {
        pane_id: pane_id.into(),
        content_revision: 0,
        rect: surface_rect(rect),
        inner_rect: surface_rect(Rect::new(
            rect.x + 1,
            rect.y + 1,
            rect.width - 2,
            rect.height - 2,
        )),
        scrollbar_rect: None,
        scroll: None,
        focused,
        mouse_reporting: false,
        sgr_pixel_mouse: false,
        alternate_screen_active: false,
        pixel_width: 0,
        pixel_height: 0,
    };
    PaneSurfaceFrame {
        boot_id: "boot-1".into(),
        projection_revision: 1,
        surface_revision: 1,
        frame: FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]),
        panes: vec![pane("pane_1", left, true), pane("pane_2", right, false)],
        splits: vec![PaneSurfaceSplit {
            direction: PaneSurfaceSplitDirection::Horizontal,
            pos: left.right(),
            area: surface_rect(area),
            hit_rect: surface_rect(Rect::new(left.right(), 0, 1, view.height)),
            path: Vec::new(),
        }],
        popup: None,
        graphics: crate::protocol::SurfaceGraphicsScene::default(),
    }
}

fn dock_state() -> (ClientShellState, Rect) {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(dock_snapshot()));
    let view = state.layout(COLS, ROWS).pane_surface;
    state.set_pane_surface(bordered_surface(view));
    state.compose(COLS, ROWS).expect("frame");
    (state, view)
}

fn rows(state: &mut ClientShellState) -> Vec<String> {
    let frame = state.compose(COLS, ROWS).expect("frame");
    frame_rows(&frame)
}

fn dock_requests(outcome: &ClientShellInput) -> Vec<(String, LayoutDockParams)> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => match &request.method {
                Method::LayoutDock(params) => Some((request.id.clone(), params.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn dock_request(outcome: &ClientShellInput) -> (String, LayoutDockParams) {
    let mut requests = dock_requests(outcome);
    assert_eq!(requests.len(), 1, "exactly one layout.dock request");
    requests.remove(0)
}

fn methods(outcome: &ClientShellInput) -> Vec<Method> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => Some(request.method.clone()),
            _ => None,
        })
        .collect()
}

fn layout_rect(rect: Rect) -> PaneLayoutRect {
    PaneLayoutRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

/// The server's dry run for docking `editor` to the right of `api`.
fn editor_right_of_api_plan(view: Rect) -> LayoutDockResult {
    let api = Rect::new(0, 0, view.width / 2, view.height);
    let editor = Rect::new(api.right(), 0, view.width - api.width, view.height);
    LayoutDockResult {
        changed: false,
        dry_run: true,
        replayed: false,
        expected: DockExpectation {
            source: "src-fingerprint".into(),
            target: "dst-fingerprint".into(),
        },
        area: layout_rect(Rect::new(0, 0, view.width, view.height)),
        panes: vec![
            DockPlannedPane {
                pane_id: "pane_2".into(),
                moved: false,
                focused: false,
                rect: layout_rect(api),
            },
            DockPlannedPane {
                pane_id: "pane_1".into(),
                moved: true,
                focused: true,
                rect: layout_rect(editor),
            },
        ],
        pane_id_changes: Vec::new(),
        workspace_id: Some("ws_1".into()),
        tab_id: Some("tab_1".into()),
        focused_pane_id: Some("pane_1".into()),
        target_layout: None,
        source_layout: None,
        created_workspace: None,
        created_tab: None,
        closed_tab_id: None,
        closed_workspace_id: None,
    }
}

fn grip(state: &ClientShellState, pane_id: &str) -> Rect {
    state
        .hits
        .dock_grips
        .iter()
        .find(|(_, index)| {
            state
                .hits
                .panes
                .get(*index)
                .is_some_and(|hit| hit.pane_id == pane_id)
        })
        .map(|(rect, _)| *rect)
        .unwrap_or_else(|| panic!("grip for {pane_id}: {:?}", state.hits.dock_grips))
}

/// The right side of `api`, away from the view's outer band.
fn right_of_api(view: Rect) -> (u16, u16) {
    (view.right() - 5, view.y + view.height / 2)
}

fn start_grip_drag(state: &mut ClientShellState, pane_id: &str) {
    let grip = grip(state, pane_id);
    let press = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        grip.x + 1,
        grip.y,
    )]);
    assert!(
        dock_requests(&press).is_empty(),
        "a press alone plans nothing"
    );
    assert!(state.dock.gesture.is_some(), "the grip starts a gesture");
}

#[test]
fn panes_show_a_grip_on_their_top_border_and_explain_it_on_hover() {
    let (mut state, _) = dock_state();
    let grip = grip(&state, "pane_1");
    let frame = state.compose(COLS, ROWS).expect("frame");
    let cell = |x: u16| {
        frame.cells[usize::from(grip.y) * usize::from(frame.width) + usize::from(x)]
            .symbol
            .clone()
    };
    assert_eq!(
        [cell(grip.x), cell(grip.x + 1), cell(grip.x + 2)],
        [" ".to_owned(), "⠿".to_owned(), " ".to_owned()]
    );
    state.handle_raw_events(vec![mouse(MouseEventKind::Moved, grip.x + 1, grip.y)]);
    let hovered = rows(&mut state);
    assert!(
        hovered[grip.y as usize].contains("Drag to dock"),
        "{:?}",
        hovered[grip.y as usize]
    );
}

#[test]
fn dragging_a_pane_grip_previews_the_server_plan_and_commits_it_on_release() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (plan_id, plan_params) = dock_request(&drag);
    assert!(plan_params.dry_run, "hovering only previews");
    assert_eq!(
        plan_params.source,
        DockSource::Pane {
            pane_id: "pane_1".into()
        }
    );
    assert_eq!(
        plan_params.target,
        DockTarget::Pane {
            pane_id: "pane_2".into()
        }
    );
    assert_eq!(plan_params.edge, Some(DockEdge::Right));
    assert_eq!(
        plan_params.area,
        Some(DockArea {
            width: view.width,
            height: view.height
        }),
        "plans use the client's own pane area"
    );
    assert!(plan_params.expected.is_none() && plan_params.request_key.is_none());

    let plan = editor_right_of_api_plan(view);
    let (repaint, actions) = state.handle_endpoint_result(
        "boot-1",
        &plan_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(plan.clone()),
        }),
    );
    assert!(repaint);
    assert!(actions.is_empty());
    let preview = rows(&mut state);
    assert!(
        preview
            .iter()
            .any(|row| row.contains("Dock “editor” right of “api”")),
        "{preview:#?}"
    );
    assert!(
        preview.iter().any(|row| row.contains("⠿ editor")),
        "the moved tile is labelled: {preview:#?}"
    );

    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (commit_id, commit) = dock_request(&release);
    assert!(!commit.dry_run, "release commits");
    assert_eq!(commit.target, plan_params.target);
    assert_eq!(commit.edge, plan_params.edge);
    assert_eq!(
        commit.expected,
        Some(plan.expected.clone()),
        "the commit is guarded by the previewed fingerprints"
    );
    assert!(commit
        .request_key
        .as_deref()
        .is_some_and(|key| key.starts_with("client-dock-")));
    assert!(state.dock.gesture.is_none());

    let mut applied = plan;
    applied.changed = true;
    applied.dry_run = false;
    state.handle_endpoint_result(
        "boot-1",
        &commit_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(applied),
        }),
    );
    let after = rows(&mut state);
    assert!(
        after
            .iter()
            .any(|row| row.contains("Docked “editor” right of “api”")),
        "{after:#?}"
    );
}

#[test]
fn releasing_before_the_plan_arrives_commits_once_it_does() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (plan_id, _) = dock_request(&drag);
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        target.0,
        target.1,
    )]);
    assert!(
        dock_requests(&release).is_empty(),
        "nothing commits without a plan"
    );
    let plan = editor_right_of_api_plan(view);
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &plan_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(plan.clone()),
        }),
    );
    let outcome = ClientShellInput {
        actions,
        ..Default::default()
    };
    let (_, commit) = dock_request(&outcome);
    assert!(!commit.dry_run);
    assert_eq!(commit.expected, Some(plan.expected));
    assert!(state.dock.gesture.is_none());
}

#[test]
fn a_click_on_the_grip_teaches_the_drag_instead_of_docking() {
    let (mut state, _) = dock_state();
    let grip = grip(&state, "pane_1");
    let mut outcome = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        grip.x + 1,
        grip.y,
    )]);
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        grip.x + 1,
        grip.y,
    )]);
    outcome.actions.extend(release.actions);
    assert!(dock_requests(&outcome).is_empty());
    assert!(state.dock.gesture.is_none());
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("Drag the grip onto a side of another pane")));
}

#[test]
fn a_rejected_plan_explains_itself_and_release_moves_nothing() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (plan_id, _) = dock_request(&drag);
    state.handle_endpoint_result(
        "boot-1",
        &plan_id,
        Err(ClientShellEndpointError {
            code: Some("too_small".into()),
            message: "not enough room: pane 2 would be smaller than 8×4".into(),
        }),
    );
    assert!(
        state.visible_endpoint_notice.is_none(),
        "previews never raise endpoint notices"
    );
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("Not enough room: pane 2 would be smaller than 8×4")));
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        target.0,
        target.1,
    )]);
    assert!(
        dock_requests(&release).is_empty(),
        "a rejected plan never commits"
    );
    assert!(state.dock.gesture.is_none());
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("nothing moved")));
}

#[test]
fn escape_cancels_and_returns_from_spaces_opened_by_hovering() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let deploy = state
        .hits
        .workspaces
        .iter()
        .find(|hit| hit.workspace_id == "ws_2")
        .map(|hit| hit.rect)
        .expect("deploy row");
    let hover = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        deploy.x + 2,
        deploy.y,
    )]);
    // The pane-target dry run is still in flight; the space target waits for it.
    assert!(dock_requests(&hover).is_empty());
    let rendered = rows(&mut state);
    assert!(
        rendered
            .iter()
            .any(|row| row.contains("Dock “editor” into “deploy” as a new tab")),
        "{rendered:#?}"
    );

    let mut dwell = ClientShellInput::default();
    state.tick_docking(Instant::now() + Duration::from_secs(1), &mut dwell);
    assert!(
        methods(&dwell).iter().any(|method| matches!(
            method,
            Method::WorkspaceFocus(target) if target.workspace_id == "ws_2"
        )),
        "holding over a space opens it"
    );

    let mut opened = dock_snapshot();
    opened.revision = 2;
    opened.focused_workspace_id = Some("ws_2".into());
    opened.focused_tab_id = Some("tab_3".into());
    opened.focused_pane_id = Some("pane_4".into());
    opened.workspaces[0].focused = false;
    opened.workspaces[1].focused = true;
    state.set_snapshot(Box::new(opened));

    let cancel = state.handle_raw_events(vec![key(KeyCode::Esc)]);
    let sent = methods(&cancel);
    assert!(
        sent.iter()
            .any(|method| matches!(method, Method::TabFocus(target) if target.tab_id == "tab_1")),
        "cancel returns to the original tab: {sent:?}"
    );
    assert!(
        !sent
            .iter()
            .any(|method| matches!(method, Method::LayoutDock(_))),
        "cancel never docks"
    );
    assert!(state.dock.gesture.is_none());
}

#[test]
fn losing_focus_or_right_clicking_cancels_the_drag() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let lost = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(dock_requests(&lost).is_empty());
    assert!(state.dock.gesture.is_none());

    start_grip_drag(&mut state, "pane_1");
    let right = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        target.0,
        target.1,
    )]);
    assert!(dock_requests(&right).is_empty());
    assert!(state.dock.gesture.is_none());
    assert!(
        state.overlay.is_none(),
        "the cancelling click opens no menu"
    );
}

#[test]
fn keys_and_text_never_reach_a_terminal_during_a_gesture() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let typed = state.handle_raw_events(vec![
        key(KeyCode::Char('x')),
        RawInputEvent::Text(crate::input::TextCommit::new("hello")),
        RawInputEvent::Paste("pasted".into()),
    ]);
    assert!(
        !typed
            .requests
            .iter()
            .any(|request| matches!(request, ClientMessage::ClientShellPaneInput { .. })),
        "{:?}",
        typed.requests
    );
    assert!(state.dock.gesture.is_some());
}

#[test]
fn dragging_a_tab_into_the_panes_docks_it_and_back_over_the_strip_reorders() {
    let (mut state, view) = dock_state();
    let tests_tab = state
        .hits
        .tabs
        .iter()
        .find(|(_, tab_id)| tab_id == "tab_2")
        .map(|(rect, _)| *rect)
        .expect("tests tab");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        tests_tab.x + 1,
        tests_tab.y,
    )]);
    // Into `editor`, near its left side but inside the view's outer band.
    let into_editor = (view.x + 4, view.y + view.height / 2);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        into_editor.0,
        into_editor.1,
    )]);
    let (_, params) = dock_request(&drag);
    assert_eq!(
        params.source,
        DockSource::Tab {
            tab_id: "tab_2".into()
        }
    );
    assert_eq!(
        params.target,
        DockTarget::Pane {
            pane_id: "pane_1".into()
        }
    );
    assert_eq!(params.edge, Some(DockEdge::Left));
    assert!(params.dry_run);

    let back = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        tests_tab.x + 1,
        tests_tab.y,
    )]);
    assert!(dock_requests(&back).is_empty());
    assert!(state.dock.gesture.is_none());
    assert!(matches!(
        state.chrome_drag,
        Some(ClientChromeDrag::Tab { ref tab_id, insert_index: Some(_), .. }) if tab_id == "tab_2"
    ));
}

#[test]
fn the_visible_tab_cannot_be_docked_into_itself() {
    let (mut state, view) = dock_state();
    let visible_tab = state
        .hits
        .tabs
        .iter()
        .find(|(_, tab_id)| tab_id == "tab_1")
        .map(|(rect, _)| *rect)
        .expect("visible tab");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        visible_tab.x + 1,
        visible_tab.y,
    )]);
    let target = right_of_api(view);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    assert!(dock_requests(&drag).is_empty());
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("This is the tab being moved")));
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        target.0,
        target.1,
    )]);
    assert!(dock_requests(&release).is_empty());
    assert!(state.dock.gesture.is_none());
}

#[test]
fn dock_active_view_places_another_space_tab_with_the_keyboard() {
    let (mut state, _view) = dock_state();
    state.open_workspace_context_menu("ws_2".into(), 2, 6);
    let index = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu
            .items()
            .iter()
            .position(|item| item.action == ClientContextMenuAction::DockActiveView)
            .expect("dock active view item"),
        _ => panic!("space menu"),
    };
    let mut started = ClientShellInput::default();
    state.activate_context_menu_item(index, &mut started);
    let (first_id, first) = dock_request(&started);
    assert_eq!(
        first.source,
        DockSource::Tab {
            tab_id: "tab_3".into()
        },
        "the space's active tab moves"
    );
    assert_eq!(
        first.target,
        DockTarget::Pane {
            pane_id: "pane_1".into()
        },
        "the focused pane is the first target"
    );
    assert_eq!(first.edge, Some(DockEdge::Right));
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("“deploy” view · tab “1” · 1 pane · the space closes")));

    // Aim left; the new plan waits for the one in flight.
    let left = state.handle_raw_events(vec![key(KeyCode::Left)]);
    assert!(dock_requests(&left).is_empty());
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &first_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(editor_right_of_api_plan(
                state.layout(COLS, ROWS).pane_surface,
            )),
        }),
    );
    let outcome = ClientShellInput {
        actions,
        ..Default::default()
    };
    let (second_id, second) = dock_request(&outcome);
    assert!(second.dry_run);
    assert_eq!(second.edge, Some(DockEdge::Left));

    // Enter before the plan arrives commits as soon as it does.
    let enter = state.handle_raw_events(vec![key(KeyCode::Enter)]);
    assert!(dock_requests(&enter).is_empty());
    let mut plan = editor_right_of_api_plan(state.layout(COLS, ROWS).pane_surface);
    plan.expected.target = "left".into();
    let (_, actions) = state.handle_endpoint_result(
        "boot-1",
        &second_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(plan),
        }),
    );
    let outcome = ClientShellInput {
        actions,
        ..Default::default()
    };
    let (_, commit) = dock_request(&outcome);
    assert!(!commit.dry_run);
    assert_eq!(commit.edge, Some(DockEdge::Left));
    assert_eq!(
        commit.expected.map(|expected| expected.target),
        Some("left".into())
    );
}

#[test]
fn menus_move_panes_and_tabs_to_new_tabs_and_spaces_in_one_request() {
    let (mut state, _) = dock_state();
    state.open_pane_context_menu("pane_2".into(), 40, 5);
    let items = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu
            .items()
            .iter()
            .map(|item| item.action)
            .collect::<Vec<_>>(),
        _ => panic!("pane menu"),
    };
    let position = |action| items.iter().position(|item| *item == action);
    assert!(position(ClientContextMenuAction::DockPane).is_some());
    assert_eq!(
        items.last(),
        Some(&ClientContextMenuAction::ClosePane),
        "docking entries sit in the Move group and Close stays the final pane action"
    );
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(
        position(ClientContextMenuAction::MovePaneToNewTab).expect("move to new tab"),
        &mut outcome,
    );
    let (_, params) = dock_request(&outcome);
    assert!(!params.dry_run);
    assert_eq!(
        params.target,
        DockTarget::NewTab {
            workspace_id: Some("ws_1".into()),
            label: None
        }
    );

    state.open_tab_context_menu("tab_2".into(), 30, 0);
    let index = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu
            .items()
            .iter()
            .position(|item| item.action == ClientContextMenuAction::MoveTabToNewSpace)
            .expect("move tab to new space"),
        _ => panic!("tab menu"),
    };
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(index, &mut outcome);
    assert!(
        !methods(&outcome)
            .iter()
            .any(|method| matches!(method, Method::TabFocus(_))),
        "moving a tab does not open it first"
    );
    let (_, params) = dock_request(&outcome);
    assert_eq!(
        params.source,
        DockSource::Tab {
            tab_id: "tab_2".into()
        }
    );
    assert_eq!(params.target, DockTarget::NewWorkspace { label: None });

    // A lone pane cannot become its own new tab.
    state.open_pane_context_menu("pane_3".into(), 40, 5);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("pane menu");
    };
    assert!(!menu
        .items()
        .iter()
        .any(|item| item.action == ClientContextMenuAction::MovePaneToNewTab));
}

#[test]
fn a_stale_commit_reports_that_nothing_moved() {
    let (mut state, view) = dock_state();
    start_grip_drag(&mut state, "pane_1");
    let target = right_of_api(view);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (plan_id, _) = dock_request(&drag);
    state.handle_endpoint_result(
        "boot-1",
        &plan_id,
        Ok(ResponseResult::LayoutDock {
            dock: Box::new(editor_right_of_api_plan(view)),
        }),
    );
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        target.0,
        target.1,
    )]);
    let (commit_id, _) = dock_request(&release);
    state.handle_endpoint_result(
        "boot-1",
        &commit_id,
        Err(ClientShellEndpointError {
            code: Some("layout_changed".into()),
            message: "the layout changed after the dock was previewed".into(),
        }),
    );
    assert!(state.visible_endpoint_notice.is_none());
    assert!(rows(&mut state)
        .iter()
        .any(|row| row.contains("The layout changed during the drag — nothing moved")));
}

#[test]
fn servers_without_docking_get_no_grips_menus_or_tab_docking() {
    let (mut state, view) = dock_state();
    state.set_endpoint_methods(Some(vec![
        "pane.focus".into(),
        "tab.focus".into(),
        "tab.move".into(),
    ]));
    rows(&mut state);
    assert!(state.hits.dock_grips.is_empty());

    state.open_pane_context_menu("pane_2".into(), 40, 5);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("pane menu");
    };
    assert!(!menu.items().iter().any(|item| matches!(
        item.action,
        ClientContextMenuAction::DockPane
            | ClientContextMenuAction::MovePaneToNewTab
            | ClientContextMenuAction::MovePaneToNewSpace
    )));
    state.overlay = None;

    let tests_tab = state
        .hits
        .tabs
        .iter()
        .find(|(_, tab_id)| tab_id == "tab_2")
        .map(|(rect, _)| *rect)
        .expect("tests tab");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        tests_tab.x + 1,
        tests_tab.y,
    )]);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        view.x + 4,
        view.y + view.height / 2,
    )]);
    assert!(dock_requests(&drag).is_empty());
    assert!(
        state.dock.gesture.is_none(),
        "tab dragging keeps reordering"
    );
}

/// `count` bordered panes in rows of five, as the server projects them.
fn bordered_grid(view: Rect, count: u16) -> PaneSurfaceFrame {
    let mut surface = bordered_surface(view);
    let mut buffer = Buffer::empty(Rect::new(0, 0, view.width, view.height));
    let columns = count.min(5);
    let width = view.width / columns;
    let height = view.height / count.div_ceil(5);
    let template = surface.panes[0].clone();
    surface.panes.clear();
    surface.splits.clear();
    for index in 0..count {
        let rect = Rect::new((index % 5) * width, (index / 5) * height, width, height);
        draw_border(&mut buffer, rect);
        let mut pane = template.clone();
        pane.pane_id = format!("pane_{index}");
        pane.focused = index == 0;
        pane.rect = SurfaceRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        };
        pane.inner_rect = SurfaceRect {
            x: rect.x + 1,
            y: rect.y + 1,
            width: rect.width - 2,
            height: rect.height - 2,
        };
        surface.panes.push(pane);
    }
    surface.frame = FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]);
    surface
}

#[test]
#[ignore = "non-gating fixed-geometry grip composition profile"]
fn dock_grip_render_scale_profile() {
    const WIDE: u16 = 146;
    const TALL: u16 = 32;
    let without_docking = crate::server::client_commands::supported_client_shell_method_names()
        .iter()
        .filter(|method| **method != "layout.dock")
        .map(|method| (*method).to_owned())
        .collect::<Vec<_>>();
    for count in [1, 15] {
        for docking in [false, true] {
            let mut state =
                ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
            state.set_snapshot(Box::new(dock_snapshot()));
            state.set_endpoint_methods(Some(if docking {
                let mut methods = without_docking.clone();
                methods.push("layout.dock".into());
                methods
            } else {
                without_docking.clone()
            }));
            let view = state.layout(WIDE, TALL).pane_surface;
            state.set_pane_surface(bordered_grid(view, count));
            state.compose(WIDE, TALL).expect("frame");
            assert_eq!(
                state.hits.dock_grips.len(),
                if docking { usize::from(count) } else { 0 }
            );
            let mut samples = Vec::new();
            for _ in 0..400 {
                let started = Instant::now();
                std::hint::black_box(state.compose(WIDE, TALL).expect("frame"));
                samples.push(started.elapsed().as_micros());
            }
            samples.sort_unstable();
            eprintln!(
                "dock-grips panes={count} docking={docking} median_us={} p95_us={}",
                samples[200], samples[380]
            );
        }
    }
}

#[test]
fn compact_view_offers_no_docking() {
    let (mut state, _) = dock_state();
    let mut outcome = ClientShellInput::default();
    state.set_overview_mode(OverviewMode::Compact, &mut outcome);
    rows(&mut state);
    assert!(state.hits.dock_grips.is_empty());
    let mut outcome = ClientShellInput::default();
    assert!(!state.begin_dock(
        DockSource::Pane {
            pane_id: "pane_1".into()
        },
        DockOrigin::Placement,
        None,
        None,
        &mut outcome,
    ));
    assert!(dock_requests(&outcome).is_empty());
}

/// Pane output that arrives mid-drag must not be written straight over the preview.
#[test]
fn live_pane_output_does_not_paint_over_the_dock_preview() {
    let (mut state, view) = dock_state();
    let patch = |base: u64, view: Rect| {
        let mut updated = bordered_surface(view).panes[0].clone();
        updated.content_revision = base + 1;
        crate::protocol::PaneSurfacePatch {
            boot_id: "boot-1".into(),
            projection_revision: 1,
            base_surface_revision: base,
            surface_revision: base + 1,
            rows: Vec::new(),
            panes: vec![updated],
            cursor: None,
        }
    };
    assert!(matches!(
        state.apply_pane_surface_patch(patch(1, view)),
        ClientPaneSurfacePatchOutcome::Applied(Some(_))
    ));

    start_grip_drag(&mut state, "pane_2");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        view.x + 4,
        view.y + view.height / 2,
    )]);
    state.compose(COLS, ROWS).expect("frame");
    assert!(state.dock_overlay_visible());
    assert!(matches!(
        state.apply_pane_surface_patch(patch(2, view)),
        ClientPaneSurfacePatchOutcome::Applied(None)
    ));
}
