//! One Fractal codebox for the native profiles that bind it.
//!
//! Historical `fc-exec` `Session::exec` / `wait` / `terminate` ran a QuickJS
//! cell (`engine::execute`) behind the MCP door, and `rights::Gate` kept the
//! cell word no wider than the caller. Installed dsh
//! `@deepseek-ai/dsh-tool-executor-ptc` 0.2.2-rc.1 exposes `run_code` only when
//! that executor is selected; the E1 profile leaves PTC `disabled: true`.
//! This crate does not embed either engine and does not run a model loop.
//! A profile submits a bounded operation list. Nested tools use the caller
//! grant. Intermediate bytes stay in the cell. The profile-facing JSON is a
//! bounded result. `Cancel::raise` / `Codebox::terminate` stop later ops and
//! keep a row for an effect that may already have left the process.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub const IMPLEMENTATION_ID: &str = "fractal.codebox/1";
pub const ENTRY: &str = "fractal_codebox::Codebox::submit";
pub const MODEL_RESULT_MAX_BYTES: usize = 4096;
pub const INLINE_MAX_BYTES: usize = 512;
pub const ERROR_MAX_BYTES: usize = 240;
pub const DETAIL_MAX_BYTES: usize = 400;
pub const DESCRIBE_MAX_BYTES: usize = 1024;
pub const MAX_OPS: usize = 32;
pub const MAX_ARG_BYTES: usize = 4096;
pub const MAX_TEXT_CHARS: usize = 200;

const PROFILES: [&str; 2] = ["dsh", "grok"];

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn clip_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '.' || ch == '_' || ch == '-')
}

fn plain_text(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_TEXT_CHARS
        && trimmed.chars().all(|ch| !ch.is_control())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Word {
    Read,
    Write,
}

impl Word {
    /// The cell never receives a wider word than the caller.
    pub fn narrow(requested: Word, caller: Word) -> Word {
        match (requested, caller) {
            (Word::Write, Word::Write) => Word::Write,
            _ => Word::Read,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub profile_id: String,
    pub session_id: String,
    pub word: Word,
    pub capabilities: BTreeMap<String, ()>,
}

impl Caller {
    pub fn new(
        profile_id: impl Into<String>,
        session_id: impl Into<String>,
        word: Word,
        capabilities: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        let mut set = BTreeMap::new();
        for capability in capabilities {
            set.insert(capability.into(), ());
        }
        Self {
            profile_id: profile_id.into(),
            session_id: session_id.into(),
            word,
            capabilities: set,
        }
    }

    pub fn allows(&self, capability: &str) -> bool {
        self.capabilities.contains_key(capability)
    }
}

#[derive(Debug, Clone)]
pub struct Cancel {
    flag: Arc<AtomicBool>,
}

impl Default for Cancel {
    fn default() -> Self {
        Self::new()
    }
}

impl Cancel {
    pub fn new() -> Self {
        Self {
            flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn raise(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_raised(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Read,
    Write,
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub module: String,
    pub capability: String,
    pub effect: Effect,
    pub description: String,
}

#[derive(Debug, Clone, Default)]
pub struct Catalog {
    tools: BTreeMap<String, ToolDef>,
}

impl Catalog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, tool: ToolDef) {
        self.tools.insert(tool.name.clone(), tool);
    }

    pub fn get(&self, name: &str) -> Option<&ToolDef> {
        self.tools.get(name)
    }

    fn module_known(&self, module: &str) -> bool {
        self.tools.values().any(|tool| tool.module == module)
    }

    fn available<'a>(&'a self, caller: &'a Caller, module: &'a str) -> Vec<&'a ToolDef> {
        self.tools
            .values()
            .filter(|tool| tool.module == module && caller_can_use(caller, tool))
            .collect()
    }
}

fn caller_can_use(caller: &Caller, tool: &ToolDef) -> bool {
    caller.allows(&tool.capability) && (tool.effect == Effect::Read || caller.word == Word::Write)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub return_bind: String,
    pub operations: Vec<Op>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    Call {
        tool: String,
        #[serde(default)]
        args: Value,
        bind: String,
    },
    Describe {
        module: String,
        bind: String,
    },
    Store {
        key: String,
        from: String,
    },
    Load {
        key: String,
        bind: String,
    },
    Reduce {
        from: Vec<String>,
        bind: String,
    },
}

impl Program {
    pub fn parse(value: &Value) -> Result<Self, String> {
        serde_json::from_value(value.clone())
            .map_err(|err| clip_bytes(&err.to_string(), ERROR_MAX_BYTES))
    }
}

impl Op {
    fn tool_name(&self) -> String {
        match self {
            Op::Call { tool, .. } => tool.clone(),
            Op::Describe { .. } => "api.describe".to_string(),
            Op::Store { .. } => "cell.store".to_string(),
            Op::Load { .. } => "cell.load".to_string(),
            Op::Reduce { .. } => "cell.reduce".to_string(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Ok,
    Partial,
    Error,
    Unknown,
}

#[derive(Debug, Clone)]
pub struct ToolReturn {
    pub status: ToolStatus,
    pub intermediate: Vec<u8>,
    pub error: Option<String>,
    /// The nested effect may already have left this process. It is kept.
    pub possibly_sent: bool,
}

pub struct NestedCall<'a> {
    pub tool: &'a str,
    pub args: &'a Value,
    pub cell_id: &'a str,
    pub call_id: &'a str,
    pub profile_id: &'a str,
    pub session_id: &'a str,
}

pub trait NestedTool {
    fn invoke(&mut self, call: &NestedCall<'_>, cancel: &Cancel) -> ToolReturn;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EffectRow {
    pub seq: u64,
    pub call_id: String,
    pub parent_cell: String,
    pub tool: String,
    pub grant: String,
    pub grant_why: String,
    pub outcome: String,
    pub intermediate_bytes: u64,
    pub intermediate_sha256: String,
    pub possibly_sent: bool,
    pub error: Option<String>,
}

impl EffectRow {
    pub fn record_status(&self) -> &'static str {
        match self.outcome.as_str() {
            "allowed_ok" | "completed_effect_possibly_sent" => "completed",
            "partial" | "error" | "refused" | "unavailable" => "failed",
            "unknown" => "unknown",
            "cancelled_before_start" => "cancelled",
            "not_started" => "not_started",
            "absent" => "completed",
            _ => "failed",
        }
    }

    pub fn evidence_success(&self) -> bool {
        matches!(
            self.outcome.as_str(),
            "allowed_ok" | "completed_effect_possibly_sent" | "absent"
        )
    }

    pub fn evidence_rc(&self) -> Option<i32> {
        match self.outcome.as_str() {
            "allowed_ok" | "completed_effect_possibly_sent" | "absent" => Some(0),
            "refused" | "unavailable" => Some(3),
            "partial" | "error" => Some(1),
            _ => None,
        }
    }

    pub fn record_detail(&self) -> String {
        let error = self.error.clone().unwrap_or_default();
        clip_bytes(
            &format!(
                "grant={}; why={}; outcome={}; possibly_sent={}; bytes={}; sha256={}; error={}; automatic_retry=false",
                self.grant,
                self.grant_why,
                self.outcome,
                self.possibly_sent,
                self.intermediate_bytes,
                self.intermediate_sha256,
                error
            ),
            DETAIL_MAX_BYTES,
        )
    }

    pub fn evidence_output(&self) -> String {
        self.record_detail()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelView {
    pub implementation_id: &'static str,
    pub profile_id: String,
    pub session_id: String,
    pub cell_id: String,
    pub status: &'static str,
    pub rc: i32,
    pub name: Option<String>,
    pub error: Option<String>,
    pub value: Value,
    pub op_coverage: String,
    pub automatic_retry: bool,
    pub outcome_known: bool,
    pub external_effect: bool,
    pub effects_started: bool,
}

#[derive(Debug, Clone)]
pub struct CallOutcome {
    pub model: ModelView,
    pub ledger: Vec<EffectRow>,
    pub model_json: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct CallRequest {
    pub caller: Caller,
    pub intent: String,
    pub zone: String,
    pub program: Program,
    pub catalog: Catalog,
    pub cancel: Cancel,
}

#[derive(Clone)]
pub struct Codebox {
    state: Arc<State>,
}

struct State {
    sessions: Mutex<BTreeMap<SessionKey, Session>>,
    live: Mutex<BTreeMap<SessionKey, Live>>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct SessionKey {
    profile_id: String,
    session_id: String,
}

struct Session {
    next: u64,
    store: BTreeMap<String, Value>,
    cells: BTreeMap<String, Cell>,
}

struct Cell {
    ledger: Vec<EffectRow>,
    bodies: BTreeMap<String, Vec<u8>>,
}

struct Live {
    cell_id: String,
    cancel: Cancel,
}

impl Codebox {
    pub fn new() -> Self {
        Self {
            state: Arc::new(State {
                sessions: Mutex::new(BTreeMap::new()),
                live: Mutex::new(BTreeMap::new()),
            }),
        }
    }

    pub fn same_implementation(&self, other: &Codebox) -> bool {
        Arc::ptr_eq(&self.state, &other.state)
    }

    pub fn terminate(&self, caller: &Caller, cell_id: &str) -> bool {
        let key = session_key(caller);
        let live = lock(&self.state.live);
        match live.get(&key) {
            Some(cell) if cell.cell_id == cell_id => {
                cell.cancel.raise();
                true
            }
            _ => false,
        }
    }

    pub fn store_contains(&self, caller: &Caller, key: &str) -> bool {
        let sessions = lock(&self.state.sessions);
        sessions
            .get(&session_key(caller))
            .is_some_and(|session| session.store.contains_key(key))
    }

    /// System read of bytes kept in the cell. Profile results must not call this.
    pub fn system_intermediate(&self, caller: &Caller, cell_id: &str, bind: &str) -> Option<Vec<u8>> {
        let sessions = lock(&self.state.sessions);
        sessions
            .get(&session_key(caller))
            .and_then(|session| session.cells.get(cell_id))
            .and_then(|cell| cell.bodies.get(bind))
            .cloned()
    }

    pub fn submit(&self, request: CallRequest, host: &mut dyn NestedTool) -> CallOutcome {
        if let Err(error) = validate_request(&request) {
            return refuse(&request.caller, error);
        }
        let key = session_key(&request.caller);
        let cell_id = {
            let mut sessions = lock(&self.state.sessions);
            let session = sessions.entry(key.clone()).or_insert_with(|| Session {
                next: 0,
                store: BTreeMap::new(),
                cells: BTreeMap::new(),
            });
            session.next += 1;
            let cell_id = format!("cell-{}", session.next);
            session.cells.insert(
                cell_id.clone(),
                Cell {
                    ledger: Vec::new(),
                    bodies: BTreeMap::new(),
                },
            );
            cell_id
        };
        let occupied = {
            let mut live = lock(&self.state.live);
            if live.contains_key(&key) {
                true
            } else {
                live.insert(
                    key.clone(),
                    Live {
                        cell_id: cell_id.clone(),
                        cancel: request.cancel.clone(),
                    },
                );
                false
            }
        };
        if occupied {
            let mut sessions = lock(&self.state.sessions);
            if let Some(session) = sessions.get_mut(&key) {
                session.cells.remove(&cell_id);
            }
            return refuse(&request.caller, "session already has a live cell");
        }

        let ran = run_cell(&self.state, &request, &cell_id, host);
        {
            let mut sessions = lock(&self.state.sessions);
            if let Some(session) = sessions.get_mut(&key) {
                if let Some(cell) = session.cells.get_mut(&cell_id) {
                    cell.ledger = ran.ledger.clone();
                    cell.bodies = ran.bodies;
                }
            }
        }
        {
            let mut live = lock(&self.state.live);
            if live.get(&key).is_some_and(|cell| cell.cell_id == cell_id) {
                live.remove(&key);
            }
        }
        finish(&request.caller, &cell_id, ran.ledger, ran.value, ran.stop)
    }

    pub fn submit_json(
        &self,
        caller: Caller,
        intent: impl Into<String>,
        zone: impl Into<String>,
        program: &Value,
        catalog: Catalog,
        cancel: Cancel,
        host: &mut dyn NestedTool,
    ) -> CallOutcome {
        let intent = intent.into();
        let zone = zone.into();
        match Program::parse(program) {
            Ok(program) => self.submit(
                CallRequest {
                    caller,
                    intent,
                    zone,
                    program,
                    catalog,
                    cancel,
                },
                host,
            ),
            Err(error) => refuse(&caller, error),
        }
    }
}

impl Default for Codebox {
    fn default() -> Self {
        Self::new()
    }
}

pub fn dispatch(profile: &str, codebox: &Codebox, request: CallRequest, host: &mut dyn NestedTool) -> CallOutcome {
    if !bound_profile(profile, &request.caller) {
        return refuse(
            &request.caller,
            "profile is not bound to this codebox caller",
        );
    }
    codebox.submit(request, host)
}

pub fn bound_profile(profile: &str, caller: &Caller) -> bool {
    PROFILES.contains(&profile) && profile == caller.profile_id
}

fn session_key(caller: &Caller) -> SessionKey {
    SessionKey {
        profile_id: caller.profile_id.clone(),
        session_id: caller.session_id.clone(),
    }
}

fn validate_request(request: &CallRequest) -> Result<(), String> {
    if !valid_id(&request.caller.profile_id) || !valid_id(&request.caller.session_id) {
        return Err("caller profile or session id is empty or unsafe".into());
    }
    if !plain_text(&request.intent) {
        return Err("intent is empty or not plain text".into());
    }
    if !plain_text(&request.zone) {
        return Err("zone is empty or not plain text".into());
    }
    validate_program(&request.program)
}

fn validate_program(program: &Program) -> Result<(), String> {
    if !valid_id(&program.return_bind) {
        return Err("return_bind is empty or unsafe".into());
    }
    if program.operations.is_empty() || program.operations.len() > MAX_OPS {
        return Err("program needs 1..=32 operations".into());
    }
    let mut binds = BTreeMap::<String, ()>::new();
    for op in &program.operations {
        match op {
            Op::Call { tool, args, bind } => {
                if !valid_id(tool) || !valid_id(bind) {
                    return Err("call tool or bind is empty or unsafe".into());
                }
                let arg_bytes = serde_json::to_vec(args).unwrap_or_default();
                if arg_bytes.len() > MAX_ARG_BYTES {
                    return Err("call args exceed the program argument bound".into());
                }
                if binds.insert(bind.clone(), ()).is_some() {
                    return Err("duplicate bind".into());
                }
            }
            Op::Describe { module, bind } => {
                if !valid_id(module) || !valid_id(bind) {
                    return Err("describe module or bind is empty or unsafe".into());
                }
                if binds.insert(bind.clone(), ()).is_some() {
                    return Err("duplicate bind".into());
                }
            }
            Op::Store { key, from } => {
                if !valid_id(key) || !valid_id(from) {
                    return Err("store key or source bind is empty or unsafe".into());
                }
            }
            Op::Load { key, bind } => {
                if !valid_id(key) || !valid_id(bind) {
                    return Err("load key or bind is empty or unsafe".into());
                }
                if binds.insert(bind.clone(), ()).is_some() {
                    return Err("duplicate bind".into());
                }
            }
            Op::Reduce { from, bind } => {
                if !valid_id(bind) || from.is_empty() || from.iter().any(|name| !valid_id(name)) {
                    return Err("reduce bind or source is empty or unsafe".into());
                }
                if binds.insert(bind.clone(), ()).is_some() {
                    return Err("duplicate bind".into());
                }
            }
        }
    }
    if !binds.contains_key(&program.return_bind) {
        return Err("return_bind is not produced by the program".into());
    }
    Ok(())
}

struct Ran {
    ledger: Vec<EffectRow>,
    bodies: BTreeMap<String, Vec<u8>>,
    value: Value,
    stop: Option<Stop>,
}

struct Stop {
    status: &'static str,
    rc: i32,
    name: Option<&'static str>,
    error: String,
    outcome_known: bool,
}

fn run_cell(state: &State, request: &CallRequest, cell_id: &str, host: &mut dyn NestedTool) -> Ran {
    let mut ledger = Vec::new();
    let mut bodies = BTreeMap::new();
    let mut binds: BTreeMap<String, Value> = BTreeMap::new();
    let mut stop: Option<Stop> = None;
    let key = session_key(&request.caller);

    for (index, op) in request.program.operations.iter().enumerate() {
        if request.cancel.is_raised() {
            for rest in &request.program.operations[index..] {
                ledger.push(skipped_row(cell_id, ledger.len() as u64 + 1, rest, "cancelled_before_start"));
            }
            stop = Some(Stop {
                status: "cancelled",
                rc: 0,
                name: Some("Cancelled"),
                error: "cell cancelled before the remaining operations".into(),
                outcome_known: true,
            });
            break;
        }
        let seq = ledger.len() as u64 + 1;
        let call_id = format!("{cell_id}:{seq}");
        let step = step_op(
            state,
            request,
            &key,
            cell_id,
            &call_id,
            seq,
            op,
            host,
            &mut binds,
            &mut bodies,
        );
        let hard = step.hard;
        let named = step.stop;
        ledger.push(step.row);
        if hard || request.cancel.is_raised() {
            for rest in &request.program.operations[index + 1..] {
                ledger.push(skipped_row(cell_id, ledger.len() as u64 + 1, rest, "not_started"));
            }
            stop = Some(named.unwrap_or(Stop {
                status: "cancelled",
                rc: 0,
                name: Some("Cancelled"),
                error: "cell cancelled; a recorded nested effect is kept".into(),
                outcome_known: true,
            }));
            break;
        }
    }

    let value = binds
        .get(&request.program.return_bind)
        .cloned()
        .unwrap_or(Value::Null);
    Ran {
        ledger,
        bodies,
        value,
        stop,
    }
}

struct Step {
    row: EffectRow,
    stop: Option<Stop>,
    hard: bool,
}

fn step_op(
    state: &State,
    request: &CallRequest,
    key: &SessionKey,
    cell_id: &str,
    call_id: &str,
    seq: u64,
    op: &Op,
    host: &mut dyn NestedTool,
    binds: &mut BTreeMap<String, Value>,
    bodies: &mut BTreeMap<String, Vec<u8>>,
) -> Step {
    match op {
        Op::Call { tool, args, bind } => {
            call_tool(request, cell_id, call_id, seq, tool, args, bind, host, binds, bodies)
        }
        Op::Describe { module, bind } => describe_op(request, cell_id, call_id, seq, module, bind, binds),
        Op::Store { key: store_key, from } => {
            store_op(state, key, cell_id, call_id, seq, store_key, from, binds)
        }
        Op::Load { key: store_key, bind } => {
            load_op(state, key, cell_id, call_id, seq, store_key, bind, binds)
        }
        Op::Reduce { from, bind } => reduce_op(cell_id, call_id, seq, from, bind, binds),
    }
}

fn call_tool(
    request: &CallRequest,
    cell_id: &str,
    call_id: &str,
    seq: u64,
    tool: &str,
    args: &Value,
    bind: &str,
    host: &mut dyn NestedTool,
    binds: &mut BTreeMap<String, Value>,
    bodies: &mut BTreeMap<String, Vec<u8>>,
) -> Step {
    let Some(spec) = request.catalog.get(tool) else {
        return deny_step(cell_id, call_id, seq, tool, "unavailable", "tool is not in the catalog", "CapabilityUnavailable", "unavailable capability: tool is not in the catalog");
    };
    if !request.caller.allows(&spec.capability) {
        return deny_step(
            cell_id,
            call_id,
            seq,
            tool,
            "unavailable",
            "caller capability does not include this tool",
            "CapabilityUnavailable",
            "unavailable capability",
        );
    }
    if spec.effect == Effect::Write && request.caller.word != Word::Write {
        return deny_step(
            cell_id,
            call_id,
            seq,
            tool,
            "deny",
            "caller word is read; nested write is refused",
            "RightsDenied",
            "readonly caller cannot nest a write",
        );
    }
    let returned = host.invoke(
        &NestedCall {
            tool,
            args,
            cell_id,
            call_id,
            profile_id: &request.caller.profile_id,
            session_id: &request.caller.session_id,
        },
        &request.cancel,
    );
    let exposed = expose_error(returned.error.as_deref(), &returned.intermediate);
    let outcome = match returned.status {
        ToolStatus::Ok if returned.possibly_sent => "completed_effect_possibly_sent",
        ToolStatus::Ok => "allowed_ok",
        ToolStatus::Partial => "partial",
        ToolStatus::Error => "error",
        ToolStatus::Unknown => "unknown",
    };
    let inline = returned.status == ToolStatus::Ok
        && !returned.possibly_sent
        && returned.intermediate.len() <= INLINE_MAX_BYTES;
    let compact = compact_value(bind, tool, outcome, &returned.intermediate, exposed.clone(), inline);
    bodies.insert(bind.to_string(), returned.intermediate.clone());
    binds.insert(bind.to_string(), compact);
    let row = EffectRow {
        seq,
        call_id: call_id.to_string(),
        parent_cell: cell_id.to_string(),
        tool: tool.to_string(),
        grant: "allow".into(),
        grant_why: "caller word and capability allow this tool".into(),
        outcome: outcome.to_string(),
        intermediate_bytes: returned.intermediate.len() as u64,
        intermediate_sha256: sha256_hex(&returned.intermediate),
        possibly_sent: returned.possibly_sent,
        error: exposed,
    };
    let stop = match returned.status {
        ToolStatus::Ok => None,
        ToolStatus::Partial => Some(Stop {
            status: "failed",
            rc: 1,
            name: Some("Partial"),
            error: row.error.clone().unwrap_or_else(|| "partial nested result".into()),
            outcome_known: true,
        }),
        ToolStatus::Error => Some(Stop {
            status: "failed",
            rc: 1,
            name: Some("Error"),
            error: row.error.clone().unwrap_or_else(|| "nested tool error".into()),
            outcome_known: true,
        }),
        ToolStatus::Unknown => Some(Stop {
            status: "failed",
            rc: 1,
            name: Some("Unknown"),
            error: "nested outcome is unknown; automatic retry is false".into(),
            outcome_known: false,
        }),
    };
    let hard = stop.is_some();
    Step { row, stop, hard }
}

fn deny_step(
    cell_id: &str,
    call_id: &str,
    seq: u64,
    tool: &str,
    grant: &str,
    why: &str,
    name: &'static str,
    error: &str,
) -> Step {
    let outcome = if grant == "deny" { "refused" } else { "unavailable" };
    Step {
        row: EffectRow {
            seq,
            call_id: call_id.to_string(),
            parent_cell: cell_id.to_string(),
            tool: tool.to_string(),
            grant: grant.to_string(),
            grant_why: why.to_string(),
            outcome: outcome.to_string(),
            intermediate_bytes: 0,
            intermediate_sha256: String::new(),
            possibly_sent: false,
            error: Some(error.to_string()),
        },
        stop: Some(Stop {
            status: "failed",
            rc: 3,
            name: Some(name),
            error: error.to_string(),
            outcome_known: true,
        }),
        hard: true,
    }
}

fn describe_op(
    request: &CallRequest,
    cell_id: &str,
    call_id: &str,
    seq: u64,
    module: &str,
    bind: &str,
    binds: &mut BTreeMap<String, Value>,
) -> Step {
    if !request.catalog.module_known(module) {
        return deny_step(
            cell_id,
            call_id,
            seq,
            "api.describe",
            "unavailable",
            "module is not in the catalog",
            "CapabilityUnavailable",
            "unavailable capability: module is not in the catalog",
        );
    }
    let lines: Vec<String> = request
        .catalog
        .available(&request.caller, module)
        .into_iter()
        .map(|tool| format!("{}: {}", tool.name, tool.description))
        .collect();
    let text = clip_bytes(&lines.join("\n"), DESCRIBE_MAX_BYTES);
    let body = text.as_bytes().to_vec();
    binds.insert(
        bind.to_string(),
        compact_value(bind, "api.describe", "allowed_ok", &body, None, true),
    );
    Step {
        row: row_ok(cell_id, call_id, seq, "api.describe", "allowed_ok", &body, None, false),
        stop: None,
        hard: false,
    }
}

fn store_op(
    state: &State,
    key: &SessionKey,
    cell_id: &str,
    call_id: &str,
    seq: u64,
    store_key: &str,
    from: &str,
    binds: &BTreeMap<String, Value>,
) -> Step {
    let Some(value) = binds.get(from).cloned() else {
        return Step {
            row: EffectRow {
                seq,
                call_id: call_id.to_string(),
                parent_cell: cell_id.to_string(),
                tool: "cell.store".into(),
                grant: "deny".into(),
                grant_why: "source bind is absent; store was not written".into(),
                outcome: "error".into(),
                intermediate_bytes: 0,
                intermediate_sha256: String::new(),
                possibly_sent: false,
                error: Some("store source bind is absent".into()),
            },
            stop: Some(Stop {
                status: "failed",
                rc: 1,
                name: Some("Error"),
                error: "store source bind is absent".into(),
                outcome_known: true,
            }),
            hard: true,
        };
    };
    // Compact bind only. The raw nested body stays in the cell, not the session store.
    {
        let mut sessions = lock(&state.sessions);
        if let Some(session) = sessions.get_mut(key) {
            session.store.insert(store_key.to_string(), value);
        }
    }
    let marker = store_key.as_bytes().to_vec();
    Step {
        row: row_ok(cell_id, call_id, seq, "cell.store", "allowed_ok", &marker, None, false),
        stop: None,
        hard: false,
    }
}

fn load_op(
    state: &State,
    key: &SessionKey,
    cell_id: &str,
    call_id: &str,
    seq: u64,
    store_key: &str,
    bind: &str,
    binds: &mut BTreeMap<String, Value>,
) -> Step {
    let loaded = {
        let sessions = lock(&state.sessions);
        sessions
            .get(key)
            .and_then(|session| session.store.get(store_key))
            .cloned()
    };
    match loaded {
        Some(value) => {
            let encoded = serde_json::to_vec(&value).unwrap_or_default();
            binds.insert(bind.to_string(), value);
            Step {
                row: row_ok(cell_id, call_id, seq, "cell.load", "allowed_ok", &encoded, None, false),
                stop: None,
                hard: false,
            }
        }
        None => {
            let absent = compact_value(bind, "cell.load", "absent", b"", Some("absent".into()), false);
            binds.insert(bind.to_string(), absent);
            Step {
                row: row_ok(
                    cell_id,
                    call_id,
                    seq,
                    "cell.load",
                    "absent",
                    b"",
                    Some("absent".into()),
                    false,
                ),
                stop: None,
                hard: false,
            }
        }
    }
}

fn reduce_op(
    cell_id: &str,
    call_id: &str,
    seq: u64,
    from: &[String],
    bind: &str,
    binds: &mut BTreeMap<String, Value>,
) -> Step {
    let mut items = Vec::new();
    let mut errors = Vec::new();
    let mut ok_count = 0;
    for name in from {
        match binds.get(name) {
            Some(value) => {
                if value.get("status").and_then(Value::as_str) == Some("allowed_ok") {
                    ok_count += 1;
                } else if let Some(error) = value.get("error").and_then(Value::as_str) {
                    errors.push(error.to_string());
                }
                items.push(value.clone());
            }
            None => {
                errors.push(format!("{name} absent"));
                items.push(compact_value(name, "cell.reduce", "absent", b"", Some("absent".into()), false));
            }
        }
    }
    let coverage = format!("{ok_count}/{}", from.len());
    let complete = ok_count == from.len();
    let value = json!({
        "items": items,
        "coverage": coverage,
        "complete": complete,
        "errors": errors,
    });
    let encoded = serde_json::to_vec(&value).unwrap_or_default();
    binds.insert(bind.to_string(), value);
    Step {
        row: row_ok(cell_id, call_id, seq, "cell.reduce", "allowed_ok", &encoded, None, false),
        stop: None,
        hard: false,
    }
}

fn row_ok(
    cell_id: &str,
    call_id: &str,
    seq: u64,
    tool: &str,
    outcome: &str,
    body: &[u8],
    error: Option<String>,
    possibly_sent: bool,
) -> EffectRow {
    EffectRow {
        seq,
        call_id: call_id.to_string(),
        parent_cell: cell_id.to_string(),
        tool: tool.to_string(),
        grant: "allow".into(),
        grant_why: "cell-local operation".into(),
        outcome: outcome.to_string(),
        intermediate_bytes: body.len() as u64,
        intermediate_sha256: if body.is_empty() && outcome == "absent" {
            String::new()
        } else {
            sha256_hex(body)
        },
        possibly_sent,
        error,
    }
}

fn skipped_row(cell_id: &str, seq: u64, op: &Op, outcome: &str) -> EffectRow {
    EffectRow {
        seq,
        call_id: format!("{cell_id}:{seq}"),
        parent_cell: cell_id.to_string(),
        tool: op.tool_name(),
        grant: "skipped".into(),
        grant_why: "operation did not start".into(),
        outcome: outcome.to_string(),
        intermediate_bytes: 0,
        intermediate_sha256: String::new(),
        possibly_sent: false,
        error: None,
    }
}

fn compact_value(
    bind: &str,
    tool: &str,
    status: &str,
    body: &[u8],
    error: Option<String>,
    inline: bool,
) -> Value {
    let mut value = json!({
        "bind": bind,
        "tool": tool,
        "status": status,
        "bytes": body.len(),
        "sha256": if body.is_empty() && status == "absent" { Value::Null } else { json!(sha256_hex(body)) },
    });
    if let Some(error) = error {
        value["error"] = json!(error);
    }
    if inline {
        if let Ok(text) = std::str::from_utf8(body) {
            value["text"] = json!(text);
        }
    }
    value
}

fn expose_error(error: Option<&str>, intermediate: &[u8]) -> Option<String> {
    let text = clip_bytes(error?, ERROR_MAX_BYTES);
    if text.is_empty() {
        return None;
    }
    if let Ok(body) = std::str::from_utf8(intermediate) {
        if !body.is_empty() && body.contains(text.as_str()) {
            return Some("nested error retained in the cell; model text omitted".into());
        }
    }
    Some(text)
}

fn finish(caller: &Caller, cell_id: &str, ledger: Vec<EffectRow>, value: Value, stop: Option<Stop>) -> CallOutcome {
    let (status, rc, name, error, outcome_known) = match &stop {
        None => ("done", 0, None, None, true),
        Some(stop) => (
            stop.status,
            stop.rc,
            stop.name.map(str::to_string),
            Some(clip_bytes(&stop.error, ERROR_MAX_BYTES)),
            stop.outcome_known,
        ),
    };
    let total = ledger.len();
    let finished = ledger
        .iter()
        .filter(|row| !matches!(row.outcome.as_str(), "not_started" | "cancelled_before_start"))
        .count();
    let external_effect = ledger.iter().any(|row| {
        matches!(
            row.outcome.as_str(),
            "allowed_ok" | "partial" | "error" | "unknown" | "completed_effect_possibly_sent"
        ) && row.tool != "api.describe"
            && row.tool != "cell.store"
            && row.tool != "cell.load"
            && row.tool != "cell.reduce"
    });
    let mut model = ModelView {
        implementation_id: IMPLEMENTATION_ID,
        profile_id: caller.profile_id.clone(),
        session_id: caller.session_id.clone(),
        cell_id: cell_id.to_string(),
        status,
        rc,
        name,
        error,
        value,
        op_coverage: format!("{finished}/{total}"),
        automatic_retry: false,
        outcome_known,
        external_effect,
        effects_started: external_effect,
    };
    let (model_json, bounded) = encode_model(&model);
    model.value = bounded;
    CallOutcome {
        model,
        ledger,
        model_json,
    }
}

fn refuse(caller: &Caller, error: impl Into<String>) -> CallOutcome {
    let error = error.into();
    let mut model = ModelView {
        implementation_id: IMPLEMENTATION_ID,
        profile_id: caller.profile_id.clone(),
        session_id: caller.session_id.clone(),
        cell_id: String::new(),
        status: "refused",
        rc: 2,
        name: None,
        error: Some(clip_bytes(&error, ERROR_MAX_BYTES)),
        value: Value::Null,
        op_coverage: "0/0".to_string(),
        automatic_retry: false,
        outcome_known: true,
        external_effect: false,
        effects_started: false,
    };
    let (model_json, bounded) = encode_model(&model);
    model.value = bounded;
    CallOutcome {
        model,
        ledger: Vec::new(),
        model_json,
    }
}

fn encode_model(model: &ModelView) -> (Vec<u8>, Value) {
    let mut value = model.value.clone();
    let mut encoded = encode_with(model, &value);
    if encoded.len() > MODEL_RESULT_MAX_BYTES {
        strip_inline_text(&mut value);
        encoded = encode_with(model, &value);
    }
    if encoded.len() > MODEL_RESULT_MAX_BYTES {
        let digest = sha256_hex(&encoded);
        value = json!({
            "omitted": true,
            "reason": "model result bound",
            "sha256": digest,
        });
        encoded = encode_with(model, &value);
    }
    (encoded, value)
}

fn encode_with(model: &ModelView, value: &Value) -> Vec<u8> {
    let payload = json!({
        "implementation_id": model.implementation_id,
        "profile_id": model.profile_id,
        "session_id": model.session_id,
        "cell_id": model.cell_id,
        "status": model.status,
        "rc": model.rc,
        "name": model.name,
        "error": model.error,
        "value": value,
        "op_coverage": model.op_coverage,
        "automatic_retry": false,
        "outcome_known": model.outcome_known,
        "external_effect": model.external_effect,
    });
    serde_json::to_vec(&payload).unwrap_or_else(|_| b"{\"status\":\"failed\",\"error\":\"model encode failed\"}".to_vec())
}

fn strip_inline_text(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("text");
            for child in map.values_mut() {
                strip_inline_text(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_inline_text(child);
            }
        }
        _ => {}
    }
}

/// Both profile documents must name this crate and this entry.
/// A second implementation id, a daemon, or an endpoint is a mismatch.
pub fn check_profile_surface(tool: &Value, dsh: &Value, grok: &Value) -> Result<(), String> {
    check_tool(tool)?;
    check_profile(dsh, "dsh")?;
    check_profile(grok, "grok")?;
    let fields = ["tool", "implementation_id", "entry", "binding", "transport", "daemon", "endpoint"];
    for field in fields {
        if dsh.get(field) != grok.get(field) {
            return Err(format!("profile wrappers differ on {field}"));
        }
    }
    if dsh.get("implementation_id").and_then(Value::as_str) != Some(IMPLEMENTATION_ID) {
        return Err("profile implementation_id is not fractal.codebox/1".into());
    }
    if dsh.get("entry").and_then(Value::as_str) != Some(ENTRY) {
        return Err("profile entry is not Codebox::submit".into());
    }
    if tool.get("implementation_id") != dsh.get("implementation_id") || tool.get("entry") != dsh.get("entry") {
        return Err("tool surface and profiles name different implementations".into());
    }
    Ok(())
}

fn check_tool(tool: &Value) -> Result<(), String> {
    if tool.get("name").and_then(Value::as_str) != Some("fractal.codebox") {
        return Err("tool name is not fractal.codebox".into());
    }
    if tool.get("implementation_id").and_then(Value::as_str) != Some(IMPLEMENTATION_ID) {
        return Err("tool implementation_id mismatch".into());
    }
    if tool.get("entry").and_then(Value::as_str) != Some(ENTRY) {
        return Err("tool entry mismatch".into());
    }
    if tool.get("daemon") != Some(&Value::Bool(false)) || !tool.get("endpoint").is_some_and(Value::is_null) {
        return Err("tool surface must not start a daemon or endpoint".into());
    }
    let blocked = ["run_code", "quickjs", "ptc"];
    let text = serde_json::to_string(tool).unwrap_or_default().to_ascii_lowercase();
    for word in blocked {
        if text.contains(&format!("\"{word}\"")) {
            return Err(format!("tool surface names a second engine: {word}"));
        }
    }
    Ok(())
}

fn check_profile(value: &Value, expected: &str) -> Result<(), String> {
    if value.get("profile").and_then(Value::as_str) != Some(expected) {
        return Err(format!("profile field is not {expected}"));
    }
    if value.get("daemon") != Some(&Value::Bool(false)) || !value.get("endpoint").is_some_and(Value::is_null) {
        return Err("profile must not start a daemon or endpoint".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_never_wider_than_caller() {
        assert_eq!(Word::narrow(Word::Write, Word::Read), Word::Read);
        assert_eq!(Word::narrow(Word::Write, Word::Write), Word::Write);
        assert_eq!(Word::narrow(Word::Read, Word::Write), Word::Read);
    }

    #[test]
    fn unbound_profile_is_not_a_second_engine() {
        let caller = Caller::new("dsh", "s", Word::Read, Vec::<String>::new());
        assert!(bound_profile("dsh", &caller));
        assert!(!bound_profile("ptc", &caller));
        assert!(!bound_profile("grok", &caller));
    }
}
