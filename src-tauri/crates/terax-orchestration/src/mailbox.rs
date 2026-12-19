use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params, params_from_iter};
use serde_json::json;

use crate::Store;
use crate::dispatches::{
    check_dispatch_not_fenced_in_conn, get_dispatch_in_conn, refresh_dispatch_lease_in_tx,
    settle_dispatch_in_tx,
};
use crate::error::{OrchError, Result};
use crate::ids::{new_delivery_id, new_message_id, now_ms};
use crate::model::{
    AskQuestionInput, CheckMailboxInput, CheckResult, DispatchStatus, MAX_DELIVERY_BATCH,
    MAX_MESSAGE_BODY_BYTES, MAX_SUMMARY_BYTES, Message, MessageType, RecipientRole,
    ReplyMessageInput, SendMessageInput, SenderRole, SettleDispatchInput, TaskStatus,
    WorkerDoneInput, WorkerDoneResult, validate_bounded_text, validate_raw_non_empty_text,
};
use crate::runs::{get_run_in_conn, require_open_run_in_conn};
use crate::workers::verify_worker_pane_in_conn;

fn row_to_message(row: &Row<'_>) -> rusqlite::Result<Message> {
    let sender_raw: String = row.get(3)?;
    let sender_role = SenderRole::parse(&sender_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let recipient_raw: String = row.get(5)?;
    let recipient_role = RecipientRole::parse(&recipient_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(5, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let type_raw: String = row.get(7)?;
    let msg_type = MessageType::parse(&type_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(err))
    })?;
    let meta_raw: Option<String> = row.get(10)?;
    let metadata = match meta_raw {
        Some(raw) => Some(serde_json::from_str::<serde_json::Value>(&raw).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(10, rusqlite::types::Type::Text, Box::new(err))
        })?),
        None => None,
    };

    Ok(Message {
        seq: row.get(0)?,
        id: row.get(1)?,
        run_id: row.get(2)?,
        sender_role,
        sender_dispatch_id: row.get(4)?,
        recipient_role,
        recipient_dispatch_id: row.get(6)?,
        msg_type,
        body: row.get(8)?,
        reply_to_message_id: row.get(9)?,
        metadata,
        created_at_ms: row.get(11)?,
    })
}

fn get_message_by_id_in_conn(conn: &Connection, message_id: &str) -> Result<Message> {
    let trimmed = message_id.trim();
    if trimmed.is_empty() {
        return Err(OrchError::InvalidParams(
            "messageId must not be empty".into(),
        ));
    }
    conn.query_row(
        "SELECT seq, id, run_id, sender_role, sender_dispatch_id, recipient_role,
                recipient_dispatch_id, msg_type, body, reply_to_message_id, metadata_json,
                created_at_ms
         FROM messages WHERE id = ?1",
        [trimmed],
        row_to_message,
    )
    .optional()?
    .ok_or_else(|| OrchError::MessageNotFound(format!("message '{trimmed}' was not found")))
}

fn validate_sender_endpoint(
    conn: &Connection,
    run_id: &str,
    role: SenderRole,
    dispatch_id: Option<&str>,
) -> Result<Option<String>> {
    match role {
        SenderRole::Worker => {
            let raw = dispatch_id.ok_or_else(|| {
                OrchError::InvalidParams("worker sender requires senderDispatchId".into())
            })?;
            let dispatch = get_dispatch_in_conn(conn, raw)?;
            if dispatch.run_id != run_id {
                return Err(OrchError::InvalidParams(format!(
                    "sender dispatch '{}' belongs to run '{}', expected '{run_id}'",
                    dispatch.id, dispatch.run_id
                )));
            }
            Ok(Some(dispatch.id))
        }
        SenderRole::Coordinator | SenderRole::System => {
            if dispatch_id.is_some() {
                return Err(OrchError::InvalidParams(format!(
                    "{} sender must not specify senderDispatchId",
                    role.as_str()
                )));
            }
            Ok(None)
        }
    }
}

fn validate_recipient_endpoint(
    conn: &Connection,
    run_id: &str,
    role: RecipientRole,
    dispatch_id: Option<&str>,
) -> Result<Option<String>> {
    match role {
        RecipientRole::Worker => {
            let raw = dispatch_id.ok_or_else(|| {
                OrchError::InvalidParams("worker recipient requires recipientDispatchId".into())
            })?;
            let dispatch = get_dispatch_in_conn(conn, raw)?;
            if dispatch.run_id != run_id {
                return Err(OrchError::InvalidParams(format!(
                    "recipient dispatch '{}' belongs to run '{}', expected '{run_id}'",
                    dispatch.id, dispatch.run_id
                )));
            }
            Ok(Some(dispatch.id))
        }
        RecipientRole::Coordinator => {
            if dispatch_id.is_some() {
                return Err(OrchError::InvalidParams(
                    "coordinator recipient must not specify recipientDispatchId".into(),
                ));
            }
            Ok(None)
        }
    }
}

pub(crate) struct InsertMessageParams<'a> {
    pub(crate) run_id: &'a str,
    pub(crate) sender_role: SenderRole,
    pub(crate) sender_dispatch_id: Option<&'a str>,
    pub(crate) recipient_role: RecipientRole,
    pub(crate) recipient_dispatch_id: Option<&'a str>,
    pub(crate) msg_type: MessageType,
    pub(crate) body: String,
    pub(crate) reply_to_message_id: Option<String>,
    pub(crate) metadata: Option<serde_json::Value>,
    pub(crate) now: i64,
}

pub(crate) fn insert_message_in_tx(
    tx: &Transaction<'_>,
    params_in: InsertMessageParams<'_>,
) -> Result<Message> {
    let id = new_message_id()?;
    let metadata_json = params_in
        .metadata
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|err| OrchError::Db(format!("serialize message metadata: {err}")))?;

    tx.execute(
        "INSERT INTO messages (
            id, run_id, sender_role, sender_dispatch_id, recipient_role,
            recipient_dispatch_id, msg_type, body, reply_to_message_id, metadata_json,
            created_at_ms
         )
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            id,
            params_in.run_id,
            params_in.sender_role.as_str(),
            params_in.sender_dispatch_id,
            params_in.recipient_role.as_str(),
            params_in.recipient_dispatch_id,
            params_in.msg_type.as_str(),
            params_in.body,
            params_in.reply_to_message_id,
            metadata_json,
            params_in.now
        ],
    )?;
    let seq = tx.last_insert_rowid();

    Ok(Message {
        seq,
        id,
        run_id: params_in.run_id.to_owned(),
        sender_role: params_in.sender_role,
        sender_dispatch_id: params_in.sender_dispatch_id.map(str::to_owned),
        recipient_role: params_in.recipient_role,
        recipient_dispatch_id: params_in.recipient_dispatch_id.map(str::to_owned),
        msg_type: params_in.msg_type,
        body: params_in.body,
        reply_to_message_id: params_in.reply_to_message_id,
        metadata: params_in.metadata,
        created_at_ms: params_in.now,
    })
}

fn load_delivery_messages_in_tx(tx: &Transaction<'_>, delivery_id: &str) -> Result<Vec<Message>> {
    let mut stmt = tx.prepare(
        "SELECT m.seq, m.id, m.run_id, m.sender_role, m.sender_dispatch_id, m.recipient_role,
                m.recipient_dispatch_id, m.msg_type, m.body, m.reply_to_message_id,
                m.metadata_json, m.created_at_ms
         FROM delivery_messages dm
         JOIN messages m ON m.seq = dm.message_seq
         WHERE dm.delivery_id = ?1
         ORDER BY m.seq ASC",
    )?;
    let rows = stmt.query_map([delivery_id], row_to_message)?;
    rows.collect::<std::result::Result<Vec<_>, _>>()
        .map_err(Into::into)
}

impl Store {
    pub fn message_send(&mut self, input: SendMessageInput) -> Result<Message> {
        self.message_send_at(input, now_ms())
    }

    pub(crate) fn message_send_at(&mut self, input: SendMessageInput, now: i64) -> Result<Message> {
        let body = validate_raw_non_empty_text("body", &input.body, MAX_MESSAGE_BODY_BYTES)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = require_open_run_in_conn(&tx, &input.run_id)?;
        let sender_dispatch_id = validate_sender_endpoint(
            &tx,
            &run.id,
            input.sender_role,
            input.sender_dispatch_id.as_deref(),
        )?;
        if let Some(ref dsp_id) = sender_dispatch_id {
            let sender_dispatch = get_dispatch_in_conn(&tx, dsp_id)?;
            check_dispatch_not_fenced_in_conn(&tx, &sender_dispatch)?;
            refresh_dispatch_lease_in_tx(&tx, &sender_dispatch, now)?;
        }
        let recipient_dispatch_id = validate_recipient_endpoint(
            &tx,
            &run.id,
            input.recipient_role,
            input.recipient_dispatch_id.as_deref(),
        )?;

        let reply_to_message_id = match input.reply_to_message_id {
            Some(ref raw_id) => {
                let orig = get_message_by_id_in_conn(&tx, raw_id)?;
                if orig.run_id != run.id {
                    return Err(OrchError::MessageNotFound(format!(
                        "message '{}' does not belong to run '{}'",
                        orig.id, run.id
                    )));
                }
                Some(orig.id)
            }
            None => None,
        };

        let msg = insert_message_in_tx(
            &tx,
            InsertMessageParams {
                run_id: &run.id,
                sender_role: input.sender_role,
                sender_dispatch_id: sender_dispatch_id.as_deref(),
                recipient_role: input.recipient_role,
                recipient_dispatch_id: recipient_dispatch_id.as_deref(),
                msg_type: input.msg_type,
                body,
                reply_to_message_id,
                metadata: input.metadata,
                now,
            },
        )?;
        tx.commit()?;
        Ok(msg)
    }

    pub fn message_check(&mut self, input: CheckMailboxInput) -> Result<CheckResult> {
        self.message_check_with_options(input, true, now_ms())
    }

    pub(crate) fn message_check_with_options(
        &mut self,
        input: CheckMailboxInput,
        refresh_lease: bool,
        now: i64,
    ) -> Result<CheckResult> {
        let mut unique_types = BTreeSet::new();
        for ty in &input.types {
            unique_types.insert(ty.as_str());
        }
        let type_filters: Vec<&'static str> = unique_types.into_iter().collect();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = get_run_in_conn(&tx, &input.run_id)?;
        let recipient_dispatch_id = validate_recipient_endpoint(
            &tx,
            &run.id,
            input.recipient_role,
            input.recipient_dispatch_id.as_deref(),
        )?;
        if let Some(ref dsp_id) = recipient_dispatch_id {
            let recipient_dispatch = get_dispatch_in_conn(&tx, dsp_id)?;
            check_dispatch_not_fenced_in_conn(&tx, &recipient_dispatch)?;
            if refresh_lease && run.status == crate::model::RunStatus::Open {
                refresh_dispatch_lease_in_tx(&tx, &recipient_dispatch, now)?;
            }
        }

        if let Some(ref raw_ack) = input.ack_delivery_id {
            let ack_id = raw_ack.trim();
            if ack_id.is_empty() {
                return Err(OrchError::InvalidParams(
                    "ack deliveryId must not be empty".into(),
                ));
            }
            let updated = tx.execute(
                "UPDATE deliveries
                 SET acked_at_ms = ?1
                 WHERE id = ?2
                   AND run_id = ?3
                   AND recipient_role = ?4
                   AND recipient_dispatch_id IS ?5
                   AND acked_at_ms IS NULL",
                params![
                    now,
                    ack_id,
                    run.id,
                    input.recipient_role.as_str(),
                    recipient_dispatch_id
                ],
            )?;
            if updated == 0 {
                return Err(OrchError::DeliveryNotFound(format!(
                    "unacknowledged delivery '{ack_id}' was not found for caller in run '{}'",
                    run.id
                )));
            }
        }

        let existing_unacked: Option<String> = tx
            .query_row(
                "SELECT id FROM deliveries
                 WHERE run_id = ?1
                   AND recipient_role = ?2
                   AND recipient_dispatch_id IS ?3
                   AND acked_at_ms IS NULL
                 ORDER BY created_at_ms ASC, rowid ASC
                 LIMIT 1",
                params![
                    run.id,
                    input.recipient_role.as_str(),
                    recipient_dispatch_id
                ],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(delivery_id) = existing_unacked {
            let messages = load_delivery_messages_in_tx(&tx, &delivery_id)?;
            tx.commit()?;
            return Ok(CheckResult {
                delivery_id: Some(delivery_id),
                messages,
                timed_out: false,
            });
        }

        let mut sql = String::from(
            "SELECT m.seq, m.id, m.run_id, m.sender_role, m.sender_dispatch_id, m.recipient_role,
                    m.recipient_dispatch_id, m.msg_type, m.body, m.reply_to_message_id,
                    m.metadata_json, m.created_at_ms
             FROM messages m
             WHERE m.run_id = ?1
               AND m.recipient_role = ?2
               AND m.recipient_dispatch_id IS ?3
               AND NOT EXISTS (
                   SELECT 1 FROM delivery_messages dm WHERE dm.message_seq = m.seq
               )",
        );
        let mut bound: Vec<rusqlite::types::Value> = vec![
            rusqlite::types::Value::Text(run.id.clone()),
            rusqlite::types::Value::Text(input.recipient_role.as_str().to_owned()),
            match recipient_dispatch_id {
                Some(ref dsp) => rusqlite::types::Value::Text(dsp.clone()),
                None => rusqlite::types::Value::Null,
            },
        ];
        if !type_filters.is_empty() {
            sql.push_str(" AND m.msg_type IN (");
            for (idx, ty) in type_filters.iter().enumerate() {
                if idx > 0 {
                    sql.push_str(", ");
                }
                bound.push(rusqlite::types::Value::Text((*ty).to_owned()));
                sql.push('?');
                sql.push_str(&bound.len().to_string());
            }
            sql.push(')');
        }
        bound.push(rusqlite::types::Value::Integer(MAX_DELIVERY_BATCH as i64));
        sql.push_str(" ORDER BY m.seq ASC LIMIT ?");
        sql.push_str(&bound.len().to_string());

        let messages = {
            let mut stmt = tx.prepare(&sql)?;
            let rows = stmt.query_map(params_from_iter(bound), row_to_message)?;
            rows.collect::<std::result::Result<Vec<_>, _>>()?
        };

        if messages.is_empty() {
            tx.commit()?;
            return Ok(CheckResult {
                delivery_id: None,
                messages: Vec::new(),
                timed_out: false,
            });
        }

        let delivery_id = new_delivery_id()?;
        tx.execute(
            "INSERT INTO deliveries (id, run_id, recipient_role, recipient_dispatch_id, created_at_ms, acked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![
                delivery_id,
                run.id,
                input.recipient_role.as_str(),
                recipient_dispatch_id,
                now
            ],
        )?;
        for msg in &messages {
            tx.execute(
                "INSERT INTO delivery_messages (delivery_id, message_seq) VALUES (?1, ?2)",
                params![delivery_id, msg.seq],
            )?;
        }
        tx.commit()?;

        Ok(CheckResult {
            delivery_id: Some(delivery_id),
            messages,
            timed_out: false,
        })
    }

    pub fn ask_prepare(&mut self, input: AskQuestionInput) -> Result<(String, bool)> {
        self.ask_prepare_at(input, now_ms())
    }

    pub(crate) fn ask_prepare_at(
        &mut self,
        input: AskQuestionInput,
        now: i64,
    ) -> Result<(String, bool)> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let run = get_run_in_conn(&tx, &input.run_id)?;
        let dispatch = get_dispatch_in_conn(&tx, &input.sender_dispatch_id)?;
        if dispatch.run_id != run.id {
            return Err(OrchError::InvalidParams(format!(
                "dispatch '{}' belongs to run '{}', expected '{}'",
                dispatch.id, dispatch.run_id, run.id
            )));
        }
        verify_worker_pane_in_conn(&tx, &dispatch.id, input.caller_pane_id)?;
        check_dispatch_not_fenced_in_conn(&tx, &dispatch)?;

        match (input.body.as_deref(), input.resume_message_id.as_deref()) {
            (Some(_), Some(_)) | (None, None) => Err(OrchError::InvalidParams(
                "ask requires exactly one of 'body' or 'resumeMessageId'".into(),
            )),
            (None, Some(resume_id)) => {
                let msg = get_message_by_id_in_conn(&tx, resume_id)?;
                if msg.run_id != run.id
                    || msg.msg_type != MessageType::Question
                    || msg.sender_dispatch_id.as_deref() != Some(dispatch.id.as_str())
                {
                    return Err(OrchError::MessageNotFound(format!(
                        "question message '{}' was not found for dispatch '{}'",
                        msg.id, dispatch.id
                    )));
                }
                if run.status == crate::model::RunStatus::Open && dispatch.status == DispatchStatus::Active {
                    refresh_dispatch_lease_in_tx(&tx, &dispatch, now)?;
                }
                tx.commit()?;
                Ok((msg.id, false))
            }
            (Some(raw_body), None) => {
                require_open_run_in_conn(&tx, &run.id)?;
                if dispatch.status != DispatchStatus::Active {
                    return Err(OrchError::AlreadySettled(format!(
                        "cannot ask question after dispatch '{}' settled ({})",
                        dispatch.id,
                        dispatch.status.as_str()
                    )));
                }
                let body = validate_raw_non_empty_text("body", raw_body, MAX_MESSAGE_BODY_BYTES)?;
                let msg = insert_message_in_tx(
                    &tx,
                    InsertMessageParams {
                        run_id: &dispatch.run_id,
                        sender_role: SenderRole::Worker,
                        sender_dispatch_id: Some(&dispatch.id),
                        recipient_role: RecipientRole::Coordinator,
                        recipient_dispatch_id: None,
                        msg_type: MessageType::Question,
                        body,
                        reply_to_message_id: None,
                        metadata: None,
                        now,
                    },
                )?;
                refresh_dispatch_lease_in_tx(&tx, &dispatch, now)?;
                tx.commit()?;
                Ok((msg.id, true))
            }
        }
    }

    pub fn find_reply(&self, question_message_id: &str) -> Result<Option<Message>> {
        let trimmed = question_message_id.trim();
        if trimmed.is_empty() {
            return Err(OrchError::InvalidParams(
                "messageId must not be empty".into(),
            ));
        }
        self.conn()
            .query_row(
                "SELECT seq, id, run_id, sender_role, sender_dispatch_id, recipient_role,
                        recipient_dispatch_id, msg_type, body, reply_to_message_id,
                        metadata_json, created_at_ms
                 FROM messages
                 WHERE reply_to_message_id = ?1
                   AND msg_type = 'reply'
                   AND sender_role = 'coordinator'
                 ORDER BY seq ASC
                 LIMIT 1",
                [trimmed],
                row_to_message,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn message_get(&self, message_id: &str) -> Result<Message> {
        get_message_by_id_in_conn(self.conn(), message_id)
    }

    pub fn message_reply(&mut self, input: ReplyMessageInput) -> Result<Message> {
        let body = validate_raw_non_empty_text("body", &input.body, MAX_MESSAGE_BODY_BYTES)?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let orig = get_message_by_id_in_conn(&tx, &input.message_id)?;
        let run = require_open_run_in_conn(&tx, &orig.run_id)?;
        if let Some(bound_pane) = run.coordinator_pane_id {
            if input.coordinator_pane_id != Some(bound_pane) {
                return Err(OrchError::WrongTerminal(format!(
                    "run '{}' coordinator belongs to pane {bound_pane}, got {:?}",
                    run.id, input.coordinator_pane_id
                )));
            }
        }

        let (recipient_role, recipient_dispatch_id) = match orig.sender_role {
            SenderRole::Worker => (RecipientRole::Worker, orig.sender_dispatch_id),
            SenderRole::Coordinator | SenderRole::System => (RecipientRole::Coordinator, None),
        };

        let msg = insert_message_in_tx(
            &tx,
            InsertMessageParams {
                run_id: &run.id,
                sender_role: SenderRole::Coordinator,
                sender_dispatch_id: None,
                recipient_role,
                recipient_dispatch_id: recipient_dispatch_id.as_deref(),
                msg_type: MessageType::Reply,
                body,
                reply_to_message_id: Some(orig.id),
                metadata: None,
                now,
            },
        )?;
        tx.commit()?;
        Ok(msg)
    }

    pub fn worker_done(&mut self, input: WorkerDoneInput) -> Result<WorkerDoneResult> {
        if !matches!(
            input.outcome,
            DispatchStatus::Succeeded | DispatchStatus::Failed
        ) {
            return Err(OrchError::InvalidParams(
                "worker-done outcome must be 'succeeded' or 'failed'".into(),
            ));
        }
        let summary = validate_bounded_text("summary", &input.summary, MAX_SUMMARY_BYTES)?;
        let now = now_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing = get_dispatch_in_conn(&tx, &input.dispatch_id)?;
        if existing.task_id != input.task_id.trim() {
            return Err(OrchError::InvalidParams(format!(
                "dispatch '{}' belongs to task '{}', not '{}'",
                existing.id, existing.task_id, input.task_id
            )));
        }
        verify_worker_pane_in_conn(&tx, &existing.id, input.caller_pane_id)?;
        check_dispatch_not_fenced_in_conn(&tx, &existing)?;

        let (dispatch, task, pending_post_gate_ids) = settle_dispatch_in_tx(
            &tx,
            &existing.id,
            SettleDispatchInput {
                status: input.outcome,
                summary: Some(summary.clone()),
                files_modified: input.files_modified,
                report_path: input.report_path,
                failure_reason: None,
            },
            now,
        )?;

        let mut metadata_map = serde_json::Map::from_iter([
            ("taskId".to_owned(), json!(task.id)),
            ("dispatchId".to_owned(), json!(dispatch.id)),
            ("outcome".to_owned(), json!(dispatch.status.as_str())),
            ("filesModified".to_owned(), json!(dispatch.files_modified)),
            ("reportPath".to_owned(), json!(dispatch.report_path)),
        ]);
        if task.status == TaskStatus::InProgress && !pending_post_gate_ids.is_empty() {
            metadata_map.insert("pendingPostGateIds".to_owned(), json!(pending_post_gate_ids));
        }
        let metadata = serde_json::Value::Object(metadata_map);
        let message = insert_message_in_tx(
            &tx,
            InsertMessageParams {
                run_id: &dispatch.run_id,
                sender_role: SenderRole::Worker,
                sender_dispatch_id: Some(&dispatch.id),
                recipient_role: RecipientRole::Coordinator,
                recipient_dispatch_id: None,
                msg_type: MessageType::WorkerDone,
                body: summary,
                reply_to_message_id: None,
                metadata: Some(metadata),
                now,
            },
        )?;
        tx.commit()?;

        Ok(WorkerDoneResult {
            dispatch,
            task,
            message,
        })
    }
}
