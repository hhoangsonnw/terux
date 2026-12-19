use std::fmt;

pub type Result<T> = std::result::Result<T, OrchError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchError {
    InvalidParams(String),
    SchemaTooNew { found: i32, supported: i32 },
    RunNotFound(String),
    RunClosed(String),
    TaskNotFound(String),
    DependencyNotFound(String),
    DependenciesPending(String),
    InvalidTransition(String),
    DispatchNotFound(String),
    DispatchActive(String),
    DispatchNotSettled(String),
    AlreadySettled(String),
    WorkerNotFound(String),
    MessageNotFound(String),
    DeliveryNotFound(String),
    GateNotFound(String),
    GatePending(String),
    GateRejected(String),
    ConsumerFenced(String),
    WrongTerminal(String),
    DepthExceeded { max: u32 },
    RetryLimitExceeded { max: u32 },
    TooManyWaiters { max: usize },
    UnsupportedAgent(String),
    WorkerStartFailed(String),
    Db(String),
}

impl OrchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidParams(_) => "invalid_params",
            Self::SchemaTooNew { .. } => "schema_too_new",
            Self::RunNotFound(_) => "run_not_found",
            Self::RunClosed(_) => "run_closed",
            Self::TaskNotFound(_) => "task_not_found",
            Self::DependencyNotFound(_) => "dependency_not_found",
            Self::DependenciesPending(_) => "dependencies_pending",
            Self::InvalidTransition(_) => "invalid_transition",
            Self::DispatchNotFound(_) => "dispatch_not_found",
            Self::DispatchActive(_) => "dispatch_active",
            Self::DispatchNotSettled(_) => "dispatch_not_settled",
            Self::AlreadySettled(_) => "already_settled",
            Self::WorkerNotFound(_) => "worker_not_found",
            Self::MessageNotFound(_) => "message_not_found",
            Self::DeliveryNotFound(_) => "delivery_not_found",
            Self::GateNotFound(_) => "gate_not_found",
            Self::GatePending(_) => "gate_pending",
            Self::GateRejected(_) => "gate_rejected",
            Self::ConsumerFenced(_) => "consumer_fenced",
            Self::WrongTerminal(_) => "wrong_terminal",
            Self::DepthExceeded { .. } => "depth_exceeded",
            Self::RetryLimitExceeded { .. } => "retry_limit_exceeded",
            Self::TooManyWaiters { .. } => "too_many_waiters",
            Self::UnsupportedAgent(_) => "unsupported_agent",
            Self::WorkerStartFailed(_) => "worker_start_failed",
            Self::Db(_) => "db_error",
        }
    }
}

impl fmt::Display for OrchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(msg)
            | Self::RunNotFound(msg)
            | Self::RunClosed(msg)
            | Self::TaskNotFound(msg)
            | Self::DependencyNotFound(msg)
            | Self::DependenciesPending(msg)
            | Self::InvalidTransition(msg)
            | Self::DispatchNotFound(msg)
            | Self::DispatchActive(msg)
            | Self::DispatchNotSettled(msg)
            | Self::AlreadySettled(msg)
            | Self::WorkerNotFound(msg)
            | Self::MessageNotFound(msg)
            | Self::DeliveryNotFound(msg)
            | Self::GateNotFound(msg)
            | Self::GatePending(msg)
            | Self::GateRejected(msg)
            | Self::ConsumerFenced(msg)
            | Self::WrongTerminal(msg)
            | Self::UnsupportedAgent(msg)
            | Self::WorkerStartFailed(msg)
            | Self::Db(msg) => f.write_str(msg),
            Self::SchemaTooNew { found, supported } => write!(
                f,
                "orchestration database schema version {found} is newer than supported version {supported}; upgrade Terux"
            ),
            Self::DepthExceeded { max } => {
                write!(f, "worker nesting depth exceeds maximum of {max}")
            }
            Self::RetryLimitExceeded { max } => {
                write!(f, "task retry limit ({max} attempts) exceeded")
            }
            Self::TooManyWaiters { max } => {
                write!(f, "maximum concurrent orchestration waiters ({max}) reached")
            }
        }
    }
}

impl std::error::Error for OrchError {}

impl From<rusqlite::Error> for OrchError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Db(error.to_string())
    }
}
