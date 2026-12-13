//! Compact terminal overview: projection, bounded polling, monitoring-only input, expansion,
//! persistence, and honest unavailable/offline states.

use super::*;
use crate::api::schema::{Method, PaneExcerpt, PaneExcerptsParams, ReadFormat, ResponseResult};
use std::time::{Duration, Instant};

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> RawInputEvent {
    RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })
}

fn pane(pane_id: &str, workspace_id: &str, tab_id: &str, cwd: &str) -> ClientShellPane {
    ClientShellPane {
        pane_id: pane_id.into(),
        workspace_id: workspace_id.into(),
        tab_id: tab_id.into(),
        label: None,
        cwd: Some(cwd.into()),
        foreground_cwd: Some(cwd.into()),
        focused: false,
        right_click_passthrough: false,
    }
}

/// Space `client-shell` has two tabs (three panes); space `deploy` has one pane.
fn overview_snapshot() -> ClientShellSnapshot {
    let mut snapshot = snapshot();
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
    snapshot
        .panes
        .push(pane("pane_2", "ws_1", "tab_1", "/repo/api"));
    snapshot
        .panes
        .push(pane("pane_3", "ws_1", "tab_2", "/repo"));
    snapshot
        .panes
        .push(pane("pane_4", "ws_2", "tab_3", "/srv/site"));
    snapshot.agents.push(ClientShellAgent {
        pane_id: "pane_2".into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        name: None,
        display_agent: Some("claude".into()),
        agent: Some("claude".into()),
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: AgentStatus::Working,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: false,
    });
    snapshot
}

fn state_with(config: ClientShellConfig) -> ClientShellState {
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(overview_snapshot()));
    state.set_pane_surface(surface());
    state
}

fn compact_state() -> ClientShellState {
    let mut state = state_with(ClientShellConfig::from_config(&Config::default()));
    let mut outcome = ClientShellInput::default();
    state.set_overview_mode(OverviewMode::Compact, &mut outcome);
    state
}

fn text(state: &mut ClientShellState) -> Vec<String> {
    let frame = state.compose(120, 30).expect("frame");
    frame_rows(&frame)
}

fn excerpt_request(outcome: &ClientShellInput) -> (String, PaneExcerptsParams) {
    let requests = outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => match &request.method {
                Method::PaneExcerpts(params) => Some((request.id.clone(), params.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 1, "exactly one excerpt batch");
    requests.into_iter().next().expect("excerpt request")
}

fn excerpt(pane_id: &str, revision: u64, rows: &[&str]) -> PaneExcerpt {
    PaneExcerpt {
        pane_id: pane_id.into(),
        revision,
        unchanged: false,
        rows: rows.iter().map(|row| (*row).to_owned()).collect(),
        alternate_screen: false,
    }
}

/// Polls once and answers with three tails.
fn poll_and_answer(state: &mut ClientShellState) {
    let mut outcome = ClientShellInput::default();
    state.tick_terminal_overview(Instant::now() + Duration::from_secs(5), &mut outcome);
    let (request_id, _) = excerpt_request(&outcome);
    let (repaint, actions) = state.handle_endpoint_result(
        "boot-1",
        &request_id,
        Ok(ResponseResult::PaneExcerpts {
            excerpts: vec![
                excerpt(
                    "pane_1",
                    7,
                    &[
                        "$ cargo test",
                        "running 3 tests",
                        "test a ... ok",
                        "test b ... ok",
                    ],
                ),
                excerpt(
                    "pane_2",
                    3,
                    &["\u{1b}[31mthinking\u{1b}[0m", "", "editing src/lib.rs"],
                ),
                excerpt("pane_3", 1, &[]),
            ],
            missing: Vec::new(),
        }),
    );
    assert!(repaint);
    assert!(actions.is_empty());
}

#[test]
fn compact_replaces_the_pane_surface_with_cards_and_keeps_geometry() {
    let mut state = state_with(ClientShellConfig::from_config(&Config::default()));
    assert!(text(&mut state).iter().any(|row| row.contains("LIVE")));
    assert!(!state.hits.panes.is_empty());
    let toggle = state
        .hits
        .overview_toggle
        .iter()
        .find(|(_, mode)| *mode == OverviewMode::Compact)
        .expect("visible Compact button")
        .0;

    let switched = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        toggle.x,
        toggle.y,
    )]);
    assert!(!switched.resize, "Compact never resizes terminals");
    assert!(switched.requests.is_empty());
    let rows = text(&mut state);
    assert!(rows.iter().all(|row| !row.contains("LIVE")));
    assert!(rows
        .iter()
        .any(|row| row.contains("Full view") && row.contains("Rows: 5")));
    assert!(
        state.hits.panes.is_empty(),
        "summaries are not pane input targets"
    );
    assert!(state.hits.pane_splits.is_empty());
    let titles = state
        .hits
        .overview_cards
        .iter()
        .map(|card| card.pane_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        titles,
        ["pane_1", "pane_2", "pane_3"],
        "this space, all tabs, layout order"
    );
    assert!(rows.iter().any(|row| row.contains("1 / repo")));
    assert!(rows
        .iter()
        .any(|row| row.contains("1 / claude") && row.contains("working")));
    assert!(rows.iter().any(|row| row.contains("tests / repo")));

    // The full layout returns unchanged.
    let back = state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        KeyCode::Esc,
        KeyModifiers::empty(),
    ))]);
    assert!(!back.resize);
    assert!(text(&mut state).iter().any(|row| row.contains("LIVE")));
    assert!(!state.hits.panes.is_empty());
}

#[test]
fn polling_is_bounded_batched_and_uses_known_revisions() {
    let mut state = compact_state();
    text(&mut state);
    let mut outcome = ClientShellInput::default();
    let now = Instant::now();
    state.tick_terminal_overview(now, &mut outcome);
    let (request_id, params) = excerpt_request(&outcome);
    assert_eq!(params.pane_ids, ["pane_1", "pane_2", "pane_3"]);
    assert_eq!(params.lines, 5);
    assert_eq!(params.format, ReadFormat::Ansi);
    assert!(params.known.is_empty());

    let mut again = ClientShellInput::default();
    state.tick_terminal_overview(now + Duration::from_secs(5), &mut again);
    assert!(again.actions.is_empty(), "one batch in flight at a time");

    state.handle_endpoint_result(
        "boot-1",
        &request_id,
        Ok(ResponseResult::PaneExcerpts {
            excerpts: vec![excerpt("pane_1", 7, &["one", "two"])],
            missing: vec!["pane_3".into()],
        }),
    );
    let mut early = ClientShellInput::default();
    state.tick_terminal_overview(Instant::now(), &mut early);
    assert!(early.actions.is_empty(), "refresh is rate limited");

    let mut next = ClientShellInput::default();
    state.tick_terminal_overview(Instant::now() + Duration::from_secs(1), &mut next);
    let (_, params) = excerpt_request(&next);
    assert_eq!(params.known.len(), 1);
    assert_eq!(params.known[0].pane_id, "pane_1");
    assert_eq!(params.known[0].revision, 7);
    let rows = text(&mut state);
    assert!(rows.iter().any(|row| row.contains("unavailable")));
}

#[test]
fn identical_rows_with_a_new_revision_do_not_repaint_and_cards_keep_their_height() {
    let mut state = compact_state();
    text(&mut state);
    poll_and_answer(&mut state);
    let heights = |state: &ClientShellState| {
        state
            .hits
            .overview_cards
            .iter()
            .map(|card| card.rect.height)
            .collect::<Vec<_>>()
    };
    let before = text(&mut state);
    // Short, one-row and empty excerpts all occupy the same fixed card height.
    assert_eq!(heights(&state), [6, 6, 6]);

    // Returns the revision the client reported as known for pane_1, and whether it repainted.
    let answer = |state: &mut ClientShellState, secs: u64, excerpts: Vec<PaneExcerpt>| {
        let mut outcome = ClientShellInput::default();
        state.tick_terminal_overview(Instant::now() + Duration::from_secs(secs), &mut outcome);
        let (request_id, params) = excerpt_request(&outcome);
        let known = params
            .known
            .iter()
            .find(|known| known.pane_id == "pane_1")
            .map(|known| known.revision);
        let (repaint, _) = state.handle_endpoint_result(
            "boot-1",
            &request_id,
            Ok(ResponseResult::PaneExcerpts {
                excerpts,
                missing: Vec::new(),
            }),
        );
        (known, repaint)
    };
    // The server revision moved but the visible text is the same: nothing to repaint.
    let same = excerpt(
        "pane_1",
        8,
        &[
            "$ cargo test",
            "running 3 tests",
            "test a ... ok",
            "test b ... ok",
        ],
    );
    let (known, repaint) = answer(&mut state, 10, vec![same]);
    assert_eq!(known, Some(7));
    assert!(!repaint, "same text must not trigger a redraw");
    assert_eq!(text(&mut state), before);

    // Changed text repaints; the new revision was remembered by the unchanged refresh.
    let (known, repaint) = answer(&mut state, 20, vec![excerpt("pane_1", 9, &["done"])]);
    assert_eq!(known, Some(8));
    assert!(repaint);
    let rows = text(&mut state);
    assert!(rows.iter().any(|row| row.contains("done")));
    assert!(rows.iter().all(|row| !row.contains("running 3 tests")));
    assert_eq!(heights(&state), [6, 6, 6]);
}

#[test]
fn forced_refreshes_stay_under_five_requests_per_second() {
    let mut state = compact_state();
    text(&mut state);
    let now = Instant::now();
    let mut outcome = ClientShellInput::default();
    state.tick_terminal_overview(now, &mut outcome);
    let (request_id, _) = excerpt_request(&outcome);
    state.handle_endpoint_result(
        "boot-1",
        &request_id,
        Ok(ResponseResult::PaneExcerpts {
            excerpts: Vec::new(),
            missing: Vec::new(),
        }),
    );
    // A card without rows (or a row-count change) asks for an immediate refresh.
    let mut change = ClientShellInput::default();
    state.set_overview_lines(10, &mut change);
    let mut early = ClientShellInput::default();
    state.tick_terminal_overview(now + Duration::from_millis(50), &mut early);
    assert!(early.actions.is_empty(), "forced refresh waits out 200 ms");
    let wake = state
        .terminal_overview
        .next_deadline()
        .expect("a held-back refresh schedules a wakeup");
    assert!(wake <= now + Duration::from_millis(200));
    let mut late = ClientShellInput::default();
    state.tick_terminal_overview(now + Duration::from_millis(200), &mut late);
    excerpt_request(&late);
}

#[test]
fn cards_show_exactly_the_configured_rows_and_persist_options() {
    let path =
        std::env::temp_dir().join(format!("herdr-overview-prefs-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut state = state_with(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    let mut outcome = ClientShellInput::default();
    state.set_overview_mode(OverviewMode::Compact, &mut outcome);
    text(&mut state);
    poll_and_answer(&mut state);
    let rows = text(&mut state);
    assert!(rows.iter().any(|row| row.contains("running 3 tests")));
    assert!(rows.iter().any(|row| row.contains("thinking")));
    let card = state.hits.overview_cards[0].rect;
    assert_eq!(card.height, 6, "header plus five rows (the default)");

    let mut outcome = ClientShellInput::default();
    state.set_overview_lines(1, &mut outcome);
    let rows = text(&mut state);
    assert_eq!(state.hits.overview_cards[0].rect.height, 2);
    assert!(rows.iter().any(|row| row.contains("test b ... ok")));
    assert!(
        rows.iter().all(|row| !row.contains("running 3 tests")),
        "one row means the last rendered row only"
    );
    let saved = std::fs::read_to_string(&path).expect("saved preferences");
    assert!(saved.contains("\"mode\": \"compact\""), "{saved}");
    assert!(saved.contains("\"lines\": 1"), "{saved}");

    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(restored.terminal_overview.options.lines, 1);
    assert_eq!(
        restored.terminal_overview.options.mode,
        OverviewMode::Compact
    );
    std::fs::remove_file(path).expect("remove preferences");
}

#[test]
fn all_spaces_groups_cards_by_space_in_stable_order() {
    let mut state = compact_state();
    let mut outcome = ClientShellInput::default();
    state.set_overview_scope(OverviewScope::AllSpaces, &mut outcome);
    let rows = text(&mut state);
    assert!(rows
        .iter()
        .any(|row| row.contains("── client-shell · 3 terminals")));
    assert!(rows
        .iter()
        .any(|row| row.contains("── deploy · 1 terminal")));
    let order = state
        .hits
        .overview_cards
        .iter()
        .map(|card| card.pane_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(order, ["pane_1", "pane_2", "pane_3", "pane_4"]);

    // Activity changes do not reorder cards.
    let mut busy = overview_snapshot();
    busy.revision = 2;
    busy.agents[0].agent_status = AgentStatus::Blocked;
    state.set_snapshot(Box::new(busy));
    let mut surface = surface();
    surface.projection_revision = 2;
    state.set_pane_surface(surface);
    text(&mut state);
    let reordered = state
        .hits
        .overview_cards
        .iter()
        .map(|card| card.pane_id.clone())
        .collect::<Vec<_>>();
    assert_eq!(reordered, order);
}

#[test]
fn typing_reaches_no_terminal_and_enter_expands_the_selected_card() {
    let mut state = compact_state();
    text(&mut state);
    let typed = state.handle_raw_events(vec![
        RawInputEvent::Text(crate::input::TextCommit::new("x".to_owned())),
        RawInputEvent::Paste("rm -rf build".to_owned()),
        RawInputEvent::Key(crate::input::TerminalKey::new(
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
        )),
    ]);
    assert!(
        typed.requests.is_empty(),
        "no pane input from Compact: {:?}",
        typed.requests
    );
    assert!(typed.actions.is_empty());
    assert!(text(&mut state)
        .iter()
        .any(|row| row.contains("Compact view is read-only")));

    // No printable key leaves Compact, so a typed word cannot switch views mid-word and hand
    // its tail (here an approval) to the terminal that becomes visible.
    let typed = state.handle_raw_events(vec![
        RawInputEvent::Text(crate::input::TextCommit::new("f".to_owned())),
        RawInputEvent::Text(crate::input::TextCommit::new("y".to_owned())),
        RawInputEvent::Key(crate::input::TerminalKey::new(
            KeyCode::Char('f'),
            KeyModifiers::empty(),
        )),
        RawInputEvent::Key(crate::input::TerminalKey::new(
            KeyCode::Char('y'),
            KeyModifiers::empty(),
        )),
    ]);
    assert!(typed.requests.is_empty(), "{:?}", typed.requests);
    assert!(typed.actions.is_empty());
    assert_eq!(state.terminal_overview.options.mode, OverviewMode::Compact);

    // Arrow down moves from the focused card to the next row; Enter opens that same terminal.
    state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        KeyCode::Right,
        KeyModifiers::empty(),
    ))]);
    let opened = state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        KeyCode::Enter,
        KeyModifiers::empty(),
    ))]);
    let [ClientShellAction::Endpoint { request, .. }] = &opened.actions[..] else {
        panic!("expanding focuses the pane through the endpoint API");
    };
    assert!(matches!(
        &request.method,
        Method::PaneFocus(target) if target.pane_id == "pane_2"
    ));
    assert!(opened.requests.is_empty());
    assert!(!opened.resize);
    assert_eq!(state.terminal_overview.options.mode, OverviewMode::Full);
}

#[test]
fn click_selects_double_click_and_expand_open_the_terminal() {
    let mut state = compact_state();
    text(&mut state);
    let second = state.hits.overview_cards[1].clone();
    let selected = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        second.rect.x + 2,
        second.rect.y + 1,
    )]);
    assert!(selected.actions.is_empty(), "a click only selects");
    assert_eq!(state.terminal_overview.options.mode, OverviewMode::Compact);

    let opened = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        second.rect.x + 2,
        second.rect.y + 1,
    )]);
    assert!(matches!(
        &opened.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, Method::PaneFocus(target) if target.pane_id == "pane_2")
    ));
    assert_eq!(state.terminal_overview.options.mode, OverviewMode::Full);

    let mut state = compact_state();
    text(&mut state);
    let third = state.hits.overview_cards[2].clone();
    assert!(
        third.expand.width > 0,
        "cards carry a visible Expand action"
    );
    let expanded = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        third.expand.x,
        third.expand.y,
    )]);
    assert!(matches!(
        &expanded.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, Method::PaneFocus(target) if target.pane_id == "pane_3")
    ));

    let mut state = compact_state();
    text(&mut state);
    let first = state.hits.overview_cards[0].clone();
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        first.rect.x + 1,
        first.rect.y,
    )]);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("card context menu");
    };
    let labels = menu
        .items()
        .iter()
        .map(|item| item.label.to_string())
        .collect::<Vec<_>>();
    assert_eq!(labels[0], "Open in full view");
    assert!(labels.iter().any(|label| label == "Show all spaces"));
}

#[test]
fn toolbar_row_menu_offers_presets_and_custom_validation() {
    let mut state = compact_state();
    text(&mut state);
    let lines = state
        .hits
        .overview_toolbar
        .iter()
        .find(|(_, action)| *action == OverviewToolbarAction::Lines)
        .expect("rows control")
        .0;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        lines.x,
        lines.y,
    )]);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("rows menu");
    };
    let labels = menu
        .items()
        .iter()
        .map(|item| item.label.to_string())
        .collect::<Vec<_>>();
    assert_eq!(labels, ["1 row", "4 rows", "5 rows", "10 rows", "Custom…"]);
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(3, &mut outcome);
    assert_eq!(state.terminal_overview.options.lines, 10);

    let mut outcome = ClientShellInput::default();
    assert_eq!(
        state
            .set_overview_lines_value("21", &mut outcome)
            .unwrap_err(),
        "Enter a row count from 1 to 20"
    );
    assert!(state.set_overview_lines_value("12", &mut outcome).is_ok());
    assert_eq!(state.terminal_overview.options.lines, 12);
}

#[test]
fn unsupported_servers_explain_and_offline_cards_keep_last_excerpts() {
    let mut state = compact_state();
    state.set_endpoint_methods(Some(vec!["pane.focus".into()]));
    text(&mut state);
    let mut outcome = ClientShellInput::default();
    state.tick_terminal_overview(Instant::now(), &mut outcome);
    assert!(
        outcome.actions.is_empty(),
        "never probe an unadvertised method"
    );
    let rows = text(&mut state);
    assert!(rows
        .iter()
        .any(|row| row.contains("does not provide terminal excerpts")));
    assert!(state.visible_endpoint_notice.is_none(), "no notice spam");

    let mut state = compact_state();
    text(&mut state);
    poll_and_answer(&mut state);
    state.set_endpoint_status(&ClientEndpointId::Local, ClientEndpointStatus::Reconnecting);
    let mut outcome = ClientShellInput::default();
    state.tick_terminal_overview(Instant::now() + Duration::from_secs(5), &mut outcome);
    assert!(outcome.actions.is_empty(), "no requests while offline");
    let rows = text(&mut state);
    assert!(rows.iter().any(|row| row.contains("running 3 tests")));
    assert!(rows.iter().any(|row| row.contains("offline")));
}

#[test]
fn compact_drops_pane_bound_gestures_and_settings_expose_view_options() {
    let mut state = state_with(ClientShellConfig::from_config(&Config::default()));
    text(&mut state);
    state.open_settings_overlay();
    let mut outcome = ClientShellInput::default();
    state.select_settings_section(ClientSettingsSection::View, &mut outcome);
    let rows = text(&mut state);
    assert!(rows
        .iter()
        .any(|row| row.contains("full view · 5 rows · this space · minimal headers")));
    assert!(rows
        .iter()
        .any(|row| row.contains("set rows per terminal…")));
    if let Some(ClientShellOverlay::Settings(settings)) = state.overlay.as_mut() {
        settings.selected = 1;
    }
    let mut outcome = ClientShellInput::default();
    state.apply_settings_choice(&mut outcome);
    assert_eq!(state.terminal_overview.options.mode, OverviewMode::Compact);
    assert!(!outcome.resize);
}
