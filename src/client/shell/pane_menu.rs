//! Grouping and visibility of the pane right-click menu.
//!
//! Visibility is client presentation only: hiding an entry removes it from the pane menu, never
//! from keybindings, commands, or the API. Precedence: an entry shows when its group is shown
//! and the entry itself is shown. Hiding a group therefore keeps every per-entry choice, which
//! applies again when the group is shown. Groups and entries persist by stable identifier.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneMenuGroup {
    Layout,
    Move,
    Pane,
    Close,
}

impl PaneMenuGroup {
    pub(super) const ALL: [Self; 4] = [Self::Layout, Self::Move, Self::Pane, Self::Close];

    /// Stable identifier persisted in client preferences.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Layout => "layout",
            Self::Move => "move",
            Self::Pane => "pane",
            Self::Close => "close",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Layout => "Layout",
            Self::Move => "Move",
            Self::Pane => "Pane",
            Self::Close => "Close",
        }
    }

    /// Text of the section row drawn above the group in the menu. The final Close action is
    /// set apart with a plain separator instead of repeating its own name.
    pub(super) fn menu_heading(self) -> Option<&'static str> {
        match self {
            Self::Close => None,
            group => Some(group.label()),
        }
    }

    fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// One pane menu entry, in menu order. Availability (focus, labels, docking capability) is
/// decided when the menu opens; visibility is the user's choice on top of that.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneMenuEntry {
    SplitRight,
    SplitDown,
    Zoom,
    SwapWithFocused,
    Dock,
    MoveToNewTab,
    MoveToNewSpace,
    Rename,
    ClearName,
    RightClickPassthrough,
    Focus,
    Close,
}

impl PaneMenuEntry {
    pub(super) const ALL: [Self; 12] = [
        Self::SplitRight,
        Self::SplitDown,
        Self::Zoom,
        Self::SwapWithFocused,
        Self::Dock,
        Self::MoveToNewTab,
        Self::MoveToNewSpace,
        Self::Rename,
        Self::ClearName,
        Self::RightClickPassthrough,
        Self::Focus,
        Self::Close,
    ];

    /// Stable identifier persisted in client preferences.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::SplitRight => "split_right",
            Self::SplitDown => "split_down",
            Self::Zoom => "zoom",
            Self::SwapWithFocused => "swap_with_focused",
            Self::Dock => "dock",
            Self::MoveToNewTab => "move_to_new_tab",
            Self::MoveToNewSpace => "move_to_new_space",
            Self::Rename => "rename",
            Self::ClearName => "clear_name",
            Self::RightClickPassthrough => "right_click_passthrough",
            Self::Focus => "focus",
            Self::Close => "close",
        }
    }

    pub(super) fn group(self) -> PaneMenuGroup {
        match self {
            Self::SplitRight | Self::SplitDown | Self::Zoom => PaneMenuGroup::Layout,
            Self::SwapWithFocused | Self::Dock | Self::MoveToNewTab | Self::MoveToNewSpace => {
                PaneMenuGroup::Move
            }
            Self::Rename | Self::ClearName | Self::RightClickPassthrough | Self::Focus => {
                PaneMenuGroup::Pane
            }
            Self::Close => PaneMenuGroup::Close,
        }
    }

    pub(super) fn action(self) -> ClientContextMenuAction {
        match self {
            Self::SplitRight => ClientContextMenuAction::SplitRight,
            Self::SplitDown => ClientContextMenuAction::SplitDown,
            Self::Zoom => ClientContextMenuAction::Zoom,
            Self::SwapWithFocused => ClientContextMenuAction::SwapWithFocusedPane,
            Self::Dock => ClientContextMenuAction::DockPane,
            Self::MoveToNewTab => ClientContextMenuAction::MovePaneToNewTab,
            Self::MoveToNewSpace => ClientContextMenuAction::MovePaneToNewSpace,
            Self::Rename => ClientContextMenuAction::RenamePane,
            Self::ClearName => ClientContextMenuAction::ClearPaneName,
            Self::RightClickPassthrough => ClientContextMenuAction::ToggleRightClickPassthrough,
            Self::Focus => ClientContextMenuAction::FocusPane,
            Self::Close => ClientContextMenuAction::ClosePane,
        }
    }

    /// Menu row text; the passthrough entry names the mode it switches to.
    pub(super) fn menu_label(self, right_click_passthrough: bool) -> &'static str {
        match self {
            Self::RightClickPassthrough if right_click_passthrough => "Use Herdr right-click menu",
            Self::RightClickPassthrough => "Send right-clicks to pane",
            entry => entry.settings_label(),
        }
    }

    /// Settings row text, independent of the pane's current state.
    pub(super) fn settings_label(self) -> &'static str {
        match self {
            Self::SplitRight => "Split right",
            Self::SplitDown => "Split down",
            Self::Zoom => "Zoom",
            Self::SwapWithFocused => "Swap with focused pane",
            Self::Dock => "Dock pane…",
            Self::MoveToNewTab => "Move pane to new tab",
            Self::MoveToNewSpace => "Move pane to new space",
            Self::Rename => "Rename pane",
            Self::ClearName => "Clear pane name",
            Self::RightClickPassthrough => "Right-click passthrough toggle",
            Self::Focus => "Focus pane",
            Self::Close => "Close pane",
        }
    }

    fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// The user's pane menu choices for known groups and entries. The default shows everything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PaneMenuVisibility {
    hidden_groups: u8,
    hidden_entries: u16,
}

impl PaneMenuVisibility {
    /// Unknown identifiers are ignored here and kept in the preferences.
    pub(super) fn from_preferences(preferences: &preferences::ClientPaneMenuPreferences) -> Self {
        let mut visibility = Self::default();
        for group in PaneMenuGroup::ALL {
            if preferences.hidden_groups.iter().any(|id| id == group.id()) {
                visibility.hidden_groups |= group.bit();
            }
        }
        for entry in PaneMenuEntry::ALL {
            if preferences.hidden_actions.iter().any(|id| id == entry.id()) {
                visibility.hidden_entries |= entry.bit();
            }
        }
        visibility
    }

    pub(super) fn group_shown(self, group: PaneMenuGroup) -> bool {
        self.hidden_groups & group.bit() == 0
    }

    /// The entry's own choice, regardless of its group.
    pub(super) fn entry_checked(self, entry: PaneMenuEntry) -> bool {
        self.hidden_entries & entry.bit() == 0
    }

    /// Whether the entry appears in the menu: its group and the entry are both shown.
    pub(super) fn shows(self, entry: PaneMenuEntry) -> bool {
        self.group_shown(entry.group()) && self.entry_checked(entry)
    }
}

/// Facts captured when a pane menu opens, which decide the entries the pane supports.
pub(super) struct PaneMenuFacts {
    pub(super) has_manual_label: bool,
    pub(super) can_swap: bool,
    pub(super) right_click_passthrough: bool,
    pub(super) dock: bool,
    pub(super) tab_pane_count: usize,
}

impl PaneMenuFacts {
    fn supports(&self, entry: PaneMenuEntry) -> bool {
        match entry {
            PaneMenuEntry::ClearName => self.has_manual_label,
            PaneMenuEntry::SwapWithFocused => self.can_swap,
            PaneMenuEntry::Dock | PaneMenuEntry::MoveToNewSpace => self.dock,
            PaneMenuEntry::MoveToNewTab => self.dock && self.tab_pane_count > 1,
            _ => true,
        }
    }
}

/// Menu items for a pane, grouped in display order. Capability checks run first, then the
/// user's visibility. When nothing is left, one entry leads to the pane menu settings so the
/// choices can always be undone from the menu itself.
pub(super) fn pane_menu_items(
    facts: &PaneMenuFacts,
    visibility: PaneMenuVisibility,
) -> Vec<ClientContextMenuItem> {
    let mut items = PaneMenuEntry::ALL
        .into_iter()
        .filter(|entry| facts.supports(*entry) && visibility.shows(*entry))
        .map(|entry| ClientContextMenuItem {
            label: entry.menu_label(facts.right_click_passthrough).into(),
            action: entry.action(),
            group: Some(entry.group()),
        })
        .collect::<Vec<_>>();
    if items.is_empty() {
        items.push(ClientContextMenuItem {
            label: "Pane menu settings…".into(),
            action: ClientContextMenuAction::PaneMenuSettings,
            group: None,
        });
    }
    items
}

/// One row of the pane menu settings section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PaneMenuSettingsRow {
    Group(PaneMenuGroup),
    Entry(PaneMenuEntry),
    Reset,
}

/// Settings rows: each group followed by its entries, then reset.
pub(super) const PANE_MENU_SETTINGS_ROWS: [PaneMenuSettingsRow; 17] = [
    PaneMenuSettingsRow::Group(PaneMenuGroup::Layout),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::SplitRight),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::SplitDown),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::Zoom),
    PaneMenuSettingsRow::Group(PaneMenuGroup::Move),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::SwapWithFocused),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::Dock),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::MoveToNewTab),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::MoveToNewSpace),
    PaneMenuSettingsRow::Group(PaneMenuGroup::Pane),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::Rename),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::ClearName),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::RightClickPassthrough),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::Focus),
    PaneMenuSettingsRow::Group(PaneMenuGroup::Close),
    PaneMenuSettingsRow::Entry(PaneMenuEntry::Close),
    PaneMenuSettingsRow::Reset,
];

pub(super) const PANE_MENU_SETTINGS_TITLE: &str =
    "pane right-click menu · shortcuts and the API stay available";
pub(super) const PANE_MENU_SETTINGS_RULE: &str =
    "an action shows when it and its group are both checked";

/// Settings row text with its check mark. Entries of a hidden group say so, since their own
/// choice is kept but does not apply until the group is shown again.
pub(super) fn pane_menu_settings_label(
    row: PaneMenuSettingsRow,
    visibility: PaneMenuVisibility,
) -> String {
    let mark = |checked: bool| if checked { "[x]" } else { "[ ]" };
    match row {
        PaneMenuSettingsRow::Group(group) => format!(
            "{} {} group",
            mark(visibility.group_shown(group)),
            group.label()
        ),
        PaneMenuSettingsRow::Entry(entry) => {
            let note = if visibility.group_shown(entry.group()) {
                ""
            } else {
                " · group hidden"
            };
            format!(
                "  {} {}{note}",
                mark(visibility.entry_checked(entry)),
                entry.settings_label()
            )
        }
        PaneMenuSettingsRow::Reset => "reset: show every action".to_owned(),
    }
}

fn set_hidden(ids: &mut Vec<String>, id: &str, hidden: bool) {
    if hidden {
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    } else {
        ids.retain(|known| known != id);
    }
}

impl ClientShellState {
    pub(super) fn pane_menu_visibility(&self) -> PaneMenuVisibility {
        PaneMenuVisibility::from_preferences(&self.pane_menu)
    }

    pub(super) fn set_pane_menu_group_shown(
        &mut self,
        group: PaneMenuGroup,
        shown: bool,
        outcome: &mut ClientShellInput,
    ) {
        set_hidden(&mut self.pane_menu.hidden_groups, group.id(), !shown);
        self.pane_menu_changed(outcome);
    }

    pub(super) fn set_pane_menu_entry_shown(
        &mut self,
        entry: PaneMenuEntry,
        shown: bool,
        outcome: &mut ClientShellInput,
    ) {
        set_hidden(&mut self.pane_menu.hidden_actions, entry.id(), !shown);
        self.pane_menu_changed(outcome);
    }

    /// Shows every pane menu entry again.
    pub(super) fn reset_pane_menu(&mut self, outcome: &mut ClientShellInput) {
        self.pane_menu = preferences::ClientPaneMenuPreferences::default();
        self.pane_menu_changed(outcome);
    }

    fn pane_menu_changed(&mut self, outcome: &mut ClientShellInput) {
        let visibility = self.pane_menu_visibility();
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.pane_menu = visibility;
        }
        self.persist_chrome_preferences(outcome);
        outcome.repaint = true;
    }

    /// Toggles the selected pane menu settings row, or resets on the reset row.
    pub(super) fn apply_pane_menu_settings_choice(
        &mut self,
        selected: usize,
        outcome: &mut ClientShellInput,
    ) {
        let visibility = self.pane_menu_visibility();
        let notice = match PANE_MENU_SETTINGS_ROWS.get(selected).copied() {
            Some(PaneMenuSettingsRow::Group(group)) => {
                let shown = !visibility.group_shown(group);
                self.set_pane_menu_group_shown(group, shown, outcome);
                format!(
                    "{} group {}",
                    group.label(),
                    if shown { "shown" } else { "hidden" }
                )
            }
            Some(PaneMenuSettingsRow::Entry(entry)) => {
                let shown = !visibility.entry_checked(entry);
                self.set_pane_menu_entry_shown(entry, shown, outcome);
                format!(
                    "{} {}",
                    entry.settings_label(),
                    if shown { "checked" } else { "hidden" }
                )
            }
            Some(PaneMenuSettingsRow::Reset) => {
                self.reset_pane_menu(outcome);
                "every pane menu action is shown".to_owned()
            }
            None => return,
        };
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.notice = Some(notice);
        }
        outcome.repaint = true;
    }
}
