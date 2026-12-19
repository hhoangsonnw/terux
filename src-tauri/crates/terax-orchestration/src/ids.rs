use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{OrchError, Result};

fn generate_prefixed(prefix: &str) -> Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes)
        .map_err(|err| OrchError::Db(format!("generate {prefix} id: {err}")))?;
    let mut out = String::with_capacity(prefix.len() + bytes.len() * 2);
    out.push_str(prefix);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    Ok(out)
}

pub fn new_run_id() -> Result<String> {
    generate_prefixed("run_")
}

pub fn new_task_id() -> Result<String> {
    generate_prefixed("task_")
}

pub fn new_dispatch_id() -> Result<String> {
    generate_prefixed("dsp_")
}

pub fn new_worker_id() -> Result<String> {
    generate_prefixed("wkr_")
}

pub fn new_message_id() -> Result<String> {
    generate_prefixed("msg_")
}

pub fn new_delivery_id() -> Result<String> {
    generate_prefixed("dlv_")
}

pub fn new_gate_id() -> Result<String> {
    generate_prefixed("gate_")
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}
