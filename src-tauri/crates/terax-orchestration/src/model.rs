use serde::{Deserialize, Serialize};

use crate::error::{OrchError, Result};

pub const MAX_OBJECTIVE_BYTES: usize = 4_096;
pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_SPEC_BYTES: usize = 65_536;
pub const MAX_NOTE_BYTES: usize = 4_096;
pub const MAX_SUMMARY_BYTES: usize = 8_192;
pub const MAX_REPORT_PATH_BYTES: usize = 4_096;
pub const MAX_WORKER_DEPTH: u32 = 3;
pub const MAX_TASK_ATTEMPTS: u32 = 3;
pub const MIN_LEASE_TTL_MS: u64 = 10_000;
pub const MAX_LEASE_TTL_MS: u64 = 3_600_000;
pub const DEFAULT_LEASE_TTL_MS: u64 = 300_000;
pub const MAX_HEARTBEAT_PHASE_BYTES: usize = 64;
pub const MAX_FAILURE_REASON_BYTES: usize = 256;
pub const MAX_MESSAGE_BODY_BYTES: usize = 32_768;
pub const MAX_DELIVERY_BATCH: usize = 50;
pub const MAX_SERVER_WAIT_MS: u64 = 240_000;
pub const MAX_CONCURRENT_WAITERS: usize = 8;
pub const MAX_GATE_QUESTION_BYTES: usize = 4_096;
pub const MAX_GATE_RESOLUTION_BYTES: usize = 4_096;
pub const MAX_GATE_OPTION_BYTES: usize = 256;
pub const MAX_GATE_OPTIONS: usize = 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Open,
    Closed,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Closed => "closed",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "open" => Ok(Self::Open),
            "closed" => Ok(Self::Closed),
            other => Err(OrchError::InvalidParams(format!(
                "invalid run status '{other}'; expected 'open' or 'closed'"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "pending" => Ok(Self::Pending),
            "in_progress" => Ok(Self::InProgress),
            "completed" => Ok(Self::Completed),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(OrchError::InvalidParams(format!(
                "invalid task status '{other}'; expected pending, in_progress, completed, failed, or cancelled"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchStatus {
    Active,
    Succeeded,
    Failed,
    Stopped,
}

impl DispatchStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "active" => Ok(Self::Active),
            "succeeded" => Ok(Self::Succeeded),
            "failed" => Ok(Self::Failed),
            "stopped" => Ok(Self::Stopped),
            other => Err(OrchError::InvalidParams(format!(
                "invalid dispatch status '{other}'; expected active, succeeded, failed, or stopped"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub id: String,
    pub objective: String,
    pub coordinator_pane_id: Option<u32>,
    pub status: RunStatus,
    pub created_at_ms: i64,
    pub closed_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub run_id: String,
    pub title: String,
    pub spec: String,
    pub status: TaskStatus,
    pub note: Option<String>,
    pub deps: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Dispatch {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub attempt: u32,
    pub parent_dispatch_id: Option<String>,
    pub depth: u32,
    pub status: DispatchStatus,
    pub summary: Option<String>,
    pub files_modified: Vec<String>,
    pub report_path: Option<String>,
    pub created_at_ms: i64,
    pub settled_at_ms: Option<i64>,
    #[serde(default)]
    pub retry_of_dispatch_id: Option<String>,
    #[serde(default)]
    pub lease_ttl_ms: Option<u64>,
    #[serde(default)]
    pub last_heartbeat_at_ms: Option<i64>,
    #[serde(default)]
    pub lease_expires_at_ms: Option<i64>,
    #[serde(default)]
    pub heartbeat_phase: Option<String>,
    #[serde(default)]
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    Live,
    Stopped,
    Released,
}

impl TerminalState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Stopped => "stopped",
            Self::Released => "released",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "live" => Ok(Self::Live),
            "stopped" => Ok(Self::Stopped),
            "released" => Ok(Self::Released),
            other => Err(OrchError::InvalidParams(format!(
                "invalid terminal state '{other}'; expected live, stopped, or released"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderRole {
    Coordinator,
    Worker,
    System,
}

impl SenderRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Worker => "worker",
            Self::System => "system",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "coordinator" => Ok(Self::Coordinator),
            "worker" => Ok(Self::Worker),
            "system" => Ok(Self::System),
            other => Err(OrchError::InvalidParams(format!(
                "invalid sender role '{other}'; expected coordinator, worker, or system"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientRole {
    Coordinator,
    Worker,
}

impl RecipientRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Worker => "worker",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "coordinator" => Ok(Self::Coordinator),
            "worker" => Ok(Self::Worker),
            other => Err(OrchError::InvalidParams(format!(
                "invalid recipient role '{other}'; expected coordinator or worker"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageType {
    Note,
    Question,
    Reply,
    Escalation,
    WorkerDone,
}

impl MessageType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Question => "question",
            Self::Reply => "reply",
            Self::Escalation => "escalation",
            Self::WorkerDone => "worker_done",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "note" => Ok(Self::Note),
            "question" => Ok(Self::Question),
            "reply" => Ok(Self::Reply),
            "escalation" => Ok(Self::Escalation),
            "worker_done" => Ok(Self::WorkerDone),
            other => Err(OrchError::InvalidParams(format!(
                "invalid message type '{other}'; expected note, question, reply, escalation, or worker_done"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskStatus {
    Answered,
    Pending,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Worker {
    pub id: String,
    pub run_id: String,
    pub dispatch_id: String,
    pub parent_pane_id: Option<u32>,
    pub pane_id: u32,
    pub tab_id: u32,
    pub space_id: String,
    pub worktree_path: String,
    pub worktree_name: Option<String>,
    pub project_id: Option<String>,
    pub agent: String,
    pub terminal_state: TerminalState,
    pub created_at_ms: i64,
    pub released_at_ms: Option<i64>,
    #[serde(default = "default_true")]
    pub owns_terminal: bool,
    #[serde(default)]
    pub retained: bool,
    #[serde(default)]
    pub abandoned_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub seq: i64,
    pub id: String,
    pub run_id: String,
    pub sender_role: SenderRole,
    pub sender_dispatch_id: Option<String>,
    pub recipient_role: RecipientRole,
    pub recipient_dispatch_id: Option<String>,
    pub msg_type: MessageType,
    pub body: String,
    pub reply_to_message_id: Option<String>,
    pub metadata: Option<serde_json::Value>,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckResult {
    pub delivery_id: Option<String>,
    pub messages: Vec<Message>,
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskResult {
    pub status: AskStatus,
    pub message_id: String,
    pub reply: Option<Message>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerDoneResult {
    pub dispatch: Dispatch,
    pub task: Task,
    pub message: Message,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStage {
    PreDispatch,
    PostCompletion,
}

impl GateStage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PreDispatch => "pre_dispatch",
            Self::PostCompletion => "post_completion",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "pre_dispatch" => Ok(Self::PreDispatch),
            "post_completion" => Ok(Self::PostCompletion),
            other => Err(OrchError::InvalidParams(format!(
                "invalid gate stage '{other}'; expected pre_dispatch or post_completion"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateStatus {
    Pending,
    Approved,
    Rejected,
    Cancelled,
}

impl GateStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "rejected" => Ok(Self::Rejected),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(OrchError::InvalidParams(format!(
                "invalid gate status '{other}'; expected pending, approved, rejected, or cancelled"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Gate {
    pub id: String,
    pub run_id: String,
    pub task_id: String,
    pub stage: GateStage,
    pub question: String,
    pub options: Vec<String>,
    pub status: GateStatus,
    pub resolution: Option<String>,
    pub resolved_by_pane_id: Option<u32>,
    pub superseded_by_dispatch_id: Option<String>,
    pub created_at_ms: i64,
    pub resolved_at_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveGateResult {
    pub gate: Gate,
    pub task: Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitGateResult {
    pub gate: Gate,
    pub timed_out: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run: Run,
    pub tasks: Vec<Task>,
    pub dispatches: Vec<Dispatch>,
    pub workers: Vec<Worker>,
    #[serde(default)]
    pub gates: Vec<Gate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRunInput {
    pub objective: String,
    pub coordinator_pane_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateTaskInput {
    pub run_id: String,
    pub title: String,
    pub spec: String,
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateTaskInput {
    pub task_id: String,
    pub status: TaskStatus,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateDispatchInput {
    pub task_id: String,
    pub parent_dispatch_id: Option<String>,
    pub retry_of_dispatch_id: Option<String>,
    pub lease_ttl_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettleDispatchInput {
    pub status: DispatchStatus,
    pub summary: Option<String>,
    pub files_modified: Vec<String>,
    pub report_path: Option<String>,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterWorkerInput {
    pub run_id: String,
    pub dispatch_id: String,
    pub parent_pane_id: Option<u32>,
    pub pane_id: u32,
    pub tab_id: u32,
    pub space_id: String,
    pub worktree_path: String,
    pub worktree_name: Option<String>,
    pub project_id: Option<String>,
    pub agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendMessageInput {
    pub run_id: String,
    pub sender_role: SenderRole,
    pub sender_dispatch_id: Option<String>,
    pub recipient_role: RecipientRole,
    pub recipient_dispatch_id: Option<String>,
    pub msg_type: MessageType,
    pub body: String,
    pub reply_to_message_id: Option<String>,
    pub metadata: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckMailboxInput {
    pub run_id: String,
    pub recipient_role: RecipientRole,
    pub recipient_dispatch_id: Option<String>,
    pub ack_delivery_id: Option<String>,
    pub types: Vec<MessageType>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskQuestionInput {
    pub run_id: String,
    pub sender_dispatch_id: String,
    pub caller_pane_id: Option<u32>,
    pub body: Option<String>,
    pub resume_message_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplyMessageInput {
    pub message_id: String,
    pub body: String,
    pub coordinator_pane_id: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerDoneInput {
    pub task_id: String,
    pub dispatch_id: String,
    pub caller_pane_id: Option<u32>,
    pub outcome: DispatchStatus,
    pub summary: String,
    pub files_modified: Vec<String>,
    pub report_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateGateInput {
    pub run_id: Option<String>,
    pub task_id: String,
    pub stage: GateStage,
    pub question: String,
    pub options: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListGatesInput {
    pub run_id: String,
    pub task_id: Option<String>,
    pub status: Option<GateStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerHeartbeatInput {
    pub dispatch_id: String,
    pub caller_pane_id: Option<u32>,
    pub phase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonWorkerInput {
    pub dispatch_id: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AbandonWorkerResult {
    pub worker: Worker,
    pub dispatch: Dispatch,
    pub task: Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpireLeaseResult {
    pub dispatch: Dispatch,
    pub task: Task,
    pub worker: Option<Worker>,
    pub message: Message,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveGateInput {
    pub gate_id: String,
    pub status: GateStatus,
    pub resolution: String,
    pub resolved_by_pane_id: Option<u32>,
}

pub(crate) fn validate_raw_non_empty_text(field: &str, raw: &str, max_bytes: usize) -> Result<String> {
    if raw.contains('\0') {
        return Err(OrchError::InvalidParams(format!(
            "{field} must not contain NUL bytes"
        )));
    }
    if raw.trim().is_empty() {
        return Err(OrchError::InvalidParams(format!(
            "{field} must not be empty"
        )));
    }
    if raw.len() > max_bytes {
        return Err(OrchError::InvalidParams(format!(
            "{field} exceeds {max_bytes} byte limit (got {} bytes)",
            raw.len()
        )));
    }
    Ok(raw.to_owned())
}

pub(crate) fn validate_bounded_text(field: &str, raw: &str, max_bytes: usize) -> Result<String> {
    if raw.contains('\0') {
        return Err(OrchError::InvalidParams(format!(
            "{field} must not contain NUL bytes"
        )));
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams(format!(
            "{field} must not be empty"
        )));
    }
    if trimmed.len() > max_bytes {
        return Err(OrchError::InvalidParams(format!(
            "{field} exceeds {max_bytes} byte limit (got {} bytes)",
            trimmed.len()
        )));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn validate_optional_bounded_text(
    field: &str,
    raw: Option<&str>,
    max_bytes: usize,
) -> Result<Option<String>> {
    match raw {
        Some(value) => validate_bounded_text(field, value, max_bytes).map(Some),
        None => Ok(None),
    }
}

pub(crate) fn u32_from_i64(field: &str, value: i64) -> rusqlite::Result<u32> {
    u32::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            format!("invalid {field} integer: {value}").into(),
        )
    })
}

pub(crate) fn u64_from_i64(field: &str, value: i64) -> rusqlite::Result<u64> {
    u64::try_from(value).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            format!("invalid {field} integer: {value}").into(),
        )
    })
}

pub(crate) fn positive_u64_from_i64(field: &str, value: i64) -> rusqlite::Result<u64> {
    let parsed = u64_from_i64(field, value)?;
    if parsed == 0 {
        return Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            format!("invalid {field} integer: must be > 0, got {value}").into(),
        ));
    }
    Ok(parsed)
}

pub(crate) fn bool_from_i64(field: &str, value: i64) -> rusqlite::Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Integer,
            format!("invalid {field} boolean integer: {other}").into(),
        )),
    }
}

pub(crate) fn compute_lease_expiry(now_ms: i64, ttl_ms: u64) -> Result<i64> {
    let ttl_i64 = i64::try_from(ttl_ms)
        .map_err(|_| OrchError::InvalidParams(format!("leaseTtlMs {ttl_ms} exceeds integer bounds")))?;
    now_ms
        .checked_add(ttl_i64)
        .ok_or_else(|| OrchError::InvalidParams("lease expiry timestamp overflow".into()))
}
