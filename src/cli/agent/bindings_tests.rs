use super::bindings::{self, Operation};
use crate::api::schema::{Method, Request};
use crate::cli::projection::{self, ParseError};

fn parse(args: &[&str]) -> Result<Operation, ParseError> {
    projection::parse(
        super::command(),
        &args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>(),
        bindings::from_matches,
    )
}

fn params(args: &[&str]) -> serde_json::Value {
    let method = match parse(args).unwrap() {
        Operation::Get(params) => Method::AgentGet(params),
        Operation::Focus(params) => Method::AgentFocus(params),
        Operation::Read(params) => Method::AgentRead(params),
        Operation::SendKeys(params) => Method::AgentSendKeys(params),
        Operation::Rename(params) => Method::AgentRename(params),
        Operation::Wait(params) => Method::AgentWait(params),
        Operation::Prompt(params) => Method::AgentPrompt(params),
        Operation::Start(params) => Method::AgentStart(params),
        _ => panic!("expected API params"),
    };
    serde_json::to_value(Request {
        id: "test".into(),
        method,
    })
    .unwrap()["params"]
        .clone()
}

#[test]
fn agent_projection_defaults_and_ordered_read_policy() {
    for (args, expected) in [
        (
            vec!["read", "opaque"],
            serde_json::json!({"target":"opaque", "source":"recent", "format":"text", "strip_ansi":true}),
        ),
        (
            vec!["read", "opaque", "--format", "ansi"],
            serde_json::json!({"target":"opaque", "source":"recent", "format":"ansi", "strip_ansi":false}),
        ),
        (
            vec!["read", "opaque", "--ansi", "--format", "text"],
            serde_json::json!({"target":"opaque", "source":"recent", "format":"text", "strip_ansi":true}),
        ),
        (
            vec!["read", "opaque", "--format", "text", "--ansi"],
            serde_json::json!({"target":"opaque", "source":"recent", "format":"ansi", "strip_ansi":false}),
        ),
        (
            vec!["read", "opaque", "--source=recent_unwrapped", "--lines=0"],
            serde_json::json!({"target":"opaque", "source":"recent_unwrapped", "lines":0, "format":"text", "strip_ansi":true}),
        ),
    ] {
        assert_eq!(params(&args), expected, "{args:?}");
    }
    assert_eq!(
        params(&["read", "--format=ansi", "opaque"]),
        serde_json::json!({"target":"opaque", "source":"recent", "format":"ansi", "strip_ansi":false})
    );
    assert_eq!(
        params(&["wait", "opaque"]),
        serde_json::json!({"target":"opaque"})
    );
}

#[test]
fn agent_projection_nested_wait_omission_and_repeated_statuses() {
    for text in ["--wait", "--until", "--timeout", "--help", ""] {
        assert_eq!(
            params(&["prompt", "opaque", text]),
            serde_json::json!({"target":"opaque", "text":text})
        );
        assert_eq!(
            params(&["prompt", "opaque", text, "--wait"]),
            serde_json::json!({"target":"opaque", "text":text, "wait":{}})
        );
    }
    assert_eq!(
        params(&["prompt", "opaque", "exact text"]),
        serde_json::json!({"target":"opaque", "text":"exact text"})
    );
    assert_eq!(
        params(&["prompt", "opaque", "exact text", "--wait"]),
        serde_json::json!({"target":"opaque", "text":"exact text", "wait":{}})
    );
    assert_eq!(
        params(&[
            "prompt",
            "opaque",
            "exact text",
            "--until",
            "idle",
            "--until",
            "idle",
            "--until",
            "blocked",
            "--timeout=0",
            "--wait"
        ]),
        serde_json::json!({"target":"opaque", "text":"exact text", "wait":{"until":["idle","idle","blocked"], "timeout_ms":0}})
    );
    assert_eq!(
        params(&[
            "wait",
            "opaque",
            "--until",
            "done",
            "--until",
            "done",
            "--timeout",
            "10",
            "--timeout",
            "0"
        ]),
        serde_json::json!({"target":"opaque", "until":["done","done"], "timeout_ms":0})
    );
}

#[test]
fn agent_projection_raw_vectors_and_start_defaults() {
    assert_eq!(
        params(&["send-keys", "opaque", "esc", "--literal", "two words", ""]),
        serde_json::json!({"target":"opaque", "keys":["esc","--literal","two words",""]})
    );
    assert_eq!(
        params(&["start", "name", "--kind", "codex", "--pane", "1"]),
        serde_json::json!({"name":"name", "kind":"codex", "pane_id":"1"})
    );
    assert_eq!(
        params(&["start", "name", "--kind=claude-code", "--pane=1"]),
        serde_json::json!({"name":"name", "kind":"claude-code", "pane_id":"1"})
    );
    assert_eq!(
        params(&[
            "start",
            "name",
            "--kind=codex",
            "--pane=1",
            "--timeout=0",
            "--",
            "--help",
            "two words",
            "",
            "--"
        ]),
        serde_json::json!({"name":"name", "kind":"codex", "pane_id":"1", "timeout_ms":0, "args":["--help","two words","","--"]})
    );
}

#[test]
fn agent_projection_rename_and_local_adapters() {
    assert_eq!(
        params(&["rename", "opaque", "name"]),
        serde_json::json!({"target":"opaque", "name":"name"})
    );
    assert_eq!(
        params(&["rename", "opaque", "--clear"]),
        serde_json::json!({"target":"opaque"})
    );
    let Operation::Attach(params) = parse(&["attach", "opaque", "--takeover"]).unwrap() else {
        panic!("attach")
    };
    assert_eq!(params.target, "opaque");
    assert!(params.takeover);
    let Operation::Explain(params) = parse(&[
        "explain",
        "--file",
        "file",
        "--agent",
        "codex",
        "--json",
        "--format=text",
        "-v",
    ])
    .unwrap() else {
        panic!("explain")
    };
    assert_eq!(params.file.as_deref(), Some("file"));
    assert_eq!(params.agent.as_deref(), Some("codex"));
    assert!(!params.json);
    assert!(params.verbose);
}

#[test]
fn agent_projection_clap_relations_and_help_before_transport() {
    super::command().debug_assert();
    for args in [
        vec!["get"],
        vec!["rename", "opaque"],
        vec!["rename", "opaque", "name", "--clear"],
        vec!["prompt", "opaque", "text", "--until=idle"],
        vec!["prompt", "opaque", "text", "--timeout=0"],
        vec!["wait", "opaque", "--timeout=bad"],
        vec!["wait", "opaque", "--until=invalid"],
        vec!["start", "name", "--kind=codex"],
        vec!["explain", "--file=file"],
        vec!["explain", "opaque", "--agent=codex"],
    ] {
        assert!(
            matches!(parse(&args), Err(ParseError::Clap(error)) if error.exit_code() == 2),
            "{args:?}"
        );
    }
    for leaf in super::command().get_subcommands() {
        assert!(
            matches!(parse(&[leaf.get_name(), "--help"]), Err(ParseError::Clap(error)) if error.exit_code() == 0),
            "{}",
            leaf.get_name()
        );
    }
}

#[test]
fn agent_list_status_filter_parses_and_filters_client_side() {
    use crate::api::schema::AgentStatus;
    let Operation::List(filter) =
        parse(&["list", "--status", "blocked", "--status", "idle"]).unwrap()
    else {
        panic!("expected list");
    };
    assert_eq!(
        filter.statuses,
        vec![AgentStatus::Blocked, AgentStatus::Idle]
    );
    let Operation::List(empty) = parse(&["list"]).unwrap() else {
        panic!("expected list");
    };
    assert!(empty.statuses.is_empty());
    assert!(parse(&["list", "--status", "sleeping"]).is_err());

    let mut response = serde_json::json!({"result": {"agents": [
        {"pane_id": "p1", "agent_status": "idle"},
        {"pane_id": "p2", "agent_status": "working"},
        {"pane_id": "p3", "agent_status": "blocked"},
    ]}});
    super::retain_agents_with_status(&mut response, &filter.statuses);
    let kept: Vec<_> = response["result"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|agent| agent["pane_id"].as_str().unwrap())
        .collect();
    assert_eq!(kept, ["p1", "p3"]);

    let mut untouched = response.clone();
    super::retain_agents_with_status(&mut untouched, &[]);
    assert_eq!(untouched, response);
}

#[test]
fn agent_wait_any_parses_targets_and_wait_options() {
    use crate::api::schema::AgentStatus;
    let Operation::WaitAny(params) = parse(&[
        "wait-any",
        "a",
        "b",
        "c",
        "--until",
        "idle",
        "--timeout",
        "500",
    ])
    .unwrap() else {
        panic!("expected wait-any");
    };
    assert_eq!(params.targets, ["a", "b", "c"]);
    assert_eq!(params.until, vec![AgentStatus::Idle]);
    assert_eq!(params.timeout_ms, Some(500));
    assert!(parse(&["wait-any"]).is_err());
}

#[test]
fn agent_prompt_many_requires_status_and_and_takes_text_after_separator() {
    use crate::api::schema::AgentStatus;
    let Operation::PromptMany(many) = parse(&[
        "prompt-many",
        "run the tests",
        "--status",
        "idle",
        "--status",
        "done",
        "--dry-run",
    ])
    .unwrap() else {
        panic!("expected prompt-many");
    };
    assert_eq!(many.text, "run the tests");
    assert_eq!(many.statuses, vec![AgentStatus::Idle, AgentStatus::Done]);
    assert!(many.dry_run);

    let Operation::PromptMany(dashed) =
        parse(&["prompt-many", "--dry-run", "--status", "idle", "--", "-x"]).unwrap()
    else {
        panic!("expected prompt-many");
    };
    assert_eq!(dashed.text, "-x");
    assert!(dashed.dry_run);

    for args in [
        vec!["prompt-many", "hello"],
        vec!["prompt-many", "--status", "idle"],
        vec!["prompt-many", "hello", "--status", "sleeping"],
    ] {
        assert!(parse(&args).is_err(), "{args:?}");
    }
}

#[test]
fn agent_prompt_many_targets_use_public_pane_ids() {
    let listed = serde_json::json!({"result": {"agents": [
        {"pane_id": "p1", "name": "a", "agent": "claude", "agent_status": "idle", "terminal_id": "t1"},
        {"name": "no-pane", "agent_status": "idle"},
    ]}});
    let targets = super::prompt_many_targets(&listed);
    assert_eq!(
        targets,
        vec![serde_json::json!({
            "pane_id": "p1", "name": "a", "agent": "claude", "agent_status": "idle"
        })]
    );
    assert!(super::prompt_many_targets(&serde_json::json!({})).is_empty());
}

#[test]
fn agent_view_set_builds_public_params() {
    use crate::api::schema::{
        AgentViewBuiltinField, AgentViewContext, AgentViewField, AgentViewFilter,
        AgentViewSortField, AgentViewSortOrder, AgentViewValue,
    };
    let Operation::ViewSet(params) = parse(&[
        "view",
        "set",
        "my.source",
        "--label",
        "attention",
        "--status",
        "blocked",
        "--status",
        "done",
        "--current-workspace",
        "--sort",
        "attention:desc",
        "--sort",
        "token:team",
    ])
    .unwrap() else {
        panic!("expected view set");
    };
    assert_eq!(params.source, "my.source");
    assert_eq!(params.label.as_deref(), Some("attention"));
    let Some(AgentViewFilter::All { filters }) = params.filter else {
        panic!("expected combined filter");
    };
    assert_eq!(
        filters,
        vec![
            AgentViewFilter::In {
                field: AgentViewField::Builtin(AgentViewBuiltinField::Status),
                values: vec![
                    AgentViewValue::String("blocked".into()),
                    AgentViewValue::String("done".into()),
                ],
            },
            AgentViewFilter::Eq {
                field: AgentViewField::Builtin(AgentViewBuiltinField::WorkspaceId),
                value: AgentViewValue::Context {
                    context: AgentViewContext::CurrentWorkspaceId,
                },
            },
        ]
    );
    assert_eq!(params.sort.len(), 2);
    assert_eq!(params.sort[0].order, AgentViewSortOrder::Desc);
    assert_eq!(
        params.sort[1].field,
        AgentViewSortField::Token {
            token: "team".into()
        }
    );

    let Operation::ViewSet(raw) = parse(&[
        "view",
        "set",
        "s",
        "--filter",
        r#"{"op":"exists","field":"seen"}"#,
    ])
    .unwrap() else {
        panic!("expected view set");
    };
    assert!(matches!(raw.filter, Some(AgentViewFilter::Exists { .. })));
    assert!(raw.sort.is_empty());

    for args in [
        vec!["view", "set"],
        vec!["view", "set", "s", "--filter", "{nope"],
        vec!["view", "set", "s", "--sort", "bogus"],
        vec!["view", "set", "s", "--sort", "status:sideways"],
        vec!["view", "set", "s", "--sort", "token"],
        vec!["view"],
    ] {
        assert!(parse(&args).is_err(), "{args:?}");
    }
}

#[test]
fn agent_view_clear_takes_optional_source() {
    let Operation::ViewClear(any) = parse(&["view", "clear"]).unwrap() else {
        panic!("expected view clear");
    };
    assert_eq!(any.source, None);
    let Operation::ViewClear(owned) = parse(&["view", "clear", "--source", "my.source"]).unwrap()
    else {
        panic!("expected view clear");
    };
    assert_eq!(owned.source.as_deref(), Some("my.source"));
}
