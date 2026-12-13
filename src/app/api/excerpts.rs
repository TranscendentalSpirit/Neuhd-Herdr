//! `pane.excerpts`: batched, bounded terminal tail excerpts for overview summaries.
//!
//! The handler reads at most `PANE_EXCERPTS_MAX_LINES` rendered rows from at most
//! `PANE_EXCERPTS_MAX_PANES` terminals, skipping terminals whose content revision the caller
//! already holds. It never resizes a PTY, scrolls a viewport, or serializes scrollback beyond
//! the requested rows, and each terminal lock is held only for its own bounded read.

use crate::api::schema::{
    PaneExcerpt, PaneExcerptsParams, ReadSource, ResponseResult, PANE_EXCERPTS_MAX_LINES,
    PANE_EXCERPTS_MAX_PANES,
};
use crate::app::App;

use super::responses::{encode_error, encode_success};

impl App {
    /// Encodes the excerpt response under `id`. The client-shell lane calls this directly on the
    /// server loop: reading excerpts changes no session state, so it needs none of the
    /// foreground, default-target, or focus bookkeeping of a command.
    pub(crate) fn handle_pane_excerpts(
        &mut self,
        id: String,
        params: PaneExcerptsParams,
    ) -> String {
        if params.lines == 0 || params.lines > PANE_EXCERPTS_MAX_LINES {
            return encode_error(
                id,
                "invalid_params",
                format!("lines must be between 1 and {PANE_EXCERPTS_MAX_LINES}"),
            );
        }
        if params.pane_ids.len() > PANE_EXCERPTS_MAX_PANES {
            return encode_error(
                id,
                "invalid_params",
                format!("at most {PANE_EXCERPTS_MAX_PANES} panes may be summarized per request"),
            );
        }
        // Each requested pane scans `known`, so both lists share one bound.
        if params.known.len() > PANE_EXCERPTS_MAX_PANES {
            return encode_error(
                id,
                "invalid_params",
                format!(
                    "at most {PANE_EXCERPTS_MAX_PANES} known revisions may be sent per request"
                ),
            );
        }
        let lines = u32::from(params.lines);
        let mut excerpts = Vec::with_capacity(params.pane_ids.len());
        let mut missing = Vec::new();
        for requested in params.pane_ids {
            let Some((ws_idx, pane_id)) = self.parse_pane_id(&requested) else {
                missing.push(requested);
                continue;
            };
            let Some(runtime) = self.lookup_runtime_sender(ws_idx, pane_id) else {
                missing.push(requested);
                continue;
            };
            // Read the revision before the rows: a concurrent write then makes the reported
            // revision older than the rows, so the next poll refreshes instead of skipping.
            let revision = excerpt_revision(runtime.instance(), runtime.content_seq());
            let alternate_screen = runtime.alternate_screen_active();
            let known = params
                .known
                .iter()
                .any(|known| known.pane_id == requested && known.revision == revision);
            if known {
                excerpts.push(PaneExcerpt {
                    pane_id: requested,
                    revision,
                    unchanged: true,
                    rows: Vec::new(),
                    alternate_screen,
                });
                continue;
            }
            let snapshot = crate::app::api_helpers::read_terminal_snapshot(
                runtime,
                ReadSource::Recent,
                params.format,
                Some(lines),
            );
            excerpts.push(PaneExcerpt {
                pane_id: requested,
                revision,
                unchanged: false,
                rows: excerpt_rows(&snapshot.text, usize::from(params.lines)),
                alternate_screen,
            });
        }
        encode_success(id, ResponseResult::PaneExcerpts { excerpts, missing })
    }
}

/// An opaque revision that changes with the content and with the runtime behind the pane. A
/// respawned terminal restarts its content counter, and a public pane id can name a different
/// terminal after a move; mixing in the runtime instance keeps either from matching a cached
/// revision. Instances and counters below 2^32 cannot collide.
fn excerpt_revision(instance: u64, content_seq: u64) -> u64 {
    content_seq ^ instance.rotate_left(32)
}

/// Splits a recent-rows snapshot into at most `limit` rows, keeping interior blank rows and
/// dropping only trailing blank padding. ANSI rows count as blank when only styling remains.
fn excerpt_rows(text: &str, limit: usize) -> Vec<String> {
    let mut rows = text
        .split('\n')
        .map(|row| row.strip_suffix('\r').unwrap_or(row).to_owned())
        .collect::<Vec<_>>();
    while rows.last().is_some_and(|row| row_is_blank(row)) {
        rows.pop();
    }
    let start = rows.len().saturating_sub(limit);
    rows.split_off(start)
}

/// Whether a row has no visible text once escape sequences are skipped.
fn row_is_blank(row: &str) -> bool {
    let mut chars = row.chars();
    while let Some(character) = chars.next() {
        match character {
            '\u{1b}' => match chars.next() {
                // CSI: parameters and intermediates end at a final byte in 0x40..=0x7e.
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: ends at BEL or ST (ESC \\).
                Some(']') => {
                    while let Some(next) = chars.next() {
                        if next == '\u{7}' || (next == '\u{1b}' && chars.next().is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            character if character.is_whitespace() || character.is_control() => {}
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::excerpt_rows;
    use crate::api::schema::{PaneExcerptRevision, PaneExcerptsParams, ReadFormat};
    use crate::app::App;

    fn app_with_runtime(output: &[u8]) -> (App, String, crate::terminal::TerminalId) {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![crate::workspace::Workspace::test_new("excerpts")];
        app.state.ensure_test_terminals();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let (runtime, _rx) = crate::terminal::TerminalRuntime::test_with_channel(40, 12);
        runtime.test_process_pty_bytes(output);
        app.terminal_runtimes.insert(terminal_id.clone(), runtime);
        let public = app.public_pane_id(0, pane_id).unwrap();
        (app, public, terminal_id)
    }

    fn excerpts(app: &mut App, params: PaneExcerptsParams) -> serde_json::Value {
        let response = app.handle_pane_excerpts("req".into(), params);
        serde_json::from_str(&response).unwrap()
    }

    #[tokio::test]
    async fn excerpts_follow_the_live_bottom_and_skip_known_revisions() {
        let (mut app, pane, terminal_id) =
            app_with_runtime(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n$ ");
        let runtime = app.terminal_runtimes.get(&terminal_id).unwrap();
        runtime.scroll_up(3);
        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane.clone(), "missing:p9".into()],
                lines: 3,
                format: ReadFormat::Text,
                known: Vec::new(),
            },
        );
        let result = &value["result"];
        assert_eq!(result["type"], "pane_excerpts");
        let excerpt = &result["excerpts"][0];
        assert_eq!(excerpt["pane_id"], pane);
        assert_eq!(
            excerpt["rows"],
            serde_json::json!(["four", "five", "$"]),
            "rows follow the live bottom, not the scrolled viewport"
        );
        assert_eq!(result["missing"], serde_json::json!(["missing:p9"]));
        let revision = excerpt["revision"].as_u64().unwrap();

        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane.clone()],
                lines: 3,
                format: ReadFormat::Text,
                known: vec![PaneExcerptRevision {
                    pane_id: pane.clone(),
                    revision,
                }],
            },
        );
        let excerpt = &value["result"]["excerpts"][0];
        assert_eq!(excerpt["unchanged"], true);
        assert!(excerpt.get("rows").is_none());

        app.terminal_runtimes
            .get(&terminal_id)
            .unwrap()
            .test_process_pty_bytes(b"six\r\n");
        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane.clone()],
                lines: 2,
                format: ReadFormat::Text,
                known: vec![PaneExcerptRevision {
                    pane_id: pane,
                    revision,
                }],
            },
        );
        let excerpt = &value["result"]["excerpts"][0];
        assert!(excerpt.get("unchanged").is_none());
        assert_eq!(excerpt["rows"][0], "$ six");
    }

    #[tokio::test]
    async fn excerpts_reflect_the_live_alternate_screen() {
        let (mut app, pane, _) =
            app_with_runtime(b"shell\r\n\x1b[?1049h\x1b[Htop line\x1b[12;1Hstatus bar");
        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane],
                lines: 1,
                format: ReadFormat::Text,
                known: Vec::new(),
            },
        );
        let excerpt = &value["result"]["excerpts"][0];
        assert_eq!(excerpt["alternate_screen"], true);
        assert_eq!(excerpt["rows"], serde_json::json!(["status bar"]));
    }

    #[tokio::test]
    async fn excerpt_requests_are_bounded() {
        let (mut app, pane, _) = app_with_runtime(b"x");
        for lines in [0, 21] {
            let value = excerpts(
                &mut app,
                PaneExcerptsParams {
                    pane_ids: vec![pane.clone()],
                    lines,
                    format: ReadFormat::Text,
                    known: Vec::new(),
                },
            );
            assert_eq!(value["error"]["code"], "invalid_params");
        }
        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane.clone(); 65],
                lines: 4,
                format: ReadFormat::Text,
                known: Vec::new(),
            },
        );
        assert_eq!(value["error"]["code"], "invalid_params");
        let value = excerpts(
            &mut app,
            PaneExcerptsParams {
                pane_ids: vec![pane.clone()],
                lines: 4,
                format: ReadFormat::Text,
                known: vec![
                    PaneExcerptRevision {
                        pane_id: pane,
                        revision: 0,
                    };
                    65
                ],
            },
        );
        assert_eq!(value["error"]["code"], "invalid_params");
    }

    #[tokio::test]
    async fn a_replaced_runtime_never_matches_a_cached_revision() {
        let (mut app, pane, terminal_id) = app_with_runtime(b"same output");
        let params = |known: Vec<PaneExcerptRevision>| PaneExcerptsParams {
            pane_ids: vec![pane.clone()],
            lines: 2,
            format: ReadFormat::Text,
            known,
        };
        let first = excerpts(&mut app, params(Vec::new()));
        let revision = first["result"]["excerpts"][0]["revision"].as_u64().unwrap();

        // A respawn installs a new runtime whose content counter restarts; identical output
        // must still refresh the cached excerpt.
        let (respawned, _rx) = crate::terminal::TerminalRuntime::test_with_channel(40, 12);
        respawned.test_process_pty_bytes(b"same output");
        app.terminal_runtimes.insert(terminal_id, respawned);
        let second = excerpts(
            &mut app,
            params(vec![PaneExcerptRevision {
                pane_id: pane.clone(),
                revision,
            }]),
        );
        let excerpt = &second["result"]["excerpts"][0];
        assert!(excerpt.get("unchanged").is_none(), "{excerpt}");
        assert_ne!(excerpt["revision"].as_u64().unwrap(), revision);
        assert_eq!(excerpt["rows"], serde_json::json!(["same output"]));
    }

    #[test]
    fn revisions_separate_runtimes_and_content() {
        use super::excerpt_revision;
        assert_ne!(excerpt_revision(1, 5), excerpt_revision(2, 5));
        assert_ne!(excerpt_revision(1, 5), excerpt_revision(1, 6));
        assert_ne!(excerpt_revision(2, 0), excerpt_revision(1, 0));
    }

    #[test]
    fn ansi_rows_with_only_styling_are_trailing_padding() {
        assert_eq!(
            excerpt_rows("\u{1b}[31mred\u{1b}[0m\r\n\u{1b}[0m  \r\n\u{1b}]8;;x\u{1b}\\\u{1b}]8;;\u{1b}\\\r\n", 4),
            vec!["\u{1b}[31mred\u{1b}[0m".to_owned()]
        );
    }

    #[test]
    fn excerpt_rows_keep_interior_blanks_and_trim_trailing_padding() {
        assert_eq!(
            excerpt_rows("one\n\nthree\n\n\n", 4),
            vec!["one".to_owned(), String::new(), "three".to_owned()]
        );
        assert_eq!(
            excerpt_rows("a\nb\nc\nd\ne", 2),
            vec!["d".to_owned(), "e".to_owned()]
        );
        assert!(excerpt_rows("\n\n", 4).is_empty());
        assert_eq!(excerpt_rows("x\r\ny\r\n", 4), vec!["x", "y"]);
    }
}
