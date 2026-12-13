//! Sidebar sizing: grip hit targets, capture/cancel, limits, coalescing, and size controls.

use super::*;
use std::time::{Duration, Instant};

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> RawInputEvent {
    RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })
}

fn composed_state() -> ClientShellState {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).expect("expanded sidebar");
    state
}

fn frame_text(state: &mut ClientShellState) -> String {
    state
        .compose(106, 30)
        .expect("frame")
        .cells
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect()
}

#[test]
fn grip_gutter_is_two_columns_inside_the_sidebar_and_spares_neighbours() {
    let state = composed_state();
    let gutter = state.hits.sidebar_resize_gutter;
    let separator = state.hits.sidebar_divider;
    assert_eq!(gutter.width, 2);
    assert_eq!(gutter.right(), separator.right());
    assert_eq!(separator.right(), state.sidebar_width);
    // The first terminal column, scrollbars, and the collapse toggle stay outside the gutter.
    let pane = state.hits.panes.first().expect("pane hit");
    assert!(pane.rect.x >= gutter.right());
    assert!(state.hits.sidebar_toggle.right() <= gutter.x);
    assert!(state.hits.global_launcher.right() <= gutter.x);
    assert!(state.hits.sidebar_section_divider.right() <= gutter.x);
}

#[test]
fn grabbing_the_inner_grip_column_does_not_jump_the_width() {
    let mut state = composed_state();
    let original = state.sidebar_width;
    let gutter = state.hits.sidebar_resize_gutter;
    let row = gutter.y + 4;
    let press = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        gutter.x,
        row,
    )]);
    assert!(!press.resize);
    assert_eq!(state.sidebar_width, original, "pressing must not resize");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        gutter.x + 3,
        row,
    )]);
    assert_eq!(state.sidebar_width, original + 3);
    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        gutter.x + 3,
        row,
    )]);
    assert_eq!(state.sidebar_width, original + 3);
    assert!(state.sidebar_width_manual);
    assert!(state.chrome_drag.is_none());
    assert!(!release.resize, "the width already reached the server");
}

#[test]
fn first_terminal_column_click_is_not_swallowed_by_the_grip() {
    let mut state = composed_state();
    let original = state.sidebar_width;
    let pane = state.hits.panes.first().expect("pane hit").clone();
    let outcome = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        pane.inner_rect.x,
        pane.inner_rect.y,
    )]);
    assert!(state.chrome_drag.is_none());
    assert_eq!(state.sidebar_width, original);
    assert!(!outcome.resize);
}

#[test]
fn escape_cancels_a_width_drag_and_restores_geometry_without_saving() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-cancel-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let mut state = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).unwrap();
    let original = state.sidebar_width;
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        separator.x,
        5,
    )]);
    let drag = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        separator.x + 6,
        5,
    )]);
    assert!(drag.resize);
    assert_eq!(state.sidebar_width, original + 6);
    let cancel = state.handle_input_bytes(b"\x1b");
    assert!(state.chrome_drag.is_none());
    assert_eq!(state.sidebar_width, original);
    assert!(!state.sidebar_width_manual);
    assert!(
        cancel.resize,
        "the server saw the dragged width and must be restored"
    );
    assert!(
        cancel.requests.is_empty() && cancel.actions.is_empty(),
        "Escape must not reach the pane"
    );
    assert!(!path.exists(), "a cancelled gesture is never persisted");
}

#[test]
fn focus_loss_cancels_a_drag_that_never_reached_the_server() {
    let mut state = composed_state();
    let original = state.sidebar_width;
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        separator.x,
        5,
    )]);
    // Simulate a coalesced change: the width moved but no resize was sent yet.
    state.sidebar_sizing = Default::default();
    if let Some(ClientChromeDrag::SidebarWidth(drag)) = state.chrome_drag.as_mut() {
        drag.moved = true;
    }
    state.sidebar_width = original + 2;
    let lost = state.handle_raw_events(vec![RawInputEvent::OuterFocusLost]);
    assert!(state.chrome_drag.is_none());
    assert_eq!(state.sidebar_width, original);
    assert!(!lost.resize, "the server geometry never changed");
}

#[test]
fn a_press_after_a_lost_release_restores_the_prior_width() {
    let mut state = composed_state();
    let original = state.sidebar_width;
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Drag(MouseButton::Left), separator.x + 4, 5),
    ]);
    assert_eq!(state.sidebar_width, original + 4);
    let next =
        state.handle_raw_events(vec![mouse(MouseEventKind::Down(MouseButton::Left), 60, 10)]);
    assert_eq!(state.sidebar_width, original);
    assert!(next.resize);
}

#[test]
fn reaching_a_limit_explains_it() {
    let mut state = composed_state();
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Drag(MouseButton::Left), 70, 5),
    ]);
    assert_eq!(state.sidebar_width, 36);
    let text = frame_text(&mut state);
    assert!(
        text.contains("Maximum 36 columns · change in settings"),
        "limit feedback: {text}"
    );
    state.handle_raw_events(vec![mouse(MouseEventKind::Drag(MouseButton::Left), 2, 5)]);
    assert_eq!(state.sidebar_width, 18);
    let text = frame_text(&mut state);
    assert!(text.contains("Minimum 18 columns · change in settings"));
}

#[test]
fn window_width_limits_a_pointer_resize() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.config.sidebar_max_width = 200;
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).unwrap();
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Drag(MouseButton::Left), 104, 5),
    ]);
    assert_eq!(state.sidebar_width, 106 - 20);
    if let Some(ClientChromeDrag::SidebarWidth(drag)) = state.chrome_drag.as_ref() {
        assert!(matches!(
            drag.limit,
            Some(super::super::sidebar_resize::SidebarWidthLimit::Window(86))
        ));
    } else {
        panic!("width drag remains captured");
    }
}

#[test]
fn double_click_resets_but_two_consecutive_drags_do_not() {
    let mut state = composed_state();
    state.sidebar_width = 30;
    state.sidebar_width_manual = true;
    state.compose(106, 30).unwrap();
    let separator = state.hits.sidebar_divider;
    // Two quick drag gestures.
    for target in [separator.x + 2, separator.x + 4] {
        let start = state.hits.sidebar_divider.x;
        state.handle_raw_events(vec![
            mouse(MouseEventKind::Down(MouseButton::Left), start, 5),
            mouse(MouseEventKind::Drag(MouseButton::Left), target, 5),
            mouse(MouseEventKind::Up(MouseButton::Left), target, 5),
        ]);
        state.compose(106, 30).unwrap();
    }
    // 30 → 32 (dragged two columns), then from the new separator to column 33 → 34.
    assert_eq!(state.sidebar_width, 34);
    assert!(state.sidebar_width_manual);
    // Two completed clicks without movement reset to the configured default.
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Up(MouseButton::Left), separator.x, 5),
    ]);
    let reset = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        separator.x,
        5,
    )]);
    assert_eq!(state.sidebar_width, state.config.sidebar_width);
    assert!(!state.sidebar_width_manual);
    assert!(reset.resize);
}

#[test]
fn coalesced_width_is_flushed_by_the_tick() {
    let mut state = composed_state();
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Drag(MouseButton::Left), separator.x + 1, 5),
    ]);
    let coalesced = state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        separator.x + 2,
        5,
    )]);
    assert!(!coalesced.resize);
    let mut early = ClientShellInput::default();
    state.tick_sidebar_resize(Instant::now(), &mut early);
    let mut late = ClientShellInput::default();
    state.tick_sidebar_resize(
        Instant::now() + super::super::sidebar_resize::SIDEBAR_RESIZE_INTERVAL,
        &mut late,
    );
    assert!(
        early.resize || late.resize,
        "trailing flush sends the latest width"
    );
    assert!(
        state.timer_delay(Instant::now()) <= Duration::from_millis(100),
        "the timer wakes for pending sizing work"
    );
}

#[test]
fn hovering_the_grip_emphasises_it_and_names_the_action() {
    let mut state = composed_state();
    let gutter = state.hits.sidebar_resize_gutter;
    let hover = state.handle_raw_events(vec![mouse(MouseEventKind::Moved, gutter.x, 6)]);
    assert!(hover.repaint);
    let text = frame_text(&mut state);
    assert!(text.contains("Resize sidebar"), "hover hint: {text}");
    assert!(text.contains('┃'), "hover emphasises the separator");
    let away = state.handle_raw_events(vec![mouse(MouseEventKind::Moved, 60, 6)]);
    assert!(away.repaint);
    assert!(!frame_text(&mut state).contains("Resize sidebar"));
    // The idle grip stays visible without hover.
    assert!(frame_text(&mut state).contains('┆'));
}

#[test]
fn right_click_menu_offers_labeled_size_controls() {
    let mut state = composed_state();
    let gutter = state.hits.sidebar_resize_gutter;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        gutter.x,
        6,
    )]);
    let Some(ClientShellOverlay::ContextMenu(menu)) = state.overlay.as_ref() else {
        panic!("sidebar size menu");
    };
    let labels = menu
        .items()
        .iter()
        .map(|item| item.label.to_string())
        .collect::<Vec<_>>();
    assert!(labels.iter().any(|label| label == "Reset sidebar size"));
    let wider = labels
        .iter()
        .position(|label| label.starts_with("Wider"))
        .unwrap();
    let original = state.sidebar_width;
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(wider, &mut outcome);
    assert_eq!(state.sidebar_width, original + 2);
    assert!(outcome.resize);
    state.compose(106, 30).unwrap();
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Right),
        state.hits.sidebar_resize_gutter.x,
        6,
    )]);
    let reset = labels
        .iter()
        .position(|label| *label == "Reset sidebar size")
        .unwrap();
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(reset, &mut outcome);
    assert_eq!(state.sidebar_width, state.config.sidebar_width);
    assert!(!state.sidebar_width_manual);
}

#[test]
fn step_controls_explain_limits_and_collapsed_applicability() {
    let mut state = composed_state();
    state.sidebar_width = 36;
    let mut outcome = ClientShellInput::default();
    state.step_sidebar_width(2, &mut outcome);
    assert_eq!(state.sidebar_width, 36);
    let feedback = state.sidebar_sizing.feedback.clone().expect("feedback");
    assert!(feedback.text.contains("Maximum 36 columns"));
    state.sidebar_collapsed = true;
    let mut outcome = ClientShellInput::default();
    state.step_sidebar_width(-2, &mut outcome);
    assert_eq!(
        state.sidebar_width, 34,
        "the expanded width is kept for later"
    );
    assert!(
        !outcome.resize,
        "a collapsed sidebar does not change geometry"
    );
    let feedback = state.sidebar_sizing.feedback.clone().expect("feedback");
    assert!(feedback.text.contains("applies when expanded"));
}

#[test]
fn numeric_width_entry_validates_inline() {
    let mut state = composed_state();
    state.open_sidebar_width_input();
    let Some(ClientShellOverlay::Rename(rename)) = state.overlay.as_mut() else {
        panic!("width input");
    };
    rename.input = TextEditor::new("99", false);
    let mut outcome = ClientShellInput::default();
    state.save_rename_overlay(&mut outcome);
    let Some(ClientShellOverlay::Rename(rename)) = state.overlay.as_ref() else {
        panic!("invalid input keeps the dialog open");
    };
    assert_eq!(
        rename.target.input_hint().as_deref(),
        Some("Enter a width from 18 to 36 columns")
    );
    let Some(ClientShellOverlay::Rename(rename)) = state.overlay.as_mut() else {
        unreachable!();
    };
    rename.input = TextEditor::new("24", false);
    let mut outcome = ClientShellInput::default();
    state.save_rename_overlay(&mut outcome);
    assert!(state.overlay.is_none());
    assert_eq!(state.sidebar_width, 24);
    assert!(outcome.resize);
}

#[test]
fn settings_sidebar_section_applies_actions_and_shows_status() {
    let mut state = composed_state();
    state.open_settings_overlay();
    let mut outcome = ClientShellInput::default();
    state.select_settings_section(ClientSettingsSection::Sidebar, &mut outcome);
    let text = frame_text(&mut state);
    assert!(text.contains("sidebar size"));
    assert!(text.contains("width 26 · limits 18–36 · default 26"));
    state.select_settings_choice(1);
    let mut outcome = ClientShellInput::default();
    state.apply_settings_choice(&mut outcome);
    assert_eq!(state.sidebar_width, 28);
    assert!(outcome.resize);
    // The server answers the resize with a surface for the new geometry.
    state.set_pane_surface(surface());
    let text = frame_text(&mut state);
    assert!(text.contains("Sidebar 28 columns"));
    assert!(text.contains("width 28"));
}

#[test]
fn saving_width_limits_writes_config_and_rejects_inverted_bounds() {
    let _guard = crate::config::test_config_env_lock().lock().unwrap();
    let path =
        std::env::temp_dir().join(format!("herdr-sidebar-bounds-{}.toml", std::process::id()));
    let _ = std::fs::remove_file(&path);
    std::env::set_var(crate::config::CONFIG_PATH_ENV_VAR, &path);
    let mut state = composed_state();
    let mut outcome = ClientShellInput::default();
    let inverted = state.save_sidebar_bound(
        super::super::sidebar_resize::SidebarBound::Minimum,
        "40",
        &mut outcome,
    );
    assert_eq!(
        inverted.unwrap_err(),
        "Minimum must not exceed the maximum (36)"
    );
    assert!(!path.exists());
    state
        .save_sidebar_bound(
            super::super::sidebar_resize::SidebarBound::Maximum,
            "48",
            &mut outcome,
        )
        .expect("valid maximum");
    let written = std::fs::read_to_string(&path).unwrap();
    std::env::remove_var(crate::config::CONFIG_PATH_ENV_VAR);
    let _ = std::fs::remove_file(&path);
    assert!(written.contains("sidebar_max_width = 48"));
    assert!(written.contains("sidebar_min_width = 18"));
    assert_eq!(state.sidebar_width_bounds(), (18, 48));
}

#[test]
fn section_drag_escape_restores_the_split() {
    let mut state = composed_state();
    let original = state.sidebar_section_split;
    let divider = state.hits.sidebar_section_divider;
    state.handle_raw_events(vec![
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            // Past the three-cell fold arrow.
            divider.x + 6,
            divider.y,
        ),
        mouse(MouseEventKind::Drag(MouseButton::Left), divider.x + 6, 22),
    ]);
    assert!(state.sidebar_section_split > original);
    state.handle_input_bytes(b"\x1b");
    assert!((state.sidebar_section_split - original).abs() < f32::EPSILON);
    assert!(state.chrome_drag.is_none());
}

#[test]
fn width_is_persisted_once_on_accepted_release() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-release-prefs-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let mut state = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 30).unwrap();
    let separator = state.hits.sidebar_divider;
    state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), separator.x, 5),
        mouse(MouseEventKind::Drag(MouseButton::Left), separator.x + 3, 5),
    ]);
    assert!(!path.exists(), "dragging does not persist");
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        separator.x + 3,
        5,
    )]);
    let stored = std::fs::read_to_string(&path).expect("persisted on release");
    let _ = std::fs::remove_file(&path);
    assert!(stored.contains("\"sidebar_width\": 29"), "{stored}");
    let restored = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path),
    );
    assert_eq!(
        restored.sidebar_width, 26,
        "removed preference file falls back"
    );
}
