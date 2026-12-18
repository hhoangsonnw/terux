use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};
use terax_orchestration::{OrchError, OrchHub};

pub mod handlers;
pub mod launcher;
#[cfg(test)]
mod tests;
pub mod worker_ops;

pub const ORCHESTRATION_CHANGED_EVENT: &str = "terax:orchestration-changed";

#[derive(Clone, Default)]
pub struct OrchestrationService {
    hub: Arc<Mutex<Option<Arc<OrchHub>>>>,
}

impl OrchestrationService {
    pub fn db_path(app: &AppHandle) -> Result<PathBuf, OrchError> {
        app.path()
            .app_data_dir()
            .map(|dir| dir.join("orchestration.sqlite3"))
            .map_err(|err| OrchError::Db(format!("resolve app data directory: {err}")))
    }

    pub fn hub(&self, app: &AppHandle) -> Result<Arc<OrchHub>, OrchError> {
        let mut guard = self.hub.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(existing) = guard.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let path = Self::db_path(app)?;
        let opened = Arc::new(OrchHub::open(path)?);
        *guard = Some(Arc::clone(&opened));
        Ok(opened)
    }

    #[allow(dead_code)]
    pub fn hub_if_initialized(&self) -> Option<Arc<OrchHub>> {
        self.hub
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
    }

    pub fn emit_changed(app: &AppHandle, run_id: &str) {
        if let Err(err) = app.emit(ORCHESTRATION_CHANGED_EVENT, json!({ "runId": run_id })) {
            log::debug!("emit orchestration changed event failed: {err}");
        }
    }
}

pub(crate) fn dispatch_core_for_app(
    app: &AppHandle,
    method: &str,
    params: Value,
    caller_pane_id: Option<u32>,
) -> Result<Value, OrchError> {
    let service = app
        .try_state::<OrchestrationService>()
        .ok_or_else(|| OrchError::Db("orchestration service is unavailable".into()))?;
    let hub = service.hub(app)?;
    let (value, changed_run_id) =
        handlers::dispatch_core(&hub, method, params, caller_pane_id)?;
    if let Some(run_id) = changed_run_id {
        OrchestrationService::emit_changed(app, &run_id);
    }
    Ok(value)
}

pub(crate) fn dispatch_worker_for_app(
    app: &AppHandle,
    method: &str,
    params: Value,
    caller_pane_id: Option<u32>,
) -> Result<Value, OrchError> {
    let service = app
        .try_state::<OrchestrationService>()
        .ok_or_else(|| OrchError::Db("orchestration service is unavailable".into()))?;
    let hub = service.hub(app)?;
    let host = worker_ops::TauriWorkerHost(app);
    let (value, changed_run_id) =
        worker_ops::dispatch_worker(&hub, &host, method, params, caller_pane_id)?;
    if let Some(run_id) = changed_run_id {
        OrchestrationService::emit_changed(app, &run_id);
    }
    Ok(value)
}
