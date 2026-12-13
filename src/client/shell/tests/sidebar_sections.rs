//! Hidden and folded agents section, bottom-row controls, and comfy/compact spacing.

use super::super::sidebar_sections::{SidebarSpacing, COMFY_MIN_ROWS};
use super::super::space_groups::SpaceGroup;
use super::*;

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

fn agent(pane: &str, status: AgentStatus) -> ClientShellAgent {
    ClientShellAgent {
        pane_id: pane.into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        name: Some(pane.into()),
        display_agent: None,
        agent: None,
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: status,
        state_change_seq: 1,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: false,
    }
}

fn state_with_agents(statuses: &[AgentStatus]) -> ClientShellState {
    let mut snapshot = snapshot();
    snapshot.agents = statuses
        .iter()
        .enumerate()
        .map(|(index, status)| agent(&format!("pane_{index}"), *status))
        .collect();
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    // These tests measure the sidebar's own geometry; the footer has its own tests.
    state.footer.visible = false;
    state.set_snapshot(Box::new(snapshot));
    state.set_pane_surface(surface());
    state.compose(COLS, ROWS).expect("sidebar");
    state
}

fn rows(state: &mut ClientShellState, rows: u16) -> Vec<String> {
    let frame = state.compose(COLS, rows).expect("frame");
    frame_rows(&frame)
}

fn click(state: &mut ClientShellState, x: u16, y: u16) {
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), x, y),
        mouse(MouseEventKind::Up(MouseButton::Left), x, y),
    ]);
    state.compose(COLS, ROWS).expect("frame after click");
}

#[test]
fn hiding_agents_gives_spaces_the_full_height_without_a_gap() {
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    assert!(state.hits.sidebar_section_divider.height > 0);
    assert!(!state.hits.agents.is_empty());
    let open_body = state.hits.workspace_body;

    state.toggle_agents_hidden(&mut ClientShellInput::default());
    let text = rows(&mut state, ROWS);
    assert_eq!(state.hits.sidebar_section_divider, Rect::default());
    assert_eq!(state.hits.agents_section_toggle, Rect::default());
    assert!(state.hits.agents.is_empty());
    assert!(state.hits.workspace_body.height > open_body.height);
    // "new" shares the bottom row with the menu and the sidebar toggle.
    assert_eq!(state.hits.new_workspace.y, ROWS - 1);
    assert_eq!(state.hits.global_launcher.y, ROWS - 1);
    assert_eq!(state.hits.sidebar_toggle.y, ROWS - 1);
    assert!(state.hits.new_workspace.right() <= state.hits.global_launcher.x);
    assert!(!text.iter().any(|row| row.contains(" agents")));
}

#[test]
fn hidden_agents_show_a_hint_only_when_one_needs_attention() {
    let mut state = state_with_agents(&[AgentStatus::Working, AgentStatus::Idle]);
    state.toggle_agents_hidden(&mut ClientShellInput::default());
    state.compose(COLS, ROWS).expect("hidden frame");
    assert_eq!(state.hits.agents_hidden_hint, Rect::default());

    let mut state = state_with_agents(&[AgentStatus::Working, AgentStatus::Blocked]);
    state.toggle_agents_hidden(&mut ClientShellInput::default());
    let text = rows(&mut state, ROWS);
    let hint = state.hits.agents_hidden_hint;
    assert!(hint.width > 0, "attention must stay visible");
    assert_eq!(hint.y, ROWS - 1);
    assert!(text[hint.y as usize].contains('●'));
    assert!(hint.right() <= state.hits.global_launcher.x);

    // Clicking the hint brings the section back.
    click(&mut state, hint.x, hint.y);
    assert!(!state.sidebar_sections.agents_hidden);
    assert!(!state.hits.agents.is_empty());
}

#[test]
fn menu_sits_next_to_the_sidebar_toggle_on_the_bottom_row() {
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    let launcher = state.hits.global_launcher;
    let toggle = state.hits.sidebar_toggle;
    assert_eq!(launcher.y, toggle.y);
    assert_eq!(toggle.y, ROWS - 1);
    assert!(launcher.right() <= toggle.x);
    assert!(toggle.x - launcher.right() <= 1);
    assert!(rows(&mut state, ROWS)[launcher.y as usize].contains("menu"));
    // The spaces footer keeps "new" where it was.
    assert!(state.hits.new_workspace.y < launcher.y);
    // The menu still opens from its new place.
    click(&mut state, launcher.x + 3, launcher.y);
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::GlobalMenu(_))
    ));
}

#[test]
fn menu_entry_and_context_menu_toggle_the_agents_section() {
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    let snapshot = state.snapshot.as_deref().expect("snapshot");
    let index = super::super::global_menu::global_menu_items(snapshot)
        .iter()
        .position(|(_, action)| {
            *action == super::super::global_menu::ClientGlobalMenuAction::ToggleAgents
        })
        .expect("menu entry");
    state.activate_global_menu_item(index, &mut ClientShellInput::default());
    assert!(state.sidebar_sections.agents_hidden);

    state.activate_sidebar_size_action(
        ClientContextMenuAction::SidebarToggleAgents,
        &mut ClientShellInput::default(),
    );
    assert!(!state.sidebar_sections.agents_hidden);
    state.activate_sidebar_size_action(
        ClientContextMenuAction::SidebarFoldAgents,
        &mut ClientShellInput::default(),
    );
    assert!(state.sidebar_sections.agents_collapsed);
}

#[test]
fn right_click_on_the_divider_opens_the_sidebar_menu_with_the_new_entries() {
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    let divider = state.hits.sidebar_section_divider;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        divider.x + 8,
        divider.y,
    )]);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("context menu should open");
    };
    let labels = menu
        .items()
        .into_iter()
        .map(|item| item.label)
        .collect::<Vec<_>>();
    assert!(labels
        .iter()
        .any(|label| label.contains("Show / hide agents")));
}

#[test]
fn prefix_a_toggles_the_agents_section() {
    let keybinds = crate::config::Config::default().keys;
    assert_eq!(
        keybinds.toggle_agents,
        crate::config::BindingConfig::one("prefix+a")
    );
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::ToggleAgents),
        &mut ClientShellInput::default(),
    );
    assert!(state.sidebar_sections.agents_hidden);
}

#[test]
fn divider_arrow_folds_and_unfolds_while_the_rest_of_the_row_drags() {
    let mut state = state_with_agents(&[AgentStatus::Blocked, AgentStatus::Idle]);
    let divider = state.hits.sidebar_section_divider;
    let arrow = state.hits.agents_section_toggle;
    assert_eq!(arrow.y, divider.y);
    assert!(arrow.width > 0 && arrow.right() <= divider.right());
    assert!(rows(&mut state, ROWS)[divider.y as usize].contains('▾'));

    // The rest of the row still resizes.
    let split = state.sidebar_section_split;
    state.handle_raw_events(vec![
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            divider.x + 8,
            divider.y,
        ),
        mouse(MouseEventKind::Drag(MouseButton::Left), divider.x + 8, 22),
        mouse(MouseEventKind::Up(MouseButton::Left), divider.x + 8, 22),
    ]);
    state.compose(COLS, ROWS).expect("after drag");
    assert!(state.sidebar_section_split > split);
    assert!(!state.sidebar_sections.agents_collapsed);

    let arrow = state.hits.agents_section_toggle;
    click(&mut state, arrow.x + 1, arrow.y);
    assert!(state.sidebar_sections.agents_collapsed);
    let text = rows(&mut state, ROWS);
    let header = state.hits.agents_section_toggle;
    assert_eq!(header.height, 1);
    assert!(text[header.y as usize].contains("▸ agents"));
    assert!(
        text[header.y as usize].contains('2'),
        "agent count stays visible"
    );
    assert!(state.hits.agents.is_empty());
    assert_eq!(state.hits.sidebar_section_divider, Rect::default());
    // Folding returns rows to the spaces list.
    assert_eq!(header.bottom() + 1, ROWS);

    click(&mut state, header.x + 20, header.y);
    assert!(!state.sidebar_sections.agents_collapsed);
    assert!(!state.hits.agents.is_empty());
}

#[test]
fn hidden_wins_over_collapsed_when_rendering() {
    let mut state = state_with_agents(&[AgentStatus::Idle]);
    state.sidebar_sections.agents_collapsed = true;
    state.sidebar_sections.agents_hidden = true;
    let text = rows(&mut state, ROWS);
    assert_eq!(state.hits.agents_section_toggle, Rect::default());
    assert!(!text.iter().any(|row| row.contains("▸ agents")));
    state.sidebar_sections.agents_hidden = false;
    rows(&mut state, ROWS);
    assert!(state.hits.agents_section_toggle.width > 0);
}

#[test]
fn section_state_round_trips_through_client_preferences() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-sections-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(config);
    let mut outcome = ClientShellInput::default();
    state.toggle_agents_hidden(&mut outcome);
    state.toggle_agents_collapsed(&mut outcome);
    state.set_sidebar_spacing(SidebarSpacing::Compact, &mut outcome);

    let reloaded = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert!(reloaded.sidebar_sections.agents_hidden);
    assert!(reloaded.sidebar_sections.agents_collapsed);
    assert_eq!(reloaded.sidebar_sections.spacing, SidebarSpacing::Compact);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn old_preference_files_without_section_fields_still_load() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-sections-legacy-{}.json",
        std::process::id()
    ));
    std::fs::write(&path, r#"{"sidebar_width":30}"#).expect("write legacy prefs");
    let state = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(state.sidebar_width, 30);
    assert!(!state.sidebar_sections.agents_hidden);
    assert_eq!(state.sidebar_sections.spacing, SidebarSpacing::Comfy);
    let _ = std::fs::remove_file(&path);
}

fn grouped_state() -> ClientShellState {
    let mut snapshot = snapshot();
    let template = snapshot.workspaces[0].clone();
    snapshot.workspaces = ["ws_1", "ws_2", "ws_3"]
        .into_iter()
        .enumerate()
        .map(|(index, id)| ClientShellWorkspace {
            workspace_id: id.into(),
            number: index + 1,
            label: format!("space-{index}"),
            branch: None,
            focused: index == 0,
            ..template.clone()
        })
        .collect();
    let group = |id: &str, name: &str, member: &str| SpaceGroup {
        id: id.into(),
        name: name.into(),
        collapsed: false,
        members: vec![member.to_owned()],
        color: None,
        kind: super::super::space_groups::SpaceGroupKind::Group,
    };
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.footer.visible = false;
    state.space_groups.by_endpoint.insert(
        ClientEndpointId::Local,
        vec![group("g1", "Alpha", "ws_1"), group("g2", "Beta", "ws_2")],
    );
    state.set_snapshot(Box::new(snapshot));
    state.set_pane_surface(surface());
    state
}

fn group_header_rows(state: &ClientShellState) -> Vec<u16> {
    let mut ys = state
        .hits
        .space_groups
        .iter()
        .map(|hit| hit.rect.y)
        .collect::<Vec<_>>();
    ys.sort_unstable();
    ys
}

#[test]
fn comfy_spacing_adds_a_blank_row_between_groups_and_hit_rects_line_up() {
    let mut comfy = grouped_state();
    let text = rows(&mut comfy, ROWS);
    let mut compact = grouped_state();
    compact.sidebar_sections.spacing = SidebarSpacing::Compact;
    rows(&mut compact, ROWS);

    let comfy_headers = group_header_rows(&comfy);
    let compact_headers = group_header_rows(&compact);
    // Header, its space, a blank row, then the next header.
    assert_eq!(comfy_headers[1] - comfy_headers[0], 3);
    assert_eq!(compact_headers[1] - compact_headers[0], 2);
    let blank = &text[(comfy_headers[1] - 1) as usize];
    assert!(blank
        .chars()
        .take(usize::from(comfy.sidebar_width) - 1)
        .all(|symbol| symbol == ' '));

    // Every hit rect covers the row that shows its label.
    for hit in &comfy.hits.workspaces {
        let label = comfy
            .snapshot
            .as_deref()
            .and_then(|snapshot| {
                snapshot
                    .workspaces
                    .iter()
                    .find(|workspace| workspace.workspace_id == hit.workspace_id)
            })
            .map(|workspace| workspace.label.clone())
            .expect("workspace");
        assert!(
            text[hit.rect.y as usize].contains(&label),
            "hit rect for {label} points at {:?}",
            text[hit.rect.y as usize]
        );
    }
    for hit in &comfy.hits.space_groups {
        assert!(text[hit.rect.y as usize].contains('▾'));
    }
}

#[test]
fn comfy_falls_back_to_compact_on_short_terminals_without_cutting_rows() {
    let short = COMFY_MIN_ROWS - 1;
    let mut state = grouped_state();
    let text = rows(&mut state, short);
    let headers = group_header_rows(&state);
    assert_eq!(
        headers[1] - headers[0],
        2,
        "compact spacing below the limit"
    );

    let mut state = grouped_state();
    let text_at_15 = rows(&mut state, 15);
    for hit in state.hits.space_groups.iter().map(|hit| hit.rect) {
        assert!(hit.bottom() <= 15);
    }
    for hit in state.hits.workspaces.iter().map(|hit| hit.rect) {
        assert!(hit.bottom() <= 15);
    }
    assert!(text_at_15.len() == 15 && !text.is_empty());
    assert!(state.hits.global_launcher.y == 14);
}
