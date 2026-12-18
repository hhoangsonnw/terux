use serde::{Deserialize, Serialize};

use crate::error::{OrchError, Result};

pub const MAX_OBJECTIVE_BYTES: usize = 4_096;
pub const MAX_TITLE_BYTES: usize = 256;
pub const MAX_SPEC_BYTES: usize = 65_536;
pub const MAX_NOTE_BYTES: usize = 4_096;
pub const MAX_SUMMARY_BYTES: usize = 8_192;
pub const MAX_REPORT_PATH_BYTES: usize = 4_096;
pub const MAX_WORKER_DEPTH: u32 = 3;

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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run: Run,
    pub tasks: Vec<Task>,
    pub dispatches: Vec<Dispatch>,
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateDispatchInput {
    pub task_id: String,
    pub parent_dispatch_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SettleDispatchInput {
    pub status: DispatchStatus,
    pub summary: Option<String>,
    pub files_modified: Vec<String>,
    pub report_path: Option<String>,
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
