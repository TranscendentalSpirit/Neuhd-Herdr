//! `layout.dock` (schema: `crate::api::schema::docking`).
//!
//! A dock is planned against the current state with the pure tree functions in `crate::layout`
//! and validated completely before anything changes, so every rejection leaves workspaces, tabs,
//! panes, and public IDs exactly as they were. Applying a plan uses all-or-nothing workspace
//! helpers; content that unexpectedly cannot be installed is put back where it came from before
//! the error is reported. Terminals are never spawned, restarted, or resized here.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use ratatui::layout::{Direction, Rect};

use super::responses::{encode_error, encode_success};
use crate::api::schema::{
    DockEdge, DockExpectation, DockPaneIdChange, DockPlannedPane, DockSource, DockTarget,
    EventData, EventEnvelope, EventKind, LayoutDockParams, LayoutDockResult, ResponseResult,
};
use crate::app::App;
use crate::layout::{self, DockAnchor, DockSide, Node, PaneId};
use crate::workspace::{LiftedTree, Workspace};

/// Smallest tile, in outer cells before pane chrome, that a dock may create or shrink a pane to.
/// A pane already below this size is not made worse by a dock, so it never blocks one alone.
pub(crate) const DOCK_MIN_TILE_COLS: u16 = 8;
pub(crate) const DOCK_MIN_TILE_ROWS: u16 = 4;
const DEFAULT_DOCK_SHARE: f32 = 0.5;
const MIN_DOCK_SHARE: f32 = 0.1;
const MAX_DOCK_SHARE: f32 = 0.9;
const DOCK_RECEIPT_LIMIT: usize = 64;
const DOCK_REQUEST_KEY_MAX_LEN: usize = 128;

/// Results of recent committed docks by request key, so a retried request applies only once.
#[derive(Default)]
pub(crate) struct DockReceipts {
    entries: VecDeque<DockReceipt>,
}

struct DockReceipt {
    key: String,
    /// The request without its key; reusing a key for a different dock is rejected.
    params: LayoutDockParams,
    result: LayoutDockResult,
}

impl DockReceipts {
    fn find(&self, key: &str) -> Option<&DockReceipt> {
        self.entries.iter().find(|receipt| receipt.key == key)
    }

    fn record(&mut self, key: String, params: LayoutDockParams, result: LayoutDockResult) {
        while self.entries.len() >= DOCK_RECEIPT_LIMIT {
            self.entries.pop_front();
        }
        self.entries.push_back(DockReceipt {
            key,
            params,
            result,
        });
    }
}

#[derive(Debug)]
struct DockRejection {
    code: &'static str,
    message: String,
}

fn reject(code: &'static str, message: impl Into<String>) -> DockRejection {
    DockRejection {
        code,
        message: message.into(),
    }
}

/// Where planned content lands.
enum DockDestination {
    /// A rearrangement inside the source tab.
    SameTab,
    /// Beside content of another existing tab.
    ExistingTab {
        ws_idx: usize,
        tab_idx: usize,
    },
    NewTab {
        ws_idx: usize,
        label: Option<String>,
    },
    NewWorkspace {
        label: Option<String>,
    },
}

/// The resolved source of a dock.
struct DockSourceContext {
    ws_idx: usize,
    tab_idx: usize,
    /// The moved pane; None when a whole tab moves.
    pane: Option<PaneId>,
    /// The source tab's current tree.
    tree: Node,
    /// What moves: the pane alone, or the tab's whole tree.
    content: Node,
    /// The pane focused within the moved content.
    content_focus: PaneId,
    /// All of the source tab's content moves.
    whole_tab_moves: bool,
}

/// A fully validated dock.
struct DockPlan {
    source_ws: usize,
    source_tab: usize,
    source_pane: Option<PaneId>,
    /// Moved panes in source layout order.
    moved: Vec<PaneId>,
    destination: DockDestination,
    /// The destination tab's tree after the dock (the moved content alone for new tabs/spaces).
    tree: Node,
    /// The destination tab's focus after the dock.
    focus: PaneId,
    /// The source tab's tree after its pane leaves (pane sources from multi-pane tabs only).
    source_remaining: Option<Node>,
    /// The source tab is removed because all of its content moves elsewhere.
    source_tab_removed: bool,
    /// The source space is removed because all of its content moves elsewhere.
    source_workspace_removed: bool,
    expected: DockExpectation,
    area: Rect,
}

impl DockPlan {
    fn destination_workspace(&self) -> Option<usize> {
        match self.destination {
            DockDestination::SameTab => Some(self.source_ws),
            DockDestination::ExistingTab { ws_idx, .. }
            | DockDestination::NewTab { ws_idx, .. } => Some(ws_idx),
            DockDestination::NewWorkspace { .. } => None,
        }
    }

    fn cross_workspace(&self) -> bool {
        self.destination_workspace() != Some(self.source_ws)
    }
}

/// Where an applied dock put the content.
struct DockInstalled {
    ws_idx: usize,
    tab_idx: usize,
    created_workspace: bool,
    created_tab: bool,
}

impl App {
    pub(super) fn handle_layout_dock(&mut self, id: String, params: LayoutDockParams) -> String {
        if let Err(rejection) = validate_dock_params(&params) {
            return encode_error(id, rejection.code, rejection.message);
        }
        let receipt_key = if params.dry_run {
            None
        } else {
            params.request_key.clone()
        };
        let comparable = LayoutDockParams {
            request_key: None,
            ..params.clone()
        };
        if let Some(key) = &receipt_key {
            if let Some(receipt) = self.dock_receipts.find(key) {
                if receipt.params != comparable {
                    return encode_error(
                        id,
                        "invalid_params",
                        "request_key was already used for a different dock",
                    );
                }
                // Say so: the server's focus follow-up must not run again for a retry.
                let dock = Box::new(LayoutDockResult {
                    replayed: true,
                    ..receipt.result.clone()
                });
                return encode_success(id, ResponseResult::LayoutDock { dock });
            }
        }

        let plan = match self.plan_layout_dock(&params) {
            Ok(plan) => plan,
            Err(rejection) => return encode_error(id, rejection.code, rejection.message),
        };
        let result = if params.dry_run {
            self.dry_run_dock_result(&plan)
        } else {
            match self.commit_layout_dock(plan, params.focus) {
                Ok(result) => result,
                Err(rejection) => return encode_error(id, rejection.code, rejection.message),
            }
        };
        if let Some(key) = receipt_key {
            self.dock_receipts.record(key, comparable, result.clone());
        }
        encode_success(
            id,
            ResponseResult::LayoutDock {
                dock: Box::new(result),
            },
        )
    }

    fn plan_layout_dock(&self, params: &LayoutDockParams) -> Result<DockPlan, DockRejection> {
        let source = self.resolve_dock_source(&params.source)?;
        let source_workspace = &self.state.workspaces[source.ws_idx];
        let source_tab = &source_workspace.tabs[source.tab_idx];
        let moved = layout::node_pane_ids(&source.content);
        if moved
            .iter()
            .any(|pane| self.overlay_panes.contains_key(pane))
        {
            return Err(reject(
                "unsupported_source",
                "temporary overlay panes cannot be docked",
            ));
        }
        if source_tab.zoomed {
            return Err(reject(
                "zoomed_tab",
                "the source tab is zoomed; unzoom it before docking",
            ));
        }
        let share = params.ratio.unwrap_or(DEFAULT_DOCK_SHARE);
        let source_fingerprint = tab_fingerprint(source_workspace, source.tab_idx);

        let (destination, tree, focus, target_fingerprint) = match &params.target {
            DockTarget::Pane { pane_id } => {
                let side = required_side(params.edge)?;
                let not_found = || reject("target_not_found", format!("pane {pane_id} not found"));
                let (ws_idx, target_pane) = self.parse_pane_id(pane_id).ok_or_else(not_found)?;
                let tab_idx = self.state.workspaces[ws_idx]
                    .find_tab_index_for_pane(target_pane)
                    .ok_or_else(not_found)?;
                let (destination, tree, focus) = self.plan_beside(
                    &source,
                    ws_idx,
                    tab_idx,
                    DockAnchor::Pane(target_pane),
                    side,
                    share,
                    params.focus,
                )?;
                let fingerprint = tab_fingerprint(&self.state.workspaces[ws_idx], tab_idx);
                (destination, tree, focus, fingerprint)
            }
            DockTarget::Tab { tab_id } => {
                let side = required_side(params.edge)?;
                let (ws_idx, tab_idx) = self
                    .parse_tab_id(tab_id)
                    .ok_or_else(|| reject("target_not_found", format!("tab {tab_id} not found")))?;
                let (destination, tree, focus) = self.plan_beside(
                    &source,
                    ws_idx,
                    tab_idx,
                    DockAnchor::Root,
                    side,
                    share,
                    params.focus,
                )?;
                let fingerprint = tab_fingerprint(&self.state.workspaces[ws_idx], tab_idx);
                (destination, tree, focus, fingerprint)
            }
            DockTarget::NewTab {
                workspace_id,
                label,
            } => {
                let ws_idx = match workspace_id {
                    Some(raw) => self.parse_workspace_id(raw).ok_or_else(|| {
                        reject("target_not_found", format!("workspace {raw} not found"))
                    })?,
                    None => source.ws_idx,
                };
                if ws_idx == source.ws_idx && source.whole_tab_moves {
                    return Err(reject(
                        "no_change",
                        "the content already fills its own tab in this workspace",
                    ));
                }
                let fingerprint = format!("new_tab:{}", self.state.workspaces[ws_idx].id);
                (
                    DockDestination::NewTab {
                        ws_idx,
                        label: label.clone(),
                    },
                    source.content.clone(),
                    source.content_focus,
                    fingerprint,
                )
            }
            DockTarget::NewWorkspace { label } => {
                if source.whole_tab_moves && source_workspace.tabs.len() == 1 {
                    // The space would only be rebuilt under a new identity, dropping its name
                    // and worktree membership.
                    return Err(reject(
                        "no_change",
                        "the content already fills its own space",
                    ));
                }
                (
                    DockDestination::NewWorkspace {
                        label: label.clone(),
                    },
                    source.content.clone(),
                    source.content_focus,
                    "new_workspace".to_string(),
                )
            }
        };

        let destination_ws = match &destination {
            DockDestination::SameTab => None,
            DockDestination::ExistingTab { ws_idx, .. }
            | DockDestination::NewTab { ws_idx, .. } => Some(*ws_idx),
            DockDestination::NewWorkspace { .. } => None,
        };
        if std::iter::once(source.ws_idx)
            .chain(destination_ws)
            .any(|ws_idx| self.worktree_removal_in_progress(ws_idx))
        {
            // The removal may shut these terminals down and later restore them by space; moving
            // content in or out underneath it is not supported.
            return Err(reject(
                "worktree_operation_in_progress",
                "a worktree removal is in progress for this space",
            ));
        }
        let moves_out = !matches!(destination, DockDestination::SameTab);
        let source_tab_removed = moves_out && source.whole_tab_moves;
        let source_workspace_removed = source_tab_removed && source_workspace.tabs.len() == 1;
        if source_workspace_removed
            && self
                .state
                .workspace_close_would_close_worktree_group(source.ws_idx)
        {
            return Err(reject(
                "worktree_parent_source",
                "this space leads a worktree group, so it cannot be emptied by a dock",
            ));
        }

        let expected = DockExpectation {
            source: source_fingerprint,
            target: target_fingerprint,
        };
        if params
            .expected
            .as_ref()
            .is_some_and(|stated| *stated != expected)
        {
            return Err(reject(
                "layout_changed",
                "the layout changed after the dock was previewed",
            ));
        }

        let area = params.area.map_or(self.state.view.terminal_area, |area| {
            Rect::new(0, 0, area.width, area.height)
        });
        let mut current_tiles: HashMap<PaneId, Rect> =
            layout::node_tiles(&source.tree, area).into_iter().collect();
        if let DockDestination::ExistingTab { ws_idx, tab_idx } = &destination {
            current_tiles.extend(layout::node_tiles(
                self.state.workspaces[*ws_idx].tabs[*tab_idx].layout.root(),
                area,
            ));
        }
        if let Some(pane) = undersized_pane(&tree, area, &current_tiles) {
            let label = self.dock_public_pane_id(pane).unwrap_or_default();
            return Err(reject(
                "too_small",
                format!(
                    "not enough room: pane {label} would be smaller than \
                     {DOCK_MIN_TILE_COLS}x{DOCK_MIN_TILE_ROWS} cells"
                ),
            ));
        }

        let source_remaining = match source.pane {
            Some(pane) if moves_out && !source.whole_tab_moves => {
                Some(layout::tree_without(&source.tree, pane).ok_or_else(|| {
                    reject("dock_failed", "the source layout could not be planned")
                })?)
            }
            _ => None,
        };

        Ok(DockPlan {
            source_ws: source.ws_idx,
            source_tab: source.tab_idx,
            source_pane: source.pane,
            moved,
            destination,
            tree,
            focus,
            source_remaining,
            source_tab_removed,
            source_workspace_removed,
            expected,
            area,
        })
    }

    fn resolve_dock_source(&self, source: &DockSource) -> Result<DockSourceContext, DockRejection> {
        let (ws_idx, tab_idx, pane) = match source {
            DockSource::Pane { pane_id } => {
                let not_found = || reject("source_not_found", format!("pane {pane_id} not found"));
                let (ws_idx, pane) = self.parse_pane_id(pane_id).ok_or_else(not_found)?;
                let tab_idx = self.state.workspaces[ws_idx]
                    .find_tab_index_for_pane(pane)
                    .ok_or_else(not_found)?;
                (ws_idx, tab_idx, Some(pane))
            }
            DockSource::Tab { tab_id } => {
                let (ws_idx, tab_idx) = self
                    .parse_tab_id(tab_id)
                    .ok_or_else(|| reject("source_not_found", format!("tab {tab_id} not found")))?;
                (ws_idx, tab_idx, None)
            }
        };
        let tab = &self.state.workspaces[ws_idx].tabs[tab_idx];
        let tree = tab.layout.root().clone();
        Ok(DockSourceContext {
            ws_idx,
            tab_idx,
            pane,
            content: pane.map_or_else(|| tree.clone(), Node::Pane),
            content_focus: pane.unwrap_or_else(|| tab.layout.focused()),
            whole_tab_moves: pane.is_none() || tab.layout.pane_count() == 1,
            tree,
        })
    }

    /// Plans docking the source beside `anchor` in an existing tab.
    #[allow(clippy::too_many_arguments)] // Each argument is one resolved request field.
    fn plan_beside(
        &self,
        source: &DockSourceContext,
        ws_idx: usize,
        tab_idx: usize,
        anchor: DockAnchor,
        side: DockSide,
        share: f32,
        focus_moved: bool,
    ) -> Result<(DockDestination, Node, PaneId), DockRejection> {
        let tab = &self.state.workspaces[ws_idx].tabs[tab_idx];
        if tab.zoomed {
            return Err(reject(
                "zoomed_tab",
                "the target tab is zoomed; unzoom it before docking",
            ));
        }
        if (ws_idx, tab_idx) != (source.ws_idx, source.tab_idx) {
            let tree = layout::docked_tree(tab.layout.root(), anchor, &source.content, side, share)
                .ok_or_else(|| reject("dock_failed", "the docked layout could not be planned"))?;
            let focus = if focus_moved {
                source.content_focus
            } else {
                tab.layout.focused()
            };
            return Ok((
                DockDestination::ExistingTab { ws_idx, tab_idx },
                tree,
                focus,
            ));
        }

        let Some(pane) = source.pane else {
            return Err(reject(
                "invalid_relationship",
                "a tab cannot be docked into itself",
            ));
        };
        if anchor == DockAnchor::Pane(pane) {
            return Err(reject(
                "invalid_relationship",
                "a pane cannot be docked beside itself",
            ));
        }
        if source.whole_tab_moves {
            return Err(reject(
                "invalid_relationship",
                "a tab's only pane cannot be docked beside its own tab",
            ));
        }
        let tree = layout::rearranged_tree(&source.tree, pane, anchor, side, share)
            .ok_or_else(|| reject("dock_failed", "the rearranged layout could not be planned"))?;
        if tree == source.tree {
            return Err(reject("no_change", "the pane is already docked there"));
        }
        let focus = if focus_moved {
            pane
        } else {
            tab.layout.focused()
        };
        Ok((DockDestination::SameTab, tree, focus))
    }

    fn dry_run_dock_result(&self, plan: &DockPlan) -> LayoutDockResult {
        let panes =
            self.planned_dock_panes(&plan.tree, plan.focus, plan.area, &plan.moved, |pane| {
                self.dock_public_pane_id(pane)
            });
        let (workspace_id, tab_id) = match &plan.destination {
            DockDestination::SameTab => (
                Some(self.public_workspace_id(plan.source_ws)),
                self.public_tab_id(plan.source_ws, plan.source_tab),
            ),
            DockDestination::ExistingTab { ws_idx, tab_idx } => (
                Some(self.public_workspace_id(*ws_idx)),
                self.public_tab_id(*ws_idx, *tab_idx),
            ),
            DockDestination::NewTab { ws_idx, .. } => {
                (Some(self.public_workspace_id(*ws_idx)), None)
            }
            DockDestination::NewWorkspace { .. } => (None, None),
        };
        LayoutDockResult {
            changed: false,
            dry_run: true,
            replayed: false,
            expected: plan.expected.clone(),
            area: plan.area.into(),
            panes,
            pane_id_changes: Vec::new(),
            workspace_id,
            tab_id,
            focused_pane_id: self.dock_public_pane_id(plan.focus),
            target_layout: None,
            source_layout: None,
            created_workspace: None,
            created_tab: None,
            closed_tab_id: None,
            closed_workspace_id: None,
        }
    }

    fn commit_layout_dock(
        &mut self,
        plan: DockPlan,
        focus_requested: bool,
    ) -> Result<LayoutDockResult, DockRejection> {
        let previous_focus = self.state.current_pane_focus_target();
        let source_workspace_id = self.public_workspace_id(plan.source_ws);
        let source_tab_number = self.state.workspaces[plan.source_ws].tabs[plan.source_tab].number;
        let source_tab_id = self
            .public_tab_id(plan.source_ws, plan.source_tab)
            .ok_or_else(|| reject("dock_failed", "the source tab disappeared"))?;
        let previous_ids: Vec<(PaneId, String)> = plan
            .moved
            .iter()
            .filter_map(|pane| Some((*pane, self.public_pane_id(plan.source_ws, *pane)?)))
            .collect();
        let cross_workspace = plan.cross_workspace();
        let same_tab = matches!(plan.destination, DockDestination::SameTab);
        let DockPlan {
            source_ws,
            source_tab,
            source_pane,
            moved,
            destination,
            tree,
            focus,
            source_remaining,
            source_tab_removed,
            source_workspace_removed,
            expected,
            area,
        } = plan;

        let installed = if same_tab {
            let layout = &mut self.state.workspaces[source_ws].tabs[source_tab].layout;
            if !layout.replace_tree(tree, focus) {
                tracing::error!("layout.dock: the planned rearrangement did not match its tab");
                return Err(reject(
                    "dock_failed",
                    "the planned layout no longer matches the tab; nothing changed",
                ));
            }
            DockInstalled {
                ws_idx: source_ws,
                tab_idx: source_tab,
                created_workspace: false,
                created_tab: false,
            }
        } else {
            let destination_tab_number = match &destination {
                DockDestination::ExistingTab { ws_idx, tab_idx } => {
                    Some(self.state.workspaces[*ws_idx].tabs[*tab_idx].number)
                }
                _ => None,
            };
            let workspace = &mut self.state.workspaces[source_ws];
            let origin = if source_tab_removed {
                workspace.tab_lift_origin(source_tab)
            } else {
                workspace.pane_lift_origin(source_tab)
            };
            let Some(origin) = origin else {
                return Err(reject("dock_failed", "the source tab disappeared"));
            };
            let lifted = match (source_tab_removed, source_pane, source_remaining) {
                (true, _, _) => workspace.lift_tab_for_dock(source_tab),
                (false, Some(pane), Some(remaining)) => {
                    workspace.lift_pane_for_dock(source_tab, pane, remaining)
                }
                _ => None,
            };
            let Some(lifted) = lifted else {
                tracing::error!("layout.dock: the planned source could not be lifted");
                return Err(reject(
                    "dock_failed",
                    "the source no longer matches the plan; nothing changed",
                ));
            };
            match self.install_lifted(
                destination,
                destination_tab_number,
                tree,
                focus,
                lifted,
                source_ws,
            ) {
                Ok(installed) => installed,
                Err(lifted) => {
                    let restored = self.state.workspaces[source_ws].restore_lifted(
                        origin,
                        lifted,
                        self.event_tx.clone(),
                        self.render_notify.clone(),
                        self.render_dirty.clone(),
                    );
                    tracing::error!(
                        restored,
                        "layout.dock: the planned destination did not accept the content"
                    );
                    if restored {
                        return Err(reject(
                            "dock_failed",
                            "the destination no longer matches the plan; nothing changed",
                        ));
                    }
                    self.state.mark_session_dirty();
                    self.schedule_session_save();
                    return Err(reject(
                        "dock_failed",
                        "the destination no longer matches the plan; the content was kept in a \
                         new tab of its space",
                    ));
                }
            }
        };
        let DockInstalled {
            ws_idx: mut dest_ws,
            tab_idx: dest_tab,
            created_workspace,
            created_tab,
        } = installed;

        if cross_workspace {
            if let Some(workspace) = self.state.workspaces.get_mut(source_ws) {
                for pane in &moved {
                    workspace.unregister_moved_pane(*pane);
                }
            }
            for (pane, previous_pane_id) in &previous_ids {
                self.state
                    .public_pane_id_aliases
                    .insert(previous_pane_id.clone(), *pane);
            }
            let order: Vec<PaneId> =
                layout::node_pane_ids(self.state.workspaces[dest_ws].tabs[dest_tab].layout.root())
                    .into_iter()
                    .filter(|pane| moved.contains(pane))
                    .collect();
            self.state.workspaces[dest_ws].register_moved_panes(&order);
        }
        if !same_tab {
            // As after `pane.move`: content that changed tabs is addressed by its own raw id. A
            // rearrangement inside one tab leaves legacy raw-id aliases alone.
            for pane in &moved {
                self.state.remove_alias_shadowed_by_new_pane(*pane);
            }
        }

        let mut workspace_removed = false;
        if source_workspace_removed {
            if self
                .state
                .workspaces
                .get(source_ws)
                .is_some_and(|workspace| workspace.tabs.is_empty())
            {
                self.state.workspaces.remove(source_ws);
                self.adjust_selection_after_workspace_removal(source_ws);
                if dest_ws > source_ws {
                    dest_ws -= 1;
                }
                workspace_removed = true;
            } else {
                tracing::error!("layout.dock: the emptied source space still has tabs");
            }
        }

        let focus_follows = focus_requested || self.state.active.is_none();
        if focus_follows {
            self.state.switch_workspace_tab(dest_ws, dest_tab);
            let focused = self.state.workspaces[dest_ws].tabs[dest_tab]
                .layout
                .focused();
            self.state
                .record_pane_focus_change(previous_focus, dest_ws, focused);
            self.state.mode = crate::app::Mode::Terminal;
        }
        if cross_workspace {
            let workspace_id = self.state.workspaces[dest_ws].id.clone();
            self.retarget_moved_pane_references(&moved, &workspace_id);
        }
        self.reindex_positional_pane_refs(&moved, cross_workspace && focus_follows);
        self.state.mark_session_dirty();
        self.schedule_session_save();

        let dest_layout = &self.state.workspaces[dest_ws].tabs[dest_tab].layout;
        let dest_tree = dest_layout.root().clone();
        let dest_focus = dest_layout.focused();
        let panes = self.planned_dock_panes(&dest_tree, dest_focus, area, &moved, |pane| {
            self.public_pane_id(dest_ws, pane)
        });
        let pane_id_changes = previous_ids
            .iter()
            .filter_map(|(pane, previous_pane_id)| {
                let pane_id = self.public_pane_id(dest_ws, *pane)?;
                (pane_id != *previous_pane_id).then(|| DockPaneIdChange {
                    previous_pane_id: previous_pane_id.clone(),
                    pane_id,
                })
            })
            .collect();
        let target_layout = self.pane_layout_snapshot(dest_ws, dest_tab);
        let source_layout = if same_tab || source_tab_removed {
            None
        } else {
            self.parse_workspace_id(&source_workspace_id)
                .and_then(|ws_idx| {
                    let tab_idx = self.state.workspaces[ws_idx]
                        .tabs
                        .iter()
                        .position(|tab| tab.number == source_tab_number)?;
                    Some((ws_idx, tab_idx))
                })
                .and_then(|(ws_idx, tab_idx)| self.pane_layout_snapshot(ws_idx, tab_idx))
        };
        let created_workspace = created_workspace.then(|| self.workspace_info(dest_ws));
        let created_tab = if created_tab {
            self.tab_info(dest_ws, dest_tab)
        } else {
            None
        };
        let closed_tab_id = source_tab_removed.then(|| source_tab_id.clone());
        let closed_workspace_id = workspace_removed.then(|| source_workspace_id.clone());
        self.dock_absorbed_tab = closed_tab_id
            .clone()
            .zip(self.public_tab_id(dest_ws, dest_tab));

        if let Some(tab_id) = &closed_tab_id {
            self.emit_event(EventEnvelope {
                event: EventKind::TabClosed,
                data: EventData::TabClosed {
                    tab_id: tab_id.clone(),
                    workspace_id: source_workspace_id.clone(),
                },
            });
        }
        if let Some(workspace_id) = &closed_workspace_id {
            self.emit_event(EventEnvelope {
                event: EventKind::WorkspaceClosed,
                data: EventData::WorkspaceClosed {
                    workspace_id: workspace_id.clone(),
                    workspace: None,
                },
            });
        }
        if let Some(workspace) = &created_workspace {
            self.emit_event(EventEnvelope {
                event: EventKind::WorkspaceCreated,
                data: EventData::WorkspaceCreated {
                    workspace: workspace.clone(),
                },
            });
        }
        if let Some(tab) = &created_tab {
            self.emit_event(EventEnvelope {
                event: EventKind::TabCreated,
                data: EventData::TabCreated { tab: tab.clone() },
            });
        }
        if !same_tab {
            // The first event carries the operation's created and closed records, so consumers
            // that count them see each exactly once.
            for (index, (pane, previous_pane_id)) in previous_ids.iter().enumerate() {
                let Some(info) = self.pane_info(dest_ws, *pane) else {
                    continue;
                };
                let primary = index == 0;
                self.emit_event(EventEnvelope {
                    event: EventKind::PaneMoved,
                    data: EventData::PaneMoved {
                        previous_pane_id: previous_pane_id.clone(),
                        previous_workspace_id: source_workspace_id.clone(),
                        previous_tab_id: source_tab_id.clone(),
                        pane: Box::new(info),
                        created_workspace: created_workspace.clone().filter(|_| primary),
                        created_tab: created_tab.clone().filter(|_| primary),
                        closed_workspace_id: closed_workspace_id.clone().filter(|_| primary),
                        closed_tab_id: closed_tab_id.clone().filter(|_| primary),
                    },
                });
            }
        }
        if let Some(layout) = &source_layout {
            self.emit_layout_updated_snapshot(layout.clone());
        }
        if let Some(layout) = &target_layout {
            self.emit_layout_updated_snapshot(layout.clone());
        }

        Ok(LayoutDockResult {
            changed: true,
            dry_run: false,
            replayed: false,
            expected,
            area: area.into(),
            panes,
            pane_id_changes,
            workspace_id: Some(self.public_workspace_id(dest_ws)),
            tab_id: self.public_tab_id(dest_ws, dest_tab),
            focused_pane_id: self.public_pane_id(dest_ws, dest_focus),
            target_layout,
            source_layout,
            created_workspace,
            created_tab,
            closed_tab_id,
            closed_workspace_id,
        })
    }

    /// Installs lifted content at its planned destination, giving the content back when the
    /// destination no longer matches the plan.
    fn install_lifted(
        &mut self,
        destination: DockDestination,
        destination_tab_number: Option<usize>,
        tree: Node,
        focus: PaneId,
        lifted: LiftedTree,
        source_ws: usize,
    ) -> Result<DockInstalled, LiftedTree> {
        match destination {
            DockDestination::ExistingTab { ws_idx, .. } => {
                // A removed source tab may have shifted the destination's index; find it by its
                // stable public number.
                let Some(tab_idx) = destination_tab_number.and_then(|number| {
                    self.state
                        .workspaces
                        .get(ws_idx)?
                        .tabs
                        .iter()
                        .position(|tab| tab.number == number)
                }) else {
                    return Err(lifted);
                };
                self.state.workspaces[ws_idx].graft_lifted(tab_idx, tree, Some(focus), lifted)?;
                Ok(DockInstalled {
                    ws_idx,
                    tab_idx,
                    created_workspace: false,
                    created_tab: false,
                })
            }
            DockDestination::NewTab { ws_idx, label } => {
                let Some(workspace) = self.state.workspaces.get_mut(ws_idx) else {
                    return Err(lifted);
                };
                let tab_idx = workspace.push_lifted_tab(
                    lifted,
                    label,
                    self.event_tx.clone(),
                    self.render_notify.clone(),
                    self.render_dirty.clone(),
                );
                Ok(DockInstalled {
                    ws_idx,
                    tab_idx,
                    created_workspace: false,
                    created_tab: true,
                })
            }
            DockDestination::NewWorkspace { label } => {
                let identity_cwd = self.dock_identity_cwd(source_ws, &lifted);
                let workspace = Workspace::from_lifted(
                    label,
                    None,
                    identity_cwd,
                    lifted,
                    self.event_tx.clone(),
                    self.render_notify.clone(),
                    self.render_dirty.clone(),
                );
                self.state.workspaces.push(workspace);
                Ok(DockInstalled {
                    ws_idx: self.state.workspaces.len() - 1,
                    tab_idx: 0,
                    created_workspace: true,
                    created_tab: true,
                })
            }
            DockDestination::SameTab => Err(lifted),
        }
    }

    /// A new space takes its identity from the directory of the moved content's identity pane
    /// (a moved tab's root pane, or the moved pane itself), as a tab made from it does.
    fn dock_identity_cwd(&self, source_ws: usize, lifted: &LiftedTree) -> std::path::PathBuf {
        lifted
            .panes
            .get(&lifted.identity_pane)
            .or_else(|| lifted.panes.get(&lifted.focus))
            .and_then(|pane| self.state.terminals.get(&pane.attached_terminal_id))
            .map(|terminal| terminal.cwd.clone())
            .or_else(|| {
                self.state
                    .workspaces
                    .get(source_ws)
                    .map(|workspace| workspace.identity_cwd.clone())
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| "/".into()))
    }

    fn adjust_selection_after_workspace_removal(&mut self, removed: usize) {
        let Some(last) = self.state.workspaces.len().checked_sub(1) else {
            self.state.active = None;
            self.state.selected = 0;
            return;
        };
        if let Some(active) = self.state.active {
            if active == removed {
                self.state.active = Some(removed.min(last));
            } else if active > removed {
                self.state.active = Some(active - 1);
            }
        }
        if self.state.selected == removed {
            self.state.selected = removed.min(last);
        } else if self.state.selected > removed {
            self.state.selected -= 1;
        }
    }

    /// Workspace-scoped references to moved panes follow them into their new space.
    fn retarget_moved_pane_references(&mut self, moved: &[PaneId], workspace_id: &str) {
        if let Some(focus) = self.state.previous_pane_focus.as_mut() {
            if moved.contains(&focus.pane_id) {
                focus.workspace_id = workspace_id.to_string();
            }
        }
        if let Some(target) = self
            .state
            .toast
            .as_mut()
            .and_then(|toast| toast.target.as_mut())
        {
            if moved.contains(&target.pane_id) {
                target.workspace_id = workspace_id.to_string();
            }
        }
        for notification in self.state.pending_agent_notifications.values_mut() {
            if moved.contains(&notification.pane_id) {
                notification.workspace_id = workspace_id.to_string();
            }
        }
    }

    /// Index-based pane references (overlay origins, last reported focus) follow moved panes and
    /// spaces shifted by a removed space.
    ///
    /// The last reported focus is the exception when focus went with a moved pane into another
    /// space: the pane keeps terminal focus but its space changed, so the record is cleared and
    /// the next focus sync reports the new space, as it does after `pane.move`. A moved pane
    /// left without focus is re-resolved instead, so its focus-out reaches it in its new space.
    fn reindex_positional_pane_refs(&mut self, moved: &[PaneId], focus_moved_space: bool) {
        let overlay_locations: Vec<(PaneId, usize, usize)> = self
            .overlay_panes
            .keys()
            .filter_map(|pane| {
                let (ws_idx, _) = self.find_pane(*pane)?;
                let tab_idx = self.state.workspaces[ws_idx].find_tab_index_for_pane(*pane)?;
                Some((*pane, ws_idx, tab_idx))
            })
            .collect();
        for (pane, ws_idx, tab_idx) in overlay_locations {
            if let Some(overlay) = self.overlay_panes.get_mut(&pane) {
                overlay.ws_idx = ws_idx;
                overlay.tab_idx = tab_idx;
            }
        }
        if let Some((_, pane)) = self.last_focus {
            self.last_focus = if focus_moved_space && moved.contains(&pane) {
                None
            } else {
                self.find_pane(pane).map(|(ws_idx, _)| (ws_idx, pane))
            };
        }
    }

    /// A worktree removal is pending for the space, or its terminals await restoration after a
    /// failed one.
    fn worktree_removal_in_progress(&self, ws_idx: usize) -> bool {
        let Some(workspace) = self.state.workspaces.get(ws_idx) else {
            return false;
        };
        self.pending_api_worktree_removes
            .contains_key(&workspace.id)
            || (!self.pending_worktree_remove_runtime_restores.is_empty()
                && self
                    .state
                    .pane_ids_for_workspace(ws_idx)
                    .iter()
                    .any(|pane| {
                        self.pending_worktree_remove_runtime_restores
                            .contains_key(pane)
                    }))
    }

    fn dock_public_pane_id(&self, pane: PaneId) -> Option<String> {
        let (ws_idx, _) = self.find_pane(pane)?;
        self.public_pane_id(ws_idx, pane)
    }

    /// A tree's panes as they render in `area`: pane chrome applied, in layout order.
    fn planned_dock_panes(
        &self,
        tree: &Node,
        focus: PaneId,
        area: Rect,
        moved: &[PaneId],
        public_id: impl Fn(PaneId) -> Option<String>,
    ) -> Vec<DockPlannedPane> {
        crate::ui::apply_pane_chrome(
            layout::node_panes(tree, area, focus),
            self.state.pane_borders,
            self.state.pane_gaps,
            self.state.pane_outer_borders,
        )
        .into_iter()
        .filter_map(|pane| {
            Some(DockPlannedPane {
                pane_id: public_id(pane.id)?,
                moved: moved.contains(&pane.id),
                focused: pane.is_focused,
                rect: pane.rect.into(),
            })
        })
        .collect()
    }
}

fn validate_dock_params(params: &LayoutDockParams) -> Result<(), DockRejection> {
    if params
        .ratio
        .is_some_and(|ratio| !(MIN_DOCK_SHARE..=MAX_DOCK_SHARE).contains(&ratio))
    {
        return Err(reject(
            "invalid_params",
            "ratio must be between 0.1 and 0.9",
        ));
    }
    if params
        .area
        .is_some_and(|area| area.width == 0 || area.height == 0)
    {
        return Err(reject(
            "invalid_params",
            "area must be at least one cell wide and tall",
        ));
    }
    if params
        .request_key
        .as_ref()
        .is_some_and(|key| key.is_empty() || key.len() > DOCK_REQUEST_KEY_MAX_LEN)
    {
        return Err(reject(
            "invalid_params",
            "request_key must be between 1 and 128 bytes",
        ));
    }
    if matches!(
        params.target,
        DockTarget::Pane { .. } | DockTarget::Tab { .. }
    ) {
        required_side(params.edge)?;
    }
    Ok(())
}

fn required_side(edge: Option<DockEdge>) -> Result<DockSide, DockRejection> {
    let edge = edge.ok_or_else(|| {
        reject(
            "invalid_params",
            "edge is required when docking beside a pane or tab",
        )
    })?;
    Ok(match edge {
        DockEdge::Left => DockSide::Left,
        DockEdge::Right => DockSide::Right,
        DockEdge::Top => DockSide::Top,
        DockEdge::Bottom => DockSide::Bottom,
    })
}

/// The first pane that the planned tree makes smaller than the minimum tile in a dimension it
/// shrinks. Zero-sized areas (no view yet) have no geometry to check.
fn undersized_pane(tree: &Node, area: Rect, current: &HashMap<PaneId, Rect>) -> Option<PaneId> {
    if area.width == 0 || area.height == 0 {
        return None;
    }
    layout::node_tiles(tree, area)
        .into_iter()
        .find_map(|(pane, tile)| {
            let before = current.get(&pane);
            let narrower = before.is_none_or(|before| tile.width < before.width);
            let shorter = before.is_none_or(|before| tile.height < before.height);
            let too_narrow = narrower && tile.width < DOCK_MIN_TILE_COLS;
            let too_short = shorter && tile.height < DOCK_MIN_TILE_ROWS;
            (too_narrow || too_short).then_some(pane)
        })
}

/// An opaque fingerprint of a tab's structure: its identity, zoom, splits, ratios, and panes.
/// Terminal output, agent status, and focus never change it.
fn tab_fingerprint(workspace: &Workspace, tab_idx: usize) -> String {
    let Some(tab) = workspace.tabs.get(tab_idx) else {
        return String::new();
    };
    let mut encoded = format!("{}#{}", workspace.id, tab.number);
    if tab.zoomed {
        encoded.push('z');
    }
    encode_tree(tab.layout.root(), &mut encoded);
    format!("{:016x}", fnv1a(encoded.as_bytes()))
}

fn encode_tree(node: &Node, out: &mut String) {
    match node {
        Node::Pane(pane) => {
            let _ = write!(out, "p{}", pane.raw());
        }
        Node::Split {
            direction,
            ratio,
            first,
            second,
        } => {
            let axis = match direction {
                Direction::Horizontal => 'h',
                Direction::Vertical => 'v',
            };
            let _ = write!(out, "{axis}{:08x}(", ratio.to_bits());
            encode_tree(first, out);
            out.push(',');
            encode_tree(second, out);
            out.push(')');
        }
    }
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{
        DockArea, ErrorBody, ErrorResponse, Method, Request, SuccessResponse,
    };
    use crate::config::Config;
    use crate::terminal::TerminalId;

    /// alpha (space 0): tab 0 = a1 | (a2 / a3), focus a3; tab 1 "logs" = a4.
    /// beta (space 1): tab 0 = b1 | b2, focus b2.
    struct Fixture {
        app: App,
        a: [PaneId; 4],
        b: [PaneId; 2],
    }

    fn app_with(workspaces: Vec<Workspace>) -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = workspaces;
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.ensure_test_terminals();
        app
    }

    fn fixture() -> Fixture {
        let mut alpha = Workspace::test_new("alpha");
        let a1 = alpha.tabs[0].root_pane;
        let a2 = alpha.test_split(Direction::Horizontal);
        let a3 = alpha.test_split(Direction::Vertical);
        let logs = alpha.test_add_tab(Some("logs"));
        let a4 = alpha.tabs[logs].root_pane;
        let mut beta = Workspace::test_new("beta");
        let b1 = beta.tabs[0].root_pane;
        let b2 = beta.test_split(Direction::Horizontal);
        Fixture {
            app: app_with(vec![alpha, beta]),
            a: [a1, a2, a3, a4],
            b: [b1, b2],
        }
    }

    fn public_pane(app: &App, pane: PaneId) -> String {
        app.dock_public_pane_id(pane)
            .expect("pane should have a public id")
    }

    fn public_tab(app: &App, ws_idx: usize, tab_idx: usize) -> String {
        app.public_tab_id(ws_idx, tab_idx)
            .expect("tab should have a public id")
    }

    fn pane_source(app: &App, pane: PaneId) -> DockSource {
        DockSource::Pane {
            pane_id: public_pane(app, pane),
        }
    }

    fn tab_source(app: &App, ws_idx: usize, tab_idx: usize) -> DockSource {
        DockSource::Tab {
            tab_id: public_tab(app, ws_idx, tab_idx),
        }
    }

    fn pane_target(app: &App, pane: PaneId) -> DockTarget {
        DockTarget::Pane {
            pane_id: public_pane(app, pane),
        }
    }

    fn tab_target(app: &App, ws_idx: usize, tab_idx: usize) -> DockTarget {
        DockTarget::Tab {
            tab_id: public_tab(app, ws_idx, tab_idx),
        }
    }

    fn params(source: DockSource, target: DockTarget, edge: Option<DockEdge>) -> LayoutDockParams {
        LayoutDockParams {
            source,
            target,
            edge,
            ratio: None,
            area: Some(DockArea {
                width: 120,
                height: 40,
            }),
            dry_run: false,
            expected: None,
            request_key: None,
            focus: true,
        }
    }

    fn run_dock(app: &mut App, params: LayoutDockParams) -> Result<LayoutDockResult, ErrorBody> {
        let response = app.handle_api_request(Request {
            id: "dock".into(),
            method: Method::LayoutDock(params),
        });
        if let Ok(success) = serde_json::from_str::<SuccessResponse>(&response) {
            let ResponseResult::LayoutDock { dock } = success.result else {
                panic!("expected a layout.dock result, got {response}");
            };
            return Ok(*dock);
        }
        let error: ErrorResponse = serde_json::from_str(&response)
            .unwrap_or_else(|_| panic!("unexpected response {response}"));
        Err(error.error)
    }

    fn event_kinds(app: &App) -> Vec<EventKind> {
        app.event_hub
            .events_after(0)
            .iter()
            .map(|(_, envelope)| envelope.event)
            .collect()
    }

    fn terminal(app: &App, pane: PaneId) -> TerminalId {
        let (ws_idx, _) = app.find_pane(pane).expect("pane should exist");
        let workspace = &app.state.workspaces[ws_idx];
        let tab_idx = workspace
            .find_tab_index_for_pane(pane)
            .expect("pane should be in a tab");
        workspace.tabs[tab_idx]
            .terminal_id(pane)
            .expect("pane should have a terminal")
            .clone()
    }

    /// Agent targets resolve only for panes with a detected agent.
    fn detect_agent(app: &mut App, pane: PaneId) {
        let terminal_id = terminal(app, pane);
        app.state
            .terminals
            .get_mut(&terminal_id)
            .expect("test terminals are seeded")
            .set_detected_state(
                Some(crate::detect::Agent::Pi),
                crate::detect::AgentState::Idle,
            );
    }

    fn tree(app: &App, ws_idx: usize, tab_idx: usize) -> Node {
        app.state.workspaces[ws_idx].tabs[tab_idx]
            .layout
            .root()
            .clone()
    }

    fn split(direction: Direction, ratio: f32, first: Node, second: Node) -> Node {
        Node::Split {
            direction,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Everything a rejected dock must leave untouched.
    fn signature(app: &App) -> String {
        let mut parts = vec![format!(
            "active={:?} selected={} mode={:?}",
            app.state.active, app.state.selected, app.state.mode
        )];
        for workspace in &app.state.workspaces {
            let mut numbers: Vec<_> = workspace
                .public_pane_numbers
                .iter()
                .map(|(pane, number)| (pane.raw(), *number))
                .collect();
            numbers.sort_unstable();
            parts.push(format!(
                "space {} label={:?} active_tab={} numbers={numbers:?}",
                workspace.id,
                workspace.custom_name,
                workspace.active_tab_index(),
            ));
            for tab in &workspace.tabs {
                let mut terminals: Vec<_> = tab
                    .panes
                    .iter()
                    .map(|(pane, state)| (pane.raw(), state.attached_terminal_id.to_string()))
                    .collect();
                terminals.sort_unstable();
                parts.push(format!(
                    "  tab #{} name={:?} root={:?} zoomed={} focus={:?} tree={:?} terminals={terminals:?}",
                    tab.number,
                    tab.custom_name,
                    tab.root_pane,
                    tab.zoomed,
                    tab.layout.focused(),
                    tab.layout.root(),
                ));
            }
        }
        let mut aliases: Vec<_> = app
            .state
            .public_pane_id_aliases
            .iter()
            .map(|(alias, pane)| (alias.clone(), pane.raw()))
            .collect();
        aliases.sort_unstable();
        parts.push(format!(
            "aliases={aliases:?} previous_focus={:?}",
            app.state.previous_pane_focus
        ));
        parts.join("\n")
    }

    fn assert_rejected_unchanged(app: &mut App, params: LayoutDockParams, code: &str) {
        let before = signature(app);
        let events_before = app.event_hub.events_after(0).len();
        let label = format!("{params:?}");
        let error = run_dock(app, params).expect_err(&format!("dock should be rejected: {label}"));
        assert_eq!(error.code, code, "{label}: {}", error.message);
        assert_eq!(signature(app), before, "{label} changed state");
        assert_eq!(
            app.event_hub.events_after(0).len(),
            events_before,
            "{label} emitted events"
        );
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn tab_docks_on_every_side_keep_both_subtrees_and_terminals() {
        let cases = [
            (DockEdge::Left, Direction::Horizontal, true),
            (DockEdge::Right, Direction::Horizontal, false),
            (DockEdge::Top, Direction::Vertical, true),
            (DockEdge::Bottom, Direction::Vertical, false),
        ];
        for (edge, direction, content_first) in cases {
            let Fixture { mut app, a, .. } = fixture();
            let alpha_tree = tree(&app, 0, 0);
            let beta_tree = tree(&app, 1, 0);
            let alpha_tab = public_tab(&app, 0, 0);
            let terminals: Vec<_> = a[..3].iter().map(|pane| terminal(&app, *pane)).collect();
            let previous: Vec<_> = a[..3].iter().map(|pane| public_pane(&app, *pane)).collect();
            let mut request = params(tab_source(&app, 0, 0), tab_target(&app, 1, 0), Some(edge));
            request.ratio = Some(0.3);

            let result = run_dock(&mut app, request).expect("tab dock should apply");

            let expected = if content_first {
                split(direction, 0.3, alpha_tree, beta_tree)
            } else {
                split(direction, 1.0 - 0.3, beta_tree, alpha_tree)
            };
            assert_eq!(tree(&app, 1, 0), expected, "{edge:?}");
            assert!(result.changed);
            assert_eq!(result.closed_tab_id.as_deref(), Some(alpha_tab.as_str()));
            assert_eq!(result.closed_workspace_id, None);
            assert_eq!(
                app.state.workspaces[0].tabs.len(),
                1,
                "alpha keeps its logs tab"
            );
            for (pane, terminal_id) in a[..3].iter().zip(&terminals) {
                assert_eq!(
                    &terminal(&app, *pane),
                    terminal_id,
                    "{edge:?} kept terminal"
                );
                assert_eq!(app.find_pane(*pane).map(|(ws, _)| ws), Some(1));
            }
            assert_eq!(result.pane_id_changes.len(), 3);
            for change in &result.pane_id_changes {
                assert!(previous.contains(&change.previous_pane_id));
                let moved = app.parse_pane_id(&change.pane_id).expect("new id resolves");
                assert_eq!(app.parse_pane_id(&change.previous_pane_id), Some(moved));
            }
            assert_eq!(
                result.focused_pane_id,
                app.public_pane_id(1, a[2]),
                "the moved tab keeps its focused pane"
            );
            assert_eq!(app.state.active, Some(1));
            assert_eq!(
                event_kinds(&app),
                vec![
                    EventKind::TabClosed,
                    EventKind::PaneMoved,
                    EventKind::PaneMoved,
                    EventKind::PaneMoved,
                    EventKind::LayoutUpdated,
                ]
            );
            app.state.assert_invariants_for_test();
        }
    }

    #[test]
    fn pane_dock_beside_a_pane_splits_only_that_pane_and_renumbers_across_spaces() {
        let Fixture { mut app, a, b } = fixture();
        let previous = public_pane(&app, a[2]);
        let terminal_before = terminal(&app, a[2]);
        detect_agent(&mut app, a[2]);
        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[1]),
            Some(DockEdge::Right),
        );

        let result = run_dock(&mut app, request).expect("pane dock should apply");

        assert_eq!(
            tree(&app, 1, 0),
            split(
                Direction::Horizontal,
                0.5,
                Node::Pane(b[0]),
                split(
                    Direction::Horizontal,
                    0.5,
                    Node::Pane(b[1]),
                    Node::Pane(a[2])
                ),
            )
        );
        assert_eq!(
            tree(&app, 0, 0),
            split(
                Direction::Horizontal,
                0.5,
                Node::Pane(a[0]),
                Node::Pane(a[1])
            ),
            "the moved pane's sibling takes its cells"
        );
        let new_id = app
            .public_pane_id(1, a[2])
            .expect("moved pane is numbered in beta");
        assert_ne!(new_id, previous);
        assert_eq!(
            result.pane_id_changes,
            vec![DockPaneIdChange {
                previous_pane_id: previous.clone(),
                pane_id: new_id.clone(),
            }]
        );
        assert_eq!(app.parse_pane_id(&previous), Some((1, a[2])));
        assert!(app.resolve_agent_target(&new_id).is_ok());
        assert!(
            app.resolve_agent_target(&previous).is_err(),
            "agent targets use the current public id, like pane.move"
        );
        assert_eq!(terminal(&app, a[2]), terminal_before);
        assert!(result.source_layout.is_some());
        assert!(result.target_layout.is_some());
        assert_eq!(result.panes.iter().filter(|pane| pane.moved).count(), 1);
        assert_eq!(
            event_kinds(&app),
            vec![
                EventKind::PaneMoved,
                EventKind::LayoutUpdated,
                EventKind::LayoutUpdated,
            ]
        );
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn unfocused_dock_keeps_the_active_space_and_target_focus() {
        let Fixture { mut app, a, b } = fixture();
        let mut request = params(
            pane_source(&app, a[0]),
            pane_target(&app, b[0]),
            Some(DockEdge::Top),
        );
        request.focus = false;

        run_dock(&mut app, request).expect("dock should apply");

        assert_eq!(app.state.active, Some(0));
        assert_eq!(app.state.workspaces[1].tabs[0].layout.focused(), b[1]);
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn same_tab_rearrangement_keeps_ids_and_terminals() {
        let Fixture { mut app, a, .. } = fixture();
        let ids: Vec<_> = a[..3].iter().map(|pane| public_pane(&app, *pane)).collect();
        let terminals: Vec<_> = a[..3].iter().map(|pane| terminal(&app, *pane)).collect();
        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, a[0]),
            Some(DockEdge::Left),
        );

        let result = run_dock(&mut app, request).expect("rearrangement should apply");

        assert_eq!(
            tree(&app, 0, 0),
            split(
                Direction::Horizontal,
                0.5,
                split(
                    Direction::Horizontal,
                    0.5,
                    Node::Pane(a[2]),
                    Node::Pane(a[0])
                ),
                Node::Pane(a[1]),
            )
        );
        assert!(result.pane_id_changes.is_empty());
        assert_eq!(result.closed_tab_id, None);
        assert_eq!(result.focused_pane_id.as_deref(), Some(ids[2].as_str()));
        for ((pane, id), terminal_id) in a[..3].iter().zip(&ids).zip(&terminals) {
            assert_eq!(&public_pane(&app, *pane), id);
            assert_eq!(&terminal(&app, *pane), terminal_id);
        }
        assert_eq!(event_kinds(&app), vec![EventKind::LayoutUpdated]);
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn rearranging_a_pane_to_the_whole_tab_edge_wraps_the_remaining_tree() {
        let Fixture { mut app, a, .. } = fixture();
        let request = params(
            pane_source(&app, a[0]),
            tab_target(&app, 0, 0),
            Some(DockEdge::Bottom),
        );

        run_dock(&mut app, request).expect("rearrangement should apply");

        assert_eq!(
            tree(&app, 0, 0),
            split(
                Direction::Vertical,
                0.5,
                split(Direction::Vertical, 0.5, Node::Pane(a[1]), Node::Pane(a[2])),
                Node::Pane(a[0]),
            )
        );
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn invalid_docks_are_rejected_with_nothing_changed() {
        let Fixture { mut app, a, b } = fixture();
        let left = Some(DockEdge::Left);
        let missing_pane = DockSource::Pane {
            pane_id: "missing".into(),
        };
        let cases = vec![
            (
                params(missing_pane, pane_target(&app, b[0]), left),
                "source_not_found",
            ),
            (
                params(
                    DockSource::Tab {
                        tab_id: "missing".into(),
                    },
                    pane_target(&app, b[0]),
                    left,
                ),
                "source_not_found",
            ),
            (
                params(
                    pane_source(&app, a[0]),
                    DockTarget::Pane {
                        pane_id: "missing".into(),
                    },
                    left,
                ),
                "target_not_found",
            ),
            (
                params(
                    pane_source(&app, a[0]),
                    DockTarget::NewTab {
                        workspace_id: Some("missing".into()),
                        label: None,
                    },
                    None,
                ),
                "target_not_found",
            ),
            (
                params(pane_source(&app, a[0]), pane_target(&app, a[0]), left),
                "invalid_relationship",
            ),
            (
                params(tab_source(&app, 0, 0), tab_target(&app, 0, 0), left),
                "invalid_relationship",
            ),
            (
                params(tab_source(&app, 0, 0), pane_target(&app, a[1]), left),
                "invalid_relationship",
            ),
            (
                params(pane_source(&app, a[3]), tab_target(&app, 0, 1), left),
                "invalid_relationship",
            ),
            (
                params(pane_source(&app, a[0]), pane_target(&app, b[0]), None),
                "invalid_params",
            ),
            (
                params(
                    tab_source(&app, 0, 1),
                    DockTarget::NewTab {
                        workspace_id: None,
                        label: None,
                    },
                    None,
                ),
                "no_change",
            ),
            (
                params(
                    pane_source(&app, a[3]),
                    DockTarget::NewTab {
                        workspace_id: None,
                        label: None,
                    },
                    None,
                ),
                "no_change",
            ),
            (
                params(
                    pane_source(&app, b[1]),
                    pane_target(&app, b[0]),
                    Some(DockEdge::Right),
                ),
                "no_change",
            ),
        ];
        for (request, code) in cases {
            assert_rejected_unchanged(&mut app, request, code);
        }

        for ratio in [0.05, 0.95, f32::NAN] {
            let mut request = params(pane_source(&app, a[0]), pane_target(&app, b[0]), left);
            request.ratio = Some(ratio);
            assert_rejected_unchanged(&mut app, request, "invalid_params");
        }
        let mut request = params(pane_source(&app, a[0]), pane_target(&app, b[0]), left);
        request.area = Some(DockArea {
            width: 0,
            height: 10,
        });
        assert_rejected_unchanged(&mut app, request, "invalid_params");
        let mut request = params(pane_source(&app, a[0]), pane_target(&app, b[0]), left);
        request.request_key = Some(String::new());
        assert_rejected_unchanged(&mut app, request, "invalid_params");

        let mut request = params(pane_source(&app, a[0]), pane_target(&app, b[0]), left);
        request.expected = Some(DockExpectation {
            source: "stale".into(),
            target: "stale".into(),
        });
        assert_rejected_unchanged(&mut app, request, "layout_changed");

        let mut request = params(
            pane_source(&app, a[0]),
            pane_target(&app, b[1]),
            Some(DockEdge::Right),
        );
        request.area = Some(DockArea {
            width: 20,
            height: 8,
        });
        assert_rejected_unchanged(&mut app, request, "too_small");
    }

    #[test]
    fn zoomed_tabs_reject_docks_on_either_side() {
        let Fixture { mut app, a, b } = fixture();
        app.state.workspaces[0].tabs[0].zoomed = true;
        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        assert_rejected_unchanged(&mut app, request, "zoomed_tab");

        app.state.workspaces[0].tabs[0].zoomed = false;
        app.state.workspaces[1].tabs[0].zoomed = true;
        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        assert_rejected_unchanged(&mut app, request, "zoomed_tab");
    }

    #[test]
    fn overlay_panes_and_tabs_holding_them_cannot_be_docked() {
        let Fixture { mut app, a, b } = fixture();
        app.overlay_panes.insert(
            a[2],
            crate::app::OverlayPaneState {
                ws_idx: 0,
                tab_idx: 0,
                previous_focus: a[0],
                previous_zoomed: false,
                temp_files: Vec::new(),
            },
        );
        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        assert_rejected_unchanged(&mut app, request, "unsupported_source");
        let request = params(
            tab_source(&app, 0, 0),
            tab_target(&app, 1, 0),
            Some(DockEdge::Left),
        );
        assert_rejected_unchanged(&mut app, request, "unsupported_source");
    }

    #[test]
    fn dry_run_reports_the_exact_committed_geometry_and_changes_nothing() {
        let Fixture { mut app, a, b } = fixture();
        let before = signature(&app);
        let mut request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[1]),
            Some(DockEdge::Right),
        );
        request.dry_run = true;

        let plan = run_dock(&mut app, request.clone()).expect("dry run should plan");

        assert!(!plan.changed);
        assert!(plan.dry_run);
        assert_eq!(signature(&app), before);
        assert!(event_kinds(&app).is_empty());
        assert_eq!(plan.workspace_id, Some(app.public_workspace_id(1)));
        assert_eq!(plan.tab_id, app.public_tab_id(1, 0));
        let ids: Vec<_> = plan.panes.iter().map(|pane| pane.pane_id.clone()).collect();
        assert_eq!(
            ids,
            vec![
                public_pane(&app, b[0]),
                public_pane(&app, b[1]),
                public_pane(&app, a[2])
            ]
        );
        let tiles = layout::node_tiles(&tree(&app, 1, 0), Rect::new(0, 0, 120, 40));
        assert_eq!(tiles[0].1, Rect::new(0, 0, 60, 40), "b1 keeps its cells");

        request.dry_run = false;
        request.expected = Some(plan.expected.clone());
        let applied = run_dock(&mut app, request).expect("previewed dock should apply");

        let shape = |result: &LayoutDockResult| {
            result
                .panes
                .iter()
                .map(|pane| (pane.rect, pane.moved, pane.focused))
                .collect::<Vec<_>>()
        };
        assert_eq!(shape(&applied), shape(&plan));
        assert_eq!(applied.area, plan.area);
        assert_eq!(applied.expected, plan.expected);
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn a_preview_goes_stale_when_either_layout_changes() {
        let Fixture { mut app, a, b } = fixture();
        let mut request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[1]),
            Some(DockEdge::Right),
        );
        request.dry_run = true;
        let plan = run_dock(&mut app, request.clone()).expect("dry run should plan");
        let other = params(
            pane_source(&app, a[1]),
            tab_target(&app, 1, 0),
            Some(DockEdge::Bottom),
        );
        run_dock(&mut app, other).expect("another dock should apply");

        request.dry_run = false;
        request.expected = Some(plan.expected);
        assert_rejected_unchanged(&mut app, request, "layout_changed");
    }

    #[test]
    fn request_keys_apply_a_dock_once() {
        let Fixture { mut app, a, b } = fixture();
        let mut request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[1]),
            Some(DockEdge::Right),
        );
        request.request_key = Some("drop-1".into());

        let first = run_dock(&mut app, request.clone()).expect("first attempt applies");
        let after_first = signature(&app);
        let events = event_kinds(&app).len();
        let replay = run_dock(&mut app, request.clone()).expect("retry replays");

        assert!(!first.replayed);
        assert!(replay.replayed, "a retry says it changed nothing this time");
        assert_eq!(
            LayoutDockResult {
                replayed: false,
                ..replay
            },
            first
        );
        assert_eq!(signature(&app), after_first);
        assert_eq!(event_kinds(&app).len(), events);

        request.edge = Some(DockEdge::Left);
        assert_rejected_unchanged(&mut app, request, "invalid_params");
    }

    fn linked_child(key: &str, checkout: &str) -> crate::workspace::WorktreeSpaceMembership {
        crate::workspace::WorktreeSpaceMembership {
            key: key.into(),
            label: "herdr".into(),
            repo_root: "/repo/herdr".into(),
            checkout_path: checkout.into(),
            is_linked_worktree: true,
        }
    }

    #[test]
    fn moving_a_spaces_last_content_removes_only_the_space_record() {
        let mut issue = Workspace::test_new("issue");
        issue.worktree_space = Some(linked_child("repo-key", "/repo/herdr-issue"));
        let moved = issue.tabs[0].root_pane;
        let other = Workspace::test_new("other");
        let target = other.tabs[0].root_pane;
        let mut app = app_with(vec![issue, other]);
        let issue_id = app.public_workspace_id(0);
        let issue_tab = public_tab(&app, 0, 0);
        let previous = public_pane(&app, moved);
        let request = params(
            pane_source(&app, moved),
            pane_target(&app, target),
            Some(DockEdge::Bottom),
        );

        let result = run_dock(&mut app, request).expect("dock should apply");

        assert_eq!(
            result.closed_workspace_id.as_deref(),
            Some(issue_id.as_str())
        );
        assert_eq!(result.closed_tab_id.as_deref(), Some(issue_tab.as_str()));
        assert_eq!(app.state.workspaces.len(), 1);
        assert_eq!(app.state.active, Some(0));
        assert_eq!(app.parse_pane_id(&previous), Some((0, moved)));
        assert_eq!(
            event_kinds(&app),
            vec![
                EventKind::TabClosed,
                EventKind::WorkspaceClosed,
                EventKind::PaneMoved,
                EventKind::LayoutUpdated,
            ]
        );
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn emptying_a_worktree_group_parent_is_rejected_but_moving_part_of_it_is_not() {
        let mut parent = Workspace::test_new("herdr");
        parent.worktree_space = Some(crate::workspace::WorktreeSpaceMembership {
            is_linked_worktree: false,
            ..linked_child("repo-key", "/repo/herdr")
        });
        let parent_pane = parent.tabs[0].root_pane;
        let mut child = Workspace::test_new("issue");
        child.worktree_space = Some(linked_child("repo-key", "/repo/herdr-issue"));
        let child_pane = child.tabs[0].root_pane;
        let mut app = app_with(vec![parent, child]);

        let request = params(
            pane_source(&app, parent_pane),
            pane_target(&app, child_pane),
            Some(DockEdge::Left),
        );
        assert_rejected_unchanged(&mut app, request, "worktree_parent_source");
        let request = params(
            tab_source(&app, 0, 0),
            DockTarget::NewTab {
                workspace_id: Some(app.public_workspace_id(1)),
                label: None,
            },
            None,
        );
        assert_rejected_unchanged(&mut app, request, "worktree_parent_source");
        // Into a new space the parent's only tab would rebuild the same space, so that is
        // refused before the group is considered.
        let request = params(
            tab_source(&app, 0, 0),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        assert_rejected_unchanged(&mut app, request, "no_change");

        let extra = app.state.workspaces[0].test_split(Direction::Horizontal);
        app.state.ensure_test_terminals();
        let request = params(
            pane_source(&app, extra),
            pane_target(&app, child_pane),
            Some(DockEdge::Left),
        );
        run_dock(&mut app, request).expect("moving part of the parent space applies");
        assert_eq!(app.state.workspaces.len(), 2);
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn detaching_a_pane_to_a_new_tab_or_space_keeps_its_terminal() {
        let Fixture { mut app, a, .. } = fixture();
        let id = public_pane(&app, a[1]);
        let terminal_before = terminal(&app, a[1]);
        detect_agent(&mut app, a[1]);
        let request = params(
            pane_source(&app, a[1]),
            DockTarget::NewTab {
                workspace_id: None,
                label: Some("build".into()),
            },
            None,
        );

        let result = run_dock(&mut app, request).expect("detach to tab applies");

        let created = result.created_tab.expect("a tab is created");
        assert_eq!(created.label, "build");
        assert!(created.focused);
        assert!(result.pane_id_changes.is_empty());
        assert_eq!(public_pane(&app, a[1]), id);
        assert_eq!(app.state.workspaces[0].tabs.len(), 3);
        assert_eq!(terminal(&app, a[1]), terminal_before);
        app.state.assert_invariants_for_test();

        let request = params(
            pane_source(&app, a[1]),
            DockTarget::NewWorkspace {
                label: Some("solo".into()),
            },
            None,
        );
        let result = run_dock(&mut app, request).expect("detach to space applies");

        let workspace = result.created_workspace.expect("a space is created");
        assert_eq!(workspace.label, "solo");
        assert_eq!(result.closed_tab_id, Some(created.tab_id));
        let new_id = app
            .public_pane_id(2, a[1])
            .expect("moved pane is numbered in the new space");
        assert_eq!(result.pane_id_changes.len(), 1);
        assert_eq!(app.parse_pane_id(&id), Some((2, a[1])));
        assert!(app.resolve_agent_target(&new_id).is_ok());
        assert_eq!(terminal(&app, a[1]), terminal_before);
        assert_eq!(app.state.active, Some(2));
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn docking_the_active_tab_of_a_multi_tab_space_leaves_its_other_tabs() {
        let Fixture { mut app, a, b } = fixture();
        app.state.workspaces[0].switch_tab(1);
        let request = params(
            tab_source(&app, 0, 1),
            pane_target(&app, b[0]),
            Some(DockEdge::Right),
        );

        let result = run_dock(&mut app, request).expect("tab dock applies");

        assert_eq!(result.closed_workspace_id, None);
        assert_eq!(app.state.workspaces[0].tabs.len(), 1);
        assert_eq!(app.find_pane(a[3]).map(|(ws, _)| ws), Some(1));
        assert_eq!(app.find_pane(a[0]).map(|(ws, _)| ws), Some(0));
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn cross_space_docks_retarget_space_scoped_pane_references() {
        let Fixture { mut app, a, b } = fixture();
        let alpha_id = app.public_workspace_id(0);
        app.state.previous_pane_focus = Some(crate::app::state::PaneFocusTarget {
            workspace_id: alpha_id.clone(),
            pane_id: a[2],
        });
        app.state.toast = Some(crate::app::state::ToastNotification {
            kind: crate::app::state::ToastKind::Finished,
            title: "done".into(),
            context: String::new(),
            position: None,
            target: Some(crate::app::state::ToastTarget {
                workspace_id: alpha_id.clone(),
                pane_id: a[2],
            }),
        });
        app.state.pending_agent_notifications.insert(
            a[2],
            crate::app::state::PendingAgentNotification {
                pane_id: a[2],
                workspace_id: alpha_id,
                agent_label: "pi".into(),
                known_agent: None,
                kind: crate::app::state::ToastKind::Finished,
                state: crate::detect::AgentState::Idle,
                deadline: std::time::Instant::now(),
            },
        );
        let mut request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        request.focus = false;

        run_dock(&mut app, request).expect("dock applies");

        let beta_id = app.public_workspace_id(1);
        assert_eq!(
            app.state
                .previous_pane_focus
                .as_ref()
                .map(|focus| focus.workspace_id.clone()),
            Some(beta_id.clone())
        );
        assert_eq!(
            app.state
                .toast
                .as_ref()
                .and_then(|toast| toast.target.as_ref())
                .map(|target| target.workspace_id.clone()),
            Some(beta_id.clone())
        );
        assert_eq!(
            app.state.pending_agent_notifications[&a[2]].workspace_id,
            beta_id
        );
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn docks_keep_adversarial_identity_state_consistent() {
        let mut app = app_with(Vec::new());
        app.state = crate::app::state::AppState::test_with_adversarial_identity_state();
        app.state.workspaces.push(Workspace::test_new("other"));
        app.state.ensure_test_terminals();
        app.state.assert_invariants_for_test();

        // Tabs are [survivor #3, final #4, original #1]: docking the first tab into the last one
        // shifts the destination's index, which must be found by its public number.
        let survivor_root = app.state.workspaces[0].tabs[0].root_pane;
        let original_number = app.state.workspaces[0].tabs[2].number;
        let request = params(
            tab_source(&app, 0, 0),
            tab_target(&app, 0, 2),
            Some(DockEdge::Left),
        );
        let result = run_dock(&mut app, request).expect("same-space tab dock applies");
        let dest_tab = app.state.workspaces[0]
            .find_tab_index_for_pane(survivor_root)
            .expect("moved root is still in the space");
        assert_eq!(
            app.state.workspaces[0].tabs[dest_tab].number,
            original_number
        );
        assert!(
            result.pane_id_changes.is_empty(),
            "same-space docks keep public ids"
        );
        app.state.assert_invariants_for_test();

        let panes = app.state.workspaces[0].tabs[dest_tab].layout.pane_ids();
        let (first, last) = (panes[0], panes[panes.len() - 1]);
        let request = params(
            pane_source(&app, last),
            pane_target(&app, first),
            Some(DockEdge::Top),
        );
        run_dock(&mut app, request).expect("same-tab rearrangement applies");
        app.state.assert_invariants_for_test();

        let request = params(
            pane_source(&app, first),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        let result = run_dock(&mut app, request).expect("detach to a new space applies");
        let new_space = app.state.workspaces.len() - 1;
        assert_eq!(
            app.state.workspaces[new_space].public_pane_number(first),
            Some(1)
        );
        assert_eq!(result.pane_id_changes.len(), 1);
        app.state.assert_invariants_for_test();

        let other_root = app.state.workspaces[1].tabs[0].root_pane;
        let request = params(
            tab_source(&app, 0, 0),
            pane_target(&app, other_root),
            Some(DockEdge::Bottom),
        );
        run_dock(&mut app, request).expect("cross-space tab dock applies");
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn focus_that_follows_a_pane_into_another_space_is_reported_again() {
        let Fixture { mut app, a, b } = fixture();
        app.state.workspaces[0].switch_tab(0);
        app.accept_current_focus_without_events();
        assert_eq!(app.last_focus, Some((0, a[2])));
        let events_before = app.event_hub.events_after(0).len();

        let request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        run_dock(&mut app, request).expect("dock applies");
        assert_eq!(app.last_focus, None, "the focused pane changed spaces");
        app.accept_current_focus_with_api_events();
        let beta_id = app.public_workspace_id(1);
        assert!(
            app.event_hub.events_after(0)[events_before..]
                .iter()
                .any(|(_, envelope)| matches!(
                    &envelope.data,
                    EventData::WorkspaceFocused { workspace_id } if *workspace_id == beta_id
                )),
            "consumers learn that focus is now in the destination space"
        );

        // Left behind without focus, the moved pane is found in its new space, so the focus-out
        // owed to it is delivered there.
        let Fixture { mut app, a, b } = fixture();
        app.state.workspaces[0].switch_tab(0);
        app.accept_current_focus_without_events();
        let mut request = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        request.focus = false;
        run_dock(&mut app, request).expect("dock applies");
        assert_eq!(app.last_focus, Some((1, a[2])));
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn docks_wait_for_a_pending_worktree_removal() {
        let Fixture { mut app, a, b } = fixture();
        let beta = app.state.workspaces[1].id.clone();
        let into_beta = params(
            pane_source(&app, a[2]),
            pane_target(&app, b[0]),
            Some(DockEdge::Left),
        );
        let out_of_beta = params(
            pane_source(&app, b[1]),
            DockTarget::NewTab {
                workspace_id: None,
                label: None,
            },
            None,
        );

        app.pending_api_worktree_removes.insert(beta, 7);
        assert_rejected_unchanged(
            &mut app,
            into_beta.clone(),
            "worktree_operation_in_progress",
        );
        assert_rejected_unchanged(&mut app, out_of_beta, "worktree_operation_in_progress");
        app.pending_api_worktree_removes.clear();
        // Terminals awaiting restoration after a failed removal hold the space too.
        app.pending_worktree_remove_runtime_restores.insert(b[0], 7);
        assert_rejected_unchanged(
            &mut app,
            into_beta.clone(),
            "worktree_operation_in_progress",
        );
        app.pending_worktree_remove_runtime_restores.clear();

        run_dock(&mut app, into_beta).expect("the dock applies once the removal settles");
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn a_single_tab_space_is_not_rebuilt_as_a_new_space() {
        let Fixture { mut app, b, .. } = fixture();
        let whole_space = params(
            tab_source(&app, 1, 0),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        assert_rejected_unchanged(&mut app, whole_space, "no_change");

        // One pane of that tab may still leave for a space of its own, after which it fills
        // that space alone.
        let request = params(
            pane_source(&app, b[1]),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        run_dock(&mut app, request).expect("part of a space moves to a new one");
        assert_eq!(app.state.workspaces.len(), 3);
        let alone = params(
            pane_source(&app, b[1]),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        assert_rejected_unchanged(&mut app, alone, "no_change");
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn a_tab_moved_to_a_new_space_takes_its_identity_from_its_root_pane() {
        let Fixture { mut app, a, .. } = fixture();
        app.state.workspaces[0].switch_tab(0);
        assert_eq!(app.state.workspaces[0].tabs[0].root_pane, a[0]);
        assert_eq!(app.state.workspaces[0].tabs[0].layout.focused(), a[2]);
        for (pane, cwd) in [(a[0], "/work/root"), (a[2], "/work/focused")] {
            let terminal_id = terminal(&app, pane);
            app.state
                .terminals
                .get_mut(&terminal_id)
                .expect("test terminal")
                .cwd = cwd.into();
        }

        let request = params(
            tab_source(&app, 0, 0),
            DockTarget::NewWorkspace { label: None },
            None,
        );
        run_dock(&mut app, request).expect("a tab of a multi-tab space moves to a new space");

        let created = app.state.workspaces.last().expect("a space was created");
        assert_eq!(created.identity_cwd, std::path::PathBuf::from("/work/root"));
        app.state.assert_invariants_for_test();
    }

    #[test]
    fn a_dock_that_absorbs_its_source_tab_names_the_successor() {
        let Fixture { mut app, a, b } = fixture();
        let logs = public_tab(&app, 0, 1);
        let beta_tab = public_tab(&app, 1, 0);
        let request = params(
            tab_source(&app, 0, 1),
            pane_target(&app, b[0]),
            Some(DockEdge::Right),
        );
        run_dock(&mut app, request).expect("tab dock applies");
        assert_eq!(app.dock_absorbed_tab.take(), Some((logs, beta_tab)));

        // A pane leaving a tab that keeps other panes absorbs nothing.
        let request = params(
            pane_source(&app, a[1]),
            pane_target(&app, b[1]),
            Some(DockEdge::Left),
        );
        run_dock(&mut app, request).expect("pane dock applies");
        assert_eq!(app.dock_absorbed_tab, None);
    }

    #[test]
    fn dock_params_default_to_focus_and_omit_false_dry_runs() {
        let params: LayoutDockParams = serde_json::from_value(serde_json::json!({
            "source": {"kind": "pane", "pane_id": "w1:p2"},
            "target": {"kind": "tab", "tab_id": "w2:t1"},
            "edge": "left",
        }))
        .expect("minimal dock params parse");
        assert!(params.focus);
        assert!(!params.dry_run);
        let encoded = serde_json::to_value(&params).expect("params encode");
        assert!(encoded.get("dry_run").is_none());
        assert_eq!(encoded["target"]["kind"], "tab");

        let detach: LayoutDockParams = serde_json::from_value(serde_json::json!({
            "source": {"kind": "tab", "tab_id": "w1:t1"},
            "target": {"kind": "new_workspace", "label": "solo"},
            "dry_run": true,
        }))
        .expect("detach params parse");
        assert_eq!(
            detach.target,
            DockTarget::NewWorkspace {
                label: Some("solo".into())
            }
        );
        assert!(detach.dry_run);
    }
}
