//! Opt-in UIA event registrations with one process-wide MTA registration thread.
//! Callbacks enqueue bounded signals only; they do not read UIA trees or property values.

use std::fmt;
use std::time::{Duration, Instant};

use crate::providers::ProviderError;
use crate::types::JsonObject;

#[cfg(any(windows, test))]
use serde_json::{Value, json};
#[cfg(any(windows, test))]
use std::collections::VecDeque;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
#[cfg(any(windows, test))]
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
#[cfg(any(windows, test))]
use std::sync::{Condvar, Mutex};

#[cfg(any(windows, test))]
const MAX_EVENTS: usize = 256;
#[cfg(any(windows, test))]
const MAX_DIAGNOSTICS: usize = 8;
#[cfg(any(windows, test))]
const PREPARING: u8 = 0;
#[cfg(any(windows, test))]
const ACTIVE: u8 = 1;
#[cfg(any(windows, test))]
const CLOSING: u8 = 2;
#[cfg(any(windows, test))]
const CLOSED: u8 = 3;
#[cfg(any(windows, test))]
const CLEANUP_FAILED: u8 = 4;
#[cfg(any(windows, test))]
const FAILED: u8 = 5;

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
#[repr(u8)]
enum CancellationReason {
    TtlExpired = 1,
    SubscriptionCancelled = 2,
    ExplicitClose = 3,
    LeaseReleased = 4,
    RegistrationFailed = 5,
    RegistrationQueueFailed = 6,
    RegistrationOutcomeUnconfirmed = 7,
    RegistrationReplyAbandoned = 8,
    WorkerStopped = 9,
    HandlerCleanup = 10,
}

#[cfg(any(windows, test))]
impl CancellationReason {
    fn recorded_label(value: u8) -> Option<&'static str> {
        match value {
            1 => Some("session_ttl_expired"),
            2 => Some("subscription_cancelled"),
            3 => Some("explicit_close"),
            4 => Some("lease_released"),
            5 => Some("registration_failed"),
            6 => Some("registration_queue_failed"),
            7 => Some("registration_outcome_unconfirmed"),
            8 => Some("registration_reply_abandoned"),
            9 => Some("worker_stopped"),
            10 => Some("handler_cleanup"),
            _ => None,
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct EventQueue {
    events: VecDeque<JsonObject>,
    dropped: usize,
    receipt_cursor: u64,
}

#[cfg(any(windows, test))]
struct EventBuffer {
    id: String,
    hash: String,
    expires_at: Instant,
    cancellation: AtomicU8,
    phase: AtomicU8,
    received: AtomicUsize,
    registration_attempts: AtomicUsize,
    registration_acknowledgements: AtomicUsize,
    cleanup_attempts: AtomicUsize,
    cleanup_acknowledgements: AtomicUsize,
    pending_handlers: AtomicUsize,
    diagnostics_dropped: AtomicUsize,
    diagnostics: Mutex<VecDeque<JsonObject>>,
    queue: Mutex<EventQueue>,
    signal: Condvar,
}

#[cfg(any(windows, test))]
impl EventBuffer {
    fn new(id: String, hash: String, expires_at: Instant) -> Self {
        Self {
            id,
            hash,
            expires_at,
            cancellation: AtomicU8::new(0),
            phase: AtomicU8::new(PREPARING),
            received: AtomicUsize::new(0),
            registration_attempts: AtomicUsize::new(0),
            registration_acknowledgements: AtomicUsize::new(0),
            cleanup_attempts: AtomicUsize::new(0),
            cleanup_acknowledgements: AtomicUsize::new(0),
            pending_handlers: AtomicUsize::new(0),
            diagnostics_dropped: AtomicUsize::new(0),
            diagnostics: Mutex::new(VecDeque::new()),
            queue: Mutex::new(EventQueue::default()),
            signal: Condvar::new(),
        }
    }

    fn record(&self, kind: &str, mut signal: JsonObject) {
        if self.is_cancelled() {
            return;
        }
        let Ok(mut queue) = self.queue.lock() else {
            return;
        };
        if self.is_cancelled() {
            return;
        }
        signal.insert("type".to_string(), json!(kind));
        signal.insert("eventSource".to_string(), json!("uia-native"));
        signal.insert("windowHandleHash".to_string(), json!(self.hash));
        signal.insert("timestampMs".to_string(), json!(crate::result::now_ms()));
        signal.insert("verified".to_string(), json!(false));
        if queue.events.len() == MAX_EVENTS {
            queue.events.pop_front();
            queue.dropped = queue.dropped.saturating_add(1);
        }
        queue.events.push_back(signal);
        queue.receipt_cursor = queue.receipt_cursor.wrapping_add(1);
        self.received.fetch_add(1, Ordering::Relaxed);
        drop(queue);
        self.signal.notify_all();
    }

    fn note_cancellation(&self, reason: CancellationReason) {
        if self
            .cancellation
            .compare_exchange(0, reason as u8, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.signal.notify_all();
        }
    }

    fn cancel(&self, reason: CancellationReason) {
        self.note_cancellation(reason);
        // Finish any callback already holding the queue before returning.
        drop(self.queue.lock());
        self.signal.notify_all();
    }

    fn callbacks_cancelled(&self) -> bool {
        self.cancellation.load(Ordering::Acquire) != 0
    }

    #[cfg(windows)]
    fn cancellation_reason(&self) -> Option<&'static str> {
        CancellationReason::recorded_label(self.cancellation.load(Ordering::Acquire))
    }

    fn is_cancelled(&self) -> bool {
        if Instant::now() >= self.expires_at {
            self.note_cancellation(CancellationReason::TtlExpired);
        }
        self.callbacks_cancelled()
    }

    #[cfg(windows)]
    fn check_registration(&self, stage: &str) -> Result<(), ProviderError> {
        if !self.is_cancelled() {
            return Ok(());
        }
        Err(self.registration_cancelled(stage))
    }

    #[cfg(windows)]
    fn registration_cancelled(&self, stage: &str) -> ProviderError {
        let reason = self.cancellation_reason();
        let mut error = if reason == Some("session_ttl_expired") {
            ProviderError::new(
                "timeout",
                "Observation TTL elapsed during UIA subscription setup.",
                JsonObject::new(),
            )
        } else {
            ProviderError::unavailable("UIA subscription cancelled.")
        };
        error.payload.insert("eventStage".to_string(), json!(stage));
        error
            .payload
            .insert("cancellationReason".to_string(), json!(reason));
        error.payload.insert(
            "degradedReason".to_string(),
            json!(if reason == Some("session_ttl_expired") {
                "native_subscription_ttl_expired"
            } else {
                "native_subscription_cancelled"
            }),
        );
        error
            .payload
            .insert("observationCompleted".to_string(), json!(false));
        error.payload.insert("verified".to_string(), json!(false));
        error
    }

    fn diagnostic(&self, error: &ProviderError) {
        if let Ok(mut diagnostics) = self.diagnostics.lock() {
            if diagnostics.len() == MAX_DIAGNOSTICS {
                diagnostics.pop_front();
                self.diagnostics_dropped.fetch_add(1, Ordering::Relaxed);
            }
            diagnostics.push_back(
                json!({
                    "code": error.code, "message": error.message, "evidence": error.payload,
                })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            );
        } else {
            self.diagnostics_dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn snapshot(&self) -> JsonObject {
        let phase = self.phase.load(Ordering::Acquire);
        let (queued, dropped, cursor, queue_available) = match self.queue.lock() {
            Ok(queue) => (
                json!(queue.events.len()),
                json!(queue.dropped),
                json!(queue.receipt_cursor),
                true,
            ),
            Err(_) => (Value::Null, Value::Null, Value::Null, false),
        };
        let (errors, diagnostics_available) = match self.diagnostics.lock() {
            Ok(errors) => (json!(*errors), true),
            Err(_) => (Value::Null, false),
        };
        let cancellation = self.cancellation.load(Ordering::Acquire);
        let now = Instant::now();
        json!({
            "eventSource": "uia-native", "scope": "target_subtree",
            "windowHandleHash": self.hash,
            "registrationState": match phase {
                ACTIVE => "active", CLOSING => "closing", CLOSED => "closed",
                CLEANUP_FAILED => "cleanup_failed", FAILED => "failed", _ => "preparing",
            },
            "registrationAttempts": self.registration_attempts.load(Ordering::Relaxed),
            "registrationAcknowledgements": self.registration_acknowledgements.load(Ordering::Relaxed),
            "cleanupAttempts": self.cleanup_attempts.load(Ordering::Relaxed),
            "cleanupAcknowledgements": self.cleanup_acknowledgements.load(Ordering::Relaxed),
            "pendingHandlerCount": self.pending_handlers.load(Ordering::Relaxed),
            "callbacksCancelled": cancellation != 0,
            "cancellationReason": CancellationReason::recorded_label(cancellation),
            "ttlExpired": now >= self.expires_at,
            "ttlRemainingMs": self.expires_at.saturating_duration_since(now).as_millis(),
            "eventsReceived": self.received.load(Ordering::Relaxed),
            "eventsQueued": queued, "eventsDropped": dropped,
            "signalCursor": cursor,
            "eventBufferAvailable": queue_available,
            "diagnostics": errors, "diagnosticsAvailable": diagnostics_available,
            "diagnosticsDropped": self.diagnostics_dropped.load(Ordering::Relaxed),
            "maxBufferedEvents": MAX_EVENTS,
            "nativeEventsComplete": false, "verified": false,
            "propertyValuesCaptured": false,
        }).as_object().cloned().unwrap_or_default()
    }

    fn drain(&self) -> Result<NativeEventBatch, ProviderError> {
        let events = {
            let mut queue = self.queue.lock().map_err(|poisoned| {
                drop(poisoned);
                let mut error = ProviderError::unavailable("Native UIA event buffer is poisoned.");
                error
                    .payload
                    .insert("nativeUiaEvents".to_string(), json!(self.snapshot()));
                error
            })?;
            std::mem::take(&mut queue.events).into_iter().collect()
        };
        Ok(NativeEventBatch {
            events,
            status: self.snapshot(),
        })
    }

    fn wait_error(&self, cancelled: bool) -> ProviderError {
        let (code, message, reason) = if cancelled {
            (
                "observation_cancelled",
                "Native UIA observation was cancelled or expired.",
                "native_subscription_cancelled_or_expired",
            )
        } else {
            (
                "provider_unavailable",
                "Native UIA signal buffer is poisoned.",
                "native_signal_buffer_unavailable",
            )
        };
        let mut error = ProviderError::new(code, message, JsonObject::new());
        error
            .payload
            .insert("route".to_string(), json!("uia-native-events"));
        error
            .payload
            .insert("degradedReason".to_string(), json!(reason));
        error
            .payload
            .insert("nativeUiaEvents".to_string(), json!(self.snapshot()));
        crate::providers::screenshot::mark_capture_not_attempted(&mut error.payload);
        for key in [
            "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched",
            "observationCompleted", "verified",
        ] {
            error.payload.insert(key.to_string(), json!(false));
        }
        error.payload.insert("observationStatus".to_string(), json!("unavailable"));
        error.payload.insert("visualChangeObserved".to_string(), Value::Null);
        error
    }

    /// A receipt cursor is independent of draining/paging and does not describe UI state.
    fn signal_cursor(&self) -> Result<u64, ProviderError> {
        let cursor = self
            .queue
            .lock()
            .map_err(|poisoned| {
                drop(poisoned);
                self.wait_error(false)
            })?
            .receipt_cursor;
        if self.is_cancelled() {
            return Err(self.wait_error(true));
        }
        Ok(cursor)
    }

    /// Wait for a receipt after `cursor`, coalescing until `not_before`.
    /// The shared mutex prevents a receipt between sampling and waiting from being lost.
    /// Waiting never consumes the observation session's event queue.
    fn wait_for_signal(
        &self,
        cursor: u64,
        not_before: Instant,
        deadline: Instant,
    ) -> Result<NativeEventWake, ProviderError> {
        let mut queue = self.queue.lock().map_err(|poisoned| {
            drop(poisoned);
            self.wait_error(false)
        })?;
        loop {
            if self.is_cancelled() {
                drop(queue);
                return Err(self.wait_error(true));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(NativeEventWake {
                    cursor: queue.receipt_cursor,
                    signaled: false,
                });
            }
            if queue.receipt_cursor != cursor && now >= not_before {
                return Ok(NativeEventWake {
                    cursor: queue.receipt_cursor,
                    signaled: true,
                });
            }
            let wake_at = if queue.receipt_cursor != cursor {
                not_before.min(deadline)
            } else {
                deadline
            }
            .min(self.expires_at);
            let (next, _) = self
                .signal
                .wait_timeout(queue, wake_at.saturating_duration_since(now))
                .map_err(|poisoned| {
                    drop(poisoned);
                    self.wait_error(false)
                })?;
            queue = next;
        }
    }
}

#[derive(Debug)]
pub(crate) struct NativeEventWake {
    pub cursor: u64,
    pub signaled: bool,
}

#[derive(Debug)]
pub(crate) struct NativeEventBatch {
    pub events: Vec<JsonObject>,
    pub status: JsonObject,
}

#[derive(Debug)]
pub(crate) struct SubscriptionFailure {
    pub(crate) error: ProviderError,
    pub(crate) cleanup: Option<NativeSubscription>,
}

impl From<ProviderError> for SubscriptionFailure {
    fn from(error: ProviderError) -> Self {
        Self { error, cleanup: None }
    }
}

#[derive(Clone)]
pub(crate) struct NativeSubscription {
    #[cfg(windows)]
    lease: std::sync::Arc<imp::Lease>,
}

impl fmt::Debug for NativeSubscription {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("NativeSubscription");
        #[cfg(windows)]
        debug.field("session_id", &self.lease.buffer.id);
        debug.finish_non_exhaustive()
    }
}

impl NativeSubscription {
    pub(crate) fn cleanup_complete(&self) -> bool {
        #[cfg(windows)]
        {
            self.lease.cleanup_complete()
        }
        #[cfg(not(windows))]
        {
            true
        }
    }

    pub(crate) fn cancel(&self) {
        #[cfg(windows)]
        self.lease.cancel();
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_only_lease() -> Self {
        imp::test_only_lease()
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_only_cleanup_retry() -> (Self, std::thread::JoinHandle<usize>) {
        imp::test_only_cleanup_retry()
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_only_record(&self, kind: &str) {
        self.lease.buffer.record(kind, JsonObject::new());
    }

    #[cfg(all(windows, test))]
    pub(crate) fn test_only_poison_event_queue(&self) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Ok(_queue) = self.lease.buffer.queue.lock() {
                std::panic::resume_unwind(Box::new("controlled event queue poison"));
            }
        }));
    }

    pub(crate) fn drain(&self) -> Result<NativeEventBatch, ProviderError> {
        #[cfg(windows)]
        {
            self.lease.buffer.drain()
        }
        #[cfg(not(windows))]
        {
            Err(unavailable())
        }
    }

    pub(crate) fn status(&self) -> JsonObject {
        #[cfg(windows)]
        {
            self.lease.buffer.snapshot()
        }
        #[cfg(not(windows))]
        {
            unavailable().payload
        }
    }

    pub(crate) fn signal_cursor(&self) -> Result<u64, ProviderError> {
        #[cfg(windows)]
        {
            self.lease.buffer.signal_cursor()
        }
        #[cfg(not(windows))]
        {
            Err(unavailable())
        }
    }

    pub(crate) fn wait_for_signal(
        &self,
        cursor: u64,
        not_before: Instant,
        deadline: Instant,
    ) -> Result<NativeEventWake, ProviderError> {
        #[cfg(windows)]
        {
            self.lease
                .buffer
                .wait_for_signal(cursor, not_before, deadline)
        }
        #[cfg(not(windows))]
        {
            let _ = (cursor, not_before, deadline);
            Err(unavailable())
        }
    }

    pub(crate) fn close(&self) -> Result<JsonObject, ProviderError> {
        #[cfg(windows)]
        {
            self.lease.close().map_err(|mut error| {
                error.payload.insert(
                    "nativeUiaEvents".to_string(),
                    serde_json::json!(self.lease.buffer.snapshot()),
                );
                error
            })
        }
        #[cfg(not(windows))]
        {
            Err(unavailable())
        }
    }
}

pub(crate) fn subscribe(
    session_id: &str,
    hash: &str,
    ttl: Duration,
) -> Result<NativeSubscription, SubscriptionFailure> {
    #[cfg(windows)]
    {
        imp::subscribe(session_id, hash, ttl)
    }
    #[cfg(not(windows))]
    {
        let _ = (session_id, hash, ttl);
        Err(unavailable().into())
    }
}

#[cfg(all(windows, test))]
pub(crate) fn test_only_failed_subscription() -> (SubscriptionFailure, std::thread::JoinHandle<usize>) {
    imp::test_only_failed_subscription()
}

pub(crate) fn registry_status() -> JsonObject {
    #[cfg(windows)]
    {
        imp::registry_status()
    }
    #[cfg(not(windows))]
    {
        serde_json::json!({
            "workerState": "unsupported",
            "nativeEventsComplete": false,
            "verified": false,
        })
        .as_object()
        .cloned()
        .unwrap_or_default()
    }
}

#[cfg(not(windows))]
fn unavailable() -> ProviderError {
    ProviderError::unavailable("Native UIA event subscriptions require Windows.")
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::sync::{Arc, OnceLock, mpsc};
    use std::thread;

    use windows::Win32::System::Com::SAFEARRAY;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::{
        IUIAutomation, IUIAutomationElement, IUIAutomationPropertyChangedEventHandler,
        IUIAutomationPropertyChangedEventHandler_Impl, IUIAutomationStructureChangedEventHandler,
        IUIAutomationStructureChangedEventHandler_Impl, StructureChangeType, TreeScope_Subtree,
        UIA_ExpandCollapseExpandCollapseStatePropertyId as UIA_EXPANSION_STATE_PROPERTY_ID,
        UIA_IsEnabledPropertyId as UIA_IS_ENABLED_PROPERTY_ID,
        UIA_IsOffscreenPropertyId as UIA_IS_OFFSCREEN_PROPERTY_ID,
        UIA_NamePropertyId as UIA_NAME_PROPERTY_ID, UIA_PROPERTY_ID,
        UIA_ToggleToggleStatePropertyId as UIA_TOGGLE_TOGGLE_STATE_PROPERTY_ID,
        UIA_ValueValuePropertyId as UIA_VALUE_VALUE_PROPERTY_ID,
        UIA_RangeValueValuePropertyId as UIA_RANGE_VALUE_PROPERTY_ID,
    };
    use windows::core::{Ref, implement};

    use super::*;
    use crate::providers::uia::{ComGuard, create_automation};
    use crate::providers::window::find_window_by_hash;

    const MAX_REGISTRATIONS: usize = 64;
    const MAX_COMMANDS: usize = 64;
    const COMMAND_TIMEOUT: Duration = Duration::from_secs(2);
    const PROPERTIES: [UIA_PROPERTY_ID; 7] = [
        UIA_NAME_PROPERTY_ID,
        UIA_IS_ENABLED_PROPERTY_ID,
        UIA_IS_OFFSCREEN_PROPERTY_ID,
        UIA_VALUE_VALUE_PROPERTY_ID,
        UIA_TOGGLE_TOGGLE_STATE_PROPERTY_ID,
        UIA_EXPANSION_STATE_PROPERTY_ID,
        UIA_RANGE_VALUE_PROPERTY_ID,
    ];

    #[implement(IUIAutomationStructureChangedEventHandler)]
    struct StructureHandler {
        buffer: Arc<EventBuffer>,
    }

    impl IUIAutomationStructureChangedEventHandler_Impl for StructureHandler_Impl {
        fn HandleStructureChangedEvent(
            &self,
            _sender: Ref<'_, IUIAutomationElement>,
            change: StructureChangeType,
            _runtime_id: *const SAFEARRAY,
        ) -> windows::core::Result<()> {
            let mut signal = JsonObject::new();
            signal.insert(
                "changeType".to_string(),
                json!(match change.0 {
                    0 => "child_added",
                    1 => "child_removed",
                    2 => "children_invalidated",
                    3 => "children_bulk_added",
                    4 => "children_bulk_removed",
                    5 => "children_reordered",
                    _ => "unknown",
                }),
            );
            self.buffer.record("uia_structure_changed", signal);
            Ok(())
        }
    }

    #[implement(IUIAutomationPropertyChangedEventHandler)]
    struct PropertyHandler {
        buffer: Arc<EventBuffer>,
    }

    impl IUIAutomationPropertyChangedEventHandler_Impl for PropertyHandler_Impl {
        fn HandlePropertyChangedEvent(
            &self,
            _sender: Ref<'_, IUIAutomationElement>,
            property: UIA_PROPERTY_ID,
            _new_value: &VARIANT,
        ) -> windows::core::Result<()> {
            let name = match property {
                UIA_NAME_PROPERTY_ID => "name",
                UIA_IS_ENABLED_PROPERTY_ID => "enabled",
                UIA_IS_OFFSCREEN_PROPERTY_ID => "offscreen",
                UIA_VALUE_VALUE_PROPERTY_ID => "value",
                UIA_TOGGLE_TOGGLE_STATE_PROPERTY_ID => "toggleState",
                UIA_EXPANSION_STATE_PROPERTY_ID => "expansionState",
                UIA_RANGE_VALUE_PROPERTY_ID => "rangeValue",
                _ => return Ok(()),
            };
            let mut signal = JsonObject::new();
            signal.insert("property".to_string(), json!(name));
            self.buffer.record("uia_property_changed", signal);
            Ok(())
        }
    }

    // Keep failed handler removals leased until acknowledged; retry without a busy loop.
    const CLEANUP_RETRY_INITIAL_DELAY: Duration = Duration::from_millis(250);
    const CLEANUP_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

    struct CleanupRetrySchedule {
        attempted: bool,
        retry_at: Option<Instant>,
        next_delay: Duration,
    }

    impl Default for CleanupRetrySchedule {
        fn default() -> Self {
            Self {
                attempted: false,
                retry_at: None,
                next_delay: CLEANUP_RETRY_INITIAL_DELAY,
            }
        }
    }

    impl CleanupRetrySchedule {
        fn begin_attempt(&mut self) {
            self.attempted = true;
            self.retry_at = None;
        }

        fn schedule_retry(&mut self, now: Instant) {
            self.retry_at = Some(now + self.next_delay);
            self.next_delay = self
                .next_delay
                .checked_mul(2)
                .unwrap_or(CLEANUP_RETRY_MAX_DELAY)
                .min(CLEANUP_RETRY_MAX_DELAY);
        }

        fn acknowledge(&mut self) {
            self.retry_at = None;
        }

        fn is_due(&self, now: Instant) -> bool {
            !self.attempted || self.retry_at.is_some_and(|retry_at| now >= retry_at)
        }

        fn next_deadline(&self, expires_at: Instant) -> Option<Instant> {
            if self.attempted {
                self.retry_at
            } else {
                Some(expires_at)
            }
        }
    }

    struct Registration {
        element: IUIAutomationElement,
        structure: Option<IUIAutomationStructureChangedEventHandler>,
        property: Option<IUIAutomationPropertyChangedEventHandler>,
        buffer: Arc<EventBuffer>,
        cleanup_retry: CleanupRetrySchedule,
    }

    impl Registration {
        fn cleanup(&mut self, automation: &IUIAutomation) -> Result<JsonObject, ProviderError> {
            self.cleanup_retry.begin_attempt();
            self.buffer.cancel(CancellationReason::HandlerCleanup);
            self.buffer.phase.store(CLOSING, Ordering::Release);
            let mut failures = Vec::new();
            if let Some(handler) = &self.property {
                self.buffer.cleanup_attempts.fetch_add(1, Ordering::Relaxed);
                match unsafe {
                    automation.RemovePropertyChangedEventHandler(&self.element, handler)
                } {
                    Ok(()) => {
                        self.buffer
                            .cleanup_acknowledgements
                            .fetch_add(1, Ordering::Relaxed);
                        self.property = None;
                    }
                    Err(error) => failures.push(native_error("remove_property_handler", error)),
                }
            }
            if let Some(handler) = &self.structure {
                self.buffer.cleanup_attempts.fetch_add(1, Ordering::Relaxed);
                match unsafe {
                    automation.RemoveStructureChangedEventHandler(&self.element, handler)
                } {
                    Ok(()) => {
                        self.buffer
                            .cleanup_acknowledgements
                            .fetch_add(1, Ordering::Relaxed);
                        self.structure = None;
                    }
                    Err(error) => failures.push(native_error("remove_structure_handler", error)),
                }
            }
            let pending =
                usize::from(self.property.is_some()) + usize::from(self.structure.is_some());
            self.buffer
                .pending_handlers
                .store(pending, Ordering::Relaxed);
            if pending == 0 {
                self.cleanup_retry.acknowledge();
            } else {
                self.cleanup_retry.schedule_retry(Instant::now());
            }
            for failure in &failures {
                self.buffer.diagnostic(failure);
            }
            self.buffer.phase.store(
                if pending == 0 { CLOSED } else { CLEANUP_FAILED },
                Ordering::Release,
            );
            let status = self.buffer.snapshot();
            if let Some(mut failure) = failures.into_iter().next() {
                failure
                    .payload
                    .insert("nativeUiaEvents".to_string(), json!(status));
                Err(failure)
            } else {
                Ok(status)
            }
        }
    }

    type Reply<T> = mpsc::Sender<Result<T, ProviderError>>;

    enum Command {
        Subscribe {
            buffer: Arc<EventBuffer>,
            reply: Reply<()>,
        },
        Close {
            buffer: Arc<EventBuffer>,
            reply: Option<Reply<JsonObject>>,
        },
    }

    #[derive(Default)]
    struct Metrics {
        running: AtomicBool,
        in_flight: Mutex<Option<(&'static str, Arc<EventBuffer>)>>,
        registrations: Mutex<Vec<Arc<EventBuffer>>>,
    }

    impl Metrics {
        fn update(&self, registrations: &HashMap<String, Registration>) {
            if let Ok(mut buffers) = self.registrations.lock() {
                *buffers = registrations
                    .values()
                    .map(|registration| Arc::clone(&registration.buffer))
                    .collect();
            }
        }

        fn snapshot(&self) -> JsonObject {
            let buffers = match self.registrations.lock() {
                Ok(buffers) => buffers.clone(),
                Err(_) => {
                    return json!({
                        "registrationMetricsAvailable": false,
                        "retainedRegistrationTargets": null,
                        "cleanupPendingTargets": null,
                        "cleanupFailuresAvailable": false,
                    })
                    .as_object()
                    .cloned()
                    .unwrap_or_default();
                }
            };
            let pending = buffers
                .iter()
                .filter(|buffer| {
                    let phase = buffer.phase.load(Ordering::Acquire);
                    buffer.pending_handlers.load(Ordering::Relaxed) > 0
                        && (matches!(phase, CLOSING | CLEANUP_FAILED)
                            || buffer.callbacks_cancelled())
                })
                .count();
            let failures: Vec<_> = buffers
                .iter()
                .filter(|buffer| buffer.phase.load(Ordering::Acquire) == CLEANUP_FAILED)
                .take(MAX_DIAGNOSTICS)
                .map(|buffer| buffer.snapshot())
                .collect();
            json!({
                "registrationMetricsAvailable": true,
                "retainedRegistrationTargets": buffers.len(),
                "cleanupPendingTargets": pending,
                "cleanupFailures": failures,
            })
            .as_object()
            .cloned()
            .unwrap_or_default()
        }
    }

    struct Worker {
        commands: mpsc::SyncSender<Command>,
        metrics: Arc<Metrics>,
    }
    static WORKER: OnceLock<Result<Worker, ProviderError>> = OnceLock::new();

    struct WorkerLifetime(Arc<Metrics>);

    impl Drop for WorkerLifetime {
        fn drop(&mut self) {
            let buffers = self
                .0
                .registrations
                .lock()
                .map(|buffers| buffers.clone())
                .unwrap_or_default();
            for buffer in buffers {
                buffer.cancel(CancellationReason::WorkerStopped);
            }
            if let Ok(in_flight) = self.0.in_flight.lock()
                && let Some((_, buffer)) = &*in_flight
            {
                buffer.cancel(CancellationReason::WorkerStopped);
            }
            self.0.running.store(false, Ordering::Release);
        }
    }

    fn worker() -> Result<&'static Worker, ProviderError> {
        WORKER
            .get_or_init(start_worker)
            .as_ref()
            .map_err(Clone::clone)
    }

    fn start_worker() -> Result<Worker, ProviderError> {
        let (commands, receive) = mpsc::sync_channel(MAX_COMMANDS);
        let (ready, initialized) = mpsc::channel();
        let metrics = Arc::new(Metrics::default());
        let worker_metrics = Arc::clone(&metrics);
        thread::Builder::new()
            .name("wcm-uia-events".to_string())
            .spawn(move || {
                let _lifetime = WorkerLifetime(Arc::clone(&worker_metrics));
                let apartment = match ComGuard::init_mta() {
                    Ok(apartment) => apartment,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                let automation = match create_automation() {
                    Ok(automation) => automation,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                worker_metrics.running.store(true, Ordering::Release);
                if ready.send(Ok(())).is_err() {
                    return;
                }
                run_worker(&automation, receive, &worker_metrics);
                drop(automation);
                drop(apartment);
            })
            .map_err(|error| {
                ProviderError::unavailable(format!("Start UIA event worker failed: {error}"))
            })?;
        initialized
            .recv_timeout(COMMAND_TIMEOUT)
            .map_err(|error| {
                let mut failure = ProviderError::unavailable(format!(
                    "UIA event worker startup was not acknowledged: {error}"
                ));
                failure
                    .payload
                    .insert("workerReleasePending".to_string(), json!(true));
                failure
            })??;
        Ok(Worker { commands, metrics })
    }

    fn native_error(stage: &str, error: windows::core::Error) -> ProviderError {
        let mut failure = ProviderError::unavailable(format!("UIA event {stage} failed: {error}"));
        failure
            .payload
            .insert("eventStage".to_string(), json!(stage));
        failure
            .payload
            .insert("hresult".to_string(), json!(format!("{:?}", error.code())));
        failure
    }

    fn subscribe_native(
        automation: &IUIAutomation,
        buffer: &Arc<EventBuffer>,
    ) -> Result<Registration, ProviderError> {
        buffer.check_registration("before_registration")?;
        let hwnd = find_window_by_hash(&buffer.hash).ok_or_else(|| {
            ProviderError::new(
                "target_not_found",
                "UIA event target window is no longer available.",
                JsonObject::new(),
            )
        })?;
        let element = unsafe { automation.ElementFromHandle(hwnd) }
            .map_err(|error| native_error("element_from_handle", error))?;
        Ok(Registration {
            element,
            structure: None,
            property: None,
            buffer: Arc::clone(buffer),
            cleanup_retry: CleanupRetrySchedule::default(),
        })
    }

    fn add_handlers(
        automation: &IUIAutomation,
        registration: &mut Registration,
    ) -> Result<(), ProviderError> {
        let buffer = &registration.buffer;
        buffer.check_registration("before_structure_handler")?;
        // Retain even an unconfirmed registration until a removal is acknowledged.
        let structure: IUIAutomationStructureChangedEventHandler = StructureHandler {
            buffer: Arc::clone(buffer),
        }
        .into();
        registration.structure = Some(structure.clone());
        buffer.pending_handlers.store(1, Ordering::Relaxed);
        buffer.registration_attempts.fetch_add(1, Ordering::Relaxed);
        unsafe {
            automation.AddStructureChangedEventHandler(
                &registration.element,
                TreeScope_Subtree,
                None,
                &structure,
            )
        }
        .map_err(|error| native_error("add_structure_handler", error))?;
        buffer
            .registration_acknowledgements
            .fetch_add(1, Ordering::Relaxed);
        buffer.check_registration("after_structure_handler")?;
        let property: IUIAutomationPropertyChangedEventHandler = PropertyHandler {
            buffer: Arc::clone(buffer),
        }
        .into();
        registration.property = Some(property.clone());
        buffer.pending_handlers.store(2, Ordering::Relaxed);
        buffer.registration_attempts.fetch_add(1, Ordering::Relaxed);
        unsafe {
            automation.AddPropertyChangedEventHandlerNativeArray(
                &registration.element,
                TreeScope_Subtree,
                None,
                &property,
                &PROPERTIES,
            )
        }
        .map_err(|error| native_error("add_property_handler", error))?;
        buffer
            .registration_acknowledgements
            .fetch_add(1, Ordering::Relaxed);
        buffer.phase.store(ACTIVE, Ordering::Release);
        Ok(())
    }

    fn run_worker(
        automation: &IUIAutomation,
        commands: mpsc::Receiver<Command>,
        metrics: &Metrics,
    ) {
        let mut registrations: HashMap<String, Registration> = HashMap::new();
        loop {
            registrations.retain(|_, registration| {
                let cancelled = registration.buffer.is_cancelled();
                if cancelled && registration.cleanup_retry.is_due(Instant::now()) {
                    if let Ok(mut in_flight) = metrics.in_flight.lock() {
                        *in_flight = Some((
                            "expired_or_cancelled_cleanup",
                            Arc::clone(&registration.buffer),
                        ));
                    }
                    let retain = registration.cleanup(automation).is_err();
                    if let Ok(mut in_flight) = metrics.in_flight.lock() {
                        *in_flight = None;
                    }
                    return retain;
                }
                true
            });
            metrics.update(&registrations);
            let deadline = registrations
                .values()
                .filter_map(|r| r.cleanup_retry.next_deadline(r.buffer.expires_at))
                .min();
            let received = match deadline {
                Some(deadline) => {
                    commands.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => commands
                    .recv()
                    .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
            };
            let command = match received {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            if let Ok(mut in_flight) = metrics.in_flight.lock() {
                let (stage, buffer) = match &command {
                    Command::Subscribe { buffer, .. } => ("registering", buffer),
                    Command::Close { buffer, .. } => ("removing", buffer),
                };
                *in_flight = Some((stage, Arc::clone(buffer)));
            }
            match command {
                Command::Subscribe { buffer, reply } => {
                    let result = if registrations.len() >= MAX_REGISTRATIONS {
                        Err(ProviderError::unavailable(
                            "Native UIA registration capacity is exhausted.",
                        ))
                    } else if registrations.contains_key(&buffer.id) {
                        Err(ProviderError::new(
                            "validation_failed",
                            "UIA session is already registered.",
                            JsonObject::new(),
                        ))
                    } else {
                        match subscribe_native(automation, &buffer) {
                            Err(error) => Err(error),
                            Ok(mut registration) => {
                                let mut result = add_handlers(automation, &mut registration);
                                if result.is_ok() {
                                    result = buffer.check_registration("after_registration");
                                }
                                // Before the first add attempt there is nothing to remove.
                                // Let the registration failure below set the terminal state.
                                if result.is_err() && buffer.pending_handlers.load(Ordering::Relaxed) > 0 {
                                    buffer
                                        .note_cancellation(CancellationReason::RegistrationFailed);
                                    let _ = registration.cleanup(automation);
                                }
                                if result.is_ok()
                                    || buffer.pending_handlers.load(Ordering::Relaxed) > 0
                                {
                                    registrations.insert(buffer.id.clone(), registration);
                                }
                                result
                            }
                        }
                    };
                    if let Err(error) = &result {
                        buffer.cancel(CancellationReason::RegistrationFailed);
                        if buffer.phase.load(Ordering::Acquire) == PREPARING {
                            buffer.phase.store(FAILED, Ordering::Release);
                        }
                        buffer.diagnostic(error);
                    }
                    metrics.update(&registrations);
                    if reply.send(result).is_err() {
                        buffer.cancel(CancellationReason::RegistrationReplyAbandoned);
                    }
                }
                Command::Close { buffer, reply } => {
                    let owns_registration = registrations
                        .get(&buffer.id)
                        .is_some_and(|registration| Arc::ptr_eq(&registration.buffer, &buffer));
                    let result = if owns_registration {
                        let Some(registration) = registrations.get_mut(&buffer.id) else {
                            continue;
                        };
                        if registration.cleanup_retry.attempted && reply.is_none() {
                            Err(ProviderError::unavailable(
                                "UIA handler removal remains unacknowledged.",
                            ))
                        } else {
                            registration.cleanup(automation)
                        }
                    } else {
                        if buffer.pending_handlers.load(Ordering::Relaxed) == 0 {
                            Ok(buffer.snapshot())
                        } else {
                            Err(ProviderError::unavailable(
                                "UIA registration ownership is unavailable; removal is unconfirmed.",
                            ))
                        }
                    };
                    if owns_registration && buffer.pending_handlers.load(Ordering::Relaxed) == 0 {
                        registrations.remove(&buffer.id);
                    }
                    // Registration::cleanup records removal. A queued Close can also
                    // arrive after registration failed without installing any handlers.
                    metrics.update(&registrations);
                    if let Some(reply) = reply {
                        let _ = reply.send(result);
                    }
                }
            }
            if let Ok(mut in_flight) = metrics.in_flight.lock() {
                *in_flight = None;
            }
        }
        for registration in registrations.values_mut() {
            registration
                .buffer
                .note_cancellation(CancellationReason::WorkerStopped);
            let _ = registration.cleanup(automation);
        }
        registrations.retain(|_, registration| {
            registration.buffer.pending_handlers.load(Ordering::Relaxed) > 0
        });
        metrics.update(&registrations);
    }

    pub(super) struct Lease {
        pub(super) buffer: Arc<EventBuffer>,
        commands: mpsc::SyncSender<Command>,
    }

    impl Lease {
        pub(super) fn cleanup_complete(&self) -> bool {
            // A failed registration with no handlers has nothing to remove.
            // A redundant Close could replace FAILED before the caller samples it.
            matches!(self.buffer.phase.load(Ordering::Acquire), CLOSED | FAILED)
                && self.buffer.pending_handlers.load(Ordering::Relaxed) == 0
        }

        pub(super) fn cancel(&self) {
            self.cancel_with_reason(CancellationReason::SubscriptionCancelled);
        }

        fn cancel_with_reason(&self, reason: CancellationReason) {
            self.buffer.cancel(reason);
            if self.cleanup_complete() {
                return;
            }
            if let Err(error) = self.commands.try_send(Command::Close {
                buffer: Arc::clone(&self.buffer),
                reply: None,
            }) {
                self.buffer.diagnostic(&ProviderError::unavailable(format!(
                    "UIA cleanup scheduling failed: {error}"
                )));
            }
        }

        pub(super) fn close(&self) -> Result<JsonObject, ProviderError> {
            self.buffer.cancel(CancellationReason::ExplicitClose);
            // TTL cleanup or an earlier close can finish after its caller stopped waiting.
            if self.cleanup_complete() {
                return Ok(self.buffer.snapshot());
            }
            let (reply, receive) = mpsc::channel();
            self.commands
                .try_send(Command::Close {
                    buffer: Arc::clone(&self.buffer),
                    reply: Some(reply),
                })
                .map_err(|error| {
                    ProviderError::unavailable(format!(
                        "UIA cleanup command was not queued: {error}"
                    ))
                })?;
            receive.recv_timeout(COMMAND_TIMEOUT).map_err(|error| {
                ProviderError::unavailable(format!("UIA cleanup was not acknowledged: {error}"))
            })?
        }
    }

    impl Drop for Lease {
        fn drop(&mut self) {
            self.cancel_with_reason(CancellationReason::LeaseReleased);
        }
    }

    #[cfg(test)]
    pub(super) fn test_only_lease() -> NativeSubscription {
        // Lifecycle state only: no UIA worker, target, or native handler is created.
        let (commands, receive) = mpsc::sync_channel(1);
        drop(receive);
        NativeSubscription {
            lease: Arc::new(Lease {
                buffer: Arc::new(EventBuffer::new(
                    "controlled-session".to_string(),
                    "controlled-window".to_string(),
                    Instant::now() + Duration::from_secs(30),
                )),
                commands,
            }),
        }
    }

    #[cfg(test)]
    pub(super) fn test_only_cleanup_retry() -> (NativeSubscription, thread::JoinHandle<usize>) {
        // Controlled command acknowledgements; no COM object or native handler is created.
        let (commands, receive) = mpsc::sync_channel(8);
        let buffer = Arc::new(EventBuffer::new(
            "controlled-session".to_string(), "controlled-window".to_string(),
            Instant::now() + Duration::from_secs(30),
        ));
        buffer.phase.store(ACTIVE, Ordering::Release);
        buffer.pending_handlers.store(2, Ordering::Relaxed);
        let subscription = NativeSubscription { lease: Arc::new(Lease { buffer, commands }) };
        let worker = thread::spawn(move || {
            let mut attempts = 0;
            while let Ok(command) = receive.recv_timeout(COMMAND_TIMEOUT) {
                let Command::Close { buffer, reply: Some(reply) } = command else { continue };
                attempts += 1;
                buffer.cleanup_attempts.fetch_add(2, Ordering::Relaxed);
                if attempts == 1 {
                    buffer.phase.store(CLEANUP_FAILED, Ordering::Release);
                    reply.send(Err(ProviderError::unavailable("controlled removal failure"))).unwrap();
                } else {
                    buffer.pending_handlers.store(0, Ordering::Relaxed);
                    buffer.cleanup_acknowledgements.store(2, Ordering::Relaxed);
                    buffer.phase.store(CLOSED, Ordering::Release);
                    reply.send(Ok(buffer.snapshot())).unwrap();
                    return attempts;
                }
            }
            attempts
        });
        (subscription, worker)
    }

    #[cfg(test)]
    pub(super) fn test_only_failed_subscription() -> (SubscriptionFailure, thread::JoinHandle<usize>) {
        let (subscription, worker) = test_only_cleanup_retry();
        let buffer = &subscription.lease.buffer;
        buffer.phase.store(CLEANUP_FAILED, Ordering::Release);
        buffer.registration_attempts.store(2, Ordering::Relaxed);
        buffer.registration_acknowledgements.store(1, Ordering::Relaxed);
        buffer.cancel(CancellationReason::RegistrationFailed);
        let error = ProviderError::unavailable("controlled partial registration failure");
        (failed_subscription(subscription.lease, error), worker)
    }

    fn acknowledged_subscription(lease: Arc<Lease>) -> Result<NativeSubscription, SubscriptionFailure> {
        if let Err(error) = lease.buffer.check_registration("registration_reply") {
            return Err(failed_subscription(lease, error));
        }
        Ok(NativeSubscription { lease })
    }

    fn failed_subscription(lease: Arc<Lease>, mut error: ProviderError) -> SubscriptionFailure {
        let buffer = Arc::clone(&lease.buffer);
        // Cancel callbacks and record scheduling failures before sampling. Keep the
        // lease until handler removal is acknowledged so callers can retry close.
        lease.cancel_with_reason(CancellationReason::RegistrationFailed);
        let cleanup = if lease.cleanup_complete() { None } else { Some(NativeSubscription { lease }) };
        error
            .payload
            .insert("nativeUiaEvents".to_string(), json!(buffer.snapshot()));
        SubscriptionFailure { error, cleanup }
    }

    pub(super) fn subscribe(
        session_id: &str,
        hash: &str,
        ttl: Duration,
    ) -> Result<NativeSubscription, SubscriptionFailure> {
        let expires_at = Instant::now() + ttl;
        let buffer = Arc::new(EventBuffer::new(
            session_id.to_string(),
            hash.to_string(),
            expires_at,
        ));
        if let Err(mut error) = buffer.check_registration("before_worker") {
            error.payload.insert("nativeUiaSubscriptionAttempted".into(), json!(false));
            return Err(error.into());
        }
        register(buffer, &worker()?.commands)
    }

    fn register(
        buffer: Arc<EventBuffer>,
        commands: &mpsc::SyncSender<Command>,
    ) -> Result<NativeSubscription, SubscriptionFailure> {
        // Initializing the shared MTA can consume the rest of this session's TTL.
        buffer.check_registration("before_registration_queue")?;
        let lease = Arc::new(Lease {
            buffer: Arc::clone(&buffer),
            commands: commands.clone(),
        });
        let (reply, receive) = mpsc::channel();
        if let Err(error) = commands.try_send(Command::Subscribe {
            buffer: Arc::clone(&buffer),
            reply,
        }) {
            buffer.cancel(CancellationReason::RegistrationQueueFailed);
            buffer.phase.store(FAILED, Ordering::Release);
            let failure = ProviderError::unavailable(format!(
                "UIA registration command was not queued: {error}"
            ));
            return Err(failed_subscription(lease, failure));
        }
        let remaining = buffer.expires_at.saturating_duration_since(Instant::now());
        match receive.recv_timeout(remaining.min(COMMAND_TIMEOUT)) {
            Ok(Ok(())) => acknowledged_subscription(lease),
            Ok(Err(error)) => Err(failed_subscription(lease, error)),
            Err(error) => {
                let mut failure = match error {
                    mpsc::RecvTimeoutError::Timeout if Instant::now() >= buffer.expires_at => {
                        buffer.cancel(CancellationReason::TtlExpired);
                        buffer.registration_cancelled("registration_wait")
                    }
                    _ => {
                        buffer.cancel(CancellationReason::RegistrationOutcomeUnconfirmed);
                        ProviderError::unavailable(format!(
                            "UIA registration outcome is unconfirmed: {error}"
                        ))
                    }
                };
                failure
                    .payload
                    .insert("registrationOutcomeUnconfirmed".to_string(), json!(true));
                Err(failed_subscription(lease, failure))
            }
        }
    }

    pub(super) fn registry_status() -> JsonObject {
        let mut status = json!({
            "threadModel": "process_shared_mta", "maxRegistrationTargets": MAX_REGISTRATIONS,
            "maxPendingCommands": MAX_COMMANDS, "commandTimeoutMs": COMMAND_TIMEOUT.as_millis(),
            "workerLifetime": "process", "handlerLifetime": "session_ttl_or_explicit_close",
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        match WORKER.get() {
            None => {
                status.insert("workerState".to_string(), json!("not_started"));
            }
            Some(Err(error)) => {
                status.insert("workerState".to_string(), json!("startup_failed"));
                status.insert("error".to_string(), json!({ "code": error.code, "message": error.message, "evidence": error.payload }));
            }
            Some(Ok(worker)) => {
                let running = worker.metrics.running.load(Ordering::Acquire);
                status.insert(
                    "workerState".to_string(),
                    json!(if running { "running" } else { "stopped" }),
                );
                status.insert("workerRestartRequired".to_string(), json!(!running));
                match worker.metrics.in_flight.lock() {
                    Ok(in_flight) => {
                        status.insert("inFlightCommand".to_string(), match &*in_flight {
                            Some((stage, buffer)) => json!({
                                "stage": stage, "sessionId": buffer.id, "nativeUiaEvents": buffer.snapshot(),
                            }),
                            None => Value::Null,
                        });
                    }
                    Err(_) => {
                        status.insert("inFlightCommandAvailable".to_string(), json!(false));
                    }
                }
                status.extend(worker.metrics.snapshot());
            }
        }
        status
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn buffer() -> Arc<EventBuffer> {
            Arc::new(EventBuffer::new(
                "controlled-session".to_string(),
                "controlled-window".to_string(),
                Instant::now() + Duration::from_secs(30),
            ))
        }

        #[test]
        fn cleanup_retry_schedule_uses_bounded_backoff_without_early_wakeups() {
            let started_at = Instant::now();
            let expires_at = started_at + Duration::from_secs(90);
            let mut schedule = CleanupRetrySchedule::default();
            assert_eq!(schedule.next_deadline(expires_at), Some(expires_at));
            assert!(schedule.is_due(started_at));

            let mut attempted_at = started_at;
            let mut expected_delay = CLEANUP_RETRY_INITIAL_DELAY;
            for _ in 0..10 {
                schedule.begin_attempt();
                schedule.schedule_retry(attempted_at);
                let retry_at = attempted_at + expected_delay;
                assert_eq!(schedule.next_deadline(expires_at), Some(retry_at));
                assert!(!schedule.is_due(retry_at - Duration::from_nanos(1)));
                assert!(schedule.is_due(retry_at));
                attempted_at = retry_at;
                expected_delay = expected_delay
                    .checked_mul(2)
                    .unwrap_or(CLEANUP_RETRY_MAX_DELAY)
                    .min(CLEANUP_RETRY_MAX_DELAY);
            }

            assert_eq!(expected_delay, CLEANUP_RETRY_MAX_DELAY);
            schedule.begin_attempt();
            schedule.acknowledge();
            assert_eq!(schedule.next_deadline(expires_at), None);
            assert!(!schedule.is_due(attempted_at + CLEANUP_RETRY_MAX_DELAY));
        }

        #[test]
        fn com_callbacks_map_signals_without_reading_senders_or_property_values() {
            let buffer = buffer();
            let property: IUIAutomationPropertyChangedEventHandler = PropertyHandler {
                buffer: Arc::clone(&buffer),
            }
            .into();
            for id in PROPERTIES {
                unsafe {
                    property.HandlePropertyChangedEvent(
                        None,
                        id,
                        &VARIANT::from("must-not-enter-event-buffer"),
                    )
                }
                .unwrap();
            }
            unsafe {
                property.HandlePropertyChangedEvent(None, UIA_PROPERTY_ID(-1), &VARIANT::default())
            }
            .unwrap();
            let structure: IUIAutomationStructureChangedEventHandler = StructureHandler {
                buffer: Arc::clone(&buffer),
            }
            .into();
            for change in 0..=6 {
                unsafe {
                    structure.HandleStructureChangedEvent(
                        None,
                        StructureChangeType(change),
                        std::ptr::null(),
                    )
                }
                .unwrap();
            }
            let batch = buffer.drain().unwrap();
            assert_eq!(batch.events.len(), 14);
            let properties: Vec<_> = batch.events[..7]
                .iter()
                .map(|event| event["property"].as_str().unwrap())
                .collect();
            assert_eq!(properties, ["name", "enabled", "offscreen", "value", "toggleState", "expansionState", "rangeValue"]);
            assert_eq!(batch.events[7]["changeType"], json!("child_added"));
            assert_eq!(batch.events[13]["changeType"], json!("unknown"));
            assert!(batch.events.iter().all(|event| {
                event["eventSource"] == json!("uia-native")
                    && event["windowHandleHash"] == json!("controlled-window")
                    && event["verified"] == json!(false)
                    && !event.contains_key("sender")
                    && !event.contains_key("newValue")
                    && !event.contains_key("runtimeId")
            }));
            assert!(!json!(batch.events).to_string().contains("must-not-enter"));
        }

        #[test]
        fn close_reuses_completed_removal_after_a_lost_reply() {
            let buffer = buffer();
            buffer.phase.store(ACTIVE, Ordering::Release);
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            buffer.registration_attempts.store(2, Ordering::Relaxed);
            buffer.registration_acknowledgements.store(2, Ordering::Relaxed);
            let (commands, receive) = mpsc::sync_channel(1);
            let lease = Lease { buffer, commands };
            let worker = thread::spawn(move || {
                let Command::Close { buffer, reply: Some(reply) } = receive.recv().unwrap() else {
                    panic!("expected an explicit close");
                };
                buffer.cleanup_attempts.store(2, Ordering::Relaxed);
                buffer.cleanup_acknowledgements.store(2, Ordering::Relaxed);
                buffer.pending_handlers.store(0, Ordering::Relaxed);
                buffer.phase.store(CLOSED, Ordering::Release);
                drop(reply);
            });
            assert!(lease.close().unwrap_err().message.contains("not acknowledged"));
            worker.join().unwrap();
            let status = lease.close().unwrap();
            assert_eq!(status["registrationState"], "closed");
            assert_eq!(status["pendingHandlerCount"], 0);
            assert_eq!(status["cleanupAcknowledgements"], 2);
            assert_eq!(status["cleanupAttempts"], 2);
            assert_eq!(status["verified"], false);
        }

        #[test]
        fn zero_pending_handlers_without_closed_state_still_requires_a_reply() {
            let (commands, receive) = mpsc::sync_channel(1);
            drop(receive);
            let lease = Lease { buffer: buffer(), commands };
            assert!(lease.close().unwrap_err().message.contains("not queued"));
        }

        #[test]
        fn cleanup_command_rejection_cancels_callbacks_without_claiming_release() {
            let buffer = buffer();
            buffer.phase.store(ACTIVE, Ordering::Release);
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            let (commands, receive) = mpsc::sync_channel(1);
            assert!(
                commands
                    .try_send(Command::Close {
                        buffer: Arc::clone(&buffer),
                        reply: None,
                    })
                    .is_ok()
            );
            let lease = Lease {
                buffer: Arc::clone(&buffer),
                commands,
            };
            assert_eq!(lease.close().unwrap_err().code, "provider_unavailable");
            let status = buffer.snapshot();
            assert_eq!(status["callbacksCancelled"], json!(true));
            assert_eq!(status["cancellationReason"], json!("explicit_close"));
            assert_eq!(status["pendingHandlerCount"], json!(2));
            assert_eq!(status["cleanupAcknowledgements"], json!(0));
            drop(lease);
            assert_eq!(
                buffer.snapshot()["diagnostics"].as_array().unwrap().len(),
                1
            );
            drop(receive);
        }

        #[test]
        fn only_the_last_lease_clone_schedules_drop_cleanup() {
            let buffer = buffer();
            let (commands, receive) = mpsc::sync_channel(1);
            let subscription = NativeSubscription {
                lease: Arc::new(Lease {
                    buffer: Arc::clone(&buffer),
                    commands,
                }),
            };
            let last = subscription.clone();
            drop(subscription);
            assert!(!buffer.callbacks_cancelled());
            assert_eq!(buffer.snapshot()["cancellationReason"], Value::Null);
            assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
            drop(last);
            assert!(buffer.callbacks_cancelled());
            assert_eq!(
                buffer.snapshot()["cancellationReason"],
                json!("lease_released")
            );
            assert!(matches!(
                receive.try_recv(),
                Ok(Command::Close { reply: None, .. })
            ));
        }

        #[test]
        fn expired_setup_skips_worker_start_and_registration_queue() {
            let before = registry_status();
            let failure = subscribe("expired", "target", Duration::ZERO).unwrap_err();
            assert!(failure.cleanup.is_none());
            let error = failure.error;
            assert_eq!(error.code, "timeout");
            assert_eq!(error.payload["eventStage"], "before_worker");
            assert_eq!(error.payload["nativeUiaSubscriptionAttempted"], false);
            assert_eq!(registry_status()["workerState"], before["workerState"]);

            let expired = Arc::new(EventBuffer::new("expired".into(), "target".into(), Instant::now()));
            let (commands, receive) = mpsc::sync_channel(1);
            let failure = register(expired, &commands).unwrap_err();
            assert!(failure.cleanup.is_none());
            let error = failure.error;
            assert_eq!(error.code, "timeout");
            assert_eq!(error.payload["eventStage"], "before_registration_queue");
            assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Empty)));
        }

        #[test]
        fn registration_wait_expires_without_claiming_handler_removal() {
            let buffer = Arc::new(EventBuffer::new(
                "waiting".into(), "target".into(), Instant::now() + Duration::from_millis(100),
            ));
            // Keep the registration in the queue without a worker to acknowledge it.
            let (commands, receive) = mpsc::sync_channel(2);
            let started = Instant::now();
            let failure = register(buffer, &commands).unwrap_err();
            assert!(failure.cleanup.is_some());
            let error = &failure.error;
            assert!(started.elapsed() < COMMAND_TIMEOUT);
            assert_eq!(error.code, "timeout");
            assert_eq!(error.payload["eventStage"], "registration_wait");
            assert_eq!(error.payload["registrationOutcomeUnconfirmed"], true);
            let status = &error.payload["nativeUiaEvents"];
            assert_eq!(status["cancellationReason"], "session_ttl_expired");
            assert_eq!(status["callbacksCancelled"], true);
            assert_eq!(status["cleanupAcknowledgements"], 0);
            assert!(matches!(receive.try_recv(), Ok(Command::Subscribe { .. })));
            assert!(matches!(receive.try_recv(), Ok(Command::Close { reply: None, .. })));
        }

        #[test]
        fn an_expired_registration_reply_does_not_create_a_subscription() {
            let buffer = Arc::new(EventBuffer::new(
                "expired-registration".to_string(),
                "controlled-window".to_string(),
                Instant::now(),
            ));
            buffer.phase.store(ACTIVE, Ordering::Release);
            buffer.registration_attempts.store(2, Ordering::Relaxed);
            buffer
                .registration_acknowledgements
                .store(2, Ordering::Relaxed);
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            let (commands, receive) = mpsc::sync_channel(1);
            let failure = acknowledged_subscription(Arc::new(Lease {
                buffer: Arc::clone(&buffer),
                commands,
            }))
            .unwrap_err();
            assert!(failure.cleanup.is_some());
            assert_eq!(failure.error.code, "timeout");
            assert_eq!(failure.error.payload["eventStage"], json!("registration_reply"));
            let status = &failure.error.payload["nativeUiaEvents"];
            assert_eq!(status["cancellationReason"], json!("session_ttl_expired"));
            assert_eq!(status["ttlExpired"], json!(true));
            assert_eq!(status["callbacksCancelled"], json!(true));
            assert_eq!(status["registrationAcknowledgements"], json!(2));
            assert_eq!(status["pendingHandlerCount"], json!(2));
            assert_eq!(status["cleanupAcknowledgements"], json!(0));
            assert_eq!(status["verified"], json!(false));
            let Command::Close {
                buffer: scheduled,
                reply: None,
            } = receive.try_recv().unwrap()
            else {
                panic!("the failed subscription must schedule cleanup without claiming acknowledgement");
            };
            assert!(Arc::ptr_eq(&scheduled, &buffer));
            assert_eq!(buffer.snapshot()["pendingHandlerCount"], json!(2));
        }

        #[test]
        fn expired_registration_reply_retains_cleanup_queue_failure() {
            let buffer = Arc::new(EventBuffer::new(
                "expired-registration".to_string(),
                "controlled-window".to_string(),
                Instant::now(),
            ));
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            let (commands, receive) = mpsc::sync_channel(1);
            commands
                .try_send(Command::Close {
                    buffer: Arc::clone(&buffer),
                    reply: None,
                })
                .unwrap();
            let failure = acknowledged_subscription(Arc::new(Lease {
                buffer: Arc::clone(&buffer),
                commands,
            }))
            .unwrap_err();
            assert!(failure.cleanup.is_some());
            assert_eq!(failure.error.code, "timeout");
            assert_eq!(failure.error.payload["degradedReason"], "native_subscription_ttl_expired");
            let status = &failure.error.payload["nativeUiaEvents"];
            assert_eq!(status["cancellationReason"], json!("session_ttl_expired"));
            assert_eq!(status["callbacksCancelled"], json!(true));
            assert_eq!(status["pendingHandlerCount"], json!(2));
            assert_eq!(status["cleanupAcknowledgements"], json!(0));
            let diagnostics = status["diagnostics"].as_array().unwrap();
            assert_eq!(diagnostics.len(), 1);
            assert_eq!(diagnostics[0]["code"], json!("provider_unavailable"));
            assert!(
                diagnostics[0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("UIA cleanup scheduling failed")
            );
            assert_eq!(status["verified"], json!(false));
            drop(receive);
        }

        #[test]
        fn queued_close_after_cancelled_registration_preserves_failure() {
            let _apartment = ComGuard::init_mta().unwrap();
            let automation = create_automation().unwrap();
            let buffer = buffer();
            let (commands, receive) = mpsc::sync_channel(2);
            let (reply, registration) = mpsc::channel();
            commands.try_send(Command::Subscribe { buffer: Arc::clone(&buffer), reply }).unwrap();
            // The caller stopped waiting before the worker serviced either command.
            buffer.cancel(CancellationReason::RegistrationOutcomeUnconfirmed);
            drop(Lease { buffer: Arc::clone(&buffer), commands });
            run_worker(&automation, receive, &Metrics::default());
            let failure = registration.try_recv().unwrap().unwrap_err();
            assert_eq!(failure.payload["eventStage"], "before_registration");
            let status = buffer.snapshot();
            assert_eq!(status["registrationState"], "failed");
            assert_eq!(status["registrationAttempts"], 0);
            assert_eq!(status["pendingHandlerCount"], 0);
            assert_eq!(status["cleanupAttempts"], 0);
            assert_eq!(status["cleanupAcknowledgements"], 0);
            assert_eq!(status["verified"], false);
        }

        #[test]
        fn failed_registration_keeps_failure_without_skipping_pending_cleanup() {
            for (phase, pending, should_close) in [(FAILED, 0, false), (FAILED, 1, true), (PREPARING, 0, true)] {
                let buffer = buffer();
                buffer.pending_handlers.store(pending, Ordering::Relaxed);
                buffer.phase.store(phase, Ordering::Release);
                let (commands, receive) = mpsc::sync_channel(1);
                let lease = Arc::new(Lease { buffer: Arc::clone(&buffer), commands });
                let failure = failed_subscription(lease, ProviderError::unavailable("registration failed"));
                assert_eq!(failure.cleanup.is_some(), should_close);
                assert_eq!(failure.error.message, "registration failed");
                let status = &failure.error.payload["nativeUiaEvents"];
                assert_eq!(status["pendingHandlerCount"], pending);
                if phase == FAILED {
                    assert_eq!(status["registrationState"], "failed");
                }
                if should_close {
                    assert!(matches!(receive.try_recv(), Ok(Command::Close { reply: None, .. })));
                } else {
                    assert!(matches!(receive.try_recv(), Err(mpsc::TryRecvError::Disconnected)));
                }
            }
        }

        #[test]
        fn partial_registration_failure_retains_lease_for_explicit_cleanup_retries() {
            let (failure, worker) = test_only_failed_subscription();
            let SubscriptionFailure { error, cleanup } = failure;
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.message, "controlled partial registration failure");
            let original_status = &error.payload["nativeUiaEvents"];
            assert_eq!(original_status["registrationAcknowledgements"], 1);
            assert_eq!(original_status["callbacksCancelled"], true);
            assert_eq!(original_status["cancellationReason"], "registration_failed");
            assert_eq!(original_status["pendingHandlerCount"], 2);
            assert_eq!(original_status["cleanupAcknowledgements"], 0);
            let subscription = cleanup.expect("unacknowledged handlers require a retry lease");
            assert!(!subscription.cleanup_complete());
            let first = subscription.close().unwrap_err();
            assert_eq!(first.message, "controlled removal failure");
            assert_eq!(first.payload["nativeUiaEvents"]["pendingHandlerCount"], 2);
            assert_eq!(first.payload["nativeUiaEvents"]["cleanupAcknowledgements"], 0);
            assert!(!subscription.cleanup_complete());
            let closed = subscription.close().unwrap();
            assert!(subscription.cleanup_complete());
            assert_eq!(closed["registrationState"], "closed");
            assert_eq!(closed["pendingHandlerCount"], 0);
            assert_eq!(closed["cleanupAcknowledgements"], 2);
            assert_eq!(closed["cancellationReason"], "registration_failed");
            assert_eq!(original_status["pendingHandlerCount"], 2);
            assert_eq!(worker.join().unwrap(), 2);
        }

        #[test]
        fn cleanup_acknowledgement_reports_the_worker_outcome() {
            let buffer = buffer();
            let (commands, receive) = mpsc::sync_channel(1);
            let subscription = NativeSubscription {
                lease: Arc::new(Lease {
                    buffer: Arc::clone(&buffer),
                    commands,
                }),
            };
            let worker = thread::spawn(move || {
                let Command::Close {
                    buffer,
                    reply: Some(reply),
                } = receive.recv().unwrap()
                else {
                    unreachable!("an explicit close must request an acknowledgement");
                };
                buffer.pending_handlers.store(1, Ordering::Relaxed);
                buffer.phase.store(CLEANUP_FAILED, Ordering::Release);
                reply
                    .send(Err(ProviderError::unavailable(
                        "controlled removal failure",
                    )))
                    .unwrap();
            });
            let failure = subscription.close().unwrap_err();
            worker.join().unwrap();
            assert_eq!(failure.message, "controlled removal failure");
            assert_eq!(
                failure.payload["nativeUiaEvents"]["registrationState"],
                json!("cleanup_failed")
            );
            assert_eq!(
                failure.payload["nativeUiaEvents"]["pendingHandlerCount"],
                json!(1)
            );
            assert_eq!(failure.payload["nativeUiaEvents"]["verified"], json!(false));
        }

        #[test]
        fn cleanup_timeout_retains_pending_handler_state() {
            let buffer = buffer();
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            let (commands, receive) = mpsc::sync_channel(1);
            let (finish, finished) = mpsc::channel();
            let subscription = NativeSubscription {
                lease: Arc::new(Lease {
                    buffer: Arc::clone(&buffer),
                    commands,
                }),
            };
            let worker = thread::spawn(move || {
                let command = receive.recv().unwrap();
                // Hold the acknowledgement channel beyond the production close deadline.
                finished
                    .recv_timeout(COMMAND_TIMEOUT + Duration::from_secs(1))
                    .unwrap();
                drop(command);
            });
            let failure = subscription.close().unwrap_err();
            finish.send(()).unwrap();
            worker.join().unwrap();
            assert!(failure.message.contains("not acknowledged"));
            assert_eq!(
                failure.payload["nativeUiaEvents"]["pendingHandlerCount"],
                json!(2)
            );
            assert_eq!(
                failure.payload["nativeUiaEvents"]["cleanupAcknowledgements"],
                json!(0)
            );
            assert_eq!(
                failure.payload["nativeUiaEvents"]["callbacksCancelled"],
                json!(true)
            );
        }

        #[test]
        fn registry_metrics_observe_in_flight_cleanup_without_a_worker_publish() {
            let buffer = buffer();
            buffer.phase.store(ACTIVE, Ordering::Release);
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            let metrics = Arc::new(Metrics::default());
            metrics
                .registrations
                .lock()
                .unwrap()
                .push(Arc::clone(&buffer));
            assert_eq!(metrics.snapshot()["cleanupPendingTargets"], json!(0));
            buffer.phase.store(CLOSING, Ordering::Release);
            assert_eq!(metrics.snapshot()["cleanupPendingTargets"], json!(1));
            buffer.phase.store(CLEANUP_FAILED, Ordering::Release);
            buffer.diagnostic(&ProviderError::unavailable("controlled pending removal"));
            let status = metrics.snapshot();
            assert_eq!(
                status["cleanupFailures"][0]["pendingHandlerCount"],
                json!(2)
            );
            assert_eq!(
                status["cleanupFailures"][0]["diagnostics"][0]["message"],
                json!("controlled pending removal")
            );
            buffer.pending_handlers.store(0, Ordering::Relaxed);
            buffer.phase.store(CLOSED, Ordering::Release);
            assert_eq!(metrics.snapshot()["cleanupPendingTargets"], json!(0));
            assert_eq!(metrics.snapshot()["cleanupFailures"], json!([]));
            buffer.phase.store(ACTIVE, Ordering::Release);
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            metrics.running.store(true, Ordering::Release);
            drop(WorkerLifetime(Arc::clone(&metrics)));
            assert!(!metrics.running.load(Ordering::Acquire));
            assert!(buffer.callbacks_cancelled());
            assert_eq!(metrics.snapshot()["cleanupPendingTargets"], json!(1));
            assert_eq!(buffer.snapshot()["cleanupAcknowledgements"], json!(0));
        }
    }
}

#[cfg(all(windows, test))]
#[path = "uia_events_live_tests.rs"]
mod live_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer() -> EventBuffer {
        EventBuffer::new(
            "test-session".to_string(),
            "test-window".to_string(),
            Instant::now() + Duration::from_secs(30),
        )
    }

    #[test]
    fn native_event_queue_is_bounded_and_does_not_verify_target_state() {
        let buffer = buffer();
        for number in 0..MAX_EVENTS + 3 {
            let mut signal = JsonObject::new();
            signal.insert("number".to_string(), json!(number));
            buffer.record("uia_structure_changed", signal);
        }
        let batch = buffer.drain().unwrap();
        assert_eq!(batch.events.len(), MAX_EVENTS);
        assert_eq!(batch.events[0]["number"], json!(3));
        assert_eq!(batch.status["eventsDropped"], json!(3));
        assert_eq!(batch.status["eventsReceived"], json!(MAX_EVENTS + 3));
        assert_eq!(batch.status["nativeEventsComplete"], json!(false));
        assert!(
            batch
                .events
                .iter()
                .all(|event| event["verified"] == json!(false))
        );
        assert_eq!(buffer.drain().unwrap().events.len(), 0);
    }

    #[test]
    fn signal_wait_does_not_consume_events_or_lose_receipts_after_a_drain() {
        let buffer = buffer();
        let cursor = buffer.signal_cursor().unwrap();
        buffer.record("uia_property_changed", JsonObject::new());
        assert_eq!(buffer.drain().unwrap().events.len(), 1);
        buffer.record("uia_structure_changed", JsonObject::new());
        let now = Instant::now();
        let wake = buffer
            .wait_for_signal(cursor, now, now + Duration::from_secs(1))
            .unwrap();
        assert!(wake.signaled);
        assert_eq!(wake.cursor, 2);
        assert_eq!(buffer.snapshot()["signalCursor"], json!(2));
        assert_eq!(buffer.drain().unwrap().events.len(), 1);
        assert_eq!(buffer.snapshot()["verified"], json!(false));
    }

    #[test]
    fn a_receipt_between_sampling_and_waiting_wakes_the_waiter() {
        use std::sync::{Arc, mpsc};

        let buffer = Arc::new(buffer());
        let waiter = Arc::clone(&buffer);
        let (ready, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let cursor = waiter.signal_cursor().unwrap();
            ready.send(()).unwrap();
            let now = Instant::now();
            waiter
                .wait_for_signal(cursor, now, now + Duration::from_secs(1))
                .unwrap()
        });
        receive.recv_timeout(Duration::from_secs(1)).unwrap();
        buffer.record("uia_property_changed", JsonObject::new());
        let wake = worker.join().unwrap();
        assert!(wake.signaled);
        assert_eq!(wake.cursor, 1);
        assert_eq!(buffer.drain().unwrap().events.len(), 1);
    }

    #[test]
    fn signal_wait_coalesces_receipts_until_the_minimum_read_interval() {
        let buffer = buffer();
        let cursor = buffer.signal_cursor().unwrap();
        buffer.record("uia_property_changed", JsonObject::new());
        buffer.record("uia_structure_changed", JsonObject::new());
        let now = Instant::now();
        let not_before = now + Duration::from_millis(40);
        let wake = buffer
            .wait_for_signal(cursor, not_before, now + Duration::from_secs(1))
            .unwrap();
        assert!(Instant::now() >= not_before);
        assert!(wake.signaled);
        assert_eq!(wake.cursor, 2);
        assert_eq!(buffer.drain().unwrap().events.len(), 2);
    }

    #[test]
    fn notifications_without_receipts_require_a_periodic_recheck_not_a_state_claim() {
        let buffer = buffer();
        let cursor = buffer.signal_cursor().unwrap();
        buffer.signal.notify_all();
        let now = Instant::now();
        let deadline = now + Duration::from_millis(30);
        let wake = buffer.wait_for_signal(cursor, now, deadline).unwrap();
        assert!(Instant::now() >= deadline);
        assert!(!wake.signaled);
        assert_eq!(wake.cursor, cursor);
        assert_eq!(buffer.snapshot()["nativeEventsComplete"], json!(false));
        assert_eq!(buffer.snapshot()["verified"], json!(false));
    }

    #[test]
    fn cancellation_and_expiry_interrupt_waiting_without_confirming_handler_removal() {
        use std::sync::{Arc, mpsc};

        let buffer = Arc::new(buffer());
        buffer.pending_handlers.store(2, Ordering::Relaxed);
        let waiter = Arc::clone(&buffer);
        let (ready, receive) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let cursor = waiter.signal_cursor().unwrap();
            ready.send(()).unwrap();
            let now = Instant::now();
            waiter.wait_for_signal(cursor, now, now + Duration::from_secs(1))
        });
        receive.recv_timeout(Duration::from_secs(1)).unwrap();
        buffer.cancel(CancellationReason::SubscriptionCancelled);
        let error = worker.join().unwrap().unwrap_err();
        assert_eq!(error.code, "observation_cancelled");
        assert_eq!(
            error.payload["nativeUiaEvents"]["callbacksCancelled"],
            json!(true)
        );
        assert_eq!(
            error.payload["nativeUiaEvents"]["pendingHandlerCount"],
            json!(2)
        );
        assert_eq!(error.payload["verified"], json!(false));

        let expires_at = Instant::now() + Duration::from_millis(30);
        let expired = EventBuffer::new("expires".to_string(), "target".to_string(), expires_at);
        let cursor = expired.signal_cursor().unwrap();
        let error = expired
            .wait_for_signal(cursor, Instant::now(), expires_at + Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(error.code, "observation_cancelled");
        assert!(Instant::now() >= expires_at);
        assert_eq!(error.payload["nativeUiaEvents"]["eventsReceived"], json!(0));
        assert_eq!(error.payload["observationStatus"], "unavailable");
        assert_eq!(error.payload["dispatched"], false);
    }

    #[test]
    fn first_cancellation_reason_survives_later_expiry_and_cleanup() {
        for (reason, label) in [
            (CancellationReason::TtlExpired, "session_ttl_expired"),
            (
                CancellationReason::SubscriptionCancelled,
                "subscription_cancelled",
            ),
            (CancellationReason::ExplicitClose, "explicit_close"),
            (CancellationReason::LeaseReleased, "lease_released"),
            (
                CancellationReason::RegistrationFailed,
                "registration_failed",
            ),
            (
                CancellationReason::RegistrationQueueFailed,
                "registration_queue_failed",
            ),
            (
                CancellationReason::RegistrationOutcomeUnconfirmed,
                "registration_outcome_unconfirmed",
            ),
            (
                CancellationReason::RegistrationReplyAbandoned,
                "registration_reply_abandoned",
            ),
            (CancellationReason::WorkerStopped, "worker_stopped"),
            (CancellationReason::HandlerCleanup, "handler_cleanup"),
        ] {
            let mut buffer = buffer();
            buffer.record("uia_property_changed", JsonObject::new());
            buffer.pending_handlers.store(2, Ordering::Relaxed);
            if matches!(reason, CancellationReason::TtlExpired) {
                buffer.expires_at = Instant::now();
                assert!(buffer.is_cancelled());
            } else {
                buffer.cancel(reason);
                buffer.expires_at = Instant::now();
                assert!(buffer.is_cancelled());
            }
            buffer.cancel(CancellationReason::HandlerCleanup);
            buffer.note_cancellation(CancellationReason::RegistrationFailed);
            buffer.record("uia_property_changed", JsonObject::new());
            let status = buffer.snapshot();
            assert_eq!(status["cancellationReason"], json!(label));
            assert_eq!(status["callbacksCancelled"], json!(true));
            assert_eq!(status["ttlExpired"], json!(true));
            assert_eq!(status["ttlRemainingMs"], json!(0));
            assert_eq!(status["eventsReceived"], json!(1));
            assert_eq!(status["pendingHandlerCount"], json!(2));
            assert_eq!(status["cleanupAcknowledgements"], json!(0));
            assert_eq!(status["verified"], json!(false));
            assert_eq!(buffer.drain().unwrap().events.len(), 1);
        }
    }

    #[test]
    fn cancelled_and_expired_subscriptions_ignore_late_callbacks() {
        let buffer = buffer();
        buffer.record("uia_structure_changed", JsonObject::new());
        buffer.cancel(CancellationReason::SubscriptionCancelled);
        buffer.record("uia_structure_changed", JsonObject::new());
        assert_eq!(buffer.drain().unwrap().events.len(), 1);
        let expired = EventBuffer::new("expired".to_string(), "target".to_string(), Instant::now());
        expired.record("uia_property_changed", JsonObject::new());
        assert_eq!(expired.drain().unwrap().events.len(), 0);
        assert_eq!(expired.snapshot()["callbacksCancelled"], json!(true));
    }

    #[test]
    fn cleanup_diagnostics_are_bounded_and_preserve_original_failures() {
        let buffer = buffer();
        for number in 0..MAX_DIAGNOSTICS + 2 {
            buffer.diagnostic(&ProviderError::unavailable(format!(
                "removal {number} failed"
            )));
        }
        buffer.phase.store(CLEANUP_FAILED, Ordering::Release);
        buffer.pending_handlers.store(1, Ordering::Relaxed);
        let status = buffer.snapshot();
        assert_eq!(status["registrationState"], json!("cleanup_failed"));
        assert_eq!(status["pendingHandlerCount"], json!(1));
        assert_eq!(
            status["diagnostics"].as_array().unwrap().len(),
            MAX_DIAGNOSTICS
        );
        assert_eq!(status["diagnosticsDropped"], json!(2));
        assert_eq!(
            status["diagnostics"][0]["message"],
            json!("removal 2 failed")
        );
    }

    #[test]
    fn poisoned_event_queue_preserves_unavailable_buffer_diagnostics() {
        let buffer = buffer();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _queue = buffer.queue.lock().unwrap();
            assert_eq!(1, 2, "controlled mutex poison");
        }));
        buffer.record("uia_property_changed", JsonObject::new());
        let failure = buffer.drain().unwrap_err();
        assert_eq!(failure.code, "provider_unavailable");
        assert_eq!(
            failure.payload["nativeUiaEvents"]["eventBufferAvailable"],
            json!(false)
        );
        assert_eq!(
            failure.payload["nativeUiaEvents"]["eventsQueued"],
            Value::Null
        );
        assert_eq!(failure.payload["nativeUiaEvents"]["verified"], json!(false));
        for failure in [
            buffer.signal_cursor().unwrap_err(),
            buffer
                .wait_for_signal(0, Instant::now(), Instant::now())
                .unwrap_err(),
        ] {
            assert_eq!(failure.code, "provider_unavailable");
            assert_eq!(
                failure.payload["nativeUiaEvents"]["eventBufferAvailable"],
                json!(false)
            );
            assert_eq!(failure.payload["verified"], json!(false));
            assert_eq!(failure.payload["observationStatus"], "unavailable");
            assert_eq!(failure.payload["captureRoute"], "none");
            assert_eq!(failure.payload["dispatched"], false);
        }
    }
}
