use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager};
use terax_control_protocol::METHOD_ORCH_WORKER_START;
use terax_orchestration::{OrchError, OrchHub};

pub mod handlers;
pub mod launcher;
#[cfg(test)]
mod tests;
pub mod tree;
pub mod worker_ops;

pub const ORCHESTRATION_CHANGED_EVENT: &str = "terax:orchestration-changed";

#[derive(Clone, Default)]
pub struct OrchestrationService {
    hub: Arc<Mutex<Option<Arc<OrchHub>>>>,
    sweeper_active: Arc<AtomicBool>,
}

struct SweeperResetGuard {
    active: Arc<AtomicBool>,
    armed: bool,
}

impl SweeperResetGuard {
    fn new(active: Arc<AtomicBool>) -> Self {
        Self {
            active,
            armed: true,
        }
    }

    fn arm(&mut self) {
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for SweeperResetGuard {
    fn drop(&mut self) {
        if self.armed {
            self.active.store(false, Ordering::SeqCst);
        }
    }
}

pub(crate) async fn run_lease_sweeper_loop_with_recheck<Tick, Fut, Recheck, RFut, Emit>(
    hub: Arc<OrchHub>,
    sweeper_active: Arc<AtomicBool>,
    interval: Duration,
    mut tick_fn: Tick,
    mut recheck_fn: Recheck,
    mut on_expired_run: Emit,
) where
    Tick: FnMut(Arc<OrchHub>) -> Fut,
    Fut: Future<Output = Result<(Vec<String>, bool), OrchError>>,
    Recheck: FnMut(Arc<OrchHub>) -> RFut,
    RFut: Future<Output = Result<bool, OrchError>>,
    Emit: FnMut(&str),
{
    let mut guard = SweeperResetGuard::new(Arc::clone(&sweeper_active));
    loop {
        tokio::time::sleep(interval).await;
        let (expired_runs, has_remaining) = match tick_fn(Arc::clone(&hub)).await {
            Ok(outcome) => outcome,
            Err(err) => {
                log::warn!("orchestration lease sweep failed: {err}");
                guard.disarm();
                sweeper_active.store(false, Ordering::SeqCst);
                break;
            }
        };
        for run_id in &expired_runs {
            on_expired_run(run_id);
        }
        if !has_remaining {
            // Disarm RAII reset guard synchronously before releasing sweeper_active so
            // cancellation during recheck_fn cannot overwrite a newly spawned sweeper.
            guard.disarm();
            sweeper_active.store(false, Ordering::SeqCst);
            let rearmed = match recheck_fn(Arc::clone(&hub)).await {
                Ok(true) => sweeper_active
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_ok(),
                Ok(false) => false,
                Err(err) => {
                    log::warn!("orchestration lease recheck failed: {err}");
                    false
                }
            };
            if rearmed {
                guard.arm();
                continue;
            }
            break;
        }
    }
}

#[cfg(test)]
pub(crate) async fn run_lease_sweeper_loop<Tick, Fut, Emit>(
    hub: Arc<OrchHub>,
    sweeper_active: Arc<AtomicBool>,
    interval: Duration,
    tick_fn: Tick,
    on_expired_run: Emit,
) where
    Tick: FnMut(Arc<OrchHub>) -> Fut,
    Fut: Future<Output = Result<(Vec<String>, bool), OrchError>>,
    Emit: FnMut(&str),
{
    run_lease_sweeper_loop_with_recheck(
        hub,
        sweeper_active,
        interval,
        tick_fn,
        |h| async move { h.read(|store| Ok(!store.list_active_leased_dispatches()?.is_empty())) },
        on_expired_run,
    )
    .await;
}

impl OrchestrationService {
    pub fn db_path(app: &AppHandle) -> Result<PathBuf, OrchError> {
        app.path()
            .app_data_dir()
            .map(|dir| dir.join("orchestration.sqlite3"))
            .map_err(|err| OrchError::Db(format!("resolve app data directory: {err}")))
    }

    pub fn hub(&self, app: &AppHandle) -> Result<Arc<OrchHub>, OrchError> {
        let (hub, newly_opened) = {
            let mut guard = self.hub.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(existing) = guard.as_ref() {
                (Arc::clone(existing), false)
            } else {
                let path = Self::db_path(app)?;
                let opened = Arc::new(OrchHub::open(path)?);
                *guard = Some(Arc::clone(&opened));
                (opened, true)
            }
        };
        if newly_opened {
            self.ensure_lease_sweeper(app, &hub);
        }
        Ok(hub)
    }

    pub fn hub_if_initialized(&self) -> Option<Arc<OrchHub>> {
        self.hub
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(Arc::clone)
    }

    pub fn ensure_lease_sweeper(&self, app: &AppHandle, hub: &Arc<OrchHub>) {
        let has_leases = hub
            .read(|store| Ok(!store.list_active_leased_dispatches()?.is_empty()))
            .unwrap_or(false);
        if !has_leases {
            return;
        }
        if self
            .sweeper_active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }

        let tick_app = app.clone();
        let emit_app = app.clone();
        let hub_handle = Arc::clone(hub);
        let sweeper_active = Arc::clone(&self.sweeper_active);
        let interval = Duration::from_millis(worker_ops::LEASE_SWEEP_INTERVAL_MS);

        tauri::async_runtime::spawn(async move {
            run_lease_sweeper_loop_with_recheck(
                hub_handle,
                sweeper_active,
                interval,
                move |h| {
                    let app_for_tick = tick_app.clone();
                    async move {
                        tauri::async_runtime::spawn_blocking(move || {
                            let host = worker_ops::TauriWorkerHost(&app_for_tick);
                            let expired = worker_ops::sweep_leases(&h, &host)?;
                            let remaining =
                                h.read(|s| Ok(!s.list_active_leased_dispatches()?.is_empty()))?;
                            Ok((expired, remaining))
                        })
                        .await
                        .map_err(|err| OrchError::Db(format!("lease sweep task join: {err}")))?
                    }
                },
                |h| async move {
                    tauri::async_runtime::spawn_blocking(move || {
                        h.read(|s| Ok(!s.list_active_leased_dispatches()?.is_empty()))
                    })
                    .await
                    .map_err(|err| OrchError::Db(format!("lease recheck task join: {err}")))?
                },
                move |run_id| OrchestrationService::emit_changed(&emit_app, run_id),
            )
            .await;
        });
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
    let host = worker_ops::TauriWorkerHost(app);
    handlers::dispatch_core_with_host(&hub, &host, method, params, caller_pane_id, |run_id| {
        OrchestrationService::emit_changed(app, run_id);
    })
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
    let value =
        worker_ops::dispatch_worker_with_events(&hub, &host, method, params, caller_pane_id, |run_id| {
            OrchestrationService::emit_changed(app, run_id);
        })?;
    if method == METHOD_ORCH_WORKER_START {
        service.ensure_lease_sweeper(app, &hub);
    }
    Ok(value)
}
