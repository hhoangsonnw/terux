use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use terax_control_protocol::{
    METHOD_ORCH_GATE_CREATE, METHOD_ORCH_GATE_LIST, METHOD_ORCH_GATE_RESOLVE,
    METHOD_ORCH_GATE_WAIT, METHOD_ORCH_MESSAGE_ASK, METHOD_ORCH_MESSAGE_CHECK,
    METHOD_ORCH_MESSAGE_REPLY, METHOD_ORCH_MESSAGE_SEND, METHOD_ORCH_RUN_CLOSE,
    METHOD_ORCH_RUN_CREATE, METHOD_ORCH_RUN_LIST, METHOD_ORCH_RUN_SHOW, METHOD_ORCH_TASK_CREATE,
    METHOD_ORCH_TASK_LIST, METHOD_ORCH_TASK_UPDATE, METHOD_ORCH_WORKER_DONE,
};
use terax_orchestration::{
    AskQuestionInput, CheckMailboxInput, CreateGateInput, CreateRunInput, CreateTaskInput,
    DispatchStatus, GateStage, GateStatus, ListGatesInput, MessageType, OrchError, OrchHub,
    RecipientRole, ReplyMessageInput, ResolveGateInput, Run, RunStatus, SendMessageInput,
    SenderRole, Store, TaskStatus, UpdateTaskInput, WorkerDoneInput,
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCreateParams {
    objective: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RunListParams {
    status: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct RunShowParams {
    run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RunCloseParams {
    run_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskCreateParams {
    run_id: Option<String>,
    title: String,
    spec: String,
    #[serde(default)]
    deps: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct TaskListParams {
    run_id: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TaskUpdateParams {
    task_id: String,
    status: String,
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageSendParams {
    run_id: Option<String>,
    to: String,
    #[serde(rename = "type")]
    msg_type: String,
    body: String,
    reply_to: Option<String>,
    metadata: Option<Value>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MessageCheckParams {
    run_id: Option<String>,
    dispatch_id: Option<String>,
    ack: Option<String>,
    types: Vec<String>,
    wait: Option<bool>,
    timeout_ms: Option<u64>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MessageAskParams {
    run_id: Option<String>,
    dispatch_id: Option<String>,
    body: Option<String>,
    resume_message_id: Option<String>,
    timeout_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MessageReplyParams {
    message_id: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkerDoneParams {
    task_id: String,
    dispatch_id: String,
    outcome: String,
    summary: String,
    #[serde(default)]
    files_modified: Vec<String>,
    report_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GateCreateParams {
    run_id: Option<String>,
    task_id: String,
    stage: Option<String>,
    question: String,
    #[serde(default)]
    options: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct GateListParams {
    run_id: Option<String>,
    task_id: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GateResolveParams {
    gate_id: String,
    outcome: Option<String>,
    status: Option<String>,
    resolution: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GateWaitParams {
    gate_id: String,
    wait: Option<bool>,
    timeout_ms: Option<u64>,
}

pub(crate) fn parse_params<T: DeserializeOwned>(raw: Value, allow_null: bool) -> Result<T, OrchError> {
    let normalized = if allow_null && raw.is_null() {
        json!({})
    } else {
        raw
    };
    serde_json::from_value(normalized)
        .map_err(|err| OrchError::InvalidParams(format!("invalid parameters: {err}")))
}

pub(crate) fn resolve_default_run_id(
    store: &Store,
    caller_pane_id: Option<u32>,
) -> Result<String, OrchError> {
    if let Some(pane_id) = caller_pane_id {
        if let Some(worker) = store.worker_active_for_pane(pane_id)? {
            return Ok(worker.run_id);
        }
        if let Some(run) = store.run_for_coordinator_pane(pane_id)? {
            return Ok(run.id);
        }
    }
    Err(OrchError::RunNotFound(
        "no open orchestration run for caller terminal; pass explicit runId".into(),
    ))
}

pub(crate) fn resolve_run_id(
    store: &Store,
    explicit: Option<&str>,
    caller_pane_id: Option<u32>,
) -> Result<String, OrchError> {
    match explicit {
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Err(OrchError::InvalidParams("runId must not be empty".into()));
            }
            Ok(trimmed.to_owned())
        }
        None => resolve_default_run_id(store, caller_pane_id),
    }
}

pub(crate) fn verify_strict_coordinator_caller(
    store: &Store,
    run: &Run,
    caller_pane_id: Option<u32>,
) -> Result<(), OrchError> {
    if let Some(pane) = caller_pane_id {
        if run.coordinator_pane_id != Some(pane) {
            if let Some(worker) = store.worker_active_for_pane(pane)? {
                return Err(OrchError::WrongTerminal(format!(
                    "worker pane {pane} (dispatch '{}') cannot perform coordinator mutation on run '{}'",
                    worker.dispatch_id, run.id
                )));
            }
            if store.worker_has_non_released_in_open_run(pane)? {
                return Err(OrchError::WrongTerminal(format!(
                    "worker pane {pane} cannot perform coordinator mutation on run '{}'",
                    run.id
                )));
            }
        }
    }
    if let Some(bound) = run.coordinator_pane_id {
        if caller_pane_id != Some(bound) {
            return Err(OrchError::WrongTerminal(format!(
                "run '{}' coordinator belongs to pane {bound}, got {:?}",
                run.id, caller_pane_id
            )));
        }
    }
    Ok(())
}

fn normalize_optional_run_id(raw: Option<&str>) -> Result<Option<&str>, OrchError> {
    match raw {
        Some(val) => {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                return Err(OrchError::InvalidParams("runId must not be empty".into()));
            }
            Ok(Some(trimmed))
        }
        None => Ok(None),
    }
}

fn is_bound_coordinator_pane(
    store: &Store,
    pane_id: u32,
    explicit_run: Option<&str>,
) -> Result<bool, OrchError> {
    match explicit_run {
        Some(rid) => Ok(store.run_get(rid)?.coordinator_pane_id == Some(pane_id)),
        None => Ok(store.run_for_coordinator_pane(pane_id)?.is_some()),
    }
}

pub(crate) fn dispatch_core(
    hub: &OrchHub,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    match method {
        METHOD_ORCH_RUN_CREATE => {
            let params: RunCreateParams = parse_params(raw_params, false)?;
            let run = hub.write(|store| {
                store.run_create(CreateRunInput {
                    objective: params.objective,
                    coordinator_pane_id: caller_pane_id,
                })
            })?;
            let run_id = run.id.clone();
            Ok((json!({ "run": run }), Some(run_id)))
        }
        METHOD_ORCH_RUN_LIST => {
            let params: RunListParams = parse_params(raw_params, true)?;
            let status = params.status.as_deref().map(RunStatus::parse).transpose()?;
            let runs = hub.read(|store| store.run_list(status))?;
            Ok((json!({ "runs": runs }), None))
        }
        METHOD_ORCH_RUN_SHOW => {
            let params: RunShowParams = parse_params(raw_params, true)?;
            let summary = hub.read(|store| {
                let run_id = resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?;
                store.run_show(&run_id)
            })?;
            let val = serde_json::to_value(summary)
                .map_err(|err| OrchError::Db(format!("serialize run summary: {err}")))?;
            Ok((val, None))
        }
        METHOD_ORCH_RUN_CLOSE => {
            let params: RunCloseParams = parse_params(raw_params, false)?;
            let run = hub.write(|store| {
                let existing = store.run_get(&params.run_id)?;
                verify_strict_coordinator_caller(store, &existing, caller_pane_id)?;
                store.run_close(&existing.id)
            })?;
            let run_id = run.id.clone();
            Ok((json!({ "run": run }), Some(run_id)))
        }
        METHOD_ORCH_TASK_CREATE => {
            let params: TaskCreateParams = parse_params(raw_params, false)?;
            let task = hub.write(|store| {
                let run_id = resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?;
                let run = store.run_get(&run_id)?;
                verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
                store.task_create(CreateTaskInput {
                    run_id: run.id,
                    title: params.title,
                    spec: params.spec,
                    deps: params.deps,
                })
            })?;
            let run_id = task.run_id.clone();
            Ok((json!({ "task": task }), Some(run_id)))
        }
        METHOD_ORCH_TASK_LIST => {
            let params: TaskListParams = parse_params(raw_params, true)?;
            let status = params.status.as_deref().map(TaskStatus::parse).transpose()?;
            let tasks = hub.read(|store| {
                let run_id = resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?;
                store.task_list(&run_id, status)
            })?;
            Ok((json!({ "tasks": tasks }), None))
        }
        METHOD_ORCH_TASK_UPDATE => {
            let params: TaskUpdateParams = parse_params(raw_params, false)?;
            let status = TaskStatus::parse(&params.status)?;
            let task = hub.write(|store| {
                let existing_task = store.task_get(&params.task_id)?;
                let run = store.run_get(&existing_task.run_id)?;
                verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
                store.task_update(UpdateTaskInput {
                    task_id: params.task_id,
                    status,
                    note: params.note,
                })
            })?;
            let run_id = task.run_id.clone();
            Ok((json!({ "task": task }), Some(run_id)))
        }
        METHOD_ORCH_MESSAGE_SEND => handle_send(hub, raw_params, caller_pane_id),
        METHOD_ORCH_MESSAGE_CHECK => handle_check(hub, raw_params, caller_pane_id),
        METHOD_ORCH_MESSAGE_ASK => handle_ask(hub, raw_params, caller_pane_id),
        METHOD_ORCH_MESSAGE_REPLY => {
            let params: MessageReplyParams = parse_params(raw_params, false)?;
            let message = hub.write(|store| {
                let orig = store.message_get(&params.message_id)?;
                let run = store.run_get(&orig.run_id)?;
                verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
                store.message_reply(ReplyMessageInput {
                    message_id: params.message_id,
                    body: params.body,
                    coordinator_pane_id: caller_pane_id,
                })
            })?;
            let run_id = message.run_id.clone();
            Ok((json!({ "message": message }), Some(run_id)))
        }
        METHOD_ORCH_WORKER_DONE => handle_worker_done(hub, raw_params, caller_pane_id),
        METHOD_ORCH_GATE_CREATE => handle_gate_create(hub, raw_params, caller_pane_id),
        METHOD_ORCH_GATE_LIST => handle_gate_list(hub, raw_params, caller_pane_id),
        METHOD_ORCH_GATE_RESOLVE => handle_gate_resolve(hub, raw_params, caller_pane_id),
        METHOD_ORCH_GATE_WAIT => handle_gate_wait(hub, raw_params),
        other => Err(OrchError::InvalidParams(format!(
            "unsupported orchestration method '{other}'"
        ))),
    }
}

fn handle_send(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: MessageSendParams = parse_params(raw_params, false)?;
    let msg_type = MessageType::parse(&params.msg_type)?;
    let to_trimmed = params.to.trim();
    if to_trimmed.is_empty() {
        return Err(OrchError::InvalidParams(
            "recipient 'to' must not be empty".into(),
        ));
    }
    let (recipient_role, recipient_dispatch_id) = if to_trimmed.eq_ignore_ascii_case("coordinator")
    {
        (RecipientRole::Coordinator, None)
    } else {
        (RecipientRole::Worker, Some(to_trimmed.to_owned()))
    };

    let message = hub.write(|store| {
        let explicit_run = normalize_optional_run_id(params.run_id.as_deref())?;
        let (sender_role, sender_dispatch_id, run_id) = match caller_pane_id {
            Some(pane) => match store.worker_active_for_pane(pane)? {
                Some(worker) if explicit_run.is_none_or(|r| r == worker.run_id) => {
                    (SenderRole::Worker, Some(worker.dispatch_id), worker.run_id)
                }
                _ => {
                    if !is_bound_coordinator_pane(store, pane, explicit_run)? {
                        store.check_caller_pane_not_fenced(pane, explicit_run)?;
                    }
                    let run_id = resolve_run_id(store, explicit_run, caller_pane_id)?;
                    (SenderRole::Coordinator, None, run_id)
                }
            },
            None => {
                let run_id = resolve_run_id(store, explicit_run, caller_pane_id)?;
                (SenderRole::Coordinator, None, run_id)
            }
        };
        if sender_role == SenderRole::Coordinator {
            let run = store.run_get(&run_id)?;
            verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
        } else if matches!(msg_type, MessageType::Reply | MessageType::WorkerDone) {
            return Err(OrchError::WrongTerminal(format!(
                "worker cannot send '{}' messages via message.send",
                msg_type.as_str()
            )));
        }
        store.message_send(SendMessageInput {
            run_id,
            sender_role,
            sender_dispatch_id,
            recipient_role,
            recipient_dispatch_id,
            msg_type,
            body: params.body,
            reply_to_message_id: params.reply_to,
            metadata: params.metadata,
        })
    })?;
    let run_id = message.run_id.clone();
    Ok((json!({ "message": message }), Some(run_id)))
}

fn handle_check(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: MessageCheckParams = parse_params(raw_params, true)?;
    let mut types = Vec::with_capacity(params.types.len());
    for raw in &params.types {
        types.push(MessageType::parse(raw)?);
    }

    let (run_id, recipient_role, recipient_dispatch_id) = hub.read(|store| {
        if let Some(ref raw_dsp) = params.dispatch_id {
            let dsp_id = raw_dsp.trim();
            if dsp_id.is_empty() {
                return Err(OrchError::InvalidParams(
                    "dispatchId must not be empty".into(),
                ));
            }
            let dispatch = store.dispatch_get(dsp_id)?;
            if let Some(ref explicit_run) = params.run_id {
                if explicit_run.trim() != dispatch.run_id {
                    return Err(OrchError::InvalidParams(format!(
                        "dispatch '{}' belongs to run '{}', not '{}'",
                        dispatch.id,
                        dispatch.run_id,
                        explicit_run.trim()
                    )));
                }
            }
            if let Ok(worker) = store.worker_get_by_dispatch(&dispatch.id) {
                if caller_pane_id != Some(worker.pane_id) {
                    return Err(OrchError::WrongTerminal(format!(
                        "dispatch '{}' belongs to pane {}, got {:?}",
                        dispatch.id, worker.pane_id, caller_pane_id
                    )));
                }
            }
            return Ok((dispatch.run_id, RecipientRole::Worker, Some(dispatch.id)));
        }

        let explicit_run = normalize_optional_run_id(params.run_id.as_deref())?;
        if let Some(pane) = caller_pane_id {
            if let Some(worker) = store.worker_active_for_pane(pane)? {
                if explicit_run.is_none_or(|r| r == worker.run_id) {
                    return Ok((
                        worker.run_id,
                        RecipientRole::Worker,
                        Some(worker.dispatch_id),
                    ));
                }
            }
            if !is_bound_coordinator_pane(store, pane, explicit_run)? {
                store.check_caller_pane_not_fenced(pane, explicit_run)?;
            }
        }

        let run_id = resolve_run_id(store, explicit_run, caller_pane_id)?;
        let run = store.run_get(&run_id)?;
        verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
        Ok((run.id, RecipientRole::Coordinator, None))
    })?;

    let had_ack = params.ack.is_some();
    let result = hub.check_blocking(
        CheckMailboxInput {
            run_id: run_id.clone(),
            recipient_role,
            recipient_dispatch_id,
            ack_delivery_id: params.ack,
            types,
        },
        params.wait.unwrap_or(false),
        params.timeout_ms.unwrap_or(30_000),
    )?;
    let changed = if had_ack || result.delivery_id.is_some() {
        Some(run_id)
    } else {
        None
    };
    let val = serde_json::to_value(result)
        .map_err(|err| OrchError::Db(format!("serialize check result: {err}")))?;
    Ok((val, changed))
}

fn handle_ask(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: MessageAskParams = parse_params(raw_params, false)?;
    let (run_id, sender_dispatch_id) = hub.read(|store| {
        if let Some(ref raw_dsp) = params.dispatch_id {
            let dsp_id = raw_dsp.trim();
            if dsp_id.is_empty() {
                return Err(OrchError::InvalidParams(
                    "dispatchId must not be empty".into(),
                ));
            }
            let dispatch = store.dispatch_get(dsp_id)?;
            if let Some(ref explicit_run) = params.run_id {
                if explicit_run.trim() != dispatch.run_id {
                    return Err(OrchError::InvalidParams(format!(
                        "dispatch '{}' belongs to run '{}', not '{}'",
                        dispatch.id,
                        dispatch.run_id,
                        explicit_run.trim()
                    )));
                }
            }
            return Ok((dispatch.run_id, dispatch.id));
        }

        let explicit_run = normalize_optional_run_id(params.run_id.as_deref())?;
        if let Some(pane) = caller_pane_id {
            if let Some(worker) = store.worker_active_for_pane(pane)? {
                if let Some(rid) = explicit_run {
                    if rid != worker.run_id {
                        store.check_caller_pane_not_fenced(pane, Some(rid))?;
                        return Err(OrchError::WrongTerminal(format!(
                            "caller terminal belongs to run '{}', not '{rid}'",
                            worker.run_id
                        )));
                    }
                }
                return Ok((worker.run_id, worker.dispatch_id));
            }
            store.check_caller_pane_not_fenced(pane, explicit_run)?;
        }
        Err(OrchError::WrongTerminal(
            "ask requires an active worker terminal or explicit dispatchId".into(),
        ))
    })?;

    let result = hub.ask_blocking(
        AskQuestionInput {
            run_id: run_id.clone(),
            sender_dispatch_id,
            caller_pane_id,
            body: params.body,
            resume_message_id: params.resume_message_id,
        },
        params.timeout_ms.unwrap_or(30_000),
    )?;
    let val = serde_json::to_value(result)
        .map_err(|err| OrchError::Db(format!("serialize ask result: {err}")))?;
    Ok((val, Some(run_id)))
}

fn handle_worker_done(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: WorkerDoneParams = parse_params(raw_params, false)?;
    let outcome = match params.outcome.trim() {
        "succeeded" => DispatchStatus::Succeeded,
        "failed" => DispatchStatus::Failed,
        other => {
            return Err(OrchError::InvalidParams(format!(
                "invalid worker-done outcome '{other}'; expected 'succeeded' or 'failed'"
            )));
        }
    };
    let done = hub.write(|store| {
        store.worker_done(WorkerDoneInput {
            task_id: params.task_id,
            dispatch_id: params.dispatch_id,
            caller_pane_id,
            outcome,
            summary: params.summary,
            files_modified: params.files_modified,
            report_path: params.report_path,
        })
    })?;
    let run_id = done.dispatch.run_id.clone();
    Ok((
        json!({
            "dispatch": done.dispatch,
            "task": done.task,
            "message": done.message,
        }),
        Some(run_id),
    ))
}

fn handle_gate_create(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: GateCreateParams = parse_params(raw_params, false)?;
    let stage = match params.stage.as_deref() {
        Some(raw) => GateStage::parse(raw)?,
        None => GateStage::PreDispatch,
    };
    let gate = hub.write(|store| {
        let task = store.task_get(&params.task_id)?;
        let run = store.run_get(&task.run_id)?;
        verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
        store.gate_create(CreateGateInput {
            run_id: params.run_id,
            task_id: params.task_id,
            stage,
            question: params.question,
            options: params.options,
        })
    })?;
    let run_id = gate.run_id.clone();
    Ok((json!({ "gate": gate }), Some(run_id)))
}

fn handle_gate_list(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: GateListParams = parse_params(raw_params, true)?;
    let status = params.status.as_deref().map(GateStatus::parse).transpose()?;
    let gates = hub.read(|store| {
        let run_id = if params.run_id.is_some() {
            resolve_run_id(store, params.run_id.as_deref(), caller_pane_id)?
        } else if let Some(ref raw_tid) = params.task_id {
            store.task_get(raw_tid)?.run_id
        } else {
            resolve_default_run_id(store, caller_pane_id)?
        };
        store.gate_list(ListGatesInput {
            run_id,
            task_id: params.task_id,
            status,
        })
    })?;
    Ok((json!({ "gates": gates }), None))
}

fn handle_gate_resolve(
    hub: &OrchHub,
    raw_params: Value,
    caller_pane_id: Option<u32>,
) -> Result<(Value, Option<String>), OrchError> {
    let params: GateResolveParams = parse_params(raw_params, false)?;
    let raw_target = match (params.outcome.as_deref(), params.status.as_deref()) {
        (Some(o), Some(s)) if o.trim() != s.trim() => {
            return Err(OrchError::InvalidParams(
                "conflicting 'outcome' and 'status' parameters".into(),
            ));
        }
        (Some(o), _) => o,
        (None, Some(s)) => s,
        (None, None) => "approved",
    };
    let status = GateStatus::parse(raw_target)?;
    if status == GateStatus::Pending {
        return Err(OrchError::InvalidParams(
            "gate resolution outcome must be approved, rejected, or cancelled".into(),
        ));
    }
    let resolved = hub.write(|store| {
        let existing = store.gate_get(&params.gate_id)?;
        let run = store.run_get(&existing.run_id)?;
        verify_strict_coordinator_caller(store, &run, caller_pane_id)?;
        store.gate_resolve(ResolveGateInput {
            gate_id: existing.id,
            status,
            resolution: params.resolution,
            resolved_by_pane_id: caller_pane_id,
        })
    })?;
    let run_id = resolved.gate.run_id.clone();
    Ok((
        json!({
            "gate": resolved.gate,
            "task": resolved.task,
        }),
        Some(run_id),
    ))
}

fn handle_gate_wait(hub: &OrchHub, raw_params: Value) -> Result<(Value, Option<String>), OrchError> {
    let params: GateWaitParams = parse_params(raw_params, false)?;
    let result = hub.gate_wait_blocking(
        &params.gate_id,
        params.wait.unwrap_or(true),
        params.timeout_ms.unwrap_or(30_000),
    )?;
    let val = serde_json::to_value(result)
        .map_err(|err| OrchError::Db(format!("serialize gate wait result: {err}")))?;
    Ok((val, None))
}

pub(crate) fn dispatch_core_with_host(
    hub: &OrchHub,
    host: &dyn super::worker_ops::WorkerHost,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
    on_changed: impl FnMut(&str),
) -> Result<Value, OrchError> {
    dispatch_core_with_host_at(
        hub,
        host,
        method,
        raw_params,
        caller_pane_id,
        terax_orchestration::ids::now_ms(),
        on_changed,
    )
}

pub(crate) fn dispatch_core_with_host_at(
    hub: &OrchHub,
    host: &dyn super::worker_ops::WorkerHost,
    method: &str,
    raw_params: Value,
    caller_pane_id: Option<u32>,
    now_ms: i64,
    mut on_changed: impl FnMut(&str),
) -> Result<Value, OrchError> {
    let mut emitted = Vec::new();
    if matches!(method, METHOD_ORCH_RUN_SHOW | METHOD_ORCH_MESSAGE_CHECK) {
        let expired = super::worker_ops::sweep_leases_at(hub, host, now_ms)?;
        for run_id in expired {
            on_changed(&run_id);
            if !emitted.contains(&run_id) {
                emitted.push(run_id);
            }
        }
    }
    let (val, changed) = dispatch_core(hub, method, raw_params, caller_pane_id)?;
    if let Some(run_id) = changed {
        if !emitted.contains(&run_id) {
            on_changed(&run_id);
        }
    }
    Ok(val)
}
