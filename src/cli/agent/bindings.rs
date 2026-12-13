use clap::{ArgGroup, ArgMatches, Command};

use crate::api::schema::agents::{
    AgentPromptProjection, AgentPromptWaitProjection, AgentReadProjection, AgentRenameProjection,
    AgentSendKeysProjection, AgentStartProjection, AgentWaitProjection,
};
use crate::api::schema::{
    AgentPromptParams, AgentReadParams, AgentRenameParams, AgentSendKeysParams, AgentStartParams,
    AgentStatus, AgentTarget, AgentWaitParams, ReadFormat, ReadSource, READ_FORMATS, READ_SOURCES,
};
use crate::api::schema::{
    AgentViewBuiltinField, AgentViewClearParams, AgentViewContext, AgentViewField, AgentViewFilter,
    AgentViewSetParams, AgentViewSort, AgentViewSortField, AgentViewSortOrder, AgentViewValue,
};
pub(crate) use crate::cli::projection::optional_text;
use crate::cli::projection::{
    choices, cli_projection, parse_choice, Choice, Field, Input, ParseError,
};

const STATUSES: &[Choice<AgentStatus>] = &[
    Choice::new("idle", AgentStatus::Idle),
    Choice::new("working", AgentStatus::Working),
    Choice::new("blocked", AgentStatus::Blocked),
    Choice::new("done", AgentStatus::Done),
    Choice::new("unknown", AgentStatus::Unknown),
];
const EXPLAIN_FORMATS: &[Choice<bool>] = &[Choice::new("text", false), Choice::new("json", true)];

pub(crate) fn target() -> Input<String> {
    text_position("target", "TARGET", 0)
}

pub(crate) fn text_position(
    name: &'static str,
    value_name: &'static str,
    index: usize,
) -> Input<String> {
    Input::positional(name, index, |slot, value| {
        *slot = value.to_owned();
        Ok(())
    })
    .value_name(value_name)
}

pub(crate) fn until() -> Input<Vec<AgentStatus>> {
    Input::<Vec<AgentStatus>>::value("until", "STATUS", |slot, value| {
        slot.push(parse_choice(STATUSES, "agent status", value)?);
        Ok(())
    })
    .configure(|arg| choices(arg, STATUSES))
}

pub(crate) fn timeout() -> Input<Option<u64>> {
    Input::value("timeout", "MS", |slot, value| {
        *slot = Some(super::super::parse_u64_flag("--timeout", value)?);
        Ok(())
    })
    .configure(|arg| arg.value_parser(clap::builder::ValueParser::new(validate_timeout)))
}

fn validate_timeout(value: &str) -> Result<String, String> {
    super::super::parse_u64_flag("--timeout", value)
        .map(|_| value.to_owned())
        .map_err(|error| error.to_string())
}

pub(crate) fn source() -> Input<ReadSource> {
    Input::value("source", "SOURCE", |slot, value| {
        *slot = parse_choice(READ_SOURCES, "read source", value)?;
        Ok(())
    })
    .configure(|arg| choices(arg, READ_SOURCES))
}

pub(crate) fn format() -> Input<ReadFormat> {
    Input::value("format", "FORMAT", |slot, value| {
        *slot = parse_choice(READ_FORMATS, "read format", value)?;
        Ok(())
    })
    .configure(|arg| choices(arg, READ_FORMATS))
}

pub(crate) fn ansi() -> Input<ReadFormat> {
    Input::flag("ansi", |slot, _| {
        *slot = ReadFormat::Ansi;
        Ok(())
    })
}

pub(crate) fn lines() -> Input<Option<u32>> {
    Input::value("lines", "N", |slot, value| {
        *slot = Some(super::super::parse_u32_flag("--lines", value)?);
        Ok(())
    })
}

pub(crate) fn keys() -> Input<Vec<String>> {
    Input::<Vec<String>>::positional("key", 1, |slot, value| {
        slot.push(value.to_owned());
        Ok(())
    })
    .value_name("KEY")
    .configure(|arg| arg.num_args(1..))
    .verbatim()
}

pub(crate) fn agent_args() -> Input<Vec<String>> {
    Input::<Vec<String>>::positional("agent_args", 1, |slot, value| {
        slot.push(value.to_owned());
        Ok(())
    })
    .value_name("AGENT_ARG")
    .configure(|arg| arg.required(false).num_args(0..).last(true))
}

pub(crate) fn kind() -> Input<String> {
    Input::value("kind", "KIND", |slot, value| {
        *slot = value.to_owned();
        Ok(())
    })
    .required()
    .configure(|arg| arg.value_parser(AgentKindCodec))
    .help("Supported agent kind and canonical executable")
}

/// Lists kinds for help and completion. Only the final `--kind` is validated, by
/// `agent_start`, so an overwritten earlier value is not rejected.
#[derive(Clone)]
struct AgentKindCodec;

impl clap::builder::TypedValueParser for AgentKindCodec {
    type Value = String;

    fn parse_ref(
        &self,
        command: &Command,
        argument: Option<&clap::Arg>,
        value: &std::ffi::OsStr,
    ) -> Result<String, clap::Error> {
        clap::builder::StringValueParser::new().parse_ref(command, argument, value)
    }

    fn possible_values(
        &self,
    ) -> Option<Box<dyn Iterator<Item = clap::builder::PossibleValue> + '_>> {
        Some(Box::new(crate::detect::Agent::ALL.into_iter().map(
            |agent| clap::builder::PossibleValue::new(crate::detect::agent_label(agent)),
        )))
    }
}

pub(crate) fn pane() -> Input<String> {
    Input::value("pane", "ID", |slot, value| {
        *slot = super::super::normalize_pane_id(value);
        Ok(())
    })
    .required()
    .help("Existing pane at an interactive shell prompt")
}

pub(crate) fn rename_name() -> Input<Option<String>> {
    Input::positional("name", 1, |slot, value| {
        *slot = Some(value.to_owned());
        Ok(())
    })
    .value_name("NAME")
    .verbatim()
    .configure(|arg| arg.required(false).conflicts_with("clear"))
}

pub(crate) fn clear_name() -> Input<Option<String>> {
    Input::flag("clear", |slot, _| {
        *slot = None;
        Ok(())
    })
}

pub(crate) fn wait_presence() -> Input<Option<crate::api::schema::AgentPromptWaitOptions>> {
    Input::flag("wait", |slot, _| {
        *slot = Some(crate::api::schema::AgentPromptWaitOptions {
            until: Vec::new(),
            timeout_ms: None,
            submission_deadline: None,
        });
        Ok(())
    })
    .help("Wait for the first matching state observed after submission")
}

cli_projection! {
    pub(crate) TargetProjection for AgentTarget {
        target => Field::new(String::new()).input(target()),
    }
}

pub(crate) struct Attach {
    pub(crate) target: String,
    pub(crate) takeover: bool,
}

cli_projection! {
    AttachProjection for Attach {
        target => Field::new(String::new()).input(target()),
        takeover => Field::new(false).input(Input::flag("takeover", |slot, _| { *slot = true; Ok(()) })),
    }
}

pub(crate) struct Explain {
    pub(crate) target: Option<String>,
    pub(crate) file: Option<String>,
    pub(crate) agent: Option<String>,
    pub(crate) json: bool,
    pub(crate) verbose: bool,
}

cli_projection! {
    ExplainProjection for Explain {
        target => Field::new(None).input(Input::positional("target", 0, |slot, value| {
            *slot = Some(value.to_owned()); Ok(())
        }).value_name("TARGET").configure(|arg| arg.required(false).allow_hyphen_values(false).conflicts_with("file"))),
        file => Field::new(None).input(optional_text("file", "PATH").path().configure(|arg| arg.requires("agent"))),
        agent => Field::new(None).input(optional_text("agent", "LABEL").configure(|arg| arg.requires("file").conflicts_with("target"))),
        json => Field::new(false)
            .input(Input::flag("json", |slot, _| { *slot = true; Ok(()) }))
            .input(Input::value("format", "FORMAT", |slot, value| { *slot = parse_choice(EXPLAIN_FORMATS, "explain format", value)?; Ok(()) })
                .configure(|arg| choices(arg, EXPLAIN_FORMATS))),
        verbose => Field::new(false).input(Input::flag("verbose", |slot, _| { *slot = true; Ok(()) }).configure(|arg| arg.short('v'))),
    }
}

/// CLI-side filter for `agent list`; `agent.list` itself takes no params.
pub(crate) struct ListFilter {
    pub(crate) statuses: Vec<AgentStatus>,
}

cli_projection! {
    ListProjection for ListFilter {
        statuses => Field::new(Vec::new()).input(Input::<Vec<AgentStatus>>::value("status", "STATUS", |slot, value| {
            slot.push(parse_choice(STATUSES, "agent status", value)?); Ok(())
        }).configure(|arg| choices(arg, STATUSES)).help("Only list agents in this state; repeat for more than one")),
    }
}

/// `agent wait-any`: one public `agent.wait` per target, first match wins.
pub(crate) struct WaitAny {
    pub(crate) targets: Vec<String>,
    pub(crate) until: Vec<AgentStatus>,
    pub(crate) timeout_ms: Option<u64>,
}

cli_projection! {
    WaitAnyProjection for WaitAny {
        targets => Field::new(Vec::new()).input(Input::<Vec<String>>::positional("target", 0, |slot, value| {
            slot.push(value.to_owned()); Ok(())
        }).value_name("TARGET").configure(|arg| arg.num_args(1..).required(true).allow_hyphen_values(false))),
        until => Field::new(Vec::new()).input(until().help("State to match; repeat for more than one state")),
        timeout_ms => Field::new(None).input(timeout().help("Fail after this many milliseconds")),
    }
}

/// `agent prompt-many`: `agent.list` filtered by status, then one public `agent.prompt` each.
pub(crate) struct PromptMany {
    pub(crate) text: String,
    pub(crate) statuses: Vec<AgentStatus>,
    pub(crate) dry_run: bool,
}

cli_projection! {
    PromptManyProjection for PromptMany {
        text => Field::new(String::new()).input(text_position("text", "TEXT", 0)
            .configure(|arg| arg.allow_hyphen_values(false))),
        statuses => Field::new(Vec::new()).input(Input::<Vec<AgentStatus>>::value("status", "STATUS", |slot, value| {
            slot.push(parse_choice(STATUSES, "agent status", value)?); Ok(())
        }).required().configure(|arg| choices(arg, STATUSES)).help("Prompt agents in this state; required, repeat for more than one")),
        dry_run => Field::new(false).input(Input::flag("dry-run", |slot, _| { *slot = true; Ok(()) })
            .help("Print the target agents as JSON and send nothing")),
    }
}

/// Raw `agent view set` flags; `into_params` builds the public `agent.view.set` params.
pub(crate) struct ViewSetArgs {
    source: String,
    label: Option<String>,
    filter: Option<String>,
    statuses: Vec<AgentStatus>,
    current_workspace: bool,
    sort: Vec<String>,
}

cli_projection! {
    ViewSetProjection for ViewSetArgs {
        source => Field::new(String::new()).input(Input::positional("source", 0, |slot, value| {
            *slot = value.to_owned(); Ok(())
        }).value_name("SOURCE").configure(|arg| arg.allow_hyphen_values(false))
            .help("Owner id of the view; `agent view clear --source` must match it")),
        label => Field::new(None).input(optional_text("label", "TEXT").help("Label shown for the active view")),
        filter => Field::new(None).input(optional_text("filter", "JSON")
            .help("Filter as agent.view.set filter JSON, e.g. {\"op\":\"exists\",\"field\":\"seen\"}")),
        statuses => Field::new(Vec::new()).input(Input::<Vec<AgentStatus>>::value("status", "STATUS", |slot, value| {
            slot.push(parse_choice(STATUSES, "agent status", value)?); Ok(())
        }).configure(|arg| choices(arg, STATUSES)).help("Keep agents in this state; repeat for more than one")),
        current_workspace => Field::new(false).input(Input::flag("current-workspace", |slot, _| { *slot = true; Ok(()) })
            .help("Keep only agents in the attached client's current workspace")),
        sort => Field::new(Vec::new()).input(Input::<Vec<String>>::value("sort", "FIELD[:asc|desc]", |slot, value| {
            slot.push(value.to_owned()); Ok(())
        }).help("Sort key, repeatable: a built-in field (attention, status, agent, seen, state_change_seq, workspace_order, tab_order, pane_order) or token:NAME")),
    }
}

impl ViewSetArgs {
    pub(crate) fn into_params(self) -> Result<AgentViewSetParams, ParseError> {
        let mut filters = Vec::new();
        if let Some(raw) = self.filter {
            let filter = serde_json::from_str::<AgentViewFilter>(&raw)
                .map_err(|error| ParseError::Usage(format!("invalid --filter JSON: {error}")))?;
            filters.push(filter);
        }
        if !self.statuses.is_empty() {
            filters.push(AgentViewFilter::In {
                field: AgentViewField::Builtin(AgentViewBuiltinField::Status),
                values: self
                    .statuses
                    .iter()
                    .filter_map(|status| serde_json::to_value(status).ok())
                    .filter_map(|value| value.as_str().map(str::to_owned))
                    .map(AgentViewValue::String)
                    .collect(),
            });
        }
        if self.current_workspace {
            filters.push(AgentViewFilter::Eq {
                field: AgentViewField::Builtin(AgentViewBuiltinField::WorkspaceId),
                value: AgentViewValue::Context {
                    context: AgentViewContext::CurrentWorkspaceId,
                },
            });
        }
        let filter = match filters.len() {
            0 => None,
            1 => filters.pop(),
            _ => Some(AgentViewFilter::All { filters }),
        };
        let sort = self
            .sort
            .iter()
            .map(|raw| parse_view_sort(raw))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(AgentViewSetParams {
            source: self.source,
            label: self.label,
            filter,
            sort,
        })
    }
}

fn parse_view_sort(raw: &str) -> Result<AgentViewSort, ParseError> {
    let usage = |detail: &str| ParseError::Usage(format!("invalid --sort {raw:?}: {detail}"));
    let mut parts = raw.split(':');
    let head = parts.next().unwrap_or_default();
    let field = if head == "token" {
        let name = parts.next().filter(|name| !name.is_empty());
        AgentViewSortField::Token {
            token: name
                .ok_or_else(|| usage("token needs a name, token:NAME"))?
                .to_owned(),
        }
    } else {
        serde_json::from_value(serde_json::Value::String(head.to_owned()))
            .map(AgentViewSortField::Builtin)
            .map_err(|_| usage("unknown sort field"))?
    };
    let order = match parts.next() {
        None | Some("asc") => AgentViewSortOrder::Asc,
        Some("desc") => AgentViewSortOrder::Desc,
        Some(_) => return Err(usage("order must be asc or desc")),
    };
    if parts.next().is_some() {
        return Err(usage("too many `:` parts"));
    }
    Ok(AgentViewSort { field, order })
}

cli_projection! {
    ViewClearProjection for AgentViewClearParams {
        source => Field::new(None).input(optional_text("source", "SOURCE")
            .help("Clear only if this source owns the active view; omit to clear any view")),
    }
}

pub(crate) enum Operation {
    List(ListFilter),
    WaitAny(WaitAny),
    PromptMany(PromptMany),
    ViewSet(AgentViewSetParams),
    ViewClear(AgentViewClearParams),
    Get(AgentTarget),
    Focus(AgentTarget),
    Read(AgentReadParams),
    SendKeys(AgentSendKeysParams),
    Rename(AgentRenameParams),
    Wait(AgentWaitParams),
    Prompt(AgentPromptParams),
    Start(AgentStartParams),
    Attach(Attach),
    Explain(Explain),
}

fn leaf(name: &'static str, arguments: Vec<clap::Arg>, about: &'static str) -> Command {
    crate::cli::projection::command(name, arguments).about(about)
}

pub(crate) fn command() -> Command {
    Command::new("agent")
        .about("Control and inspect agent panes")
        .subcommand_required(true)
        .subcommand(leaf("list", ListProjection::arguments(), "List agents"))
        .subcommand(leaf("get", TargetProjection::arguments(), "Show an agent"))
        .subcommand(leaf("focus", TargetProjection::arguments(), "Focus an agent"))
        .subcommand(leaf("read", AgentReadProjection::arguments(), "Read agent terminal output")
            .override_usage("herdr agent read <TARGET> [OPTIONS]"))
        .subcommand(leaf("send-keys", AgentSendKeysProjection::arguments(), "Send key presses to an agent")
            .after_help("Use esc as the canonical Escape key name; escape is also accepted."))
        .subcommand(leaf("rename", AgentRenameProjection::arguments(), "Rename an agent")
            .override_usage("herdr agent rename <TARGET> <NAME>|--clear")
            .group(ArgGroup::new("rename").args(["name", "clear"]).required(true)))
        .subcommand(leaf("wait", AgentWaitProjection::arguments(), "Wait until an agent reaches one of the requested states")
            .override_usage("herdr agent wait <TARGET> [OPTIONS]")
            .after_help("Without --until, matches idle, done, or blocked. Use --until unknown explicitly when needed. Without --timeout, waits indefinitely."))
        .subcommand(leaf("wait-any", WaitAnyProjection::arguments(), "Wait until any of several agents reaches one of the requested states")
            .override_usage("herdr agent wait-any <TARGET>... [OPTIONS]")
            .after_help("Prints the agent.wait result of the first target that matches. Same --until defaults as wait. Fails if any target cannot be waited on."))
        .subcommand(leaf("prompt", AgentPromptProjection::arguments(), "Submit a prompt to an agent")
            .args(AgentPromptWaitProjection::arguments().into_iter().map(|arg| arg.requires("wait")))
            .override_usage("herdr agent prompt <TARGET> <TEXT> [OPTIONS]")
            .after_help("If the agent is already blocked, submission is rejected with agent_blocked before any input is sent. When an accepted submission starts from another non-working state, --wait requires an observed working or blocked state within 5000ms; otherwise it returns agent_prompt_stalled. A caller timeout that expires first returns timeout. It then matches idle, done, or blocked by default, or any exact --until state. It does not track turns: if the agent is already working, that active turn's completion may match."))
        .subcommand(leaf("prompt-many", PromptManyProjection::arguments(), "Submit one prompt to every agent in the given states")
            .override_usage("herdr agent prompt-many <TEXT> --status <STATUS>... [--dry-run]")
            .after_help("Lists agents with agent.list, keeps those whose status matches, and sends agent.prompt to each by pane id. At least one --status is required. Use --dry-run first to see the targets. Prints per-target results as JSON and exits 1 if any prompt failed; blocked agents reject prompts with agent_blocked."))
        .subcommand(Command::new("view")
            .about("Override the Agents view")
            .subcommand_required(true)
            .after_help("The view override is server-wide: it changes the Agents view for every attached client, not only this terminal, until cleared.")
            .subcommand(leaf("set", ViewSetProjection::arguments(), "Set the server-wide Agents view override")
                .override_usage("herdr agent view set <SOURCE> [OPTIONS]")
                .after_help("Affects every attached client, and replaces any view set by another source. Filters given together (--filter, --status, --current-workspace) must all match."))
            .subcommand(leaf("clear", ViewClearProjection::arguments(), "Clear the server-wide Agents view override")
                .after_help("Affects every attached client. With --source, only clears the view if that source owns it.")))
        .subcommand(leaf("start", AgentStartProjection::arguments(), "Start a supported interactive agent in an existing pane")
            .override_usage("herdr agent start <NAME> --kind <KIND> --pane <ID> [OPTIONS] [-- [AGENT_ARG]...]")
            .after_help("The pane must be at its interactive shell prompt. Success means the expected agent was detected in the same terminal and is ready for input.\n\nnext: herdr agent prompt <TARGET> <TEXT> --wait"))
        .subcommand(leaf("attach", AttachProjection::arguments(), "Attach directly to an agent terminal")
            .override_usage("herdr agent attach <TARGET> [OPTIONS]"))
        .subcommand(leaf("explain", ExplainProjection::arguments(), "Explain agent detection state")
            .group(ArgGroup::new("explain_source").args(["target", "file"]).required(true)))
}

pub(crate) fn from_matches(matches: &ArgMatches) -> Result<Operation, ParseError> {
    let Some((name, matches)) = matches.subcommand() else {
        return Err(ParseError::Usage("missing agent command".into()));
    };
    Ok(match name {
        "list" => Operation::List(ListProjection::from_matches(matches)?),
        "wait-any" => Operation::WaitAny(WaitAnyProjection::from_matches(matches)?),
        "prompt-many" => Operation::PromptMany(PromptManyProjection::from_matches(matches)?),
        "view" => {
            let Some((leaf, matches)) = matches.subcommand() else {
                return Err(ParseError::Usage("missing agent view command".into()));
            };
            match leaf {
                "set" => {
                    Operation::ViewSet(ViewSetProjection::from_matches(matches)?.into_params()?)
                }
                "clear" => Operation::ViewClear(ViewClearProjection::from_matches(matches)?),
                _ => {
                    return Err(ParseError::Usage(format!(
                        "unknown agent view command: {leaf}"
                    )))
                }
            }
        }
        "get" => Operation::Get(TargetProjection::from_matches(matches)?),
        "focus" => Operation::Focus(TargetProjection::from_matches(matches)?),
        "read" => {
            let mut params = AgentReadProjection::from_matches(matches)?;
            params.strip_ansi = !matches!(params.format, ReadFormat::Ansi);
            Operation::Read(params)
        }
        "send-keys" => Operation::SendKeys(AgentSendKeysProjection::from_matches(matches)?),
        "rename" => Operation::Rename(AgentRenameProjection::from_matches(matches)?),
        "wait" => Operation::Wait(AgentWaitProjection::from_matches(matches)?),
        "prompt" => {
            let mut params = AgentPromptProjection::from_matches(matches)?;
            if params.wait.is_some() {
                params.wait = Some(AgentPromptWaitProjection::from_matches(matches)?);
            }
            Operation::Prompt(params)
        }
        "start" => Operation::Start(AgentStartProjection::from_matches(matches)?),
        "attach" => Operation::Attach(AttachProjection::from_matches(matches)?),
        "explain" => Operation::Explain(ExplainProjection::from_matches(matches)?),
        _ => return Err(ParseError::Usage(format!("unknown agent command: {name}"))),
    })
}

#[cfg(test)]
mod choice_tests {
    #[test]
    fn agent_statuses_cover_every_api_value() {
        crate::cli::projection::assert_choices_cover_api_enum(super::STATUSES);
    }
}
