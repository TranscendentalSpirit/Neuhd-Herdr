use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(1);

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct ClientRemoteCollapsedGroups {
    pub(super) profile_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) collapsed_groups: Vec<String>,
}

/// Named sidebar groups for one SSH endpoint shown in the machines sidebar.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct ClientRemoteSpaceGroups {
    pub(super) profile_id: String,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "super::space_groups::deserialize_groups"
    )]
    pub(super) groups: Vec<super::space_groups::SpaceGroup>,
}

/// Keeps every readable remote entry when another one is malformed.
fn lenient_remote_space_groups<'de, D>(
    deserializer: D,
) -> Result<Vec<ClientRemoteSpaceGroups>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(value
        .as_array()
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
                .collect()
        })
        .unwrap_or_default())
}

/// Compact view presentation. Fields are optional and tolerant: an unknown value written by
/// a newer client falls back to its default instead of discarding every saved preference.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ClientTerminalOverviewPreferences {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) mode: Option<super::terminal_overview::OverviewMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) lines: Option<u16>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) scope: Option<super::terminal_overview::OverviewScope>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) density: Option<super::terminal_overview::OverviewDensity>,
}

/// Pane right-click menu entries hidden by the user, by stable identifier. Empty lists mean the
/// default: every supported entry is shown. Identifiers this client does not know (written by a
/// newer client) are kept so saving here does not drop them.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ClientPaneMenuPreferences {
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_ids"
    )]
    pub(super) hidden_groups: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_ids"
    )]
    pub(super) hidden_actions: Vec<String>,
}

impl ClientPaneMenuPreferences {
    pub(super) fn is_empty(&self) -> bool {
        self.hidden_groups.is_empty() && self.hidden_actions.is_empty()
    }
}

/// Keeps the readable string identifiers of a list and drops everything else.
fn lenient_ids<'de, D>(deserializer: D) -> Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    let mut ids = Vec::<String>::new();
    for id in value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if !ids.iter().any(|known| known == id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}

fn lenient<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(super) struct ClientChromePreferences {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sidebar_width: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sidebar_section_split: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) sidebar_collapsed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) agent_panel_sort: Option<crate::config::AgentPanelSortConfig>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) collapsed_groups: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) remote_collapsed_groups: Vec<ClientRemoteCollapsedGroups>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) terminal_overview: Option<ClientTerminalOverviewPreferences>,
    /// Named sidebar groups for this connection's own spaces, in display order.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "super::space_groups::deserialize_groups"
    )]
    pub(super) space_groups: Vec<super::space_groups::SpaceGroup>,
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "lenient_remote_space_groups"
    )]
    pub(super) remote_space_groups: Vec<ClientRemoteSpaceGroups>,
    /// Pane right-click menu visibility. Absent in older files, which show every entry.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) pane_menu: Option<ClientPaneMenuPreferences>,
    /// Agents section hidden/folded and sidebar spacing. Absent in older files.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) sidebar_sections: Option<super::sidebar_sections::SidebarSectionPreferences>,
    /// Footer visibility and height. Absent in older files.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "lenient"
    )]
    pub(super) footer: Option<super::footer::FooterPreferences>,
}

pub(super) fn path_for_local_endpoint(socket_path: &Path) -> PathBuf {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in socket_path.to_string_lossy().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    crate::config::state_dir()
        .join("client-shell")
        .join(format!("local-{hash:016x}.json"))
}

/// SSH preferences belong to the target/session, not its per-process bridge socket.
pub(super) fn path_for_remote_endpoint(target: &str, session: &str) -> PathBuf {
    use sha2::{Digest as _, Sha256};

    let mut hash = Sha256::new();
    for part in [target, session] {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    crate::config::state_dir()
        .join("client-shell")
        .join(format!("remote-{:x}.json", hash.finalize()))
}

pub(super) fn load(path: &Path) -> Option<ClientChromePreferences> {
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

pub(super) fn store(path: &Path, preferences: ClientChromePreferences) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("invalid client shell state path: {}", path.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| format!("failed to create client shell state directory: {error}"))?;
    let content = serde_json::to_vec_pretty(&preferences)
        .map_err(|error| format!("failed to encode client shell state: {error}"))?;
    let sequence = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
    let mut temp_name = path
        .file_name()
        .ok_or_else(|| format!("invalid client shell state path: {}", path.display()))?
        .to_os_string();
    temp_name.push(format!(".tmp-{}-{sequence}", std::process::id()));
    let temp_path = parent.join(temp_name);
    std::fs::write(&temp_path, content)
        .map_err(|error| format!("failed to write client shell state: {error}"))?;
    std::fs::rename(&temp_path, path).map_err(|error| {
        let _ = std::fs::remove_file(&temp_path);
        format!("failed to replace client shell state: {error}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_paths_are_stable_and_distinct() {
        let first = path_for_local_endpoint(Path::new("/run/herdr/one.sock"));
        let again = path_for_local_endpoint(Path::new("/run/herdr/one.sock"));
        let second = path_for_local_endpoint(Path::new("/run/herdr/two.sock"));
        assert_eq!(first, again);
        assert_ne!(first, second);
    }

    #[test]
    fn remote_preferences_distinguish_targets_sessions_and_component_boundaries() {
        let original = path_for_remote_endpoint("dev@build", "agents");
        assert_eq!(original, path_for_remote_endpoint("dev@build", "agents"));
        assert_ne!(original, path_for_remote_endpoint("other@build", "agents"));
        assert_ne!(original, path_for_remote_endpoint("dev@build", "other"));
        assert_ne!(
            path_for_remote_endpoint("ab", "c"),
            path_for_remote_endpoint("a", "bc")
        );
        assert_ne!(
            original,
            path_for_local_endpoint(Path::new("dev@build/agents"))
        );
    }

    #[test]
    fn legacy_preferences_default_remote_collapses() {
        let preferences: ClientChromePreferences =
            serde_json::from_str(r#"{"collapsed_groups":["/repo"]}"#)
                .expect("legacy client chrome preferences");

        assert_eq!(preferences.collapsed_groups, ["/repo"]);
        assert!(preferences.remote_collapsed_groups.is_empty());
    }

    #[test]
    fn unknown_overview_values_keep_other_preferences() {
        let preferences: ClientChromePreferences = serde_json::from_str(
            r#"{"sidebar_width":30,"terminal_overview":{"mode":"future","lines":8,"scope":"all_spaces"}}"#,
        )
        .expect("tolerant client chrome preferences");
        assert_eq!(preferences.sidebar_width, Some(30));
        let overview = preferences.terminal_overview.expect("overview preferences");
        assert_eq!(overview.mode, None);
        assert_eq!(overview.lines, Some(8));
        assert_eq!(
            overview.scope,
            Some(super::super::terminal_overview::OverviewScope::AllSpaces)
        );
        let malformed: ClientChromePreferences =
            serde_json::from_str(r#"{"sidebar_width":30,"terminal_overview":"compact"}"#)
                .expect("malformed overview preferences are ignored");
        assert_eq!(malformed.sidebar_width, Some(30));
        assert!(malformed.terminal_overview.is_none());
    }

    #[test]
    fn space_groups_survive_malformed_entries_and_round_trip() {
        let preferences: ClientChromePreferences = serde_json::from_str(
            r#"{
                "sidebar_width": 30,
                "space_groups": [
                    {"id": "g1", "name": "  Backend  ", "collapsed": true, "members": ["w1", 7, "w2"]},
                    {"name": 12},
                    "junk",
                    {"id": "g1", "name": "Frontend", "members": ["w2", "w3"]},
                    {"name": "", "members": []}
                ],
                "remote_space_groups": [
                    {"profile_id": "build", "groups": [{"id": "g4", "name": "Ops"}]},
                    {"groups": []},
                    5
                ]
            }"#,
        )
        .expect("tolerant space groups");
        assert_eq!(preferences.sidebar_width, Some(30));
        let names = preferences
            .space_groups
            .iter()
            .map(|group| group.name.as_str())
            .collect::<Vec<_>>();
        assert_eq!(names, ["Backend", "Frontend", "Group 3"]);
        assert!(preferences.space_groups[0].collapsed);
        assert_eq!(preferences.space_groups[0].members, ["w1", "w2"]);
        // A space belongs to one group; duplicate IDs are renamed instead of merged.
        assert_eq!(preferences.space_groups[1].members, ["w3"]);
        assert_ne!(preferences.space_groups[1].id, "g1");
        assert_eq!(preferences.remote_space_groups.len(), 1);
        assert_eq!(preferences.remote_space_groups[0].groups[0].name, "Ops");

        let encoded = serde_json::to_string(&preferences).expect("encode preferences");
        let decoded: ClientChromePreferences =
            serde_json::from_str(&encoded).expect("decode preferences");
        assert_eq!(decoded.space_groups, preferences.space_groups);
        assert_eq!(
            decoded.remote_space_groups[0].groups,
            preferences.remote_space_groups[0].groups
        );
        let malformed: ClientChromePreferences =
            serde_json::from_str(r#"{"sidebar_width":24,"space_groups":{"oops":true}}"#)
                .expect("malformed groups are ignored");
        assert_eq!(malformed.sidebar_width, Some(24));
        assert!(malformed.space_groups.is_empty());
    }

    #[test]
    fn pane_menu_preferences_default_tolerate_junk_and_keep_unknown_ids() {
        let legacy: ClientChromePreferences =
            serde_json::from_str(r#"{"sidebar_width":30}"#).expect("legacy preferences");
        assert!(legacy.pane_menu.is_none());

        let saved: ClientChromePreferences = serde_json::from_str(
            r#"{
                "sidebar_width": 30,
                "pane_menu": {
                    "hidden_groups": ["move", 3, " move ", "future_group"],
                    "hidden_actions": ["zoom", null, "", "future_action"]
                }
            }"#,
        )
        .expect("tolerant pane menu preferences");
        assert_eq!(saved.sidebar_width, Some(30));
        let pane_menu = saved.pane_menu.clone().expect("pane menu preferences");
        assert_eq!(pane_menu.hidden_groups, ["move", "future_group"]);
        assert_eq!(pane_menu.hidden_actions, ["zoom", "future_action"]);

        let encoded = serde_json::to_string(&saved).expect("encode preferences");
        let decoded: ClientChromePreferences =
            serde_json::from_str(&encoded).expect("decode preferences");
        assert_eq!(decoded.pane_menu, Some(pane_menu));

        let malformed: ClientChromePreferences =
            serde_json::from_str(r#"{"sidebar_width":24,"pane_menu":"compact"}"#)
                .expect("malformed pane menu preferences are ignored");
        assert_eq!(malformed.sidebar_width, Some(24));
        assert!(malformed.pane_menu.is_none());
        let wrong_list: ClientChromePreferences =
            serde_json::from_str(r#"{"pane_menu":{"hidden_groups":{"move":true}}}"#)
                .expect("a malformed list keeps the other fields");
        assert!(wrong_list.pane_menu.expect("pane menu").is_empty());
    }

    #[test]
    fn concurrent_stores_leave_complete_preferences() {
        let path = std::env::temp_dir().join(format!(
            "herdr-shell-concurrent-preferences-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let writers = (20..28)
            .map(|width| {
                let path = path.clone();
                std::thread::spawn(move || {
                    store(
                        &path,
                        ClientChromePreferences {
                            sidebar_width: Some(width),
                            ..ClientChromePreferences::default()
                        },
                    )
                })
            })
            .collect::<Vec<_>>();
        for writer in writers {
            writer.join().expect("preference writer").expect("store");
        }
        assert!(load(&path)
            .and_then(|saved| saved.sidebar_width)
            .is_some_and(|width| (20..28).contains(&width)));
        std::fs::remove_file(path).expect("remove preferences");
    }

    #[test]
    fn repeated_store_replaces_existing_preferences() {
        let path = std::env::temp_dir().join(format!(
            "herdr-shell-preferences-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        store(
            &path,
            ClientChromePreferences {
                sidebar_width: Some(24),
                ..ClientChromePreferences::default()
            },
        )
        .expect("first preference store");
        store(
            &path,
            ClientChromePreferences {
                sidebar_width: Some(32),
                ..ClientChromePreferences::default()
            },
        )
        .expect("replacement preference store");
        assert_eq!(load(&path).and_then(|saved| saved.sidebar_width), Some(32));
        std::fs::remove_file(path).expect("remove preferences");
    }
}
