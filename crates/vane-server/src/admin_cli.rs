//! Thin NAS management client. It deliberately does not bootstrap the server.

use std::{process::ExitCode, time::Duration};
use vane_library::enums::{SyncRunMode, SyncRunStatus};

use reqwest::{Method, Url, header};
use serde_json::{Value, json};
use tokio::time::{Instant, timeout_at};
use vane_core::{
    config::{EnvSource, SystemEnv},
    secret::SecretString,
};

use super::CliError;

mod requests;

const DEFAULT_URL: &str = "http://127.0.0.1:19799/";
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(super) const HELP: &str = "vane admin — manage an existing all/core over REST

USAGE:
    vane admin [OPTIONS] COMMAND

OPTIONS (before COMMAND):
    --url <URL>          admin HTTP(S) base; VANE_ADMIN_URL or http://127.0.0.1:19799
    --timeout-secs <N>   each HTTP request, 1–120 seconds (default 15)

COMMANDS:
    overview | nodes | playback-stats
    recovery status | review | admit <EPOCH_UUID> <EVIDENCE_HASH>
        admit acknowledges current observations and rechecks before enabling writes
    recovery files list [--task <UUID>] [--after <UUID>]
    recovery files review <FILE_UUID>
    recovery files dispose <FILE_UUID> <EPOCH_UUID> <EVIDENCE_HASH> <ACTION>
        ACTION: retain_source | retain_target | abandon_intent; uses the reviewed layout
    recovery credentials list | review <ACCOUNT_UUID>
    recovery credentials prepare|copy|complete <ACCOUNT_UUID> <EPOCH_UUID> <EVIDENCE_HASH> <ACTION>
    recovery credentials copy-review <ACCOUNT_UUID>
    recovery credentials settlement-review <ACCOUNT_UUID> <PREPARATION_UUID>
    recovery credentials settle <ACCOUNT_UUID> <PREPARATION_UUID> <EPOCH_UUID> <EVIDENCE_HASH> <ACTION>
        ACTION: supersede_by_reauthorization; each phase requires new reviewed evidence
    accounts list | show <UUID>
    servers list | show <UUID>
    tasks list | show <UUID> | enable <UUID> | disable <UUID>
    tasks run <UUID> --mode FULL|INCREMENTAL [--directory <DIR>] [--force]
              [--idempotency-key <KEY>]   reuse a saved key after a lost receipt
    requests retry <UUID> --task <UUID> --idempotency-key <KEY>   retry the original target
    requests list --task <UUID> [--after <UUID>]   newest first, up to 100 per page
    requests show <UUID> --task <UUID> | cancel <UUID> --task <UUID>
    requests wait <UUID> --task <UUID> [--poll-secs <N>] [--wait-secs <N>]
                    poll: 1–60 (default 2); wait: 1–86400 (default 300)
    runs list [--task <UUID>] [--status <STATUS>] [--mode <MODE>]
              [--before <UUID>] [--limit <N>]   N: 1–200 (default 20)
    runs show <UUID> | cancel <UUID>
    runs wait <UUID> [--poll-secs <N>] [--wait-secs <N>]
                    poll: 1–60 (default 2); wait: 1–86400 (default 300)
    prewarm show <TASK_UUID> | run <TASK_UUID>
    help

AUTH:
    VANE_ADMIN_TOKEN is required; no token command-line flag or server config load.
    FULL requires an explicit task-relative directory; / selects the task root.
    INCREMENTAL refuses --directory. --force permits a disabled task run.

OUTPUT:
    One JSON value on stdout. HTTP 202 means accepted, not finished.
    recovery admit prints null and exits 0 on its HTTP 204 success response.
    requests wait follows request state even before a run is allocated.
    Its exit codes: 0 succeeded; 3 failed; 4 cancelled; 5 needs_review; 6 deadline.
    A wait deadline never cancels server work; use requests cancel explicitly.
    runs wait polls RUNNING/PAUSED_COOLDOWN, prints the last run at its wait deadline.
    Other commands exit 0 on HTTP success; runs wait only on COMPLETED.
    Exit 1: runtime/config/protocol error, or unsuccessful runs wait.
    Exit 2: malformed arguments. Errors on stderr omit remote messages and secrets.
    Requests never follow redirects or automatically retry writes.
";

pub(super) struct Invocation {
    url: Option<String>,
    timeout: Duration,
    command: AdminCommand,
}

enum AdminCommand {
    Help,
    Request(Request),
    Wait {
        request: Box<Request>,
        target: WaitTarget,
        poll: Duration,
        wait: Duration,
    },
}

#[derive(Clone, Copy)]
enum WaitTarget {
    Run(uuid::Uuid),
    Library { task: uuid::Uuid, id: uuid::Uuid },
}

enum WaitOutcome {
    Pending,
    Succeeded,
    Failed(WaitFailure),
}

#[derive(Debug)]
struct Request {
    method: Method,
    path: String,
    query: Vec<(&'static str, String)>,
    body: Option<Value>,
    accepts_no_content: bool,
}

impl Request {
    fn new(method: Method, path: impl Into<String>, body: Option<Value>) -> Self {
        Self {
            method,
            path: path.into(),
            query: Vec::new(),
            body,
            accepts_no_content: false,
        }
    }

    fn get(path: impl Into<String>) -> Self {
        Self::new(Method::GET, path, None)
    }

    fn accepting_no_content(mut self) -> Self {
        self.accepts_no_content = true;
        self
    }
}

struct Arguments<'a>(&'a [String]);

impl<'a> Arguments<'a> {
    fn take(&mut self) -> Result<&'a str, CliError> {
        let (value, rest) = self
            .0
            .split_first()
            .ok_or_else(|| invalid("missing admin argument"))?;
        self.0 = rest;
        Ok(value)
    }

    fn finish(self) -> Result<(), CliError> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("unexpected admin argument"))
        }
    }
}

fn invalid(message: &'static str) -> CliError {
    CliError(format!("{message}; see `vane admin help`"))
}

fn unique<T>(slot: &mut Option<T>, value: T) -> Result<(), CliError> {
    if slot.replace(value).is_some() {
        return Err(invalid("duplicate admin option"));
    }
    Ok(())
}

fn number(raw: &str, min: u64, max: u64) -> Result<u64, CliError> {
    raw.parse::<u64>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| invalid("admin numeric option is out of range"))
}

fn id(raw: &str) -> Result<uuid::Uuid, CliError> {
    raw.parse()
        .map_err(|_| invalid("admin resource ID must be a UUID"))
}

fn mode(raw: &str) -> Result<SyncRunMode, CliError> {
    raw.parse().map_err(|_| invalid("invalid admin run mode"))
}

impl Invocation {
    pub(super) fn parse(raw: &[String]) -> Result<Self, CliError> {
        let mut args = Arguments(raw);
        let mut url = None;
        let mut timeout = None;
        while args.0.first().is_some_and(|s| s.starts_with("--")) {
            match args.take()? {
                "--help" if args.0.is_empty() => break,
                "--url" => {
                    let value = args.take()?;
                    validate_url(value).map_err(|_| invalid("invalid admin URL"))?;
                    unique(&mut url, value.to_owned())?;
                }
                "--timeout-secs" => {
                    unique(&mut timeout, number(args.take()?, 1, 120)?)?;
                }
                _ => return Err(invalid("unknown admin option")),
            }
        }
        let command = if args.0.is_empty() {
            AdminCommand::Help
        } else {
            match args.take()? {
                "help" | "-h" => {
                    args.finish()?;
                    AdminCommand::Help
                }
                name @ ("overview" | "nodes" | "playback-stats") => {
                    args.finish()?;
                    AdminCommand::Request(Request::get(format!("api/v1/{name}")))
                }
                resource @ ("accounts" | "servers" | "tasks") => {
                    AdminCommand::Request(resource_request(resource, args)?)
                }
                "runs" => runs_command(args)?,
                "requests" => requests::command(args)?,
                "recovery" => AdminCommand::Request(recovery_command(args)?),
                "prewarm" => {
                    let action = args.take()?;
                    let task = id(args.take()?)?;
                    args.finish()?;
                    let path = format!("api/v1/sync-tasks/{task}/prewarm");
                    AdminCommand::Request(match action {
                        "show" => Request::get(path),
                        "run" => Request::new(Method::POST, format!("{path}/run"), None),
                        _ => return Err(invalid("unknown admin prewarm command")),
                    })
                }
                _ => return Err(invalid("unknown admin command")),
            }
        };
        Ok(Self {
            url,
            timeout: Duration::from_secs(timeout.unwrap_or(15)),
            command,
        })
    }
}

fn recovery_command(mut args: Arguments<'_>) -> Result<Request, CliError> {
    let request = match args.take()? {
        "files" => return recovery_files(args),
        "credentials" => return recovery_credentials(args),
        "status" => Request::get("api/v1/recovery"),
        "review" => Request::new(Method::POST, "api/v1/recovery/review", None),
        "admit" => {
            let epoch = id(args.take()?)?;
            let hash = args.take()?;
            if epoch.is_nil() || !vane_library::intent_recovery::valid_hash(hash) {
                return Err(invalid("invalid recovery evidence"));
            }
            Request::new(
                Method::POST,
                "api/v1/recovery/admit",
                Some(json!({"epoch":epoch,"evidence_hash":hash,"acknowledge_current_state":true})),
            )
            .accepting_no_content()
        }
        _ => return Err(invalid("unknown recovery command")),
    };
    args.finish()?;
    Ok(request)
}
fn recovery_credentials(mut args: Arguments<'_>) -> Result<Request, CliError> {
    let phase = args.take()?;
    if phase == "list" {
        args.finish()?;
        return Ok(Request::get("api/v1/recovery/credentials"));
    }
    if !matches!(
        phase,
        "review" | "prepare" | "copy-review" | "copy" | "complete" | "settlement-review" | "settle"
    ) {
        return Err(invalid("unknown credential recovery command"));
    }
    let account = id(args.take()?)?;
    if account.is_nil() {
        return Err(invalid("invalid recovery account"));
    }
    let preparation = if matches!(phase, "settlement-review" | "settle") {
        let preparation = id(args.take()?)?;
        if preparation.is_nil() {
            return Err(invalid("invalid recovery preparation"));
        }
        Some(preparation)
    } else {
        None
    };
    let mut body = if matches!(phase, "prepare" | "copy" | "complete" | "settle") {
        let epoch = id(args.take()?)?;
        let hash = args.take()?;
        let action = args.take()?;
        if epoch.is_nil()
            || !vane_library::intent_recovery::valid_hash(hash)
            || action != "supersede_by_reauthorization"
        {
            return Err(invalid("invalid credential recovery confirmation"));
        }
        Some(
            json!({"epoch":epoch,"evidence_hash":hash,"action":action,"acknowledge_current_state":true}),
        )
    } else {
        None
    };
    if let Some(preparation) = preparation {
        body.get_or_insert_with(|| json!({}))["preparation_id"] = json!(preparation);
    }
    args.finish()?;
    Ok(Request::new(
        Method::POST,
        format!("api/v1/recovery/credentials/{account}/{phase}"),
        body,
    ))
}
fn recovery_files(mut args: Arguments<'_>) -> Result<Request, CliError> {
    let action = args.take()?;
    if action == "list" {
        let mut task = None;
        let mut after = None;
        while !args.0.is_empty() {
            match args.take()? {
                "--task" => unique(&mut task, id(args.take()?)?)?,
                "--after" => unique(&mut after, id(args.take()?)?)?,
                _ => return Err(invalid("unknown recovery files option")),
            }
        }
        let mut request = Request::get("api/v1/media-files");
        request.query.push(("status", "WRITING,MOVING".into()));
        if let Some(task) = task {
            request.query.push(("task_id", task.to_string()));
        }
        if let Some(after) = after {
            request.query.push(("after", after.to_string()));
        }
        return Ok(request);
    }
    let file = id(args.take()?)?;
    if file.is_nil() {
        return Err(invalid("invalid recovery file"));
    }
    let base = format!("api/v1/recovery/files/{file}");
    let request = match action {
        "review" => Request::new(Method::POST, format!("{base}/review"), None),
        "dispose" => {
            let epoch = id(args.take()?)?;
            let hash = args.take()?;
            if epoch.is_nil() || !vane_library::intent_recovery::valid_hash(hash) {
                return Err(invalid("invalid recovery evidence"));
            }
            let action: vane_library::intent_recovery::Action =
                serde_json::from_value(json!(args.take()?))
                    .map_err(|_| invalid("invalid recovery disposition action"))?;
            Request::new(
                Method::POST,
                format!("{base}/disposition"),
                Some(
                    json!({"epoch":epoch,"evidence_hash":hash,"action":action,"acknowledge_current_state":true}),
                ),
            )
        }
        _ => return Err(invalid("unknown recovery files command")),
    };
    args.finish()?;
    Ok(request)
}
fn resource_request(resource: &str, mut args: Arguments<'_>) -> Result<Request, CliError> {
    let base = match resource {
        "accounts" => "api/v1/accounts",
        "servers" => "api/v1/media-servers",
        _ => "api/v1/sync-tasks",
    };
    let action = args.take()?;
    if action == "list" {
        args.finish()?;
        return Ok(Request::get(base));
    }
    let entity = id(args.take()?)?;
    let path = format!("{base}/{entity}");
    let request = match action {
        "show" => Request::get(path),
        "enable" | "disable" if resource == "tasks" => Request::new(
            Method::PATCH,
            path,
            Some(json!({"enabled": action == "enable"})),
        ),
        "run" if resource == "tasks" => return task_run(path, args),
        _ => return Err(invalid("unknown admin resource command")),
    };
    args.finish()?;
    Ok(request)
}

fn task_run(path: String, mut args: Arguments<'_>) -> Result<Request, CliError> {
    let mut run_mode = None;
    let mut directory = None;
    let mut force = None;
    let mut key = None;
    while !args.0.is_empty() {
        match args.take()? {
            "--mode" => unique(&mut run_mode, mode(args.take()?)?)?,
            "--directory" => unique(&mut directory, args.take()?.to_owned())?,
            "--force" => unique(&mut force, true)?,
            "--idempotency-key" => {
                let value = args.take()?;
                vane_library::validate_key(value)
                    .map_err(|_| invalid("invalid admin idempotency key"))?;
                unique(&mut key, value.to_owned())?;
            }
            _ => return Err(invalid("unknown admin run option")),
        }
    }
    let run_mode = run_mode.ok_or_else(|| invalid("tasks run requires --mode"))?;
    match run_mode {
        SyncRunMode::Full => {
            let dir = directory
                .as_deref()
                .ok_or_else(|| invalid("FULL requires --directory; / selects the task root"))?;
            if dir.contains('\\')
                || dir.chars().any(char::is_control)
                || (dir != "/" && vane_core::path::validate_relative_path(dir).is_err())
            {
                return Err(invalid("invalid task-relative scan directory"));
            }
        }
        SyncRunMode::Incremental if directory.is_none() => {}
        SyncRunMode::Incremental => return Err(invalid("INCREMENTAL refuses --directory")),
        _ => return Err(invalid("tasks run supports FULL or INCREMENTAL only")),
    }
    let mut body = json!({"mode":run_mode.as_str(), "force":force.unwrap_or(false)});
    if let Some(directory) = directory {
        body["directory"] = Value::String(directory);
    }
    if let Some(key) = key {
        body["idempotency_key"] = Value::String(key);
    }
    Ok(Request::new(
        Method::POST,
        format!("{path}/run"),
        Some(body),
    ))
}

fn runs_command(mut args: Arguments<'_>) -> Result<AdminCommand, CliError> {
    let action = args.take()?;
    if action == "list" {
        let mut request = Request::get("api/v1/sync-runs");
        while !args.0.is_empty() {
            let (key, value) = match args.take()? {
                "--task" => ("task_id", id(args.take()?)?.to_string()),
                "--before" => ("before", id(args.take()?)?.to_string()),
                "--limit" => ("limit", number(args.take()?, 1, 200)?.to_string()),
                "--mode" => ("mode", mode(args.take()?)?.as_str().to_owned()),
                "--status" => {
                    let status: SyncRunStatus = args
                        .take()?
                        .parse()
                        .map_err(|_| invalid("invalid admin run status"))?;
                    ("status", status.as_str().to_owned())
                }
                _ => return Err(invalid("unknown admin runs list option")),
            };
            if request.query.iter().any(|(existing, _)| *existing == key) {
                return Err(invalid("duplicate admin option"));
            }
            request.query.push((key, value));
        }
        return Ok(AdminCommand::Request(request));
    }
    let run = id(args.take()?)?;
    let path = format!("api/v1/sync-runs/{run}");
    if action == "wait" {
        let mut poll = None;
        let mut wait = None;
        while !args.0.is_empty() {
            match args.take()? {
                "--poll-secs" => unique(&mut poll, number(args.take()?, 1, 60)?)?,
                "--wait-secs" => unique(&mut wait, number(args.take()?, 1, 86400)?)?,
                _ => return Err(invalid("unknown admin runs wait option")),
            }
        }
        return Ok(AdminCommand::Wait {
            request: Box::new(Request::get(path)),
            target: WaitTarget::Run(run),
            poll: Duration::from_secs(poll.unwrap_or(2)),
            wait: Duration::from_secs(wait.unwrap_or(300)),
        });
    }
    args.finish()?;
    Ok(AdminCommand::Request(match action {
        "show" => Request::get(path),
        "cancel" => Request::new(Method::POST, format!("{path}/cancel"), None),
        _ => return Err(invalid("unknown admin runs command")),
    }))
}

fn validate_url(raw: &str) -> Result<Url, AdminError> {
    let mut url = Url::parse(raw).map_err(|_| AdminError::Url)?;
    if raw.trim() != raw
        || raw.chars().any(char::is_control)
        || !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(AdminError::Url);
    }
    // Relative API paths preserve a reverse proxy's configured base prefix.
    if !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Ok(url)
}

#[derive(Debug, thiserror::Error)]
enum AdminError {
    #[error("admin URL must be an HTTP(S) base without credentials, query or fragment")]
    Url,
    #[error("set a valid VANE_ADMIN_TOKEN")]
    Token,
    #[error("could not initialize admin HTTP client")]
    Client,
    #[error("admin request failed; a write may already have been accepted")]
    Transport,
    #[error("admin request timed out; a write may already have been accepted")]
    Timeout,
    #[error("admin HTTP {status}{code}")]
    Http { status: u16, code: String },
    #[error("admin response exceeds 8 MiB")]
    TooLarge,
    #[error("invalid admin JSON response")]
    Json,
    #[error("invalid admin run response")]
    Run,
    #[error("invalid admin library request response")]
    LibraryRequest,
    #[error("could not write admin output")]
    Output,
}

struct AdminClient {
    http: reqwest::Client,
    base: Url,
    token: SecretString,
}

impl AdminClient {
    fn connect(invocation: &Invocation, env: &impl EnvSource) -> Result<Self, AdminError> {
        let base = validate_url(
            invocation
                .url
                .clone()
                .or_else(|| env.get("VANE_ADMIN_URL"))
                .as_deref()
                .unwrap_or(DEFAULT_URL),
        )?;
        let token = env.get("VANE_ADMIN_TOKEN").ok_or(AdminError::Token)?;
        if token.is_empty() || !token.bytes().all(|b| (33..=126).contains(&b)) {
            return Err(AdminError::Token);
        }
        let mut authorization = header::HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|_| AdminError::Token)?;
        authorization.set_sensitive(true);
        let mut headers = header::HeaderMap::new();
        headers.insert(header::AUTHORIZATION, authorization);
        headers.insert(
            header::ACCEPT,
            header::HeaderValue::from_static("application/json"),
        );
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(3))
            .timeout(invocation.timeout)
            .build()
            .map_err(|_| AdminError::Client)?;
        Ok(Self {
            http,
            base,
            token: SecretString::new(token),
        })
    }

    async fn request(&self, request: &Request) -> Result<Value, AdminError> {
        let url = self.base.join(&request.path).map_err(|_| AdminError::Url)?;
        let mut outgoing = self
            .http
            .request(request.method.clone(), url)
            .query(&request.query);
        if let Some(body) = &request.body {
            outgoing = outgoing.json(body);
        }
        let mut response = outgoing.send().await.map_err(transport)?;
        let status = response.status();
        if response
            .content_length()
            .is_some_and(|n| n > MAX_RESPONSE_BYTES as u64)
        {
            return Err(AdminError::TooLarge);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport)? {
            if chunk.len() > MAX_RESPONSE_BYTES.saturating_sub(bytes.len()) {
                return Err(AdminError::TooLarge);
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            // Only recognized stable codes are printed, never arbitrary server text.
            let code = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|v| known_error_code(v["error"]["code"].as_str()).map(str::to_owned))
                .map(|c| format!(" ({c})"))
                .unwrap_or_default();
            return Err(AdminError::Http {
                status: status.as_u16(),
                code,
            });
        }
        if status == reqwest::StatusCode::NO_CONTENT && request.accepts_no_content {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|_| AdminError::Json)
    }

    async fn execute(&self, command: &AdminCommand) -> Result<AdminOutput, AdminError> {
        let mut output = self.execute_raw(command).await?;
        if let Some(value) = &mut output.value {
            redact(value, self.token.expose());
        }
        Ok(output)
    }

    async fn execute_raw(&self, command: &AdminCommand) -> Result<AdminOutput, AdminError> {
        match command {
            AdminCommand::Request(request) => Ok(AdminOutput {
                value: Some(self.request(request).await?),
                failure: None,
            }),
            AdminCommand::Wait {
                request,
                target,
                poll,
                wait,
            } => {
                let deadline = Instant::now() + *wait;
                let mut last = None;
                loop {
                    let value = match timeout_at(deadline, self.request(request)).await {
                        Ok(result) => result?,
                        Err(_) => {
                            return Ok(AdminOutput {
                                value: last,
                                failure: Some(target.timeout()),
                            });
                        }
                    };
                    match target.observe(&value)? {
                        WaitOutcome::Pending => last = Some(value),
                        WaitOutcome::Succeeded => {
                            return Ok(AdminOutput {
                                value: Some(value),
                                failure: None,
                            });
                        }
                        WaitOutcome::Failed(failure) => {
                            return Ok(AdminOutput {
                                value: Some(value),
                                failure: Some(failure),
                            });
                        }
                    }
                    if timeout_at(deadline, tokio::time::sleep(*poll))
                        .await
                        .is_err()
                    {
                        return Ok(AdminOutput {
                            value: last,
                            failure: Some(target.timeout()),
                        });
                    }
                }
            }
            AdminCommand::Help => Ok(AdminOutput {
                value: None,
                failure: None,
            }),
        }
    }
}

impl WaitTarget {
    fn timeout(self) -> WaitFailure {
        match self {
            Self::Run(_) => WaitFailure::Timeout,
            Self::Library { .. } => WaitFailure::RequestTimeout,
        }
    }

    fn observe(self, value: &Value) -> Result<WaitOutcome, AdminError> {
        let expected = match self {
            Self::Library { task, id } => return requests::observe(value, task, id),
            Self::Run(id) => id,
        };
        let status: SyncRunStatus = value["status"]
            .as_str()
            .and_then(|s| s.parse().ok())
            .ok_or(AdminError::Run)?;
        let run_id = value["id"]
            .as_str()
            .and_then(|s| s.parse::<uuid::Uuid>().ok());
        if run_id != Some(expected) {
            return Err(AdminError::Run);
        }
        Ok(match status {
            SyncRunStatus::Running | SyncRunStatus::PausedCooldown => WaitOutcome::Pending,
            SyncRunStatus::Completed => WaitOutcome::Succeeded,
            other => WaitOutcome::Failed(WaitFailure::Terminal(other)),
        })
    }
}

fn transport(error: reqwest::Error) -> AdminError {
    if error.is_timeout() {
        AdminError::Timeout
    } else {
        AdminError::Transport
    }
}

fn known_error_code(raw: Option<&str>) -> Option<&'static str> {
    match raw? {
        "unauthorized" => Some("unauthorized"),
        "bad_request" => Some("bad_request"),
        "not_found" => Some("not_found"),
        "conflict" => Some("conflict"),
        "task_busy" => Some("task_busy"),
        "task_disabled" => Some("task_disabled"),
        "reauth_required" => Some("reauth_required"),
        "rate_limited" => Some("rate_limited"),
        "upstream_unavailable" => Some("upstream_unavailable"),
        "invalid_library_request" => Some("invalid_library_request"),
        "idempotency_conflict" => Some("idempotency_conflict"),
        "request_capacity" => Some("request_capacity"),
        "binding_changed" => Some("binding_changed"),
        "request_store_unavailable" => Some("request_store_unavailable"),
        "cloud_unavailable" => Some("cloud_unavailable"),
        "observation_timeout" => Some("observation_timeout"),
        "observation_unavailable" => Some("observation_unavailable"),
        "internal" => Some("internal"),
        _ => None,
    }
}

fn redact(value: &mut Value, token: &str) {
    match value {
        Value::Object(object) => {
            for (key, value) in object {
                let key = key.to_ascii_lowercase();
                if matches!(
                    key.as_str(),
                    "token" | "cookie" | "api_key" | "authorization" | "credentials" | "master_key"
                ) || key.ends_with("_token")
                    || key.ends_with("_cookie")
                    || key.ends_with("_enc")
                {
                    *value = Value::String("[REDACTED]".into());
                } else {
                    redact(value, token);
                }
            }
        }
        Value::Array(values) => values.iter_mut().for_each(|v| redact(v, token)),
        Value::String(s) => *s = s.replace(token, "[REDACTED]"),
        _ => {}
    }
}

struct AdminOutput {
    value: Option<Value>,
    failure: Option<WaitFailure>,
}

#[derive(Debug, thiserror::Error)]
enum WaitFailure {
    #[error("admin run wait timed out; the run continues on the server")]
    Timeout,
    #[error("admin run ended with {0}")]
    Terminal(SyncRunStatus),
    #[error("admin request wait timed out; the request remains on the server")]
    RequestTimeout,
    #[error("admin request failed; inspect the result before submitting a new key")]
    RequestFailed,
    #[error("admin request cancelled; completed effects are not rolled back")]
    RequestCancelled,
    #[error("admin request needs_review; inspect the request before any explicit retry")]
    RequestNeedsReview,
}

impl WaitFailure {
    fn exit_code(&self) -> ExitCode {
        ExitCode::from(match self {
            Self::Timeout | Self::Terminal(_) => 1,
            Self::RequestFailed => 3,
            Self::RequestCancelled => 4,
            Self::RequestNeedsReview => 5,
            Self::RequestTimeout => 6,
        })
    }
}

pub(super) async fn run(invocation: Invocation) -> ExitCode {
    if matches!(invocation.command, AdminCommand::Help) {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let result = async {
        let client = AdminClient::connect(&invocation, &SystemEnv)?;
        client.execute(&invocation.command).await
    }
    .await;
    match result {
        Ok(output) => {
            if let Some(value) = output.value {
                use std::io::Write;
                let mut stdout = std::io::stdout().lock();
                if serde_json::to_writer(&mut stdout, &value).is_err() || writeln!(stdout).is_err()
                {
                    eprintln!("{}", AdminError::Output);
                    return ExitCode::FAILURE;
                }
            }
            if let Some(failure) = output.failure {
                eprintln!("{failure}");
                failure.exit_code()
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    mod requests;

    use std::sync::atomic::{AtomicUsize, Ordering};

    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{body_json, header, method, path, query_param},
    };

    use super::*;

    const ID: &str = "019ea40d-5810-7000-8000-000000000001";
    const TOKEN: &str = "private-admin-token-for-tests";

    #[test]
    fn recovery_confirmation_carries_the_displayed_epoch_and_hash() {
        let hash = "c".repeat(64);
        let invocation = parse(&["recovery", "admit", ID, &hash]);
        let req = request(&invocation);
        assert_eq!(req.method, Method::POST);
        assert_eq!(req.path, "api/v1/recovery/admit");
        assert_eq!(
            req.body,
            Some(json!({"epoch":ID,"evidence_hash":hash,"acknowledge_current_state":true}))
        );
        for bad in ["", "wrong", &"A".repeat(64)] {
            assert!(
                Invocation::parse(&["recovery".into(), "admit".into(), ID.into(), bad.into()])
                    .is_err()
            );
        }
    }
    #[test]
    fn credential_recovery_commands_use_only_the_account_id_and_reject_extra_input() {
        let list = parse(&["recovery", "credentials", "list"]);
        let AdminCommand::Request(request) = list.command else {
            panic!("expected request")
        };
        assert_eq!(request.path, "api/v1/recovery/credentials");
        let review = parse(&["recovery", "credentials", "review", ID]);
        let AdminCommand::Request(request) = review.command else {
            panic!("expected request")
        };
        assert_eq!(
            request.path,
            format!("api/v1/recovery/credentials/{ID}/review")
        );
        assert_eq!(request.method, Method::POST);
        assert!(request.body.is_none());
        for args in [
            vec!["recovery", "credentials", "review", "/tmp/account.pending"],
            vec!["recovery", "credentials", "list", ID],
            vec!["recovery", "credentials", "review", ID, "force"],
            vec!["recovery", "credentials", "dispose", ID],
            vec![
                "recovery",
                "credentials",
                "review",
                "00000000-0000-0000-0000-000000000000",
            ],
        ] {
            assert!(
                Invocation::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>())
                    .is_err()
            );
        }
    }

    #[test]
    fn local_recovery_commands_bind_the_file_epoch_evidence_and_explicit_action() {
        let hash = "a".repeat(64);
        let list = parse(&["recovery", "files", "list", "--task", ID, "--after", ID]);
        let list = request(&list);
        assert_eq!(list.method, Method::GET);
        assert_eq!(
            list.query,
            vec![
                ("status", "WRITING,MOVING".into()),
                ("task_id", ID.into()),
                ("after", ID.into())
            ]
        );
        let review = parse(&["recovery", "files", "review", ID]);
        assert_eq!(
            request(&review).path,
            format!("api/v1/recovery/files/{ID}/review")
        );
        for action in ["retain_source", "retain_target", "abandon_intent"] {
            let dispose = parse(&["recovery", "files", "dispose", ID, ID, &hash, action]);
            let req = request(&dispose);
            assert_eq!(req.method, Method::POST);
            assert_eq!(req.path, format!("api/v1/recovery/files/{ID}/disposition"));
            assert_eq!(
                req.body,
                Some(
                    json!({"epoch":ID,"evidence_hash":hash,"action":action,"acknowledge_current_state":true})
                )
            );
        }
        for args in [
            vec!["recovery", "admit", ID, &hash, "extra"],
            vec!["recovery", "files", "review", ID, "extra"],
            vec!["recovery", "files", "dispose", ID, ID, &hash, "force"],
            vec![
                "recovery",
                "files",
                "dispose",
                ID,
                ID,
                "bad",
                "retain_source",
            ],
            vec!["recovery", "files", "list", "--task", ID, "--task", ID],
        ] {
            assert!(
                Invocation::parse(&args.into_iter().map(str::to_owned).collect::<Vec<_>>())
                    .is_err()
            );
        }
    }

    struct Env(Vec<(&'static str, String)>);

    impl EnvSource for Env {
        fn get(&self, key: &str) -> Option<String> {
            self.0
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone())
        }
    }

    fn parse(args: &[&str]) -> Invocation {
        Invocation::parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()).unwrap()
    }

    fn client(server: &MockServer) -> AdminClient {
        AdminClient::connect(
            &parse(&[]),
            &Env(vec![
                ("VANE_ADMIN_URL", server.uri()),
                ("VANE_ADMIN_TOKEN", TOKEN.into()),
            ]),
        )
        .unwrap()
    }

    fn request(invocation: &Invocation) -> &Request {
        match &invocation.command {
            AdminCommand::Request(request) => request,
            _ => panic!("expected request"),
        }
    }

    fn wait(poll: Duration, duration: Duration) -> AdminCommand {
        AdminCommand::Wait {
            request: Box::new(Request::get(format!("api/v1/sync-runs/{ID}"))),
            target: WaitTarget::Run(ID.parse().unwrap()),
            poll,
            wait: duration,
        }
    }

    #[test]
    fn commands_use_existing_admin_resource_contracts() {
        for (args, verb, target) in [
            (vec!["overview"], Method::GET, "api/v1/overview".to_owned()),
            (vec!["nodes"], Method::GET, "api/v1/nodes".to_owned()),
            (
                vec!["playback-stats"],
                Method::GET,
                "api/v1/playback-stats".to_owned(),
            ),
            (
                vec!["accounts", "list"],
                Method::GET,
                "api/v1/accounts".to_owned(),
            ),
            (
                vec!["accounts", "show", ID],
                Method::GET,
                format!("api/v1/accounts/{ID}"),
            ),
            (
                vec!["servers", "list"],
                Method::GET,
                "api/v1/media-servers".to_owned(),
            ),
            (
                vec!["servers", "show", ID],
                Method::GET,
                format!("api/v1/media-servers/{ID}"),
            ),
            (
                vec!["tasks", "list"],
                Method::GET,
                "api/v1/sync-tasks".to_owned(),
            ),
            (
                vec!["tasks", "show", ID],
                Method::GET,
                format!("api/v1/sync-tasks/{ID}"),
            ),
            (
                vec!["runs", "show", ID],
                Method::GET,
                format!("api/v1/sync-runs/{ID}"),
            ),
            (
                vec!["runs", "cancel", ID],
                Method::POST,
                format!("api/v1/sync-runs/{ID}/cancel"),
            ),
            (
                vec!["prewarm", "show", ID],
                Method::GET,
                format!("api/v1/sync-tasks/{ID}/prewarm"),
            ),
            (
                vec!["prewarm", "run", ID],
                Method::POST,
                format!("api/v1/sync-tasks/{ID}/prewarm/run"),
            ),
        ] {
            let invocation = parse(&args);
            let request = request(&invocation);
            assert_eq!(request.method, verb, "{args:?}");
            assert_eq!(request.path, target, "{args:?}");
            assert!(request.body.is_none());
        }
        for (action, enabled) in [("enable", true), ("disable", false)] {
            let invocation = parse(&["tasks", action, ID]);
            assert_eq!(request(&invocation).method, Method::PATCH);
            assert_eq!(request(&invocation).body, Some(json!({"enabled": enabled})));
        }
    }

    #[test]
    fn full_scan_requires_explicit_scope_and_incremental_never_accepts_scope() {
        for directory in ["/", "电视剧/新剧"] {
            let invocation = parse(&[
                "tasks",
                "run",
                ID,
                "--mode",
                "FULL",
                "--directory",
                directory,
                "--force",
            ]);
            assert_eq!(
                request(&invocation).body,
                Some(json!({"mode":"FULL", "directory":directory, "force":true}))
            );
        }
        let invocation = parse(&["tasks", "run", ID, "--mode", "INCREMENTAL"]);
        assert_eq!(
            request(&invocation).body,
            Some(json!({"mode":"INCREMENTAL", "force":false}))
        );
        for args in [
            vec!["tasks", "run", ID],
            vec!["tasks", "run", ID, "--mode", "FULL"],
            vec![
                "tasks",
                "run",
                ID,
                "--mode",
                "INCREMENTAL",
                "--directory",
                "/",
            ],
            vec!["tasks", "run", ID, "--mode", "EVENT"],
            vec!["tasks", "run", ID, "--mode", "PATH_TRIGGER"],
            vec!["tasks", "run", ID, "--mode", "FILE_REPAIR"],
        ] {
            assert!(
                Invocation::parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
                    .is_err()
            );
        }
        for bad in [
            "", "/outside", "../x", "a/../b", "a//b", "a/", "a\nb", "a\0b",
        ] {
            let args = ["tasks", "run", ID, "--mode", "FULL", "--directory", bad];
            assert!(
                Invocation::parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
                    .is_err()
            );
        }
    }

    #[test]
    fn filters_keep_domain_literals_and_uuid_cursor() {
        let invocation = parse(&[
            "runs",
            "list",
            "--task",
            ID,
            "--before",
            ID,
            "--limit",
            "200",
            "--status",
            "PAUSED_COOLDOWN",
            "--mode",
            "EVENT",
        ]);
        assert_eq!(
            request(&invocation).query,
            vec![
                ("task_id", ID.into()),
                ("before", ID.into()),
                ("limit", "200".into()),
                ("status", SyncRunStatus::PausedCooldown.as_str().into()),
                ("mode", SyncRunMode::Event.as_str().into()),
            ]
        );
    }

    #[test]
    fn malformed_or_duplicate_arguments_fail_without_echoing_input() {
        for args in [
            vec![TOKEN],
            vec!["--admin-token", TOKEN],
            vec!["tasks", "show", TOKEN],
            vec!["--url", "http://user:secret@host"],
            vec!["--url"],
            vec!["--timeout-secs", "0"],
            vec!["--timeout-secs", "121"],
            vec!["--timeout-secs", "1", "--timeout-secs", "2"],
            vec!["runs", "list", "--limit", "201"],
            vec!["runs", "list", "--status", TOKEN],
            vec!["runs", "list", "--mode", TOKEN],
            vec!["runs", "list", "--task", ID, "--task", ID],
            vec!["runs", "wait", ID, "--poll-secs", "0"],
            vec!["runs", "wait", ID, "--wait-secs", "86401"],
            vec!["tasks", "run", ID, "--mode", "FULL", "--mode", "FULL"],
            vec![
                "tasks",
                "run",
                ID,
                "--mode",
                "INCREMENTAL",
                "--force",
                "--force",
            ],
            vec!["tasks", "disable", ID, TOKEN],
            vec!["accounts", "disable", ID],
            vec!["overview", "--url", TOKEN],
            vec!["prewarm", "delete", ID],
        ] {
            let error =
                Invocation::parse(&args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
                    .err()
                    .unwrap();
            assert!(!error.to_string().contains(TOKEN));
            assert!(!error.to_string().contains("secret@"));
        }
    }

    #[test]
    fn connection_uses_only_admin_environment_and_preserves_base_prefix() {
        let invocation = parse(&["--url", "http://localhost:19799/vane", "overview"]);
        let env = Env(vec![
            ("VANE_ADMIN_URL", "http://invalid:user@host".into()),
            ("VANE_ADMIN_TOKEN", TOKEN.into()),
            ("VANE_DATABASE_URL", "invalid".into()),
            ("VANE_MASTER_KEY", "invalid".into()),
            ("VANE_CONFIG", "/does/not/exist".into()),
        ]);
        let client = AdminClient::connect(&invocation, &env).unwrap();
        assert_eq!(
            client.base.join("api/v1/overview").unwrap().as_str(),
            "http://localhost:19799/vane/api/v1/overview"
        );
        assert!(!format!("{:?}", client.token).contains(TOKEN));
        for raw in [
            "ftp://localhost",
            "http://user:password@localhost",
            "http://host/?token=secret",
            "http://host/#secret",
            " http://host",
            "http://host\n",
        ] {
            assert_eq!(
                validate_url(raw).err().unwrap().to_string(),
                AdminError::Url.to_string()
            );
        }
        for token in ["", " ", "a b", "a\nb", "a\rb", "令牌"] {
            assert!(matches!(
                AdminClient::connect(&parse(&[]), &Env(vec![("VANE_ADMIN_TOKEN", token.into())])),
                Err(AdminError::Token)
            ));
        }
        assert!(matches!(
            AdminClient::connect(&parse(&[]), &Env(vec![])),
            Err(AdminError::Token)
        ));
    }

    #[tokio::test]
    async fn sends_bearer_json_and_uses_encoded_query_contract() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!("/api/v1/sync-tasks/{ID}/run")))
            .and(header("Authorization", format!("Bearer {TOKEN}")))
            .and(body_json(json!({"mode":"INCREMENTAL", "force":false})))
            .respond_with(
                ResponseTemplate::new(202).set_body_json(json!({"run_id":ID,"status":"started"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let output = client(&server)
            .execute(&parse(&["tasks", "run", ID, "--mode", "INCREMENTAL"]).command)
            .await
            .unwrap();
        assert_eq!(output.value.unwrap()["run_id"], ID);
        assert!(output.failure.is_none());
        Mock::given(method("GET"))
            .and(path("/api/v1/sync-runs"))
            .and(query_param("task_id", ID))
            .and(query_param("status", "RUNNING"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .expect(1)
            .mount(&server)
            .await;
        client(&server)
            .execute(&parse(&["runs", "list", "--task", ID, "--status", "RUNNING"]).command)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn redirects_never_forward_credentials_or_repeat_mutations() {
        let source = MockServer::start().await;
        let destination = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/secret", destination.uri())),
            )
            .expect(1)
            .mount(&source)
            .await;
        Mock::given(path("/secret"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&destination)
            .await;
        let error = client(&source)
            .execute(&parse(&["runs", "cancel", ID]).command)
            .await
            .err()
            .unwrap();
        assert_eq!(error.to_string(), "admin HTTP 307");
    }

    #[tokio::test]
    async fn remote_error_messages_and_unknown_codes_are_never_printed() {
        for (code, suffix) in [("task_busy", " (task_busy)"), (TOKEN, "")] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(409).set_body_json(
                    json!({"error":{"code":code,"message":TOKEN}, "cookie":"secret"}),
                ))
                .expect(1)
                .mount(&server)
                .await;
            let error = client(&server)
                .execute(&parse(&["overview"]).command)
                .await
                .err()
                .unwrap();
            assert_eq!(error.to_string(), format!("admin HTTP 409{suffix}"));
        }
    }

    #[tokio::test]
    async fn responses_are_bounded_and_invalid_json_is_redacted() {
        for (body, large) in [
            (TOKEN.to_owned(), false),
            ("x".repeat(MAX_RESPONSE_BYTES + 1), true),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .expect(1)
                .mount(&server)
                .await;
            let error = client(&server)
                .execute(&parse(&["overview"]).command)
                .await
                .err()
                .unwrap();
            assert!(if large {
                matches!(error, AdminError::TooLarge)
            } else {
                matches!(error, AdminError::Json)
            });
            assert!(!error.to_string().contains(TOKEN));
        }
    }

    #[tokio::test]
    async fn chunked_response_is_bounded_without_a_content_length() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buf = [0; 1024];
            while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                let read = stream.read(&mut buf).await.unwrap();
                assert!(read > 0);
                request.extend_from_slice(&buf[..read]);
            }
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let chunk = vec![b'x'; 64 * 1024];
            for _ in 0..=MAX_RESPONSE_BYTES / chunk.len() {
                // The client may close immediately upon seeing the oversized chunk.
                if stream.write_all(b"10000\r\n").await.is_err()
                    || stream.write_all(&chunk).await.is_err()
                    || stream.write_all(b"\r\n").await.is_err()
                {
                    return;
                }
            }
            let _ = stream.write_all(b"0\r\n\r\n").await;
        });
        let client = AdminClient::connect(
            &parse(&[]),
            &Env(vec![
                ("VANE_ADMIN_URL", url),
                ("VANE_ADMIN_TOKEN", TOKEN.into()),
            ]),
        )
        .unwrap();
        let error = client
            .execute(&parse(&["overview"]).command)
            .await
            .err()
            .unwrap();
        assert!(matches!(error, AdminError::TooLarge));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn response_redaction_preserves_string_ids_and_large_counters() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "remote_root_id":"9223372036854775800", "count":"18446744073709551616",
                "note":format!("echo {TOKEN}"), "api_key":"secret", "nested":[{"cookie":"secret", "refresh_token":"secret"}]
            }))).expect(1).mount(&server).await;
        let output = client(&server)
            .execute(&parse(&["tasks", "list"]).command)
            .await
            .unwrap()
            .value
            .unwrap();
        assert_eq!(output["remote_root_id"], "9223372036854775800");
        assert_eq!(output["count"], "18446744073709551616");
        assert_eq!(output["note"], "echo [REDACTED]");
        assert_eq!(output["nested"][0]["cookie"], "[REDACTED]");
        assert!(!output.to_string().contains("secret"));
    }

    #[tokio::test]
    async fn wait_follows_running_and_cooldown_until_completed() {
        let server = MockServer::start().await;
        let calls = AtomicUsize::new(0);
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/sync-runs/{ID}")))
            .respond_with(move |_: &wiremock::Request| {
                let status = match calls.fetch_add(1, Ordering::SeqCst) {
                    0 => SyncRunStatus::Running,
                    1 => SyncRunStatus::PausedCooldown,
                    _ => SyncRunStatus::Completed,
                };
                ResponseTemplate::new(200).set_body_json(json!({"id":ID,"status":status.as_str()}))
            })
            .expect(3)
            .mount(&server)
            .await;
        let output = client(&server)
            .execute(&wait(Duration::from_millis(1), Duration::from_secs(2)))
            .await
            .unwrap();
        assert_eq!(output.value.unwrap()["status"], "COMPLETED");
        assert!(output.failure.is_none());
    }

    #[tokio::test]
    async fn wait_reports_all_unsuccessful_terminal_statuses() {
        for status in [
            SyncRunStatus::AbortedError,
            SyncRunStatus::Cancelled,
            SyncRunStatus::DeleteFrozen,
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"id":ID,"status":status.as_str()})),
                )
                .expect(1)
                .mount(&server)
                .await;
            let output = client(&server)
                .execute(&wait(Duration::from_secs(1), Duration::from_secs(2)))
                .await
                .unwrap();
            assert!(
                matches!(output.failure, Some(WaitFailure::Terminal(observed)) if observed == status)
            );
            assert_eq!(output.value.unwrap()["status"], status.as_str());
        }
    }

    #[tokio::test]
    async fn wait_rejects_unknown_status_or_another_run() {
        for body in [
            json!({"id":ID,"status":TOKEN}),
            json!({"id":uuid::Uuid::nil(),"status":"COMPLETED"}),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let error = client(&server)
                .execute(&wait(Duration::from_secs(1), Duration::from_secs(2)))
                .await
                .err()
                .unwrap();
            assert!(matches!(error, AdminError::Run));
            assert!(!error.to_string().contains(TOKEN));
        }
    }

    #[tokio::test]
    async fn wait_deadline_covers_sleep_and_never_cancels_server_run() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"id":ID,"status":"RUNNING"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;
        let output = client(&server)
            .execute(&wait(Duration::from_secs(1), Duration::from_millis(100)))
            .await
            .unwrap();
        assert!(matches!(output.failure, Some(WaitFailure::Timeout)));
        assert_eq!(output.value.unwrap()["status"], "RUNNING");
    }

    #[tokio::test]
    async fn wait_deadline_also_bounds_in_flight_http_request() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"id":ID,"status":"COMPLETED"}))
                    .set_delay(Duration::from_secs(2)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let output = client(&server)
            .execute(&wait(Duration::from_secs(1), Duration::from_millis(100)))
            .await
            .unwrap();
        assert!(matches!(output.failure, Some(WaitFailure::Timeout)));
        assert!(output.value.is_none());
    }

    #[tokio::test]
    async fn request_timeout_never_retries_a_write_or_exposes_url() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                ResponseTemplate::new(202)
                    .set_body_json(json!({}))
                    .set_delay(Duration::from_secs(2)),
            )
            .expect(1)
            .mount(&server)
            .await;
        let mut client = client(&server);
        client.http = reqwest::Client::builder()
            .timeout(Duration::from_millis(100))
            .build()
            .unwrap();
        let error = client
            .execute(&parse(&["prewarm", "run", ID]).command)
            .await
            .err()
            .unwrap();
        assert!(matches!(error, AdminError::Timeout));
        assert!(!error.to_string().contains(&server.uri()));
    }
}
