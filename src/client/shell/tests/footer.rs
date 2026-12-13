//! Footer bar: geometry, fold/hide controls, drag-to-resize, persistence, and the quota widget.

use super::super::footer::{FooterPreferences, DEFAULT_EXPANDED_HEIGHT};
use super::*;
use std::time::{Duration, Instant};

const COLS: u16 = 106;
const ROWS: u16 = 30;

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> RawInputEvent {
    RawInputEvent::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })
}

fn state_with(config: ClientShellConfig) -> ClientShellState {
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(COLS, ROWS).expect("frame");
    state
}

fn composed_state() -> ClientShellState {
    state_with(ClientShellConfig::from_config(&Config::default()))
}

fn row_text(frame: &FrameData, row: u16) -> String {
    let width = usize::from(frame.width);
    let start = usize::from(row) * width;
    frame.cells[start..start + width]
        .iter()
        .map(|cell| cell.symbol.as_str())
        .collect()
}

/// A resize invalidates the retained surface; the server would answer with a new one.
fn recompose(state: &mut ClientShellState, cols: u16, rows: u16) -> FrameData {
    state.set_pane_surface(surface());
    state.compose(cols, rows).expect("frame").frame
}

fn temp_path(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(format!("herdr-footer-{name}-{}.json", std::process::id()))
}

#[test]
fn one_row_footer_spans_the_window_and_panes_end_above_it() {
    let mut state = composed_state();
    let layout = state.layout(COLS, ROWS);
    assert_eq!(layout.footer, Rect::new(0, ROWS - 1, COLS, 1));
    assert_eq!(layout.pane_surface.bottom(), ROWS - 1);
    assert_eq!(layout.sidebar.bottom(), ROWS - 1);
    assert_eq!(state.surface_size(COLS, ROWS).rows, ROWS - 2);
    for pane in &state.hits.panes {
        assert!(pane.rect.bottom() <= layout.footer.y);
    }
    let frame = recompose(&mut state, COLS, ROWS);
    let last = row_text(&frame, ROWS - 1);
    assert!(last.contains("quota: n/a"), "{last:?}");
    assert!(last.contains('▴'), "{last:?}");
    assert_eq!(state.hits.footer.area, layout.footer);
}

#[test]
fn footer_shows_with_the_sidebar_collapsed_too() {
    let mut state = composed_state();
    state.sidebar_collapsed = true;
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - 1).contains("quota: n/a"));
    assert_eq!(state.layout(COLS, ROWS).sidebar.bottom(), ROWS - 1);
}

#[test]
fn expanded_footer_reserves_all_its_rows_and_caps_at_forty_percent() {
    let mut state = composed_state();
    state.footer.height = 5;
    let layout = state.layout(COLS, ROWS);
    assert_eq!(layout.footer, Rect::new(0, ROWS - 5, COLS, 5));
    assert_eq!(layout.pane_surface.bottom(), ROWS - 5);
    assert_eq!(state.surface_size(COLS, ROWS).rows, ROWS - 5 - 1);

    state.footer.height = 99;
    assert_eq!(state.layout(COLS, ROWS).footer.height, 12);
    assert_eq!(state.layout(COLS, 100).footer.height, 40);
    // Short terminals: 40% of 12 rows, and a single row when almost nothing is left.
    assert_eq!(state.layout(COLS, 12).footer.height, 4);
    assert_eq!(state.layout(COLS, 4).footer.height, 1);
    assert_eq!(state.layout(COLS, 3).footer.height, 1);
    let tiny = state.layout(COLS, 2);
    assert!(tiny.footer.is_empty());
    assert_eq!(
        tiny.pane_surface.height, 1,
        "the last terminal row survives"
    );
    for rows in 3..=12 {
        let layout = state.layout(COLS, rows);
        assert!(layout.pane_surface.height >= 1, "rows {rows}");
        assert_eq!(layout.footer.bottom(), rows);
    }
}

#[test]
fn narrow_terminal_still_gets_a_one_row_footer() {
    let mut state = composed_state();
    let frame = recompose(&mut state, 40, 12);
    let layout = state.layout(40, 12);
    assert_eq!(layout.footer, Rect::new(0, 11, 40, 1));
    let last = row_text(&frame, 11);
    assert!(last.contains("5h") || last.contains("quota"), "{last:?}");
    assert!(last.contains('▴'), "{last:?}");
}

#[test]
fn hidden_footer_gives_the_rows_back() {
    let mut state = composed_state();
    let mut outcome = ClientShellInput::default();
    state.set_footer_visible(false, &mut outcome);
    assert!(outcome.resize, "the panes grow, so the surface is resized");
    let layout = state.layout(COLS, ROWS);
    assert!(layout.footer.is_empty());
    assert_eq!(layout.pane_surface.bottom(), ROWS);
    recompose(&mut state, COLS, ROWS);
    assert_eq!(state.hits.footer, Default::default());

    let mut outcome = ClientShellInput::default();
    state.toggle_footer_visible(&mut outcome);
    assert!(outcome.resize && state.footer.visible);
}

#[test]
fn keybinding_folds_and_unfolds_and_reveals_a_hidden_footer() {
    let keys = crate::config::Config::default().keys;
    assert_eq!(
        keys.toggle_footer,
        crate::config::BindingConfig::one("prefix+f")
    );
    let mut state = composed_state();
    let toggle = |state: &mut ClientShellState| {
        let mut outcome = ClientShellInput::default();
        state.record_binding(
            crate::input::KeybindMatch::Action(crate::input::KeybindAction::ToggleFooter),
            &mut outcome,
        );
        outcome
    };
    let unfolded = toggle(&mut state);
    assert!(unfolded.resize);
    assert_eq!(
        state.layout(COLS, ROWS).footer.height,
        DEFAULT_EXPANDED_HEIGHT
    );
    let folded = toggle(&mut state);
    assert!(folded.resize);
    assert_eq!(state.layout(COLS, ROWS).footer.height, 1);
    // The last expanded height is remembered.
    state.footer.height = 9;
    state.footer.expanded_height = 9;
    toggle(&mut state);
    assert_eq!(state.footer.height, 1);
    toggle(&mut state);
    assert_eq!(state.footer.height, 9);

    state.footer.visible = false;
    let shown = toggle(&mut state);
    assert!(state.footer.visible && shown.resize);
}

#[test]
fn the_button_toggles_between_one_row_and_the_last_height() {
    let mut state = composed_state();
    let button = state.hits.footer.toggle;
    assert_eq!(button.right(), COLS);
    let click = state.handle_raw_events(vec![
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            button.x + 1,
            button.y,
        ),
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            button.x + 1,
            button.y,
        ),
    ]);
    assert!(click.resize);
    assert_eq!(state.footer.height, DEFAULT_EXPANDED_HEIGHT);
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - DEFAULT_EXPANDED_HEIGHT).contains('▾'));

    let button = state.hits.footer.toggle;
    assert_eq!(button.y, ROWS - DEFAULT_EXPANDED_HEIGHT);
    state.handle_raw_events(vec![
        mouse(
            MouseEventKind::Down(MouseButton::Left),
            button.x + 1,
            button.y,
        ),
        mouse(
            MouseEventKind::Up(MouseButton::Left),
            button.x + 1,
            button.y,
        ),
    ]);
    assert_eq!(state.footer.height, 1);
}

#[test]
fn dragging_the_top_edge_previews_live_and_resizes_panes_only_on_release() {
    let mut state = composed_state();
    let grip = state.hits.footer.grip;
    assert_eq!((grip.y, grip.x), (ROWS - 1, 0));
    let pane_bottom = state.hits.panes[0].rect.bottom();

    let press = state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        10,
        ROWS - 1,
    )]);
    assert!(!press.resize);
    let mut resizes = 0;
    for row in [ROWS - 2, ROWS - 4, ROWS - 5] {
        let drag = state.handle_raw_events(vec![mouse(
            MouseEventKind::Drag(MouseButton::Left),
            10,
            row,
        )]);
        resizes += usize::from(drag.resize);
        assert!(drag.repaint);
        // The bar follows the pointer, while the committed layout is untouched.
        assert_eq!(state.footer.height, 1);
        assert_eq!(state.layout(COLS, ROWS).footer.height, 1);
        let frame = state.compose(COLS, ROWS).expect("preview frame");
        assert_eq!(state.hits.footer.area.y, row);
        assert!(row_text(&frame, row).contains("quota: n/a"));
        assert_eq!(state.hits.panes[0].rect.bottom(), pane_bottom);
    }
    assert_eq!(resizes, 0, "no PTY resize while the drag is live");

    let release = state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        10,
        ROWS - 5,
    )]);
    assert!(release.resize, "the single resize happens on release");
    assert_eq!(state.footer.height, 5);
    assert_eq!(state.footer.expanded_height, 5);
    assert!(state.chrome_drag.is_none());
    assert_eq!(state.layout(COLS, ROWS).footer.height, 5);
}

#[test]
fn drag_is_clamped_between_one_row_and_forty_percent() {
    let mut state = composed_state();
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        10,
        ROWS - 1,
    )]);
    state.handle_raw_events(vec![mouse(MouseEventKind::Drag(MouseButton::Left), 10, 0)]);
    let release =
        state.handle_raw_events(vec![mouse(MouseEventKind::Up(MouseButton::Left), 10, 0)]);
    assert!(release.resize);
    assert_eq!(state.layout(COLS, ROWS).footer.height, 12);

    // Dragging the grown bar back down past the bottom folds it to one row.
    recompose(&mut state, COLS, ROWS);
    let top = ROWS - 12;
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        10,
        top,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        10,
        ROWS - 1,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Up(MouseButton::Left),
        10,
        ROWS - 1,
    )]);
    assert_eq!(state.footer.height, 1);
    assert_eq!(state.footer.expanded_height, 12);
}

#[test]
fn a_click_without_movement_changes_nothing() {
    let mut state = composed_state();
    let outcome = state.handle_raw_events(vec![
        mouse(MouseEventKind::Down(MouseButton::Left), 10, ROWS - 1),
        mouse(MouseEventKind::Up(MouseButton::Left), 10, ROWS - 1),
    ]);
    assert!(!outcome.resize);
    assert_eq!(state.footer.height, 1);
    assert!(state.chrome_drag.is_none());
}

#[test]
fn escape_cancels_a_footer_drag_without_resizing_or_saving() {
    let path = temp_path("cancel");
    let _ = std::fs::remove_file(&path);
    let mut state = state_with(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Down(MouseButton::Left),
        10,
        ROWS - 1,
    )]);
    state.handle_raw_events(vec![mouse(
        MouseEventKind::Drag(MouseButton::Left),
        10,
        ROWS - 6,
    )]);
    let cancel = state.handle_input_bytes(b"\x1b");
    assert!(state.chrome_drag.is_none());
    assert!(!cancel.resize, "the panes never changed size");
    assert_eq!(state.footer.height, 1);
    assert!(cancel.requests.is_empty() && cancel.actions.is_empty());
    assert!(!path.exists());
}

#[test]
fn preferences_round_trip_and_old_files_still_load() {
    let path = temp_path("prefs");
    let _ = std::fs::remove_file(&path);
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(config);
    let mut outcome = ClientShellInput::default();
    state.set_footer_height(7, &mut outcome);
    state.set_footer_visible(false, &mut outcome);

    let reloaded = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert!(!reloaded.footer.visible);
    assert_eq!(reloaded.footer.height, 7);
    assert_eq!(reloaded.footer.expanded_height, 7);
    let _ = std::fs::remove_file(&path);

    std::fs::write(&path, r#"{"sidebar_width":30}"#).expect("legacy prefs");
    let legacy = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(legacy.sidebar_width, 30);
    assert!(legacy.footer.visible);
    assert_eq!(legacy.footer.height, 1);
    // A footer entry written by something newer degrades to the default, not to no preferences.
    std::fs::write(&path, r#"{"sidebar_width":30,"footer":{"height":"tall"}}"#).expect("prefs");
    let odd = ClientShellState::new(
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone()),
    );
    assert_eq!(odd.sidebar_width, 30);
    assert_eq!(odd.footer.height, 1);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn saved_footer_size_is_part_of_the_initial_surface_size() {
    let path = temp_path("initial");
    std::fs::write(&path, r#"{"footer":{"height":4}}"#).expect("prefs");
    let config =
        ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let initial = config.initial_surface_size(COLS, ROWS);
    let state = ClientShellState::new(config);
    assert_eq!(initial, state.surface_size(COLS, ROWS));
    assert_eq!(state.layout(COLS, ROWS).footer.height, 4);
    let _ = std::fs::remove_file(&path);

    let hidden = FooterPreferences {
        visible: Some(false),
        ..FooterPreferences::default()
    };
    let mut config = ClientShellConfig::from_config(&Config::default());
    config.preferences.footer = Some(hidden);
    assert_eq!(config.initial_surface_size(COLS, ROWS).rows, ROWS - 1);
}

fn quota_state(name: &str, contents: Option<&str>) -> (ClientShellState, std::path::PathBuf) {
    let path = temp_path(name);
    let _ = std::fs::remove_file(&path);
    if let Some(contents) = contents {
        std::fs::write(&path, contents).expect("quota file");
    }
    let mut config = ClientShellConfig::from_config(&Config::default());
    config.quota_path = Some(path.clone());
    (state_with(config), path)
}

fn now_epoch() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|age| age.as_secs() as i64)
        .unwrap_or_default()
}

#[test]
fn quota_is_read_by_the_tick_never_by_render() {
    let stamp = now_epoch();
    let file = format!(
        r#"{{"five_hour":{{"pct":48.0,"resets_at":{}}},"seven_day":{{"pct":22,"resets_at":{}}},"updated_at":{stamp}}}"#,
        stamp + 3600,
        stamp + 3 * 86_400
    );
    let (mut state, path) = quota_state("tick", Some(&file));
    // Composing any number of frames does not touch the file.
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - 1).contains("quota: n/a"));

    let now = Instant::now();
    let mut outcome = ClientShellInput::default();
    state.tick_footer(now, &mut outcome);
    assert!(outcome.repaint);
    let frame = recompose(&mut state, COLS, ROWS);
    let last = row_text(&frame, ROWS - 1);
    assert!(last.contains("5h"), "{last:?}");
    assert!(last.contains("48%"), "{last:?}");
    assert!(last.contains("week") && last.contains("22%"), "{last:?}");
    assert!(last.contains('▴'));
    assert!(!last.contains("stale"));

    // Within five seconds the file is not read again, so a change is not seen yet.
    std::fs::write(&path, r#"{"five_hour":{"pct":90}}"#).expect("rewrite");
    let mut early = ClientShellInput::default();
    state.tick_footer(now + Duration::from_secs(4), &mut early);
    assert!(!early.repaint);
    let mut later = ClientShellInput::default();
    state.tick_footer(now + Duration::from_secs(5), &mut later);
    assert!(later.repaint);
    let frame = recompose(&mut state, COLS, ROWS);
    let last = row_text(&frame, ROWS - 1);
    assert!(last.contains("90%"), "{last:?}");
    assert!(last.contains("week") && last.contains("--"), "{last:?}");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn old_quota_data_renders_grey_and_stale() {
    let stamp = now_epoch();
    let file = format!(
        r#"{{"five_hour":{{"pct":48}},"updated_at":{}}}"#,
        stamp - 11 * 60
    );
    let (mut state, path) = quota_state("stale", Some(&file));
    state.tick_footer(Instant::now(), &mut ClientShellInput::default());
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - 1).contains("stale"));
    let grey = crate::protocol::color_to_u32(state.config.palette.overlay0);
    let digit = frame
        .cells
        .iter()
        .skip(usize::from(ROWS - 1) * usize::from(COLS))
        .find(|cell| cell.symbol == "4")
        .expect("percent digit");
    assert_eq!(digit.fg, grey, "stale data is grey, not green");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn missing_or_garbled_quota_file_shows_na() {
    let (mut state, path) = quota_state("missing", None);
    state.tick_footer(Instant::now(), &mut ClientShellInput::default());
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - 1).contains("quota: n/a"));

    std::fs::write(&path, "{ not json").expect("garbage");
    let mut outcome = ClientShellInput::default();
    state.tick_footer(Instant::now() + Duration::from_secs(5), &mut outcome);
    assert!(!outcome.repaint, "n/a stays n/a");
    let frame = recompose(&mut state, COLS, ROWS);
    assert!(row_text(&frame, ROWS - 1).contains("quota: n/a"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn quota_widget_fits_narrow_and_wide_footers() {
    let stamp = now_epoch();
    let file = format!(
        r#"{{"five_hour":{{"pct":48,"resets_at":{}}},"seven_day":{{"pct":22,"resets_at":{}}},"updated_at":{stamp}}}"#,
        stamp + 3600,
        stamp + 3 * 86_400
    );
    let (mut state, path) = quota_state("widths", Some(&file));
    state.tick_footer(Instant::now(), &mut ClientShellInput::default());
    for cols in [40, 80, 200] {
        let frame = recompose(&mut state, cols, 20);
        let last = row_text(&frame, 19);
        assert!(last.contains("48%"), "{cols}: {last:?}");
        assert!(last.contains("22%"), "{cols}: {last:?}");
        assert!(last.trim_end().ends_with('▴'), "{cols}: {last:?}");
        if cols >= 80 {
            assert!(last.contains('·'), "resets shown at {cols}: {last:?}");
        }
    }
    let _ = std::fs::remove_file(&path);
}

#[test]
fn hidden_footer_does_not_poll() {
    let (mut state, path) = quota_state("hidden", Some(r#"{"five_hour":{"pct":10}}"#));
    state.footer.visible = false;
    let mut outcome = ClientShellInput::default();
    state.tick_footer(Instant::now(), &mut outcome);
    assert!(!outcome.repaint);
    assert_eq!(state.footer.next_deadline(), None);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn menus_and_settings_can_hide_and_fold_the_footer() {
    let mut state = composed_state();
    let snapshot = snapshot();
    let items = super::super::global_menu::global_menu_items(&snapshot);
    let index = items
        .iter()
        .position(|(_, action)| {
            *action == super::super::global_menu::ClientGlobalMenuAction::ToggleFooter
        })
        .expect("footer menu item");
    state.toggle_global_menu();
    let mut outcome = ClientShellInput::default();
    state.activate_global_menu_item(index, &mut outcome);
    assert!(!state.footer.visible && outcome.resize);

    assert!(super::super::settings::VIEW_SETTINGS_CHOICES.contains(&"show / hide footer"));
    assert!(super::super::settings::VIEW_SETTINGS_CHOICES.contains(&"fold / unfold footer"));
}
