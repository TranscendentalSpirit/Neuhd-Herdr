use super::*;
use crate::api::schema::Method;
use crate::client::shell::pane_menu::{
    PaneMenuEntry, PaneMenuGroup, PaneMenuSettingsRow, PANE_MENU_SETTINGS_ROWS,
};
use crossterm::event::{MouseButton, MouseEventKind};

/// Two panes in one tab; `pane_2` has a manual label and `pane_1` is focused, so the pane menu
/// of `pane_2` supports every entry.
fn two_pane_snapshot() -> ClientShellSnapshot {
    let mut projected = snapshot();
    let mut second = projected.panes[0].clone();
    second.pane_id = "pane_2".into();
    second.label = Some("logs".into());
    second.focused = false;
    projected.panes.push(second);
    projected
}

fn pane_menu_state() -> ClientShellState {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.config.confirm_close = false;
    state.set_snapshot(Box::new(two_pane_snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("shell frame");
    state
}

fn menu_items(state: &ClientShellState) -> Vec<(String, ClientContextMenuAction)> {
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("context menu");
    };
    menu.items()
        .iter()
        .map(|item| (item.label.to_string(), item.action))
        .collect()
}

fn menu_actions(state: &ClientShellState) -> Vec<ClientContextMenuAction> {
    menu_items(state)
        .into_iter()
        .map(|(_, action)| action)
        .collect()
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

fn row_text(frame: &FrameData, rect: Rect) -> String {
    (rect.x..rect.right())
        .map(|x| {
            frame.cells[usize::from(rect.y) * usize::from(frame.width) + usize::from(x)]
                .symbol
                .as_str()
        })
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Every hit rect shows the label of the item it activates, and no hit covers a section row.
fn assert_hits_show_their_items(state: &ClientShellState, frame: &FrameData) {
    let items = menu_items(state);
    assert!(!state.hits.context_menu_rows.is_empty());
    for (rect, index) in &state.hits.context_menu_rows {
        assert_eq!(
            row_text(frame, *rect),
            items[*index].0,
            "hit row {index} draws the item it activates"
        );
    }
}

fn click(state: &mut ClientShellState, rect: Rect) -> ClientShellInput {
    state.handle_raw_events(vec![RawInputEvent::Mouse(crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: rect.x + 1,
        row: rect.y,
        modifiers: KeyModifiers::empty(),
    })])
}

#[test]
fn default_pane_menu_groups_every_supported_action_and_closes_last() {
    let mut state = pane_menu_state();
    state.open_pane_context_menu("pane_2".into(), 40, 2);
    use ClientContextMenuAction as Action;
    assert_eq!(
        menu_actions(&state),
        [
            Action::SplitRight,
            Action::SplitDown,
            Action::Zoom,
            Action::SwapWithFocusedPane,
            Action::DockPane,
            Action::MovePaneToNewTab,
            Action::MovePaneToNewSpace,
            Action::RenamePane,
            Action::ClearPaneName,
            Action::ToggleRightClickPassthrough,
            Action::FocusPane,
            Action::ClosePane,
        ]
    );

    // Capability checks still apply: the focused, unlabeled pane has no swap or clear.
    state.open_pane_context_menu("pane_1".into(), 40, 2);
    let actions = menu_actions(&state);
    assert!(!actions.contains(&Action::SwapWithFocusedPane));
    assert!(!actions.contains(&Action::ClearPaneName));
    assert_eq!(actions.last(), Some(&Action::ClosePane));
}

#[test]
fn section_rows_are_drawn_but_never_hit_or_selected() {
    let mut state = pane_menu_state();
    state.open_pane_context_menu("pane_2".into(), 40, 2);
    let frame = state.compose(106, 30).expect("pane menu");
    let items = menu_items(&state);
    assert_eq!(state.hits.context_menu_rows.len(), items.len());
    for (position, (_, index)) in state.hits.context_menu_rows.iter().enumerate() {
        assert_eq!(position, *index, "hits stay in item order");
    }
    assert_hits_show_their_items(&state, &frame);
    let rows = frame_rows(&frame);
    for heading in ["Layout ─", "Move ─", "Pane ─"] {
        assert!(
            rows.iter().any(|row| row.contains(heading)),
            "section label {heading:?} is drawn"
        );
    }
    // Section rows sit between items, so hit rows are not contiguous.
    let first = state.hits.context_menu_rows[0].0;
    let move_first = state.hits.context_menu_rows[3].0;
    assert_eq!(
        move_first.y,
        first.y + 4,
        "Layout's 3 rows, then the Move label"
    );

    // Keyboard moves item by item across section rows and runs the highlighted item.
    for _ in 0..3 {
        state.handle_input_bytes(b"\x1b[B");
    }
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            highlighted: 3,
            ..
        }))
    ));
    let swapped = state.handle_input_bytes(b"\r");
    assert!(methods(&swapped).iter().any(|method| matches!(
        method,
        Method::PaneSwap(params) if params.target_pane_id.as_deref() == Some("pane_2")
    )));

    // A click on the row just above the Move group's first item is a section label: it
    // closes the menu like any non-item click instead of running a neighbor.
    state.open_pane_context_menu("pane_2".into(), 40, 2);
    state.compose(106, 30).expect("pane menu");
    let label_row = Rect::new(move_first.x, move_first.y - 1, move_first.width, 1);
    assert!(!state
        .hits
        .context_menu_rows
        .iter()
        .any(|(rect, _)| rect.y == label_row.y));
    let label_click = click(&mut state, label_row);
    assert!(label_click.actions.is_empty());
    assert!(state.overlay.is_none());
}

#[test]
fn hidden_groups_and_items_keep_mouse_and_keyboard_mapping() {
    let mut state = pane_menu_state();
    let mut outcome = ClientShellInput::default();
    state.set_pane_menu_group_shown(PaneMenuGroup::Layout, false, &mut outcome);
    state.set_pane_menu_entry_shown(PaneMenuEntry::SwapWithFocused, false, &mut outcome);
    state.set_pane_menu_entry_shown(PaneMenuEntry::Rename, false, &mut outcome);

    state.open_pane_context_menu("pane_2".into(), 40, 2);
    use ClientContextMenuAction as Action;
    assert_eq!(
        menu_actions(&state),
        [
            Action::DockPane,
            Action::MovePaneToNewTab,
            Action::MovePaneToNewSpace,
            Action::ClearPaneName,
            Action::ToggleRightClickPassthrough,
            Action::FocusPane,
            Action::ClosePane,
        ]
    );
    let frame = state.compose(106, 30).expect("trimmed pane menu");
    assert_hits_show_their_items(&state, &frame);
    assert!(!frame_rows(&frame)
        .iter()
        .any(|row| row.contains("Layout ─")));

    // The row drawn as "Clear pane name" runs exactly that action.
    let clear_row = state
        .hits
        .context_menu_rows
        .iter()
        .find(|(_, index)| *index == 3)
        .map(|(rect, _)| *rect)
        .expect("clear name row");
    let cleared = click(&mut state, clear_row);
    assert!(methods(&cleared).iter().any(|method| matches!(
        method,
        Method::PaneRename(params) if params.pane_id == "pane_2" && params.label.is_none()
    )));

    // The keyboard counts visible entries only: two steps down is "Move pane to new space".
    state.open_pane_context_menu("pane_2".into(), 40, 2);
    state.handle_input_bytes(b"\x1b[B");
    state.handle_input_bytes(b"\x1b[B");
    let moved = state.handle_input_bytes(b"\r");
    assert!(methods(&moved).iter().any(|method| matches!(
        method,
        Method::LayoutDock(params)
            if params.target == crate::api::schema::DockTarget::NewWorkspace { label: None }
    )));
}

#[test]
fn short_terminals_drop_section_rows_then_follow_the_highlight() {
    let mut state = pane_menu_state();
    state.open_pane_context_menu("pane_2".into(), 40, 0);
    let items = menu_actions(&state);

    // All items fit after dropping the four section rows.
    let height = u16::try_from(items.len()).expect("menu height") + 2;
    let frame = state.compose(106, height).expect("short pane menu");
    assert_eq!(state.hits.context_menu_rows.len(), items.len());
    assert_hits_show_their_items(&state, &frame);
    assert!(!frame_rows(&frame)
        .iter()
        .any(|row| row.contains("Layout ─")));

    // With room for 6 items the menu windows around the highlight.
    for _ in 0..items.len() {
        state.handle_input_bytes(b"\x1b[B");
    }
    let frame = state.compose(106, 8).expect("tiny pane menu");
    assert_eq!(state.hits.context_menu_rows.len(), 6);
    assert_hits_show_their_items(&state, &frame);
    let (close_row, close_index) = *state
        .hits
        .context_menu_rows
        .last()
        .expect("last visible row");
    assert_eq!(close_index, items.len() - 1);
    assert_eq!(items[close_index], ClientContextMenuAction::ClosePane);
    let closed = click(&mut state, close_row);
    assert!(methods(&closed).iter().any(|method| matches!(
        method,
        Method::PaneClose(target) if target.pane_id == "pane_2"
    )));
}

#[test]
fn group_visibility_keeps_individual_choices_and_reset_restores_defaults() {
    let mut state = pane_menu_state();
    let mut outcome = ClientShellInput::default();
    state.set_pane_menu_entry_shown(PaneMenuEntry::Zoom, false, &mut outcome);
    state.set_pane_menu_group_shown(PaneMenuGroup::Layout, false, &mut outcome);
    let hidden = state.pane_menu_visibility();
    assert!(!hidden.shows(PaneMenuEntry::SplitRight));
    assert!(hidden.entry_checked(PaneMenuEntry::SplitRight));

    state.set_pane_menu_group_shown(PaneMenuGroup::Layout, true, &mut outcome);
    let shown = state.pane_menu_visibility();
    assert!(shown.shows(PaneMenuEntry::SplitRight));
    assert!(
        !shown.shows(PaneMenuEntry::Zoom),
        "the item choice survives the group toggle"
    );

    state.reset_pane_menu(&mut outcome);
    assert_eq!(state.pane_menu_visibility(), PaneMenuVisibility::default());
    for entry in PaneMenuEntry::ALL {
        assert!(state.pane_menu_visibility().shows(entry));
    }
}

#[test]
fn hiding_everything_offers_settings_and_keeps_shortcuts() {
    let mut state = pane_menu_state();
    let mut outcome = ClientShellInput::default();
    for group in PaneMenuGroup::ALL {
        state.set_pane_menu_group_shown(group, false, &mut outcome);
    }
    state.open_pane_context_menu("pane_2".into(), 40, 2);
    assert_eq!(
        menu_actions(&state),
        [ClientContextMenuAction::PaneMenuSettings]
    );
    state.compose(106, 30).expect("fallback pane menu");
    let row = state.hits.context_menu_rows[0].0;
    click(&mut state, row);
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
            section: ClientSettingsSection::PaneMenu,
            ..
        }))
    ));

    // Menu visibility never disables the action itself.
    state.overlay = None;
    let mut closed = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::ClosePane),
        &mut closed,
    );
    assert!(methods(&closed)
        .iter()
        .any(|method| matches!(method, Method::PaneClose(_))));
}

#[test]
fn settings_rows_toggle_by_keyboard_and_mouse_persist_and_reset() {
    let path = std::env::temp_dir().join(format!(
        "herdr-pane-menu-preferences-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    // An older file has no pane menu entry; a newer one may carry unknown identifiers.
    std::fs::write(
        &path,
        r#"{"sidebar_width":30,"pane_menu":{"hidden_actions":["future_action"]}}"#,
    )
    .expect("seed preferences");
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(two_pane_snapshot()));
    state.set_pane_surface(surface());
    for entry in PaneMenuEntry::ALL {
        assert!(state.pane_menu_visibility().shows(entry), "{entry:?} shown");
    }

    state.open_settings_overlay();
    let mut outcome = ClientShellInput::default();
    state.select_settings_section(ClientSettingsSection::PaneMenu, &mut outcome);
    let move_row = PANE_MENU_SETTINGS_ROWS
        .iter()
        .position(|row| *row == PaneMenuSettingsRow::Group(PaneMenuGroup::Move))
        .expect("move group row");
    for _ in 0..move_row {
        state.handle_input_bytes(b"\x1b[B");
    }
    state.handle_input_bytes(b"\r");
    assert!(!state
        .pane_menu_visibility()
        .group_shown(PaneMenuGroup::Move));

    // A click toggles a row immediately.
    state.compose(106, 40).expect("settings frame");
    let zoom_row = PANE_MENU_SETTINGS_ROWS
        .iter()
        .position(|row| *row == PaneMenuSettingsRow::Entry(PaneMenuEntry::Zoom))
        .expect("zoom row");
    let zoom_rect = state
        .hits
        .settings_choices
        .iter()
        .find(|(_, index)| *index == zoom_row)
        .map(|(rect, _)| *rect)
        .expect("zoom row is visible");
    click(&mut state, zoom_rect);
    assert!(!state.pane_menu_visibility().shows(PaneMenuEntry::Zoom));

    let saved = super::super::preferences::load(&path)
        .and_then(|saved| saved.pane_menu)
        .expect("saved pane menu");
    assert_eq!(saved.hidden_groups, ["move"]);
    assert_eq!(saved.hidden_actions, ["future_action", "zoom"]);
    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(
        restored.pane_menu_visibility(),
        state.pane_menu_visibility()
    );
    assert_eq!(restored.sidebar_width, 30);

    let reset_row = PANE_MENU_SETTINGS_ROWS
        .iter()
        .position(|row| *row == PaneMenuSettingsRow::Reset)
        .expect("reset row");
    state.select_settings_choice(reset_row);
    state.apply_settings_choice(&mut outcome);
    assert_eq!(state.pane_menu_visibility(), PaneMenuVisibility::default());
    assert!(super::super::preferences::load(&path)
        .expect("saved preferences")
        .pane_menu
        .is_none());
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::Settings(ClientSettingsOverlay { ref notice, .. }))
            if notice.as_deref() == Some("every pane menu action is shown")
    ));
    std::fs::remove_file(path).expect("remove preferences");
}

#[test]
fn focus_pane_masks_chrome_until_escape() {
    let mut state = pane_menu_state();
    let pane = state.hits.panes[0].rect;
    state.open_pane_context_menu("pane_1".into(), pane.x, pane.y);
    let focus = menu_actions(&state)
        .iter()
        .position(|action| *action == ClientContextMenuAction::FocusPane)
        .expect("focus action");
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(focus, &mut outcome);
    assert!(
        matches!(methods(&outcome).as_slice(), [Method::PaneFocus(target)] if target.pane_id == "pane_1")
    );

    let frame = state.compose(106, 30).expect("isolated pane");
    assert_eq!(
        row_text(&frame, Rect::new(pane.x, pane.y, pane.width, 1)),
        "LIVE"
    );
    let rows = frame_rows(&frame);
    assert!(rows.iter().enumerate().all(|(y, row)| {
        (usize::from(pane.y)..usize::from(pane.bottom())).contains(&y) || row.trim().is_empty()
    }));

    let escaped = state.handle_input_bytes(b"\x1b");
    assert!(escaped.repaint);
    assert!(state.isolated_pane.is_none());
}
