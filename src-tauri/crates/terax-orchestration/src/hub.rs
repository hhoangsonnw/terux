use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use crate::Store;
use crate::error::{OrchError, Result};
use crate::model::{
    AskQuestionInput, AskResult, AskStatus, CheckMailboxInput, CheckResult, MAX_CONCURRENT_WAITERS,
    MAX_SERVER_WAIT_MS,
};

pub struct Notifier {
    state: Mutex<u64>,
    cvar: Condvar,
    active_waiters: AtomicUsize,
    max_waiters: usize,
}

pub(crate) struct WaiterGuard<'a> {
    notifier: &'a Notifier,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        self.notifier.active_waiters.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Default for Notifier {
    fn default() -> Self {
        Self::new(MAX_CONCURRENT_WAITERS)
    }
}

impl Notifier {
    pub fn new(max_waiters: usize) -> Self {
        Self {
            state: Mutex::new(0),
            cvar: Condvar::new(),
            active_waiters: AtomicUsize::new(0),
            max_waiters: max_waiters.max(1),
        }
    }

    pub fn generation(&self) -> u64 {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn notify(&self) {
        let mut generation = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        *generation = generation.wrapping_add(1);
        self.cvar.notify_all();
    }

    pub fn active_waiters(&self) -> usize {
        self.active_waiters.load(Ordering::Acquire)
    }

    pub(crate) fn try_acquire_waiter(&self) -> Result<WaiterGuard<'_>> {
        let mut current = self.active_waiters.load(Ordering::Acquire);
        loop {
            if current >= self.max_waiters {
                return Err(OrchError::TooManyWaiters {
                    max: self.max_waiters,
                });
            }
            match self.active_waiters.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(WaiterGuard { notifier: self }),
                Err(actual) => current = actual,
            }
        }
    }

    /// Blocks until `generation` advances past `seen_gen` or `deadline` passes.
    pub fn wait_for_change(&self, seen_gen: u64, deadline: Instant) -> bool {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        while *guard == seen_gen {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            if remaining.is_zero() {
                return false;
            }
            let (next_guard, timeout_res) = self
                .cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(PoisonError::into_inner);
            guard = next_guard;
            if *guard != seen_gen {
                return true;
            }
            if timeout_res.timed_out() {
                return false;
            }
        }
        true
    }
}

pub struct OrchHub {
    store: Mutex<Store>,
    notifier: Notifier,
}

impl OrchHub {
    pub fn new(store: Store) -> Self {
        Self::with_max_waiters(store, MAX_CONCURRENT_WAITERS)
    }

    pub fn with_max_waiters(store: Store, max_waiters: usize) -> Self {
        Self {
            store: Mutex::new(store),
            notifier: Notifier::new(max_waiters),
        }
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::new(Store::open(path)?))
    }

    pub fn open_in_memory() -> Result<Self> {
        Ok(Self::new(Store::open_in_memory()?))
    }

    pub fn notifier(&self) -> &Notifier {
        &self.notifier
    }

    fn lock_store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn read<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let guard = self.lock_store();
        f(&guard)
    }

    pub fn write<T>(&self, f: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
        let mut guard = self.lock_store();
        let value = f(&mut guard)?;
        drop(guard);
        self.notifier.notify();
        Ok(value)
    }

    pub fn check_blocking(
        &self,
        input: CheckMailboxInput,
        wait: bool,
        timeout_ms: u64,
    ) -> Result<CheckResult> {
        let had_ack = input.ack_delivery_id.is_some();
        let initial = {
            let mut store = self.lock_store();
            store.message_check(input.clone())?
        };
        if had_ack {
            self.notifier.notify();
        }
        if !initial.messages.is_empty() || !wait {
            return Ok(initial);
        }

        let clamped_ms = timeout_ms.min(MAX_SERVER_WAIT_MS);
        if clamped_ms == 0 {
            return Ok(CheckResult {
                delivery_id: None,
                messages: Vec::new(),
                timed_out: true,
            });
        }

        let _waiter = self.notifier.try_acquire_waiter()?;
        let deadline = Instant::now() + Duration::from_millis(clamped_ms);
        let poll_input = CheckMailboxInput {
            ack_delivery_id: None,
            ..input
        };

        loop {
            // Capture generation BEFORE locking store so no commit can slip between query and wait.
            let seen_gen = self.notifier.generation();
            let result = {
                let mut store = self.lock_store();
                store.message_check(poll_input.clone())?
            };
            if !result.messages.is_empty() {
                return Ok(result);
            }
            if Instant::now() >= deadline {
                return Ok(CheckResult {
                    delivery_id: None,
                    messages: Vec::new(),
                    timed_out: true,
                });
            }
            self.notifier.wait_for_change(seen_gen, deadline);
        }
    }

    pub fn ask_blocking(&self, input: AskQuestionInput, timeout_ms: u64) -> Result<AskResult> {
        let (message_id, inserted_new) = {
            let mut store = self.lock_store();
            store.ask_prepare(input)?
        };
        if inserted_new {
            self.notifier.notify();
        }

        if let Some(reply) = self.read(|store| store.find_reply(&message_id))? {
            return Ok(AskResult {
                status: AskStatus::Answered,
                message_id,
                reply: Some(reply),
            });
        }

        let clamped_ms = timeout_ms.min(MAX_SERVER_WAIT_MS);
        if clamped_ms == 0 {
            return Ok(AskResult {
                status: AskStatus::Pending,
                message_id,
                reply: None,
            });
        }

        let _waiter = self.notifier.try_acquire_waiter()?;
        let deadline = Instant::now() + Duration::from_millis(clamped_ms);

        loop {
            let seen_gen = self.notifier.generation();
            if let Some(reply) = self.read(|store| store.find_reply(&message_id))? {
                return Ok(AskResult {
                    status: AskStatus::Answered,
                    message_id,
                    reply: Some(reply),
                });
            }
            if Instant::now() >= deadline {
                return Ok(AskResult {
                    status: AskStatus::Pending,
                    message_id,
                    reply: None,
                });
            }
            self.notifier.wait_for_change(seen_gen, deadline);
        }
    }
}
