use super::*;

impl ClientContextMenuOverlay {
    pub(super) fn items(&self) -> Vec<ClientContextMenuItem> {
        use ClientContextMenuAction as Action;

        let item = |label: &'static str, action| ClientContextMenuItem {
            label: label.into(),
            action,
            group: None,
        };
        let mut items = match &self.target {
            ClientContextMenuTarget::Workspace { is_git: false, .. } => {
                vec![item("Rename", Action::Rename), item("Close", Action::Close)]
            }
            ClientContextMenuTarget::Workspace {
                is_linked_worktree: false,
                has_worktree_children: false,
                ..
            } => vec![
                item("Rename", Action::Rename),
                item("Close", Action::Close),
                item("New worktree", Action::NewWorktree),
                item("Open worktree...", Action::OpenWorktree),
            ],
            ClientContextMenuTarget::Workspace {
                is_linked_worktree: true,
                ..
            } => vec![
                item("Rename", Action::Rename),
                item("Close", Action::Close),
                item("Delete worktree checkout...", Action::RemoveWorktree),
            ],
            ClientContextMenuTarget::Workspace {
                has_worktree_children: true,
                close_group,
                collapsed,
                ..
            } => vec![
                item("Rename", Action::Rename),
                item(
                    if *close_group { "Close group" } else { "Close" },
                    Action::Close,
                ),
                item("New worktree", Action::NewWorktree),
                item("Open worktree...", Action::OpenWorktree),
                item(
                    if *collapsed { "Expand" } else { "Collapse" },
                    Action::ToggleGroup,
                ),
            ],
            ClientContextMenuTarget::Tab { .. } => vec![
                item("New tab", Action::NewTab),
                item("Rename", Action::Rename),
                item("Close", Action::Close),
            ],
            // Pane entries, docking included, are grouped and filtered by the user's choices.
            ClientContextMenuTarget::Pane {
                source_pane_id,
                has_manual_label,
                right_click_passthrough,
                dock,
                tab_pane_count,
                visibility,
                ..
            } => super::pane_menu::pane_menu_items(
                &super::pane_menu::PaneMenuFacts {
                    has_manual_label: *has_manual_label,
                    can_swap: source_pane_id.is_some(),
                    right_click_passthrough: *right_click_passthrough,
                    dock: *dock,
                    tab_pane_count: *tab_pane_count,
                },
                *visibility,
            ),
            ClientContextMenuTarget::PaneTitle { .. } => {
                let mut items = vec![
                    item("Toggle title emphasis", Action::ToggleTitleEmphasis),
                    item("Default title color", Action::SetPaneTitleColor(None)),
                ];
                items.extend(
                    super::space_groups::SpaceGroupColor::ALL
                        .into_iter()
                        .map(|color| item(color.label(), Action::SetPaneTitleColor(Some(color)))),
                );
                items
            }
            ClientContextMenuTarget::Sidebar => vec![
                item("Narrower (−2 columns)", Action::SidebarNarrower),
                item("Wider (+2 columns)", Action::SidebarWider),
                item("Set width…", Action::SidebarSetWidth),
                item("Reset sidebar size", Action::SidebarReset),
                item("More room for spaces", Action::SidebarMoreSpaces),
                item("More room for agents", Action::SidebarMoreAgents),
                item("Reset spaces/agents split", Action::SidebarResetSplit),
                item("Show / hide agents", Action::SidebarToggleAgents),
                item("Fold / unfold agents", Action::SidebarFoldAgents),
                item("Collapse sidebar", Action::SidebarCollapse),
                item("Sidebar settings…", Action::SidebarSettings),
            ],
            ClientContextMenuTarget::OverviewLines => vec![
                item("1 row", Action::OverviewLines(1)),
                item("4 rows", Action::OverviewLines(4)),
                item("5 rows", Action::OverviewLines(5)),
                item("10 rows", Action::OverviewLines(10)),
                item("Custom…", Action::OverviewCustomLines),
            ],
            ClientContextMenuTarget::SpaceGroup {
                collapsed,
                section: true,
                can_create_space,
                first,
                last,
                ..
            } => {
                // Creating comes first, so "new" is one right-click away.
                let mut items = Vec::new();
                if *can_create_space {
                    items.push(item("New space here", Action::NewSpaceInGroup));
                }
                items.extend([
                    item("New group in section…", Action::NewGroupInSection),
                    item("Rename section…", Action::RenameSpaceGroup),
                    item(
                        if *collapsed {
                            "Expand section"
                        } else {
                            "Collapse section"
                        },
                        Action::ToggleSpaceGroup,
                    ),
                ]);
                if !first {
                    items.push(item("Move section up", Action::MoveSpaceGroupUp));
                }
                if !last {
                    items.push(item("Move section down", Action::MoveSpaceGroupDown));
                }
                items.push(item("Section color…", Action::SpaceGroupColorMenu));
                items.push(item(
                    "Remove section (keeps groups and spaces)",
                    Action::DissolveSpaceGroup,
                ));
                items
            }
            ClientContextMenuTarget::SpaceGroup {
                collapsed,
                section: false,
                can_create_space,
                first,
                last,
                ..
            } => {
                let mut items = Vec::new();
                if *can_create_space {
                    items.push(item("New space here", Action::NewSpaceInGroup));
                }
                items.extend([
                    item("Rename group…", Action::RenameSpaceGroup),
                    item(
                        if *collapsed {
                            "Expand group"
                        } else {
                            "Collapse group"
                        },
                        Action::ToggleSpaceGroup,
                    ),
                ]);
                if !first {
                    items.push(item("Move group up", Action::MoveSpaceGroupUp));
                }
                if !last {
                    items.push(item("Move group down", Action::MoveSpaceGroupDown));
                }
                items.push(item("Header color…", Action::SpaceGroupColorMenu));
                items.push(item("New section above…", Action::NewSpaceSection));
                items.push(item(
                    "Dissolve group (keeps spaces)",
                    Action::DissolveSpaceGroup,
                ));
                items
            }
            ClientContextMenuTarget::SpacesArea { .. } => vec![
                item("New space", Action::NewSpaceFromSidebar),
                item("New group…", Action::NewEmptySpaceGroup),
                item("New section…", Action::NewSpaceSection),
            ],
            ClientContextMenuTarget::SpaceGroupColorPicker { current, .. } => {
                use super::space_groups::SpaceGroupColor;
                let mark = |color: Option<SpaceGroupColor>| {
                    if *current == color {
                        "✓ "
                    } else {
                        "  "
                    }
                };
                std::iter::once((None, "Default (theme)"))
                    .chain(
                        SpaceGroupColor::ALL
                            .into_iter()
                            .map(|color| (Some(color), color.label())),
                    )
                    .map(|(color, label)| ClientContextMenuItem {
                        label: format!("{}{label}", mark(color)).into(),
                        action: Action::SetSpaceGroupColor(color),
                        group: None,
                    })
                    .collect()
            }
            ClientContextMenuTarget::SpaceGroupPicker { choices, .. } => {
                let mut items = choices
                    .iter()
                    .enumerate()
                    .map(|(index, (_, name))| ClientContextMenuItem {
                        label: name.clone().into(),
                        action: Action::MoveToSpaceGroup(index),
                        group: None,
                    })
                    .collect::<Vec<_>>();
                items.push(item("New group…", Action::NewSpaceGroup));
                items.push(item("New section…", Action::NewSpaceSection));
                items
            }
            ClientContextMenuTarget::OverviewCard { scope, density, .. } => vec![
                item("Open in full view", Action::OverviewExpand),
                item("Fewer rows", Action::OverviewFewerLines),
                item("More rows", Action::OverviewMoreLines),
                item(
                    match scope {
                        OverviewScope::ThisSpace => "Show all spaces",
                        OverviewScope::AllSpaces => "Show this space only",
                    },
                    Action::OverviewToggleScope,
                ),
                item(
                    match density {
                        OverviewDensity::Minimal => "Detailed headers",
                        OverviewDensity::Normal => "Minimal headers",
                    },
                    Action::OverviewToggleDensity,
                ),
                item("Back to full view", Action::OverviewFullView),
            ],
        };
        // Docking entries come last so every existing entry keeps its place. Pane docking
        // entries live in the pane menu's Move group instead.
        match &self.target {
            ClientContextMenuTarget::Workspace { dock: true, .. } => {
                items.push(item("Dock active view…", Action::DockActiveView));
            }
            ClientContextMenuTarget::Tab { dock: true, .. } => items.extend([
                item("Dock tab into view…", Action::DockTab),
                item("Move tab to new space", Action::MoveTabToNewSpace),
            ]),
            _ => {}
        }
        // Sidebar organization follows, so docking and every older entry keep their place.
        if let ClientContextMenuTarget::Workspace {
            space_group,
            can_move_up,
            can_move_down,
            ..
        } = &self.target
        {
            items.push(item("Move to group…", Action::MoveToSpaceGroupMenu));
            if space_group.is_some() {
                items.push(item("Remove from group", Action::RemoveFromSpaceGroup));
            }
            if *can_move_up {
                items.push(item("Move up", Action::MoveSpaceUp));
            }
            if *can_move_down {
                items.push(item("Move down", Action::MoveSpaceDown));
            }
        }
        items
    }
}

impl ClientShellState {
    pub(super) fn open_workspace_context_menu(&mut self, workspace_id: String, x: u16, y: u16) {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return;
        };
        let Some(workspace) = snapshot
            .workspaces
            .iter()
            .find(|workspace| workspace.workspace_id == workspace_id)
        else {
            return;
        };
        let worktree = workspace.worktree.as_ref();
        let has_worktree_children = worktree.is_some_and(|worktree| {
            !worktree.is_linked_worktree
                && snapshot.workspaces.iter().any(|candidate| {
                    candidate.worktree.as_ref().is_some_and(|candidate| {
                        candidate.key == worktree.key && candidate.is_linked_worktree
                    })
                })
        });
        let close_group = super::sidebar::workspace_close_is_group(snapshot, workspace);
        let collapsed = worktree.is_some_and(|worktree| {
            self.group_is_collapsed(&self.active_endpoint_id, &worktree.key)
        });
        let dock = self.docking_advertised() && !self.overview_presenting();
        let facts = self.space_menu_facts(&workspace_id);
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::Workspace {
                workspace_id,
                is_git: worktree.is_some() || workspace.branch.is_some(),
                is_linked_worktree: worktree.is_some_and(|worktree| worktree.is_linked_worktree),
                has_worktree_children,
                close_group,
                collapsed,
                dock,
                space_group: facts.space_group,
                can_move_up: facts.can_move_up,
                can_move_down: facts.can_move_down,
            },
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn open_tab_context_menu(&mut self, tab_id: String, x: u16, y: u16) {
        let Some(tab) = self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.tabs.iter().find(|tab| tab.tab_id == tab_id))
        else {
            return;
        };
        let dock = self.docking_advertised() && !self.overview_presenting();
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::Tab {
                tab_id,
                workspace_id: tab.workspace_id.clone(),
                dock,
            },
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn open_pane_context_menu(&mut self, pane_id: String, x: u16, y: u16) {
        let Some(snapshot) = self.snapshot.as_deref() else {
            return;
        };
        let Some(pane) = snapshot.panes.iter().find(|pane| pane.pane_id == pane_id) else {
            return;
        };
        let source_pane_id = snapshot
            .focused_pane_id
            .clone()
            .filter(|focused| focused != &pane_id);
        let tab_pane_count = snapshot
            .panes
            .iter()
            .filter(|candidate| candidate.tab_id == pane.tab_id)
            .count();
        let dock = self.docking_advertised() && !self.overview_presenting();
        let visibility = self.pane_menu_visibility();
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::Pane {
                pane_id,
                workspace_id: pane.workspace_id.clone(),
                source_pane_id,
                has_manual_label: pane.label.is_some(),
                right_click_passthrough: pane.right_click_passthrough,
                dock,
                tab_pane_count,
                visibility,
            },
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn open_sidebar_context_menu(&mut self, x: u16, y: u16) {
        self.overlay = Some(ClientShellOverlay::ContextMenu(ClientContextMenuOverlay {
            target: ClientContextMenuTarget::Sidebar,
            x,
            y,
            highlighted: 0,
        }));
    }

    pub(super) fn move_context_menu_selection(&mut self, delta: isize) {
        let Some(ClientShellOverlay::ContextMenu(menu)) = self.overlay.as_mut() else {
            return;
        };
        let item_count = menu.items().len();
        if item_count == 0 {
            return;
        }
        menu.highlighted = (menu.highlighted as isize + delta)
            .clamp(0, item_count.saturating_sub(1) as isize) as usize;
    }

    pub(super) fn activate_context_menu_item(
        &mut self,
        index: usize,
        outcome: &mut ClientShellInput,
    ) {
        let Some(ClientShellOverlay::ContextMenu(menu)) = self.overlay.take() else {
            return;
        };
        let Some(action) = menu.items().get(index).map(|item| item.action) else {
            outcome.repaint = true;
            return;
        };
        let origin = (menu.x, menu.y);
        match menu.target {
            ClientContextMenuTarget::Workspace { workspace_id, .. }
                if matches!(
                    action,
                    ClientContextMenuAction::MoveToSpaceGroupMenu
                        | ClientContextMenuAction::RemoveFromSpaceGroup
                        | ClientContextMenuAction::MoveSpaceUp
                        | ClientContextMenuAction::MoveSpaceDown
                ) =>
            {
                self.activate_space_row_group_action(workspace_id, action, origin, outcome)
            }
            ClientContextMenuTarget::Workspace {
                workspace_id,
                close_group,
                ..
            } => self.activate_workspace_context_action(workspace_id, close_group, action, outcome),
            ClientContextMenuTarget::SpaceGroup {
                endpoint_id,
                group_id,
                ..
            } => self.activate_space_group_action(endpoint_id, group_id, action, origin, outcome),
            ClientContextMenuTarget::SpaceGroupColorPicker {
                endpoint_id,
                group_id,
                ..
            } => self.activate_space_group_color_action(endpoint_id, group_id, action, outcome),
            ClientContextMenuTarget::SpacesArea { endpoint_id } => {
                self.activate_spaces_area_action(endpoint_id, action, outcome)
            }
            ClientContextMenuTarget::SpaceGroupPicker {
                workspace_id,
                choices,
            } => self.activate_space_group_picker_action(workspace_id, choices, action, outcome),
            ClientContextMenuTarget::Tab {
                tab_id,
                workspace_id,
                ..
            } => self.activate_tab_context_action(tab_id, workspace_id, action, outcome),
            ClientContextMenuTarget::Pane {
                pane_id,
                workspace_id,
                source_pane_id,
                right_click_passthrough,
                ..
            } => self.activate_pane_context_action(
                pane_id,
                workspace_id,
                source_pane_id,
                right_click_passthrough,
                action,
                outcome,
            ),
            ClientContextMenuTarget::PaneTitle { pane_id } => {
                self.change_pane_title(pane_id, action, outcome);
            }
            ClientContextMenuTarget::Sidebar => self.activate_sidebar_size_action(action, outcome),
            ClientContextMenuTarget::OverviewLines => {
                self.activate_overview_menu_action(None, action, outcome)
            }
            ClientContextMenuTarget::OverviewCard { pane_id, .. } => {
                self.activate_overview_menu_action(Some(pane_id), action, outcome)
            }
        }
        outcome.repaint = true;
    }

    pub(super) fn activate_sidebar_size_action(
        &mut self,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        let step = i32::from(super::sidebar_resize::SIDEBAR_WIDTH_STEP);
        match action {
            ClientContextMenuAction::SidebarNarrower => self.step_sidebar_width(-step, outcome),
            ClientContextMenuAction::SidebarWider => self.step_sidebar_width(step, outcome),
            ClientContextMenuAction::SidebarSetWidth => self.open_sidebar_width_input(),
            ClientContextMenuAction::SidebarReset => self.reset_sidebar_width(outcome),
            ClientContextMenuAction::SidebarMoreSpaces => {
                self.step_sidebar_section_toward_spaces(outcome)
            }
            ClientContextMenuAction::SidebarMoreAgents => {
                self.step_sidebar_section_toward_agents(outcome)
            }
            ClientContextMenuAction::SidebarResetSplit => self.reset_sidebar_section(outcome),
            ClientContextMenuAction::SidebarToggleAgents => self.toggle_agents_hidden(outcome),
            ClientContextMenuAction::SidebarFoldAgents => self.toggle_agents_collapsed(outcome),
            ClientContextMenuAction::SidebarCollapse => {
                self.sidebar_collapsed = true;
                self.sidebar_collapsed_manual = true;
                self.invalidate_pane_surface();
                outcome.resize = true;
                self.persist_chrome_preferences(outcome);
            }
            ClientContextMenuAction::SidebarSettings => {
                self.open_settings_overlay();
                self.select_settings_section(ClientSettingsSection::Sidebar, outcome);
            }
            _ => {}
        }
        outcome.repaint = true;
    }

    fn activate_workspace_context_action(
        &mut self,
        workspace_id: String,
        close_group: bool,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        use crate::input::KeybindAction;

        match action {
            ClientContextMenuAction::Rename => {
                let label = self
                    .snapshot
                    .as_deref()
                    .and_then(|snapshot| {
                        snapshot
                            .workspaces
                            .iter()
                            .find(|workspace| workspace.workspace_id == workspace_id)
                    })
                    .map(|workspace| workspace.label.clone());
                if let Some(label) = label {
                    self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                        title: "rename workspace",
                        input: TextEditor::new(&label, false),
                        target: ClientRenameTarget::Workspace { workspace_id },
                    }));
                }
            }
            ClientContextMenuAction::Close => {
                self.request_workspace_close(workspace_id, Some(close_group), outcome);
            }
            ClientContextMenuAction::NewWorktree => {
                self.begin_worktree_action_for(KeybindAction::NewWorktree, workspace_id, outcome)
            }
            ClientContextMenuAction::OpenWorktree => {
                self.begin_worktree_action_for(KeybindAction::OpenWorktree, workspace_id, outcome)
            }
            ClientContextMenuAction::RemoveWorktree => {
                self.begin_worktree_action_for(KeybindAction::RemoveWorktree, workspace_id, outcome)
            }
            ClientContextMenuAction::ToggleGroup => {
                let key = self.snapshot.as_deref().and_then(|snapshot| {
                    snapshot
                        .workspaces
                        .iter()
                        .find(|workspace| workspace.workspace_id == workspace_id)
                        .and_then(|workspace| workspace.worktree.as_ref())
                        .map(|worktree| worktree.key.clone())
                });
                if let Some(key) = key {
                    let endpoint_id = self.active_endpoint_id.clone();
                    self.toggle_collapsed_group(&endpoint_id, key);
                    self.persist_chrome_preferences(outcome);
                }
            }
            ClientContextMenuAction::DockActiveView => {
                self.begin_dock_active_view(&workspace_id, outcome)
            }
            _ => {}
        }
    }

    fn activate_tab_context_action(
        &mut self,
        tab_id: String,
        workspace_id: String,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        use crate::api::schema::{DockSource, DockTarget, Method, TabTarget};

        // Docking keeps the current view: the tab moves without being opened first.
        match action {
            ClientContextMenuAction::DockTab => {
                self.begin_dock(
                    DockSource::Tab { tab_id },
                    DockOrigin::Placement,
                    None,
                    None,
                    outcome,
                );
                return;
            }
            ClientContextMenuAction::MoveTabToNewSpace => {
                self.dock_directly(
                    DockSource::Tab { tab_id },
                    DockTarget::NewWorkspace { label: None },
                    "into a new space",
                    outcome,
                );
                return;
            }
            _ => {}
        }
        self.push_endpoint_method(
            Method::TabFocus(TabTarget {
                tab_id: tab_id.clone(),
            }),
            outcome,
        );
        match action {
            ClientContextMenuAction::NewTab => {
                if self.config.prompt_new_tab_name {
                    let default_name = (self
                        .snapshot
                        .as_deref()
                        .map(|snapshot| {
                            snapshot
                                .tabs
                                .iter()
                                .filter(|tab| tab.workspace_id == workspace_id)
                                .count()
                        })
                        .unwrap_or(0)
                        + 1)
                    .to_string();
                    self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                        title: "new tab",
                        input: TextEditor::new(&default_name, true),
                        target: ClientRenameTarget::NewTab {
                            workspace_id,
                            default_name,
                        },
                    }));
                } else {
                    self.push_endpoint_method(
                        Method::TabCreate(crate::api::schema::TabCreateParams {
                            workspace_id: Some(workspace_id),
                            cwd: None,
                            focus: true,
                            label: None,
                            env: Default::default(),
                        }),
                        outcome,
                    );
                }
            }
            ClientContextMenuAction::Rename => {
                let tab = self
                    .snapshot
                    .as_deref()
                    .and_then(|snapshot| snapshot.tabs.iter().find(|tab| tab.tab_id == tab_id));
                if let Some(tab) = tab {
                    self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                        title: "rename tab",
                        input: TextEditor::new(&tab.label, false),
                        target: ClientRenameTarget::Tab {
                            tab_id,
                            auto_name: !tab.custom_label,
                            original_name: tab.label.clone(),
                        },
                    }));
                }
            }
            ClientContextMenuAction::Close => {
                self.request_tab_close(tab_id, outcome);
            }
            _ => {}
        }
    }

    fn activate_pane_context_action(
        &mut self,
        pane_id: String,
        workspace_id: String,
        source_pane_id: Option<String>,
        right_click_passthrough: bool,
        action: ClientContextMenuAction,
        outcome: &mut ClientShellInput,
    ) {
        use crate::api::schema::{
            DockSource, DockTarget, Method, PaneInputSetParams, PaneRenameParams,
            PaneRightClickTarget, PaneSplitParams, PaneSwapParams, PaneTarget, PaneZoomMode,
            PaneZoomParams, SplitDirection,
        };

        match action {
            ClientContextMenuAction::RenamePane => {
                let label = self.snapshot.as_deref().and_then(|snapshot| {
                    snapshot
                        .panes
                        .iter()
                        .find(|pane| pane.pane_id == pane_id)
                        .and_then(|pane| pane.label.clone())
                });
                self.overlay = Some(ClientShellOverlay::Rename(ClientRenameOverlay {
                    title: "rename pane",
                    input: TextEditor::new(label.as_deref().unwrap_or_default(), label.is_none()),
                    target: ClientRenameTarget::Pane { pane_id },
                }));
            }
            ClientContextMenuAction::ClearPaneName => self.push_endpoint_method(
                Method::PaneRename(PaneRenameParams {
                    pane_id,
                    label: None,
                }),
                outcome,
            ),
            ClientContextMenuAction::SwapWithFocusedPane => {
                if let Some(source_pane_id) = source_pane_id {
                    self.push_endpoint_method(
                        Method::PaneSwap(PaneSwapParams {
                            pane_id: None,
                            direction: None,
                            source_pane_id: Some(source_pane_id.clone()),
                            target_pane_id: Some(pane_id),
                        }),
                        outcome,
                    );
                    self.push_endpoint_method(
                        Method::PaneFocus(PaneTarget {
                            pane_id: source_pane_id,
                        }),
                        outcome,
                    );
                }
            }
            ClientContextMenuAction::SplitRight | ClientContextMenuAction::SplitDown => {
                self.push_endpoint_method(
                    Method::PaneSplit(PaneSplitParams {
                        workspace_id: Some(workspace_id),
                        target_pane_id: Some(pane_id),
                        direction: if action == ClientContextMenuAction::SplitRight {
                            SplitDirection::Right
                        } else {
                            SplitDirection::Down
                        },
                        ratio: None,
                        cwd: None,
                        focus: true,
                        right_click: Default::default(),
                        env: Default::default(),
                    }),
                    outcome,
                );
            }
            ClientContextMenuAction::FocusPane => {
                self.isolated_pane = Some((self.active_endpoint_id.clone(), pane_id.clone()));
                self.push_endpoint_method(Method::PaneFocus(PaneTarget { pane_id }), outcome);
                outcome.repaint = true;
            }
            ClientContextMenuAction::Zoom => self.push_endpoint_method(
                Method::PaneZoom(PaneZoomParams {
                    pane_id: Some(pane_id),
                    mode: PaneZoomMode::Toggle,
                }),
                outcome,
            ),
            ClientContextMenuAction::ToggleRightClickPassthrough => self.push_endpoint_method(
                Method::PaneInputSet(PaneInputSetParams {
                    pane_id,
                    right_click: if right_click_passthrough {
                        PaneRightClickTarget::Herdr
                    } else {
                        PaneRightClickTarget::Pane
                    },
                }),
                outcome,
            ),
            ClientContextMenuAction::ClosePane => self.request_pane_close(pane_id, outcome),
            ClientContextMenuAction::DockPane => {
                self.begin_dock(
                    DockSource::Pane { pane_id },
                    DockOrigin::Placement,
                    None,
                    None,
                    outcome,
                );
            }
            ClientContextMenuAction::MovePaneToNewTab => self.dock_directly(
                DockSource::Pane { pane_id },
                DockTarget::NewTab {
                    workspace_id: Some(workspace_id),
                    label: None,
                },
                "into a new tab",
                outcome,
            ),
            ClientContextMenuAction::MovePaneToNewSpace => self.dock_directly(
                DockSource::Pane { pane_id },
                DockTarget::NewWorkspace { label: None },
                "into a new space",
                outcome,
            ),
            ClientContextMenuAction::PaneMenuSettings => {
                self.open_settings_overlay();
                self.select_settings_section(ClientSettingsSection::PaneMenu, outcome);
            }
            _ => {}
        }
    }
}
