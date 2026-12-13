//! Docking support: lift a pane or a whole tab's pane tree out of a workspace and install it in
//! another tab, a new tab, or a new workspace, moving pane states (and their attached terminals)
//! without spawning or restarting anything.
//!
//! Every helper is all-or-nothing: it checks its inputs before mutating, so a `None`/`Err`
//! return leaves the workspace unchanged. Callers plan the resulting trees with the pure
//! functions in `crate::layout` and validate them before calling in.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use tokio::sync::{mpsc, Notify};

use super::{Tab, Workspace};
use crate::events::AppEvent;
use crate::layout::{node_pane_ids, Node, PaneId, TileLayout};
use crate::pane::PaneState;
use crate::render_signal::RenderSignal;

/// Panes lifted out of a tab: their tree (internal splits intact) and their states.
pub(crate) struct LiftedTree {
    pub root: Node,
    /// The pane focused within the lifted content.
    pub focus: PaneId,
    /// Identity source for a tab made from this content (a moved tab keeps its root pane).
    pub identity_pane: PaneId,
    pub panes: HashMap<PaneId, PaneState>,
    /// The moved tab's custom name, when a whole tab was lifted.
    pub custom_name: Option<String>,
}

impl LiftedTree {
    pub(crate) fn pane_ids(&self) -> Vec<PaneId> {
        node_pane_ids(&self.root)
    }
}

/// Where lifted content came from, captured before lifting so content that cannot be installed
/// goes back exactly where it was.
pub(crate) enum LiftOrigin {
    /// One pane of a multi-pane tab.
    Pane {
        tab_idx: usize,
        tree: Node,
        focus: PaneId,
        root_pane: PaneId,
    },
    /// A whole tab.
    Tab {
        tab_idx: usize,
        number: usize,
        active_tab: usize,
    },
}

impl Tab {
    /// A tab owning an already-planned tree and the pane states it references.
    fn from_lifted(
        number: usize,
        custom_name: Option<String>,
        lifted: LiftedTree,
        events: mpsc::Sender<AppEvent>,
        render_notify: Arc<Notify>,
        render_dirty: Arc<RenderSignal>,
    ) -> Self {
        Self {
            custom_name,
            number,
            root_pane: lifted.identity_pane,
            layout: TileLayout::from_saved(lifted.root, lifted.focus),
            panes: lifted.panes,
            #[cfg(test)]
            runtimes: HashMap::new(),
            zoomed: false,
            events,
            render_notify,
            render_dirty,
        }
    }
}

impl Workspace {
    /// Lifts one pane out of a multi-pane tab and installs `remaining` (the tab's tree without
    /// that pane) as the tab's layout. The tab's identity pane moves to the first remaining pane
    /// when the lifted pane held it. Public pane numbers are left for the caller.
    pub(crate) fn lift_pane_for_dock(
        &mut self,
        tab_idx: usize,
        pane_id: PaneId,
        remaining: Node,
    ) -> Option<LiftedTree> {
        let tab = self.tabs.get_mut(tab_idx)?;
        let remaining_ids = node_pane_ids(&remaining);
        let mut expected = tab.layout.pane_ids();
        expected.retain(|id| *id != pane_id);
        let mut remaining_sorted = remaining_ids.clone();
        remaining_sorted.sort_by_key(|id| id.raw());
        expected.sort_by_key(|id| id.raw());
        if !tab.panes.contains_key(&pane_id) || remaining_sorted != expected {
            return None;
        }
        let focus = tab.layout.focus_after_removing(pane_id)?;
        if !tab.layout.replace_tree(remaining, focus) {
            return None;
        }
        let pane_state = tab.panes.remove(&pane_id)?;
        if tab.root_pane == pane_id {
            if let Some(next_root) = remaining_ids.first() {
                tab.root_pane = *next_root;
            }
        }
        tab.zoomed = false;
        Some(LiftedTree {
            root: Node::Pane(pane_id),
            focus: pane_id,
            identity_pane: pane_id,
            panes: HashMap::from([(pane_id, pane_state)]),
            custom_name: None,
        })
    }

    /// Removes a whole tab, returning its tree and pane states. Public pane numbers are left for
    /// the caller, so same-workspace docks keep every public pane ID.
    pub(crate) fn lift_tab_for_dock(&mut self, tab_idx: usize) -> Option<LiftedTree> {
        if tab_idx >= self.tabs.len() {
            return None;
        }
        let tab = self.tabs.remove(tab_idx);
        self.adjust_active_tab_after_removal(tab_idx);
        let focus = tab.layout.focused();
        let root = tab.layout.root().clone();
        Some(LiftedTree {
            root,
            focus,
            identity_pane: tab.root_pane,
            panes: tab.panes,
            custom_name: tab.custom_name,
        })
    }

    /// Installs a planned tree in an existing tab together with the lifted panes it now
    /// references. `tree` must contain exactly the tab's panes plus the lifted ones; `focus`
    /// defaults to the tab's current focus. Gives the content back unchanged on mismatch.
    pub(crate) fn graft_lifted(
        &mut self,
        tab_idx: usize,
        tree: Node,
        focus: Option<PaneId>,
        lifted: LiftedTree,
    ) -> Result<(), LiftedTree> {
        let Some(tab) = self.tabs.get_mut(tab_idx) else {
            return Err(lifted);
        };
        let mut planned = node_pane_ids(&tree);
        let mut expected = tab.layout.pane_ids();
        expected.extend(lifted.panes.keys().copied());
        planned.sort_by_key(|id| id.raw());
        expected.sort_by_key(|id| id.raw());
        let focus = focus.unwrap_or_else(|| tab.layout.focused());
        if planned != expected || !planned.contains(&focus) {
            return Err(lifted);
        }
        if !tab.layout.replace_tree(tree, focus) {
            return Err(lifted);
        }
        tab.panes.extend(lifted.panes);
        tab.zoomed = false;
        Ok(())
    }

    /// Adds a tab made from lifted content and returns its index.
    pub(crate) fn push_lifted_tab(
        &mut self,
        lifted: LiftedTree,
        label: Option<String>,
        fallback_events: mpsc::Sender<AppEvent>,
        fallback_render_notify: Arc<Notify>,
        fallback_render_dirty: Arc<RenderSignal>,
    ) -> usize {
        let number = self.next_public_tab_number;
        self.next_public_tab_number += 1;
        let (events, render_notify, render_dirty) = self
            .active_tab()
            .map(|tab| {
                (
                    tab.events.clone(),
                    tab.render_notify.clone(),
                    tab.render_dirty.clone(),
                )
            })
            .unwrap_or((
                fallback_events,
                fallback_render_notify,
                fallback_render_dirty,
            ));
        let custom_name = label.or_else(|| lifted.custom_name.clone());
        let tab = Tab::from_lifted(
            number,
            custom_name,
            lifted,
            events,
            render_notify,
            render_dirty,
        );
        self.tabs.push(tab);
        self.tabs.len() - 1
    }

    /// A new workspace whose only tab is made from lifted content. Public pane numbers follow
    /// the content's layout order.
    pub(crate) fn from_lifted(
        label: Option<String>,
        tab_label: Option<String>,
        identity_cwd: PathBuf,
        lifted: LiftedTree,
        events: mpsc::Sender<AppEvent>,
        render_notify: Arc<Notify>,
        render_dirty: Arc<RenderSignal>,
    ) -> Self {
        let order = lifted.pane_ids();
        let custom_name = tab_label.or_else(|| lifted.custom_name.clone());
        let tab = Tab::from_lifted(1, custom_name, lifted, events, render_notify, render_dirty);
        let (cached_git_space, cached_auto_label, cached_git_status_key) =
            super::discover_workspace_git_identity(&identity_cwd);
        let mut workspace = Self {
            id: super::generate_workspace_id(),
            custom_name: label,
            identity_cwd: identity_cwd.clone(),
            cached_identity_cwd: identity_cwd.clone(),
            cached_auto_label,
            cached_git_status_key,
            cached_git_branch: super::git_branch(&identity_cwd),
            cached_git_ahead_behind: None,
            cached_git_space,
            worktree_space: None,
            metadata_tokens: crate::metadata_tokens::MetadataTokens::default(),
            metadata_token_sequences: HashMap::new(),
            public_pane_numbers: HashMap::new(),
            next_public_pane_number: 1,
            next_public_tab_number: 2,
            tabs: vec![tab],
            active_tab: 0,
            #[cfg(test)]
            test_runtimes: HashMap::new(),
        };
        workspace.register_moved_panes(&order);
        workspace
    }

    /// Assigns public pane numbers, in the given order, to panes that have none here yet.
    pub(crate) fn register_moved_panes(&mut self, panes: &[PaneId]) {
        for pane_id in panes {
            if !self.public_pane_numbers.contains_key(pane_id) {
                self.register_new_pane_with_number(*pane_id, self.next_public_pane_number);
            }
        }
    }

    /// The origin to restore if lifting `tab_idx` (whole) is undone.
    pub(crate) fn tab_lift_origin(&self, tab_idx: usize) -> Option<LiftOrigin> {
        let tab = self.tabs.get(tab_idx)?;
        Some(LiftOrigin::Tab {
            tab_idx,
            number: tab.number,
            active_tab: self.active_tab,
        })
    }

    /// The origin to restore if lifting one pane out of `tab_idx` is undone.
    pub(crate) fn pane_lift_origin(&self, tab_idx: usize) -> Option<LiftOrigin> {
        let tab = self.tabs.get(tab_idx)?;
        Some(LiftOrigin::Pane {
            tab_idx,
            tree: tab.layout.root().clone(),
            focus: tab.layout.focused(),
            root_pane: tab.root_pane,
        })
    }

    /// Puts lifted content back where it came from. Returns false when the original place no
    /// longer fits it; the content then becomes a new tab here, so no pane is ever lost.
    pub(crate) fn restore_lifted(
        &mut self,
        origin: LiftOrigin,
        lifted: LiftedTree,
        events: mpsc::Sender<AppEvent>,
        render_notify: Arc<Notify>,
        render_dirty: Arc<RenderSignal>,
    ) -> bool {
        match origin {
            LiftOrigin::Pane {
                tab_idx,
                tree,
                focus,
                root_pane,
            } => match self.graft_lifted(tab_idx, tree, Some(focus), lifted) {
                Ok(()) => {
                    if let Some(tab) = self.tabs.get_mut(tab_idx) {
                        tab.root_pane = root_pane;
                    }
                    true
                }
                Err(lifted) => {
                    self.push_lifted_tab(lifted, None, events, render_notify, render_dirty);
                    false
                }
            },
            LiftOrigin::Tab {
                tab_idx,
                number,
                active_tab,
            } => {
                let custom_name = lifted.custom_name.clone();
                let tab = Tab::from_lifted(
                    number,
                    custom_name,
                    lifted,
                    events,
                    render_notify,
                    render_dirty,
                );
                let tab_idx = tab_idx.min(self.tabs.len());
                self.tabs.insert(tab_idx, tab);
                self.active_tab = active_tab.min(self.tabs.len() - 1);
                true
            }
        }
    }
}
