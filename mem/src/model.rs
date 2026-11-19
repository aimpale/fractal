use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// v4 adds a reader fence for strict procedural conditions; the physical main
// layout and opaque provenance identities are unchanged from known v3.
pub const SCHEMA_VERSION: i64 = 4;
pub const GUARD_SCHEMA_VERSION: i64 = 3;
pub const ENGINE_MIN_VERSION_NUMBER: i64 = 3_051_003; // 3.51.3: WAL-reset fix
pub const DEFAULT_MAX_ITEMS: usize = 5;
pub const DEFAULT_MAX_CHARS: usize = 2200;
pub const MAX_INPUT_CHARS: usize = 200_000;

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let out = h.finalize();
    let mut s = String::with_capacity(out.len() * 2);
    for b in out {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn short_hash(text: &str, n: usize) -> String {
    sha256_hex(text.as_bytes())[..n.min(64)].to_string()
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn new_id(prefix: &str) -> String {
    let n = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    format!(
        "{prefix}-{}",
        &sha256_hex(format!("{nanos}:{pid}:{n}").as_bytes())[..24]
    )
}

/// Stable logical project identity.
///
/// `key` is supplied by the trusted host and persisted with its project. It is not a
/// filesystem basename, a timestamp or a native CLI session id. When a host does not
/// have a key yet, `ProjectRef::for_path` derives one from the normalized path. A
/// caller that moves a project can keep the same key; a same-named directory at a
/// different path gets a different key.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectRef {
    pub key: String,
    pub path: PathBuf,
    #[serde(default)]
    pub name: String,
}

impl Default for ProjectRef {
    fn default() -> Self {
        Self::for_path(".")
    }
}

impl ProjectRef {
    pub fn for_path(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let key = format!(
            "path-{}",
            &sha256_hex(normalize_path_key(&path).as_bytes())[..32]
        );
        Self { key, path, name }
    }

    pub fn with_key(
        key: impl Into<String>,
        path: impl AsRef<Path>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            path: path.as_ref().to_path_buf(),
            name: name.into(),
        }
    }
}

/// Case-folded, absolute, separator-normalized path used only as an alias index.
/// It is not the project's identity.
pub fn normalize_path_key(path: &Path) -> String {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let canonical = std::fs::canonicalize(&absolute).unwrap_or(absolute);
    let mut s = canonical.to_string_lossy().replace('/', "\\");
    if s.len() > 3 {
        s = s.trim_end_matches('\\').to_string();
    }
    s.to_lowercase()
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    #[default]
    Project,
    Global,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "project" => Some(Scope::Project),
            "global" => Some(Scope::Global),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Fact,
    Preference,
    Lesson,
    Hypothesis,
    Decision,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Fact => "fact",
            Kind::Preference => "preference",
            Kind::Lesson => "lesson",
            Kind::Hypothesis => "hypothesis",
            Kind::Decision => "decision",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "fact" => Some(Kind::Fact),
            "preference" => Some(Kind::Preference),
            "lesson" => Some(Kind::Lesson),
            "hypothesis" => Some(Kind::Hypothesis),
            "decision" => Some(Kind::Decision),
            _ => None,
        }
    }
}

/// Evidence is a rank, never a counter. Repeating a model claim cannot raise it.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    VerifiedTool,
    #[default]
    UserAsserted,
    ModelAsserted,
    Inferred,
}

impl Evidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Evidence::VerifiedTool => "verified_tool",
            Evidence::UserAsserted => "user_asserted",
            Evidence::ModelAsserted => "model_asserted",
            Evidence::Inferred => "inferred",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "verified_tool" => Some(Evidence::VerifiedTool),
            "user_asserted" => Some(Evidence::UserAsserted),
            "model_asserted" => Some(Evidence::ModelAsserted),
            "inferred" => Some(Evidence::Inferred),
            _ => None,
        }
    }
    pub fn trust_rank(self) -> u8 {
        match self {
            Evidence::VerifiedTool => 3,
            Evidence::UserAsserted => 2,
            Evidence::ModelAsserted => 1,
            Evidence::Inferred => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Superseded,
    Retracted,
    Stale,
}

impl MemoryStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MemoryStatus::Active => "active",
            MemoryStatus::Superseded => "superseded",
            MemoryStatus::Retracted => "retracted",
            MemoryStatus::Stale => "stale",
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Failure,
    Cancelled,
    Unknown,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Success => "success",
            Outcome::Failure => "failure",
            Outcome::Cancelled => "cancelled",
            Outcome::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "success" => Some(Outcome::Success),
            "failure" => Some(Outcome::Failure),
            "cancelled" => Some(Outcome::Cancelled),
            "unknown" => Some(Outcome::Unknown),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TurnState {
    Prepared,
    Delivered,
    Completed,
    Cancelled,
    Unknown,
}

impl TurnState {
    pub fn as_str(self) -> &'static str {
        match self {
            TurnState::Prepared => "prepared",
            TurnState::Delivered => "delivered",
            TurnState::Completed => "completed",
            TurnState::Cancelled => "cancelled",
            TurnState::Unknown => "unknown",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "prepared" => Some(TurnState::Prepared),
            "delivered" => Some(TurnState::Delivered),
            "completed" => Some(TurnState::Completed),
            "cancelled" => Some(TurnState::Cancelled),
            "unknown" => Some(TurnState::Unknown),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RecallRequest {
    pub project: ProjectRef,
    pub query: String,
    pub global_allowed: bool,
    pub max_items: usize,
    pub max_chars: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MemoryItem {
    pub id: String,
    pub revision: i64,
    pub kind: String,
    pub scope: String,
    pub evidence: String,
    pub title: String,
    pub body: String,
    pub conditions: String,
    pub tags: String,
    pub score: f64,
    pub source_kind: String,
    pub source_event_id: String,
    pub supersedes_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RecallBlock {
    pub text: String,
    pub items: Vec<MemoryItem>,
    pub memory_ids: Vec<String>,
    pub revisions: Vec<i64>,
    pub bundle_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct BeginTurn {
    pub project: ProjectRef,
    pub session_key: String,
    pub consumer: String,
    pub prompt: String,
    /// Set by the trusted host only for actual direct user input. Enables
    /// privacy controls before recall, rather than after another delivery.
    pub user_authority: bool,
    pub global_allowed: bool,
    pub max_items: usize,
    pub max_chars: usize,
}

impl Default for BeginTurn {
    fn default() -> Self {
        Self {
            project: ProjectRef::for_path("."),
            session_key: String::new(),
            consumer: String::new(),
            prompt: String::new(),
            user_authority: false,
            global_allowed: false,
            max_items: DEFAULT_MAX_ITEMS,
            max_chars: DEFAULT_MAX_CHARS,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct PreparedTurn {
    pub turn_id: String,
    pub revision: i64,
    pub state: String,
    pub block: Option<RecallBlock>,
    pub memory_ids: Vec<String>,
    pub revisions: Vec<i64>,
    pub controls: Option<CompletionResult>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ToolObservation {
    pub id: String,
    pub tool: String,
    /// The normalized command/action, not a full secret-bearing transcript.
    pub command: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    /// Bounded, already sanitized excerpt supplied by the host.
    pub output: String,
    /// Stable short signature of the failure class, e.g. "type:missing-file".
    pub error_signature: String,
    /// Opaque stable identity assigned by the trusted host, never user/tool text
    /// or a digest of that text. It remains in revocation metadata after forget.
    pub source_event_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct TurnCompletion {
    pub turn_id: String,
    pub expected_revision: i64,
    pub outcome: Outcome,
    pub user_message: Option<String>,
    /// True only when the host asserts this is the actual user's direct input,
    /// not a tool result, a retrieved quote or a model paraphrase.
    pub user_authority: bool,
    pub assistant_text: String,
    pub tool_results: Vec<ToolObservation>,
    pub outcome_evidence: String,
}

impl Default for TurnCompletion {
    fn default() -> Self {
        Self {
            turn_id: String::new(),
            expected_revision: 1,
            outcome: Outcome::Unknown,
            user_message: None,
            user_authority: false,
            assistant_text: String::new(),
            tool_results: Vec::new(),
            outcome_evidence: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CompletionResult {
    pub turn_id: String,
    pub state: String,
    pub replayed: bool,
    pub created_ids: Vec<String>,
    pub deduplicated_ids: Vec<String>,
    pub skipped: Vec<String>,
    pub retracted_ids: Vec<String>,
    pub forgotten_ids: Vec<String>,
    pub forget_reports: Vec<ForgetReport>,
    pub corrected_ids: Vec<String>,
    pub delivery_state: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RememberRequest {
    pub project: ProjectRef,
    pub text: String,
    pub title: String,
    pub kind: String,
    pub scope: String,
    pub evidence: String,
    pub conditions: String,
    pub tags: String,
    /// Trusted opaque event identity; do not derive it from the remembered text.
    pub source_event_id: String,
    pub source_kind: String,
    pub global_allowed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MemoryRecord {
    pub id: String,
    pub revision: i64,
    pub status: String,
    pub scope: String,
    pub kind: String,
    pub evidence: String,
    pub title: String,
    pub body: String,
    pub conditions: String,
    pub tags: String,
    pub project_id: Option<String>,
    pub source_kind: String,
    pub source_event_id: String,
    pub supersedes_id: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct EngineInfo {
    pub sqlite_version: String,
    pub sqlite_version_number: i64,
    pub source_id: String,
    pub fts5: bool,
    pub json: bool,
    pub foreign_keys: bool,
    pub journal_mode: String,
    pub synchronous: i64,
    pub secure_delete: i64,
    pub fts_secure_delete: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct VerifyReport {
    pub ok: bool,
    pub integrity: String,
    pub foreign_key_errors: Vec<String>,
    pub fts_integrity: String,
    pub schema_version: i64,
    pub checked_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct StatusReport {
    pub schema_version: i64,
    pub engine: EngineInfo,
    pub projects: i64,
    pub memories_active: i64,
    pub memories_total: i64,
    pub events: i64,
    pub turns: i64,
    pub snapshots_registered: i64,
    pub guard_epoch: i64,
    pub tombstones: i64,
    pub db_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub last_housekeeping: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ForgetReport {
    pub id: String,
    pub tombstone_epoch: i64,
    pub db_deleted: bool,
    pub dependents_stale: Vec<String>,
    pub snapshots_deleted: Vec<String>,
    pub snapshots_missing: Vec<String>,
    pub checkpoint_busy: bool,
    pub checkpoint_remaining_frames: i64,
    pub wal_bytes_after: u64,
    pub engine_physical_commit: bool,
    pub snapshots_pending: Vec<String>,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct HousekeepingReport {
    pub events_pruned: u64,
    pub turns_abandoned: u64,
    pub fts_rebuilt: bool,
    pub wal_busy: bool,
    pub wal_frames: i64,
    pub ran_at: i64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MaintenancePhase { Housekeeping }

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceCause { Busy, Io, Sqlite, Verification, Other }

/// Bounded host diagnostic; no raw SQL, paths, credentials or payloads.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MaintenanceNotice {
    pub phase: MaintenancePhase,
    pub cause: MaintenanceCause,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct LegacyInspection {
    pub path: String,
    pub readable: bool,
    pub user_version: i64,
    pub tables: Vec<String>,
    pub recognized: bool,
    pub decision: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct RestoreReport {
    pub from: String,
    pub to: String,
    pub schema_version: i64,
    pub integrity: String,
    pub tombstones_replayed: u64,
    pub forgotten_rows_removed: u64,
    pub dependents_stale: u64,
    /// Current-authority knowledge exclusions overlaid on an older snapshot.
    #[serde(default)]
    pub knowledge_controls_replayed: u64,
    #[serde(default)]
    pub knowledge_dependents_stale: u64,
    pub ok: bool,
}

/// E1 visibility. `NoProject` is not `Scope::Global`: a no-project chat may
/// receive only this owner's confirmed no-project rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum E1Scope {
    NoProject,
    Project { project_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1TurnIdentity {
    pub session_id: String,
    pub attempt_id: String,
    pub origin_id: String,
    pub owner_epoch: u64,
    pub client_generation: u64,
    pub context_generation: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1NativeBinding {
    pub adapter: String,
    pub connection_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Context {
    pub turn: E1TurnIdentity,
    pub owner_id: String,
    pub cwd: PathBuf,
    pub scope: E1Scope,
    pub native: Option<E1NativeBinding>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Revision {
    pub source_id: String,
    pub memory_id: String,
    pub revision: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleText {
    pub instruction: String,
    pub condition: String,
    pub exceptions: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum E1RuleChange {
    Confirm { rule: E1RuleText },
    Correct { target: E1Revision, instruction: String },
    Withdraw { target: E1Revision },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleCommand {
    pub event_id: String,
    pub context: E1Context,
    pub user_text: String,
    pub change: E1RuleChange,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleReceipt {
    pub event_id: String,
    pub revision: E1Revision,
    pub status: String,
    pub previous: Option<E1Revision>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1Packet {
    pub packet_id: String,
    pub owner_id: String,
    pub visibility: E1Scope,
    pub revisions: Vec<E1Revision>,
    pub text: String,
}

/// One active rule the current owner may address in this scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleCandidate {
    pub revision: E1Revision,
    pub instruction: String,
    pub condition: String,
    pub exceptions: Vec<String>,
}

/// Read-only content selection. `Unique` carries the current revision only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum E1WithdrawMatch {
    Unique(E1Revision),
    None,
    Ambiguous,
    Truncated,
}

/// Active rules for one owner and scope. An incomplete envelope is not a short list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1RuleCandidates {
    pub complete: bool,
    pub rules: Vec<E1RuleCandidate>,
    pub withdraw_match: E1WithdrawMatch,
}

/// Historical rule row. Delivery uses only an `active` row while withdrawal
/// actuality is known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1StoredRevision {
    pub identity: E1Revision,
    pub status: String,
    pub instruction: String,
    pub condition: String,
    pub exceptions: Vec<String>,
    pub previous: Option<E1Revision>,
    pub basis_event_uids: Vec<String>,
}

/// Service observation that an outbox row was acknowledged. This is not a
/// native thread/turn ACK; that outcome stays with execution.
pub const E1_SERVICE_OUTBOX_ACK: &str = "service-outbox";

/// Local admit recorded before a native write. It binds the exact packet to
/// the recipient and is not itself a native ACK.
pub const E1_LOCAL_ADMIT_GROUND: &str = "local-admit-before-native-write";

/// Native acceptance of one written attempt. This is the delivery fact.
pub const E1_NATIVE_ACCEPTED: &str = "native-accepted";

/// Approved wording for the heading withdrawal in the E1 brief. The producer
/// uses this sentence only for that stored condition. Selection does not
/// search this sentence. Another rule is rendered from its own address.
pub const E1_WITHDRAWAL_MARK_TEXT: &str = "Прежнее требование к заголовку внутрикомандных сводок отозвано. Форму ответа определяй по текущей задаче.";

/// Correction of one native receipt. `delivered` is the revision this
/// recipient was given. `current` is the active revision of the same rule.
/// `condition` is the stored condition; a natural scope phrase is not a new one.
/// Host glue is the existing `e1_prepare` text. This DTO is the address.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1AddressedCorrection {
    pub event_id: String,
    pub delivered: E1Revision,
    pub current: E1Revision,
    pub condition: String,
    pub instruction: String,
    pub text: String,
}

/// The only repeat basis. A relaunch, an empty search, or a new GUI instance
/// is not this basis.
pub const E1_MARK_CONTEXT_LOST: &str = "context-lost";

/// Native acceptance of an attempt that already has a local admit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1DeliveryConfirm {
    pub turn_id: String,
    pub packet_id: String,
    pub revisions: Vec<E1Revision>,
}

/// Cancellation of one delivered revision. `retired` was delivered; `withdrawn`
/// is the withdrawal receipt's revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1WithdrawalMark {
    pub event_id: String,
    pub retired: E1Revision,
    pub withdrawn: E1Revision,
    pub condition: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E1LateAck {
    pub event_id: String,
    pub ack_state: String,
    pub current: bool,
    /// `service-outbox`. Distinct from native acceptance of a thread or turn.
    pub ground: String,
}

pub fn parse_scope(s: &str) -> Scope {
    Scope::parse(s).unwrap_or(Scope::Project)
}
pub fn parse_kind(s: &str) -> Kind {
    Kind::parse(s).unwrap_or(Kind::Fact)
}
pub fn parse_evidence(s: &str) -> Evidence {
    Evidence::parse(s).unwrap_or(Evidence::UserAsserted)
}
