//! `layout.dock`: move one pane, or a tab's whole pane tree, beside other content in a split —
//! or out into its own tab or space — without restarting any terminal.
//!
//! The operation is atomic: it validates everything before changing state and either applies
//! the complete result once or rejects the request with nothing changed. A dry run reports the
//! exact resulting geometry and structural fingerprints; passing those fingerprints back as
//! `expected` makes the commit fail (`layout_changed`) instead of applying a result the caller
//! did not preview.
//!
//! Rejections use these error codes: `invalid_params`, `source_not_found`, `target_not_found`,
//! `invalid_relationship` (self or own-tab targets), `no_change`, `zoomed_tab`,
//! `unsupported_source` (temporary overlay panes), `worktree_parent_source` (the dock would
//! empty a space that leads a worktree group), `layout_changed`, `too_small`, and `dock_failed`.

use serde::{Deserialize, Serialize};

use super::panes::{PaneLayoutRect, PaneLayoutSnapshot};
use super::tabs::TabInfo;
use super::workspaces::WorkspaceInfo;

/// Content a dock moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockSource {
    /// One pane.
    Pane { pane_id: String },
    /// Every pane of one tab, keeping the tab's internal splits and proportions.
    Tab { tab_id: String },
}

/// Where docked content goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DockTarget {
    /// Beside one pane, splitting only that pane's cells. Requires `edge`.
    Pane { pane_id: String },
    /// Beside a tab's whole layout. Requires `edge`.
    Tab { tab_id: String },
    /// Into a new tab (detach). Defaults to the source's space.
    NewTab {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// Into a new space (detach).
    NewWorkspace {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
}

/// The side of the target on which docked content lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    Left,
    Right,
    Top,
    Bottom,
}

/// A pane-area size in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DockArea {
    pub width: u16,
    pub height: u16,
}

/// Structural fingerprints of the source and destination tabs, as reported by a dry run.
/// Terminal output and agent status never change them; splits, ratios, membership, and zoom do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DockExpectation {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LayoutDockParams {
    pub source: DockSource,
    pub target: DockTarget,
    /// Required for `pane` and `tab` targets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge: Option<DockEdge>,
    /// Share of the new split given to the docked content (0.1–0.9, default 0.5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratio: Option<f32>,
    /// Pane-area size used for the reported geometry and the minimum-size check. Defaults to the
    /// server's current view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<DockArea>,
    /// Validate and report the planned result without changing anything.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub dry_run: bool,
    /// Fingerprints from a dry run. A mismatch rejects the dock unchanged with `layout_changed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected: Option<DockExpectation>,
    /// Idempotency key scoped to the server process. Repeating a key returns the first result
    /// without applying the dock again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_key: Option<String>,
    /// Focus the moved content after a successful dock.
    #[serde(default = "default_dock_focus")]
    pub focus: bool,
}

fn default_dock_focus() -> bool {
    true
}

/// One pane of the destination tab in the result geometry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DockPlannedPane {
    /// Public pane ID: the current ID for a dry run, the final ID after a commit.
    pub pane_id: String,
    /// Whether this pane is part of the moved content.
    pub moved: bool,
    pub focused: bool,
    /// Cell rectangle after pane chrome (borders and gaps), in the coordinates of `area`.
    pub rect: PaneLayoutRect,
}

/// A moved pane whose public ID changed. Cross-space docks renumber moved panes in their new
/// space; the previous ID keeps resolving to the same pane as an alias.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct DockPaneIdChange {
    pub previous_pane_id: String,
    pub pane_id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct LayoutDockResult {
    /// True only when a dock was applied.
    pub changed: bool,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub dry_run: bool,
    /// The result of an earlier commit with the same `request_key`; this request changed
    /// nothing, and the IDs and layouts are those reported when the dock was applied.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub replayed: bool,
    /// Fingerprints of the state this result was planned against.
    pub expected: DockExpectation,
    pub area: PaneLayoutRect,
    /// The destination tab after the dock, in layout order.
    pub panes: Vec<DockPlannedPane>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pane_id_changes: Vec<DockPaneIdChange>,
    /// Destination space; absent for a dry run into a new space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    /// Destination tab; absent for a dry run into a new tab or space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused_pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_layout: Option<PaneLayoutSnapshot>,
    /// The source tab after the dock, when it still exists and differs from the destination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_layout: Option<PaneLayoutSnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_workspace: Option<WorkspaceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_tab: Option<TabInfo>,
    /// The emptied source tab, removed after the dock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_tab_id: Option<String>,
    /// The emptied source space, removed after the dock. Worktree checkouts are never touched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed_workspace_id: Option<String>,
}
