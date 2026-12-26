use super::*;

#[path = "control_tests.rs"]
mod control;

fn run(sessions: &IsolationSessions, value: Value) -> Result<JsonObject, ProviderError> {
    sessions.execute(value.as_object().unwrap())
}

impl IsolationSessions {
    // Exercise the real submit/receive path without creating a desktop or starting a worker.
    pub(crate) fn drop_then_expire_for_test() -> Self {
        let (sender, receive) = mpsc::sync_channel::<Envelope>(1);
        let manager_thread = thread::spawn(move || {
            let first = receive.recv_timeout(Duration::from_secs(3)).unwrap();
            drop(first.reply);
            let next = receive.recv_timeout(Duration::from_secs(3)).unwrap();
            let result = Registry::default().handle(next.request, &next.request_id, Instant::now());
            next.reply.send(result).unwrap();
        });
        Self {
            manager: Mutex::new(Some(Manager {
                sender, shutdown: Arc::new(AtomicBool::new(false)), thread: Some(manager_thread),
            })),
            worker_executable: None,
        }
    }
}

fn run_queued(
    registry: &mut Registry, request: Request, request_id: &str, deadline: Instant,
) -> Result<JsonObject, ProviderError> {
    let (sender, receive) = mpsc::sync_channel(4);
    let (reply, result) = mpsc::sync_channel(1);
    sender.try_send(Envelope {
        request, request_id: request_id.to_string(), deadline, reply,
    }).unwrap();
    let envelope = receive.recv_timeout(Duration::from_secs(3)).unwrap();
    let response = registry.handle(envelope.request, &envelope.request_id, envelope.deadline);
    envelope.reply.send(response).unwrap();
    result.recv_timeout(Duration::from_secs(3)).unwrap()
}

#[test]
fn archived_close_separates_unconfirmed_termination_from_later_requests() {
    let id = "archived-worker".to_string();
    let mut registry = Registry::default();
    let mut closed = evidence("close", Some(&id));
    closed.insert("closed".into(), json!(true));
    closed.insert("cleanupAttempted".into(), json!(true));
    closed.insert("workerCleanup".into(), json!({
        "workerTerminationAttempted":true, "workerTerminationAcknowledged":false,
        "workerTerminationFailure":"exit race", "workerExitObserved":true, "workerIoReleased":true,
    }));
    CloseDispatch { attempts: 1, acknowledgements: 0 }.record(&mut closed);
    closed.insert("lastOperation".into(), json!(last_operation(&closed, None)));
    registry.archive_if_closed(&id, &Ok(closed.clone()));

    let inspect = || Request::Inspect { id: Some(id.clone()) };
    let before = registry.handle(inspect(), "before", Instant::now() + REQUEST_TIMEOUT).unwrap();
    let repeated = registry.handle(Request::Close { id: id.clone() }, "again", Instant::now() + REQUEST_TIMEOUT).unwrap();
    let after = registry.handle(inspect(), "after", Instant::now() + REQUEST_TIMEOUT).unwrap();
    for receipt in [&before, &repeated, &after] {
        assert_eq!(receipt["cleanupAttempted"], false);
        assert_eq!(receipt["workerCleanup"], closed["workerCleanup"]);
        assert_eq!(receipt["dispatchPrimitiveAttempts"], 0);
        assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(receipt["dispatched"], false);
        assert_eq!(receipt["partialDispatchPossible"], false);
    }
    assert_eq!(before["lastOperation"]["dispatched"], Value::Null);
    assert_eq!(before["lastOperation"]["partialDispatchPossible"], true);
    assert_eq!(before["lastOperation"]["dispatchPrimitiveAttempts"], 1);
    assert_eq!(repeated["alreadyClosed"], true);
    assert_eq!(after["lastOperation"]["requestId"], "again");
    assert_eq!(after["lastOperation"]["dispatched"], false);
    assert_eq!(after["lastOperation"]["partialDispatchPossible"], false);
}

#[test]
fn owned_manager_queue_expiration_prevents_create_and_retains_receipts() {
    let mut registry = Registry::default();
    let (sender, receive) = mpsc::sync_channel(4);
    let deadline = Instant::now();
    let mut replies = Vec::new();
    for index in 0..4 {
        let (reply, result) = mpsc::sync_channel(1);
        sender.try_send(Envelope {
            request: Request::Create {
                id: format!("controlled-{index}"), ttl_ms: 60_000, memory_mib: 128,
            },
            request_id: format!("expired-{index}"), deadline, reply,
        }).unwrap();
        replies.push(result);
    }
    for (index, reply) in replies.into_iter().enumerate() {
        let envelope = receive.recv_timeout(Duration::from_secs(3)).unwrap();
        let result = registry.handle(envelope.request, &envelope.request_id, envelope.deadline);
        envelope.reply.send(result).unwrap();
        let error = reply.recv_timeout(Duration::from_secs(3)).unwrap().unwrap_err();
        assert_eq!(error.code, "timeout");
        assert_eq!(error.payload["action"], json!("create"));
        assert_eq!(error.payload["sessionId"], json!(format!("controlled-{index}")));
        assert_eq!(error.payload["requestId"], json!(format!("expired-{index}")));
        assert_eq!(error.payload["requestSubmitted"], json!(true));
        assert_eq!(error.payload["requestCompleted"], json!(true));
        assert_eq!(error.payload["requestExecutionStarted"], json!(false));
        assert_eq!(error.payload["requestExpiredBeforeExecution"], json!(true));
        assert_eq!(error.payload["dispatched"], json!(false));
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], json!(0));
        assert_eq!(error.payload["partialDispatchPossible"], json!(false));
        assert_eq!(error.payload["degradedReason"], json!("isolation_request_expired_before_execution"));
        assert_eq!(error.payload["verified"], json!(false));
        assert!(!error.payload.contains_key("desktopName"));
        assert!(!error.payload.contains_key("cleanupReport"));
    }
    assert!(registry.sessions.is_empty());
    assert!(registry.closed.is_empty());
    let inspected = run_queued(
        &mut registry, Request::Inspect { id: None }, "inspect-expired",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(inspected["activeSessionCount"], json!(0));
    assert_eq!(inspected["closedReceiptCount"], json!(0));
    assert_eq!(inspected["expiredRequestReceiptCount"], json!(4));
    assert_eq!(inspected["maxExpiredRequestReceipts"], json!(MAX_EXPIRED_REQUEST_RECEIPTS));
    for index in 0..4 {
        let receipt = &inspected["expiredRequestReceipts"][format!("expired-{index}")];
        assert_eq!(receipt["requestId"], json!(format!("expired-{index}")));
        assert_eq!(receipt["errorCode"], json!("timeout"));
        assert_eq!(receipt["requestCompleted"], json!(true));
        assert_eq!(receipt["requestExecutionStarted"], json!(false));
        assert_eq!(receipt["requestExpiredBeforeExecution"], json!(true));
        assert_eq!(receipt["dispatchPrimitiveAttempts"], json!(0));
    }
}

#[test]
fn owned_interaction_plan_survives_queue_expiration_and_early_rejection() {
    let mut registry = Registry::default();
    let sessions = IsolationSessions::default();
    for (input, plan) in [
        (json!({"operation":"scroll","direction":"left","units":7,"timeoutMs":450}),
            json!({"operation":"scroll","direction":"left","units":7,"timeoutMs":450})),
        (json!({"operation":"scroll"}), json!({"operation":"scroll","direction":"down","units":3,"timeoutMs":1000})),
        (json!({"operation":"setValue","text":"private-text"}), json!({"operation":"setValue","timeoutMs":1000})),
    ] {
        let mut args = json!({"action":"interact","sessionId":"controlled","windowHandleHash":"0123456789abcdef",
            "selectors":{"automationId":"private-selector"}});
        args.as_object_mut().unwrap().extend(input.as_object().unwrap().clone());
        let request = Request::parse(args.as_object().unwrap()).unwrap();
        let rejected = run(&sessions, args).unwrap_err();
        let expired = run_queued(&mut registry, request, "expired", Instant::now()).unwrap_err();
        let archived = &registry.expired_requests.back().unwrap().1;
        for receipt in [&rejected.payload, &expired.payload, archived] {
            assert_eq!(receipt.get("interactionPlan"), Some(&plan));
            assert_eq!(receipt["dispatched"], false);
            assert_eq!(receipt["dispatchPrimitiveAttempts"], 0);
            assert_eq!(receipt["verified"], false);
            assert!(!json!(receipt).to_string().contains("private-"));
        }
    }
}

#[test]
fn owned_manager_queue_expiration_blocks_capture_without_wake_or_worker_submission() {
    let mut registry = Registry::default();
    for strategy in [MinimizedStrategy::ReportOnly, MinimizedStrategy::BackgroundWake] {
        let request = Request::parse(json!({
            "action":"capture", "sessionId":"controlled", "windowHandleHash":"0123456789abcdef",
            "minimizedStrategy":strategy.as_str(),
        }).as_object().unwrap()).unwrap();
        let error = run_queued(
            &mut registry, request, strategy.as_str(), Instant::now(),
        ).unwrap_err();
        assert_eq!(error.code, "timeout");
        assert_eq!(error.payload["requestCompleted"], json!(true));
        assert_eq!(error.payload["requestExecutionStarted"], json!(false));
        assert_eq!(error.payload["requestExpiredBeforeExecution"], json!(true));
        assert_eq!(error.payload["workerRequestSubmitted"], json!(false));
        assert_eq!(error.payload["workerRequestCompleted"], json!(false));
        assert_eq!(error.payload["workerCaptureObservationStage"], json!("not_submitted"));
        assert_eq!(error.payload["minimizedStrategy"], json!(strategy.as_str()));
        for key in [
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted",
            "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
        ] {
            assert_eq!(error.payload[key], json!(false), "{key}");
        }
        assert_eq!(error.payload["captureRoute"], json!("none"));
        assert_eq!(error.payload["captureReliable"], json!(false));
        assert_eq!(error.payload["observationCompleted"], json!(false));
        assert_eq!(error.payload["visualChangeObserved"], Value::Null);
        assert_eq!(error.payload["verified"], json!(false));
        for key in [
            "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
            "workerResult", "workerCleanup", "wgcCleanup",
            "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
        ] {
            assert!(!error.payload.contains_key(key), "{key}");
        }
        let receipt = &registry.expired_requests.back().unwrap().1;
        assert_eq!(receipt["workerCaptureObservationStage"], json!("not_submitted"));
        assert_eq!(receipt["captureAttempted"], json!(false));
        assert_eq!(receipt["minimizedWakeApplied"], json!(false));
    }
}

#[test]
fn owned_manager_queue_expiration_does_not_close_an_owned_session() {
    let id = format!("isolated:{}", crate::trace_id());
    let native = NativeSession::create(&id, 60_000, 128).unwrap();
    let desktop = native.desktop;
    let job = native.job.raw();
    let mut registry = Registry::default();
    registry.sessions.insert(id.clone(), native);
    let error = run_queued(
        &mut registry, Request::Close { id: id.clone() }, "expired-close", Instant::now(),
    ).unwrap_err();
    assert_eq!(error.code, "timeout");
    assert_eq!(error.payload["requestExecutionStarted"], json!(false));
    assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
    let session = &registry.sessions[&id];
    assert!(!session.sealed);
    assert_eq!(session.desktop, desktop);
    assert_eq!(session.job.raw(), job);
    assert!(registry.closed.is_empty());
    let inspected = run_queued(
        &mut registry, Request::Inspect { id: Some(id.clone()) }, "inspect-close",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(inspected["state"], json!("ready"));
    assert_eq!(inspected["lastOperation"]["requestId"], json!("expired-close"));
    assert_eq!(inspected["lastOperation"]["requestExecutionStarted"], json!(false));
    assert_eq!(inspected["lastOperation"]["errorCode"], json!("timeout"));
    let closed = run_queued(
        &mut registry, Request::Close { id: id.clone() }, "close-after-rejection",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(closed["closed"], json!(true));
    assert_eq!(closed["desktopHandleClosed"], json!(true));
    assert!(registry.sessions.is_empty());

    let error = run_queued(
        &mut registry, Request::StartWorker { id: id.clone() }, "expired-closed-session",
        Instant::now(),
    ).unwrap_err();
    assert_eq!(error.code, "timeout");
    let inspected = run_queued(
        &mut registry, Request::Inspect { id: Some(id) }, "inspect-closed",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(inspected["closed"], json!(true));
    assert_eq!(inspected["lastOperation"]["requestId"], json!("expired-closed-session"));
    assert_eq!(inspected["lastOperation"]["requestExecutionStarted"], json!(false));
    assert_eq!(inspected["lastOperation"]["errorCode"], json!("timeout"));
}

#[test]
fn owned_manager_expired_receipts_survive_lost_replies_and_stay_bounded() {
    let mut registry = Registry::default();
    for index in 0..=MAX_EXPIRED_REQUEST_RECEIPTS {
        let (sender, receive) = mpsc::sync_channel(4);
        let (reply, result) = mpsc::sync_channel(1);
        sender.try_send(Envelope {
            request: Request::Create {
                id: format!("controlled-{index}"), ttl_ms: 60_000, memory_mib: 128,
            },
            request_id: format!("lost-{index}"), deadline: Instant::now(), reply,
        }).unwrap();
        drop(result);
        let envelope = receive.recv_timeout(Duration::from_secs(3)).unwrap();
        let response = registry.handle(envelope.request, &envelope.request_id, envelope.deadline);
        assert!(envelope.reply.send(response).is_err());
    }
    assert!(registry.sessions.is_empty());
    assert!(registry.closed.is_empty());
    let inspected = run_queued(
        &mut registry, Request::Inspect { id: None }, "inspect-lost",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(inspected["expiredRequestReceiptCount"], json!(MAX_EXPIRED_REQUEST_RECEIPTS));
    let receipts = inspected["expiredRequestReceipts"].as_object().unwrap();
    assert_eq!(receipts.len(), MAX_EXPIRED_REQUEST_RECEIPTS);
    assert!(!receipts.contains_key("lost-0"));
    for index in 1..=MAX_EXPIRED_REQUEST_RECEIPTS {
        let receipt = &receipts[&format!("lost-{index}")];
        assert_eq!(receipt["errorCode"], json!("timeout"));
        assert_eq!(receipt["requestExecutionStarted"], json!(false));
        assert_eq!(receipt["requestCompleted"], json!(true));
        assert_eq!(receipt["requestSubmitted"], json!(true));
    }
}

#[test]
fn owned_manager_admitted_requests_keep_receipt_and_dispatch_states_separate() {
    let mut registry = Registry::default();
    let inspected = run_queued(
        &mut registry, Request::Inspect { id: None }, "admitted-inspect",
        Instant::now() + REQUEST_TIMEOUT,
    ).unwrap();
    assert_eq!(inspected["requestExecutionStarted"], json!(true));
    assert_eq!(inspected["requestExpiredBeforeExecution"], json!(false));
    assert_eq!(inspected["requestCompleted"], json!(true));
    assert_eq!(inspected["dispatched"], json!(false));
    assert_eq!(inspected["dispatchPrimitiveAttempts"], json!(0));
    assert_eq!(inspected["verified"], json!(false));
    let failed = run_queued(
        &mut registry, Request::Launch {
            id: "missing".to_string(), executable: "not-used".to_string(),
            arguments: Vec::new(), cwd: None,
        }, "admitted-missing-launch", Instant::now() + REQUEST_TIMEOUT,
    ).unwrap_err();
    assert_eq!(failed.code, "target_not_found");
    assert_eq!(failed.payload["action"], json!("launch"));
    assert_eq!(failed.payload["requestId"], json!("admitted-missing-launch"));
    assert_eq!(failed.payload["requestExecutionStarted"], json!(true));
    assert_eq!(failed.payload["requestExpiredBeforeExecution"], json!(false));
    assert_eq!(failed.payload["requestCompleted"], json!(true));
    assert_eq!(failed.payload["dispatched"], json!(false));
    assert_eq!(failed.payload["dispatchPrimitiveAttempts"], json!(0));
    assert!(registry.expired_requests.is_empty());
}

#[test]
fn owned_manager_unknown_completion_is_not_safe_from_parent_endpoints() {
    for (receive_error, code) in [
        (mpsc::RecvTimeoutError::Timeout, "timeout"),
        (mpsc::RecvTimeoutError::Disconnected, "provider_unavailable"),
    ] {
        let mut base = evidence("launch", Some("controlled"));
        base.insert("requestSubmitted".to_string(), json!(true));
        base.insert("requestId".to_string(), json!("controlled-request"));
        let mut error = manager_reply_failure(base, receive_error, None);
        assert_eq!(error.code, code);
        assert_eq!(error.payload["requestSubmitted"], json!(true));
        assert_eq!(error.payload["requestCompleted"], json!(false));
        assert_eq!(error.payload["requestExecutionStarted"], Value::Null);
        assert_eq!(error.payload["requestExpiredBeforeExecution"], Value::Null);
        assert_eq!(error.payload["requestId"], json!("controlled-request"));
        assert_eq!(error.payload["dispatched"], Value::Null);
        assert_eq!(error.payload["dispatchPrimitiveAttempts"], Value::Null);
        assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], Value::Null);
        assert_eq!(error.payload["partialDispatchPossible"], json!(true));
        attach_host_session_observation(
            &mut error.payload,
            SessionObservation {
                foreground_preserved: Some(true), cursor_preserved: Some(true),
            },
            Some(true),
        );
        assert_eq!(error.payload["foregroundPreserved"], json!(true));
        assert_eq!(error.payload["cursorPreserved"], json!(true));
        assert_eq!(error.payload["backgroundSafe"], json!(false));
        assert_eq!(error.payload["degradedReason"], json!("isolation_request_completion_unknown"));
        assert_eq!(error.payload["verified"], json!(false));
        for key in [
            "workerRequestSubmitted", "workerRequestCompleted", "workerCaptureObservationStage",
            "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
            "captureOutputDelivered", "printWindowFallbackAttempted", "workerCleanup",
        ] {
            assert!(!error.payload.contains_key(key), "{key}");
        }
    }
}

#[test]
fn owned_manager_capture_no_reply_retains_worker_and_native_unknowns() {
    for strategy in [MinimizedStrategy::ReportOnly, MinimizedStrategy::BackgroundWake] {
        for receive_error in [mpsc::RecvTimeoutError::Timeout, mpsc::RecvTimeoutError::Disconnected] {
            let mut base = evidence("capture", Some("controlled"));
            base.insert("requestSubmitted".to_string(), json!(true));
            let mut error = manager_reply_failure(base, receive_error, Some(ControlKind::Capture(strategy)));
            assert_eq!(error.payload["requestSubmitted"], json!(true));
            assert_eq!(error.payload["requestCompleted"], json!(false));
            assert_eq!(error.payload["requestExecutionStarted"], Value::Null);
            assert_eq!(error.payload["requestExpiredBeforeExecution"], Value::Null);
            assert_eq!(error.payload["workerRequestSubmitted"], Value::Null);
            assert_eq!(error.payload["workerRequestCompleted"], json!(false));
            assert_eq!(error.payload["workerCaptureObservationStage"], json!("request_submission_unknown"));
            assert_eq!(error.payload["minimizedStrategy"], json!(strategy.as_str()));
            for key in [
                "captureAttempted", "captureProduced", "captureFrameReadbackCompleted",
                "captureOutputDelivered", "printWindowFallbackAttempted",
                "captureFrameDimensions", "captureFrameByteCount", "captureFrameByteBudget",
                "captureRoute", "windowMinimizedBefore", "windowMinimizedAfter", "windowStateChanged",
                "minimizedWakeAttempted", "minimizedWakeApplied", "wokeFromMinimized",
                "zOrderLowered", "wakeZOrderAtBottom", "wakeZOrderAboveShell", "wakeForegroundPreserved",
                "workerBackgroundSafe", "workerForegroundPreserved", "workerCursorPreserved",
                "workerReady", "workerNativeRoute",
            ] {
                assert_eq!(error.payload.get(key), Some(&Value::Null), "{key}");
            }
            attach_host_session_observation(
                &mut error.payload,
                SessionObservation {
                    foreground_preserved: Some(true), cursor_preserved: Some(true),
                },
                Some(true),
            );
            assert_eq!(error.payload["foregroundPreserved"], json!(true));
            assert_eq!(error.payload["cursorPreserved"], json!(true));
            assert_eq!(error.payload["backgroundSafe"], json!(false));
            assert_eq!(error.payload["captureReliable"], json!(false));
            assert_eq!(error.payload["verified"], json!(false));
            assert_eq!(error.payload["observationStatus"], json!("unavailable"));
            assert_eq!(error.payload["degradedReason"], json!("isolation_request_completion_unknown"));
            assert!(!error.payload.contains_key("workerCleanup"));
            assert!(!error.payload.contains_key("wgcCleanup"));
        }
    }
}

#[test]
fn owned_manager_control_rejected_before_submission_has_no_worker_effects() {
    let sessions = IsolationSessions::default();
    let mut registry = Registry::default();
    for action in ["find", "interact", "capture"] {
        let mut args = json!({
            "action":action, "sessionId":"missing", "windowHandleHash":"0123456789abcdef",
        });
        if action == "capture" {
            args["minimizedStrategy"] = json!("background_wake");
        }
        let request = || Request::parse(args.as_object().unwrap()).unwrap();
        let rejected = run(&sessions, args.clone()).unwrap_err();
        let missing = run_queued(&mut registry, request(), action, Instant::now() + REQUEST_TIMEOUT).unwrap_err();
        let expired = run_queued(&mut registry, request(), action, Instant::now()).unwrap_err();
        assert_eq!(rejected.payload["requestSubmitted"], false);
        assert_eq!(missing.payload["requestExecutionStarted"], true);
        assert_eq!(missing.code, "target_not_found");
        assert_eq!(expired.payload["requestExpiredBeforeExecution"], true);
        for receipt in [&rejected.payload, &missing.payload, &expired.payload, &registry.expired_requests.back().unwrap().1] {
            for key in ["workerRequestSubmitted", "workerRequestCompleted", "dispatched", "partialDispatchPossible", "verified"] {
                assert_eq!(receipt[key], false, "{action}: {key}");
            }
            assert_eq!(receipt["dispatchPrimitiveAttempts"], 0);
            if action == "capture" {
                assert_eq!(receipt["captureReliable"], false);
                assert_eq!(receipt["captureAttempted"], false);
                assert_eq!(receipt["minimizedWakeAttempted"], false);
                assert_eq!(receipt["minimizedStrategy"], "background_wake");
            } else {
                assert!(!receipt.contains_key("workerCaptureObservationStage"));
                assert!(!receipt.contains_key("minimizedWakeAttempted"));
            }
        }
    }
}

#[test]
fn owned_manager_semantic_disconnect_keeps_worker_submission_unknown() {
    let (sender, receive) = mpsc::sync_channel::<Envelope>(1);
    let manager_thread = thread::spawn(move || {
        for action in ["find", "interact"] {
            let envelope = receive.recv_timeout(Duration::from_secs(3)).unwrap();
            assert_eq!(envelope.request.action(), action);
            drop(envelope.reply);
        }
    });
    let sessions = IsolationSessions {
        manager: Mutex::new(Some(Manager {
            sender, shutdown: Arc::new(AtomicBool::new(false)), thread: Some(manager_thread),
        })),
        worker_executable: None,
    };
    for action in ["find", "interact"] {
        let error = run(&sessions, json!({
            "action":action, "sessionId":"controlled", "windowHandleHash":"0123456789abcdef",
        })).unwrap_err();
        let data = error.payload;
        assert_eq!(error.code, "provider_unavailable");
        assert_eq!(data["requestSubmitted"], true);
        assert_eq!(data["requestCompleted"], false);
        assert_eq!(data["workerRequestCompleted"], false);
        assert_eq!(data["partialDispatchPossible"], true);
        assert_eq!(data["degradedReason"], "isolation_request_completion_unknown");
        assert_eq!(data["backgroundSafe"], false);
        assert_eq!(data["verified"], false);
        for key in ["workerRequestSubmitted", "workerReady", "workerNativeRoute", "workerForegroundPreserved",
            "workerCursorPreserved", "workerBackgroundSafe", "visualChangeObserved", "dispatched"] {
            assert_eq!(data.get(key), Some(&Value::Null), "{action}: {key}");
        }
        assert!(!data.contains_key("workerCaptureObservationStage"));
        assert!(!data.contains_key("captureAttempted"));
    }
}

#[test]
fn owned_manager_disconnected_capture_reply_uses_the_actual_queued_request_path() {
    let (sender, receive) = mpsc::sync_channel::<Envelope>(1);
    let manager_thread = thread::spawn(move || {
        let envelope = receive.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(matches!(envelope.request, Request::Control {
            command: ControlCommand::Capture {
                minimized_strategy: MinimizedStrategy::BackgroundWake, ..
            }, ..
        }));
        // Exercise reply disconnection without a native worker or input.
        drop(envelope.reply);
    });
    let sessions = IsolationSessions {
        manager: Mutex::new(Some(Manager {
            sender, shutdown: Arc::new(AtomicBool::new(false)), thread: Some(manager_thread),
        })),
        worker_executable: None,
    };
    let error = run(&sessions, json!({
        "action":"capture", "sessionId":"controlled", "windowHandleHash":"0123456789abcdef",
        "minimizedStrategy":"background_wake",
    })).unwrap_err();
    assert_eq!(error.code, "provider_unavailable");
    assert_eq!(error.payload["requestSubmitted"], json!(true));
    assert_eq!(error.payload["requestCompleted"], json!(false));
    assert_eq!(error.payload["workerRequestSubmitted"], Value::Null);
    assert_eq!(error.payload["workerRequestCompleted"], json!(false));
    assert_eq!(error.payload["workerCaptureObservationStage"], json!("request_submission_unknown"));
    assert_eq!(error.payload["captureAttempted"], Value::Null);
    assert_eq!(error.payload["minimizedWakeApplied"], Value::Null);
    assert_eq!(error.payload["windowStateChanged"], Value::Null);
    assert_eq!(error.payload["minimizedStrategy"], json!("background_wake"));
    assert_eq!(error.payload["backgroundSafe"], json!(false));
    assert_eq!(error.payload["captureReliable"], json!(false));
    assert_eq!(error.payload["verified"], json!(false));
    assert!(!error.payload.contains_key("workerCleanup"));
    assert!(!error.payload.contains_key("wgcCleanup"));
}

#[test]
fn owned_last_operation_retains_native_stages_and_cleanup_without_pixels() {
    let payload = json!({
        "action": "capture", "sessionId": "controlled", "requestId": "request",
        "workerRequestSubmitted": true, "workerRequestCompleted": false,
        "workerCaptureObservationStage": "reply_unavailable",
        "captureRoute": null, "captureReliable": false, "captureAttempted": true,
        "captureProduced": false, "captureFrameReadbackCompleted": true,
        "captureOutputDelivered": null, "printWindowFallbackAttempted": false,
        "captureFrameDimensions": { "width": 3, "height": 2 },
        "captureFrameByteCount": 24, "captureFrameByteBudget": 16,
        "overBudgetFrameAllocationAttempted": false, "captureStage": "frame_budget",
        "wgcRuntimeLifetime": null, "wgcCleanup": { "apiAcknowledged": false },
        "printWindowWorker": {
            "workerRequestSubmitted": true, "frameProduced": null,
            "workerExitObserved": false, "ioCompleted": null,
            "resourceReleaseVerified": false,
        },
        "wgcCleanupFailed": true, "dpiContextRestored": false,
        "workerCleanup": { "workerExitObserved": true, "workerIoReleased": false },
        "workerCleanupFailure": { "errorCode": "timeout" },
        "workerBackgroundSafe": false, "workerSessionObservationReason": "worker_sample",
        "minimizedWakeApplied": true, "windowStateChanged": true,
        "wakeForegroundPreserved": null, "visualChangeObserved": null, "verified": false,
        "workerResult": { "pngBase64": "not-evidence", "applicationTitle": "private" },
        "pngBase64": "not-evidence", "applicationTitle": "private",
        "foregroundPreserved": true, "cursorPreserved": true,
    }).as_object().unwrap().clone();
    let operation = last_operation(&payload, Some("timeout"));
    for (key, value) in &payload {
        if !matches!(key.as_str(), "workerResult" | "pngBase64" | "applicationTitle"
            | "foregroundPreserved" | "cursorPreserved")
        {
            assert_eq!(operation.get(key), Some(value), "{key}");
        } else {
            assert!(!operation.contains_key(key), "{key}");
        }
    }
    assert_eq!(operation["errorCode"], json!("timeout"));
    assert!(!last_operation(&payload, None).contains_key("errorCode"));
}

#[test]
fn owned_native_session_safety_is_not_replaced_by_parent_endpoints() {
    let preserved = SessionObservation {
        foreground_preserved: Some(true),
        cursor_preserved: Some(true),
    };
    let mut failed = json!({
        "backgroundSafe":false, "workerBackgroundSafe":false,
        "degradedReason":"minimized_wake_failed", "minimizedWakeApplied":true,
        "wakeForegroundPreserved":null,
    })
    .as_object()
    .cloned()
    .unwrap();
    attach_host_session_observation(&mut failed, preserved, Some(true));
    assert_eq!(failed["foregroundPreserved"], json!(true));
    assert_eq!(failed["cursorPreserved"], json!(true));
    assert_eq!(failed["backgroundSafe"], json!(false));
    assert_eq!(failed["workerBackgroundSafe"], json!(false));
    assert_eq!(failed["minimizedWakeApplied"], json!(true));
    assert_eq!(failed["degradedReason"], json!("minimized_wake_failed"));
    for (native_safe, observation, caller, expected) in [
        (Some(true), preserved, Some(true), true),
        (None, preserved, Some(true), true),
        (Some(true), preserved, None, false),
        (Some(true), SessionObservation::default(), Some(true), false),
        (
            Some(true),
            SessionObservation {
                foreground_preserved: Some(false),
                ..preserved
            },
            Some(true),
            false,
        ),
    ] {
        let mut data = JsonObject::new();
        if let Some(safe) = native_safe {
            data.insert("backgroundSafe".to_string(), json!(safe));
        }
        attach_host_session_observation(&mut data, observation, caller);
        assert_eq!(data["backgroundSafe"], json!(expected));
    }
}

#[test]
fn isolation_command_line_preserves_argument_boundaries() {
    assert_eq!(
        command_line(
            r"C:\a b\app.exe",
            &[
                "".to_string(),
                r#"a"b"#.to_string(),
                "中文".to_string(),
                "a b\\".to_string(),
            ]
        ),
        "\"C:\\a b\\app.exe\" \"\" \"a\\\"b\" \"中文\" \"a b\\\\\""
    );
}

#[test]
fn isolation_inspection_and_bad_ids_do_not_start_a_manager() {
    let sessions = IsolationSessions::default();
    let overview = run(&sessions, json!({})).unwrap();
    assert_eq!(overview["managerStarted"], json!(false));
    assert_eq!(overview["activeSessionCount"], json!(0));
    let missing = run(&sessions, json!({"action":"close","sessionId":"missing"})).unwrap_err();
    assert_eq!(missing.code, "target_not_found");
    assert_eq!(missing.payload["requestSubmitted"], json!(false));
    assert_eq!(
        run(&sessions, json!({})).unwrap()["managerStarted"],
        json!(false)
    );
}

#[test]
fn owned_worker_start_failure_is_retained_without_automatic_replay() {
    // The unit-test executable does not implement the native-worker CLI.
    // Its controlled rejection exercises post-creation/transport cleanup.
    let sessions =
        IsolationSessions::with_worker_executable(Some(std::env::current_exe().unwrap()));
    let created = run(&sessions, json!({"action":"create"})).unwrap();
    let id = created["sessionId"].as_str().unwrap();
    let failed = run(&sessions, json!({"action":"startWorker","sessionId":id})).unwrap_err();
    assert_eq!(
        failed.payload["workerProcessCreationSucceeded"],
        json!(true)
    );
    assert_eq!(failed.payload["workerReady"], json!(false));
    assert_eq!(failed.payload["workerFailed"], json!(true));
    assert_eq!(
        failed.payload["workerCleanup"]["workerExitObserved"],
        json!(true)
    );
    assert_eq!(
        failed.payload["workerCleanup"]["workerIoReleased"],
        json!(true)
    );
    let inspected = run(&sessions, json!({"sessionId":id})).unwrap();
    assert_eq!(inspected["lastOperation"]["action"], json!("startWorker"));
    assert_eq!(inspected["lastOperation"]["sessionId"], json!(id));
    assert_eq!(inspected["workerProcessHandleRetained"], true);
    for receipt in [&failed.payload, inspected["lastOperation"].as_object().unwrap()] {
        for key in ["workerProcessCreationAttempted", "workerProcessCreationSucceeded",
            "workerJobAdmissionVerified", "workerProcessHandleRetained", "workerRequestSubmitted",
            "dispatched", "partialDispatchPossible"] {
            assert_eq!(receipt[key], true, "{key}");
        }
        for key in ["dispatchPrimitiveAttempts", "dispatchPrimitiveAcknowledgements",
            "workerStartupPrimitiveAttempts", "workerStartupPrimitiveAcknowledgements"] {
            assert_eq!(receipt[key], 2, "{key}");
        }
        for key in ["workerRequestCompleted", "workerReady", "verified"] {
            assert_eq!(receipt[key], false, "{key}");
        }
        assert_eq!(receipt.get("workerInitializationVerified"), Some(&Value::Null));
        assert_eq!(receipt["visualChangeObserved"], Value::Null);
    }
    assert_eq!(failed.payload["backgroundSafe"], false);
    assert_eq!(
        inspected["workerProcessId"],
        failed.payload["workerProcessId"]
    );
    let again = run(&sessions, json!({"action":"startWorker","sessionId":id})).unwrap_err();
    assert_eq!(again.code, "observation_cancelled");
    assert_eq!(
        again.payload["workerProcessId"],
        failed.payload["workerProcessId"]
    );
    let closed = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
    assert_eq!(closed["closed"], json!(true));
    assert_eq!(closed["cleanupAttempted"], true);
    assert_eq!(closed["workerProcessHandleRetained"], false);
    assert_eq!(closed["workerCleanup"]["workerExitObserved"], true);
    assert_eq!(closed["workerCleanup"]["workerIoReleased"], true);
    let archived = run(&sessions, json!({"action":"inspect","sessionId":id})).unwrap();
    assert_eq!(archived["lastOperation"]["cleanupAttempted"], true);
    assert_eq!(archived["lastOperation"]["workerProcessHandleRetained"], false);
    let repeated = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
    assert_eq!(repeated["alreadyClosed"], true);
    for receipt in [&archived, &repeated] {
        assert_eq!(receipt["cleanupAttempted"], false);
        assert_eq!(receipt["workerProcessHandleRetained"], false);
        assert_eq!(receipt["workerCleanup"], closed["workerCleanup"]);
        assert_eq!(receipt["dispatched"], false);
        assert_eq!(receipt["dispatchPrimitiveAttempts"], 0);
        assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(receipt["visualChangeObserved"], Value::Null);
        assert_eq!(receipt["verified"], false);
    }
    println!(
        "owned-worker-start-failure={}",
        json!({
            "errorCode":failed.code,"workerProcessCreationSucceeded":true,
            "workerExitObserved":failed.payload["workerCleanup"]["workerExitObserved"],
            "workerIoReleased":failed.payload["workerCleanup"]["workerIoReleased"],
            "workerHandleRetainedAfterClose":closed["workerProcessHandleRetained"],
            "archivedInspectCleanupAttempted":archived["cleanupAttempted"],
            "repeatedCloseCleanupAttempted":repeated["cleanupAttempted"],
            "stderrBytesObserved":failed.payload["workerStderrBytesObserved"],
            "replayBlocked":again.code,"closed":closed["closed"],"verified":false
        })
    );
}

#[test]
fn owned_desktop_session_enforces_capacity_and_releases_handles() {
    let sessions = IsolationSessions::default();
    let first = run(&sessions, json!({"action":"create"})).unwrap();
    let second = run(&sessions, json!({"action":"create"})).unwrap();
    assert_eq!(first["desktopAdmissionVerified"], json!(true));
    assert_eq!(first["desktopIsInput"], json!(false));
    assert_eq!(first["callerDesktopPreserved"], json!(true));
    assert_eq!(first["securityBoundary"], json!(false));
    assert_eq!(first["isolatedInteractionImplemented"], json!(true));
    assert_eq!(first["workerReady"], json!(false));
    assert_eq!(first["verified"], json!(false));
    assert_eq!(
        run(&sessions, json!({"action":"create"})).unwrap_err().code,
        "budget_exceeded"
    );
    for data in [first, second] {
        let id = data["sessionId"].as_str().unwrap();
        let closed = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
        assert_eq!(closed["closed"], json!(true));
        assert_eq!(closed["cleanupPending"], json!(false));
        assert_eq!(closed["desktopHandleClosed"], json!(true));
        assert_eq!(closed["desktopObjectDestroyed"], Value::Null);
        let repeated = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
        assert_eq!(repeated["alreadyClosed"], json!(true));
        assert_eq!(repeated["dispatched"], json!(false));
    }
    assert_eq!(
        run(&sessions, json!({})).unwrap()["activeSessionCount"],
        json!(0)
    );
}

#[test]
fn released_owned_desktop_never_enumerates_the_callers_desktop() {
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    native.close("fixture_close").unwrap();
    let err = match native.windows() {
        Err(err) => err,
        Ok(_) => panic!("released owned desktop must not enumerate any other desktop"),
    };
    assert_eq!(err.code, "target_not_found");
    assert_eq!(err.payload["isolatedCaptureImplemented"], json!(true));
}

pub(super) const FIXTURE_TEST: &str =
    "providers::isolated_desktop::windows::tests::isolated_process_fixture";
const FIXTURE_TITLE: &str = "Wcm isolated lifecycle ready";

fn launch_fixture(sessions: &IsolationSessions, id: &str) -> JsonObject {
    let executable = std::env::current_exe().unwrap();
    run(
        sessions,
        json!({
            "action":"launch", "sessionId":id,
            "executable":executable.to_string_lossy(),
            "arguments":["--exact",FIXTURE_TEST,"--nocapture","--test-threads=1"]
        }),
    )
    .unwrap()
}

#[test]
fn owned_desktop_window_admission_uses_explicit_desktop_enumeration() {
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    let exe = std::env::current_exe().unwrap();
    let launched = native
        .launch(
            &exe.to_string_lossy(),
            &[
                "--exact".to_string(),
                FIXTURE_TEST.to_string(),
                "--nocapture".to_string(),
                "--test-threads=1".to_string(),
            ],
            None,
        )
        .unwrap();
    assert_eq!(launched["processCreationSucceeded"], json!(true));
    assert_eq!(launched["jobMembershipVerified"], json!(true));
    assert_eq!(launched["observedProcessDesktop"], Value::Null);
    let deadline = Instant::now() + Duration::from_secs(3);
    let observation = loop {
        let observation = native.windows().unwrap();
        if observation
            .windows
            .iter()
            .any(|window| window["title"] == json!(FIXTURE_TITLE))
        {
            break observation;
        }
        assert!(
            Instant::now() < deadline,
            "explicit-desktop window query failed: {:?}; {:?}",
            observation.windows,
            observation.errors
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert!(observation.complete);
    assert!(observation.errors.is_empty());
    println!(
        "owned-desktop-window-query={}",
        json!({
            "windowCount": observation.windows.len(),
            "expectedWindowTitleObserved": true,
            "desktopVerificationMethod":"EnumDesktopWindows+GetWindowThreadProcessId+IsProcessInJob",
            "processAdmissionScope":launched["processAdmissionScope"],
            "processDesktopVerified":launched["processDesktopVerified"],
            "verified":false
        })
    );
    assert_eq!(
        native.close("fixture_close").unwrap()["closed"],
        json!(true)
    );
}

#[test]
fn owned_desktop_launch_reads_back_job_desktop_and_window_then_closes() {
    let before = SessionSnapshot::capture();
    let sessions = IsolationSessions::default();
    let created = run(&sessions, json!({"action":"create"})).unwrap();
    let id = created["sessionId"].as_str().unwrap();
    // A bad path must not launch a process or seal an otherwise usable session.
    let bad = run(
        &sessions,
        json!({"action":"launch","sessionId":id,"executable":"missing.exe"}),
    )
    .unwrap_err();
    assert_eq!(bad.code, "validation_failed");
    let after_bad = run(&sessions, json!({"sessionId":id})).unwrap();
    assert_eq!(after_bad["lastOperation"]["action"], json!("launch"));
    assert_eq!(after_bad["lastOperation"]["sessionId"], json!(id));
    assert_eq!(
        after_bad["lastOperation"]["errorCode"],
        json!("validation_failed")
    );
    assert_eq!(after_bad["lastOperation"]["dispatched"], json!(false));
    assert_eq!(after_bad["state"], json!("ready"));
    let launched = launch_fixture(&sessions, id);
    assert_eq!(launched["processCreationSucceeded"], json!(true));
    assert_eq!(launched["processResumeAcknowledged"], json!(true));
    assert_eq!(launched["jobMembershipVerified"], json!(true));
    assert_eq!(launched["processIdMatched"], json!(true));
    assert_eq!(launched["processImageMatched"], json!(true));
    assert_eq!(launched["expectedDesktopObserved"], Value::Null);
    assert_eq!(launched["processDesktopVerified"], Value::Null);
    assert_eq!(
        launched["processAdmissionScope"],
        json!("retained-process-identity-and-owned-job")
    );
    assert_eq!(launched["processAdmissionVerified"], json!(true));
    assert_eq!(launched["dispatched"], json!(true));
    assert_eq!(launched["verified"], json!(false));
    let pid = launched["processId"].as_u64().unwrap() as u32;
    // Independently retained query handle survives closure of the manager's
    // creation handles; it is used only to observe this exact process object.
    let query = KernelHandle(Some(
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(3);
    let inspected = loop {
        let inspected = run(&sessions, json!({"sessionId":id})).unwrap();
        if inspected["windows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|window| {
                window["title"] == json!(FIXTURE_TITLE) && window["processId"] == json!(pid)
            })
        {
            break inspected;
        }
        assert!(
            Instant::now() < deadline,
            "owned fixture window was not observed: {inspected:?}"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(inspected["windowDiscoveryComplete"], json!(true));
    assert_eq!(inspected["isolatedWindowObserved"], json!(true));
    assert_eq!(inspected["expectedDesktopObserved"], json!(true));
    assert_eq!(
        inspected["expectedDesktopObservationScope"],
        json!("enumerated-owned-windows")
    );
    assert_eq!(
        inspected["desktopVerificationMethod"],
        json!("EnumDesktopWindows+GetWindowThreadProcessId+IsProcessInJob")
    );
    assert_eq!(
        inspected["lastOperation"]["processAdmissionVerified"],
        json!(true)
    );
    assert_eq!(inspected["verified"], json!(false));
    let closed = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
    assert_eq!(closed["processCleanupVerified"], json!(true));
    assert_eq!(closed["activeJobProcesses"], json!(0));
    assert!(!process_alive(query.raw()).unwrap());
    let after = SessionSnapshot::capture();
    let mut observation = JsonObject::new();
    after
        .observation_since(before)
        .attach(&mut observation, true);
    observation.insert("foregroundBefore".to_string(), json!(before.foreground));
    observation.insert("foregroundAfter".to_string(), json!(after.foreground));
    observation.insert("cursorBefore".to_string(), json!(before.cursor));
    observation.insert("cursorAfter".to_string(), json!(after.cursor));
    observation.insert("strictSessionAcceptancePerformed".to_string(), json!(false));
    observation.insert("isolatedWindowTitleObserved".to_string(), json!(true));
    observation.insert("appInteractionPerformed".to_string(), json!(false));
    println!("owned-desktop-lifecycle-evidence={}", json!(observation));
}

#[test]
fn owned_desktop_ttl_closes_without_another_request() {
    let sessions = IsolationSessions::default();
    let created = run(&sessions, json!({"action":"create","ttlMs":1000})).unwrap();
    let id = created["sessionId"].as_str().unwrap();
    let launched = launch_fixture(&sessions, id);
    let pid = launched["processId"].as_u64().unwrap() as u32;
    let query = KernelHandle(Some(
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .unwrap(),
    ));
    let deadline = Instant::now() + Duration::from_secs(3);
    while process_alive(query.raw()).unwrap() {
        assert!(
            Instant::now() < deadline,
            "TTL did not terminate the owned process"
        );
        thread::sleep(Duration::from_millis(20));
    }
    let receipt = run(&sessions, json!({"sessionId":id})).unwrap();
    assert_eq!(receipt["closed"], json!(true));
    assert_eq!(receipt["cleanupReason"], json!("ttl_expired"));
    assert_eq!(receipt["cleanupPending"], json!(false));
    assert_eq!(receipt["verified"], json!(false));
    assert_eq!(receipt["lastOperation"]["action"], "launch");
    let ttl = &receipt["ttlCleanup"];
    assert_eq!(ttl["cleanupReason"], "ttl_expired");
    assert_eq!(ttl["cleanupAttempted"], true);
    assert_eq!(ttl["dispatched"], true);
    println!("owned-desktop-ttl={ttl}");
    let dispatch_attempts = ttl["dispatchPrimitiveAttempts"].as_u64().unwrap();
    assert!(dispatch_attempts >= 1);
    assert_eq!(
        ttl["dispatchPrimitiveAcknowledgements"].as_u64(),
        Some(dispatch_attempts)
    );
    let processes_before_termination = ttl["activeJobProcessesBeforeTermination"]
        .as_u64()
        .unwrap();
    assert!(processes_before_termination >= 1, "{ttl}");
    assert_eq!(ttl["activeJobProcesses"], 0);
    assert_eq!(ttl["retainedProcessAlive"], false);
    assert_eq!(ttl["processCleanupVerified"], true);
    assert_eq!(ttl["desktopHandleClosed"], true);
    assert_eq!(ttl["closed"], true);
    assert_eq!(ttl["verified"], false);
    assert_eq!(ttl.get("visualChangeObserved"), Some(&Value::Null));
    assert_eq!(ttl["continuousSessionSafetyVerified"], false);
    for key in ["foregroundPreserved", "cursorPreserved"] {
        assert!(matches!(ttl.get(key), Some(Value::Bool(_) | Value::Null)));
    }
    for key in ["requestId", "lastOperation", "ttlCleanup"] {
        assert!(ttl.get(key).is_none());
    }
    let repeated = run(&sessions, json!({"action":"close","sessionId":id})).unwrap();
    let inspected = run(&sessions, json!({"sessionId":id})).unwrap();
    for current in [&receipt, &repeated, &inspected] {
        assert_eq!(current["dispatched"], false);
        assert_eq!(current["dispatchPrimitiveAttempts"], 0);
        assert_eq!(current["cleanupAttempted"], false);
        assert_eq!(&current["ttlCleanup"], ttl);
    }
}

#[test]
fn owned_desktop_runtime_drop_terminates_only_its_owned_process() {
    let sessions = IsolationSessions::default();
    let created = run(&sessions, json!({"action":"create"})).unwrap();
    let id = created["sessionId"].as_str().unwrap();
    let launched = launch_fixture(&sessions, id);
    let pid = launched["processId"].as_u64().unwrap() as u32;
    let query = KernelHandle(Some(
        unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .unwrap(),
    ));
    drop(sessions);
    assert!(!process_alive(query.raw()).unwrap());
}

#[test]
fn owned_desktop_nonzero_process_exit_does_not_become_a_verified_app_result() {
    let sessions = IsolationSessions::default();
    let created = run(&sessions, json!({"action":"create"})).unwrap();
    let id = created["sessionId"].as_str().unwrap();
    let launched = run(
        &sessions,
        json!({
            "action":"launch","sessionId":id,
            "executable":std::env::current_exe().unwrap().to_string_lossy(),
            "arguments":["--wcm-isolation-fixture-invalid-argument"]
        }),
    )
    .unwrap();
    assert_eq!(launched["dispatched"], json!(true));
    assert_eq!(launched["processAdmissionVerified"], json!(true));
    assert_eq!(launched["verified"], json!(false));
    let pid = launched["processId"].clone();
    let deadline = Instant::now() + Duration::from_secs(3);
    let observed_exit = loop {
        let snapshot = run(&sessions, json!({"sessionId":id})).unwrap();
        let process = snapshot["processes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|process| process["processId"] == pid)
            .unwrap();
        if process["alive"] == json!(false) {
            break process.clone();
        }
        assert!(
            Instant::now() < deadline,
            "controlled failing process did not exit"
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert_ne!(observed_exit["exitCode"].as_u64().unwrap(), 0);
    assert_eq!(
        run(&sessions, json!({"action":"close","sessionId":id})).unwrap()["closed"],
        json!(true)
    );
}

#[test]
fn owned_desktop_resume_lease_detects_shutdown_or_expiry_after_prior_admission() {
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    native.ensure_launch_lease().unwrap();
    native.shutdown.store(true, Ordering::Release);
    let stopping = native.ensure_launch_lease().unwrap_err();
    assert_eq!(stopping.code, "observation_cancelled");
    assert_eq!(stopping.payload["runtimeStopping"], json!(true));
    assert_eq!(stopping.payload["processResumeAttempted"], json!(false));
    native.shutdown.store(false, Ordering::Release);
    native.expires = Instant::now();
    let expired = native.ensure_launch_lease().unwrap_err();
    assert_eq!(expired.code, "observation_cancelled");
    assert_eq!(expired.payload["sessionExpired"], json!(true));
    assert_eq!(expired.payload["processResumeAcknowledged"], json!(false));
    assert_eq!(
        native.close("fixture_close").unwrap()["closed"],
        json!(true)
    );
}

fn with_busy_desktop<T>(desktop: HDESK, attempt: impl FnOnce() -> T) -> T {
    use windows::Win32::System::StationsAndDesktops::SetThreadDesktop;
    let raw = desktop.0 as isize;
    let (ready, received) = mpsc::sync_channel(1);
    let (release, released) = mpsc::sync_channel(1);
    let helper = thread::spawn(move || {
        // Only this short-lived, windowless test thread attaches to our own
        // non-input desktop. The provider and caller never attach or switch.
        let result = unsafe { SetThreadDesktop(HDESK(raw as *mut _)) };
        ready.send(result).unwrap();
        let _ = released.recv_timeout(Duration::from_secs(3));
    });
    received
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    let result = attempt();
    release.send(()).unwrap();
    helper.join().unwrap();
    result
}

fn sealed_session_fixture(id: &str) -> NativeSession {
    NativeSession {
        id: id.to_string(),
        desktop_name: "test-desktop".to_string(),
        station_name: "WinSta0".to_string(),
        desktop: None,
        job: KernelHandle(None),
        processes: Vec::new(),
        created_at: 0,
        expires_at: 60_000,
        expires: Instant::now() + Duration::from_secs(60),
        memory_mib: 128,
        sealed: true,
        cleanup_reason: Some("ttl_expired".to_string()),
        cleanup_errors: vec![json!({
            "errorCode": "provider_unavailable",
            "api": "CloseDesktop(owned)",
        }).as_object().unwrap().clone()],
        ttl_cleanup: Some(json!({
            "action": "close",
            "cleanupAttempted": true,
            "cleanupPending": true,
            "cleanupReason": "ttl_expired",
            "closed": false,
            "desktopHandleClosed": false,
            "dispatched": false,
            "processCleanupVerified": true,
            "api": "CloseDesktop(owned)",
            "errorCode": "provider_unavailable",
            "hresult": "0x800700AA",
            "foregroundPreserved": true,
            "cursorPreserved": true,
            "verified": false,
        }).as_object().unwrap().clone()),
        last_operation: None,
        process_cleanup_verified: true,
        shutdown: Arc::new(AtomicBool::new(false)),
        job_name: "test-job".to_string(),
        worker: None,
    }
}

#[test]
fn owned_manager_sealed_launch_does_not_retry_cleanup() {
    let mut registry = Registry::default();
    let id = format!("isolated:{}", crate::trace_id());
    // This regression is about manager re-entry, not Win32 desktop admission.
    // Keep it runnable when CreateDesktopW is denied by the host policy.
    registry.sessions.insert(id.clone(), sealed_session_fixture(&id));
    let inspect = || Request::Inspect {
        id: Some(id.clone()),
    };
    let pending = registry.handle_request(inspect(), "pending").unwrap();
    // The busy thread has exited. An unintended retry here would now close
    // and archive the session, despite the launch being rejected.
    let rejected = run_queued(
        &mut registry,
        Request::Launch {
            id: id.clone(),
            executable: std::env::current_exe()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
            arguments: vec!["--exact".into(), FIXTURE_TEST.into()],
            cwd: None,
        },
        "sealed-launch",
        Instant::now() + REQUEST_TIMEOUT,
    )
    .unwrap_err();
    let after_launch = registry.handle_request(inspect(), "after-launch").unwrap();
    println!("owned-desktop-sealed-launch={}", json!(rejected.payload));
    assert_eq!(rejected.code, "observation_cancelled");
    assert_eq!(rejected.payload["requestSubmitted"], true);
    assert_eq!(rejected.payload["requestCompleted"], true);
    assert_eq!(rejected.payload["requestExecutionStarted"], true);
    assert!(!rejected.payload.contains_key("cleanupReport"));
    assert_eq!(after_launch["lastOperation"]["requestId"], "sealed-launch");
    assert_eq!(after_launch["lastOperation"]["errorCode"], rejected.code);
    assert!(registry.sessions.contains_key(&id));
    assert!(registry.closed.is_empty());
    for receipt in [&rejected.payload, &after_launch] {
        assert_eq!(receipt["state"], "cleanup_pending");
        assert_eq!(receipt["cleanupErrors"], pending["cleanupErrors"]);
        assert_eq!(receipt["ttlCleanup"], pending["ttlCleanup"]);
    }
    for receipt in [&rejected.payload, after_launch["lastOperation"].as_object().unwrap()] {
        assert_eq!(receipt["cleanupReason"], "ttl_expired");
        assert_eq!(receipt["cleanupAttempted"], false);
        assert_eq!(receipt["dispatchPrimitiveAttempts"], 0);
        assert_eq!(receipt["dispatchPrimitiveAcknowledgements"], 0);
        assert_eq!(receipt["dispatched"], false);
        assert_eq!(receipt["verified"], false);
        assert_eq!(receipt.get("visualChangeObserved"), Some(&Value::Null));
    }
    let retried = registry
        .handle_request(Request::Close { id: id.clone() }, "retry")
        .unwrap();
    let archived = registry.handle_request(inspect(), "after").unwrap();
    assert_eq!(pending["cleanupPending"], false);
    assert_eq!(pending["cleanupAttempted"], false);
    assert_eq!(pending["dispatched"], false);
    let ttl = &pending["ttlCleanup"];
    assert_eq!(ttl["closed"], false);
    assert_eq!(ttl["cleanupPending"], true);
    assert_eq!(ttl["cleanupAttempted"], true);
    assert_eq!(ttl["desktopHandleClosed"], false);
    assert_eq!(ttl["processCleanupVerified"], true);
    assert_eq!(ttl["dispatched"], false);
    assert_eq!(ttl["verified"], false);
    assert_eq!(ttl["api"], "CloseDesktop(owned)");
    assert_eq!(ttl["errorCode"], "provider_unavailable");
    assert_eq!(ttl["hresult"], "0x800700AA");
    assert!(ttl.get("foregroundPreserved").is_some());
    assert!(ttl.get("cursorPreserved").is_some());
    assert_eq!(retried["cleanupReason"], "explicit_close");
    assert_eq!(retried["cleanupAttempted"], true);
    assert_eq!(retried["closed"], true);
    assert_eq!(retried["cleanupErrors"].as_array().unwrap().len(), 1);
    assert_eq!(&retried["ttlCleanup"], ttl);
    assert_eq!(&archived["ttlCleanup"], ttl);
    println!("owned-desktop-ttl-failure={ttl}");
}

#[test]
fn owned_desktop_close_retains_busy_desktop_failure_for_explicit_retry() {
    let mut native =
        NativeSession::create(&format!("isolated:{}", crate::trace_id()), 60_000, 512).unwrap();
    native.verify_desktop().unwrap();
    let failed = with_busy_desktop(native.desktop.unwrap(), || native.close("explicit_close"))
        .unwrap_err();
    assert_eq!(failed.payload["closed"], json!(false));
    assert_eq!(failed.payload["cleanupPending"], json!(true));
    assert_eq!(failed.payload["processCleanupVerified"], json!(true));
    assert_eq!(failed.payload["desktopHandleClosed"], json!(false));
    assert_eq!(failed.payload["api"], json!("CloseDesktop(owned)"));
    assert!(
        !failed.payload["cleanupErrorDetails"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    let retried = native.close("explicit_close").unwrap();
    assert_eq!(retried["closed"], json!(true));
    assert_eq!(retried["cleanupPending"], json!(false));
    assert_eq!(retried["processCleanupVerified"], json!(true));
    assert_eq!(retried["desktopHandleClosed"], json!(true));
    assert_eq!(retried["cleanupErrors"].as_array().unwrap().len(), 1);
    println!(
        "owned-desktop-cleanup-evidence={}",
        json!({
            "firstCloseFailed":true, "failedApi":failed.payload["api"],
            "failedHresult":failed.payload["hresult"], "retryClosed":true,
            "processCleanupVerified":true, "desktopObjectDestroyed":null, "verified":false
        })
    );
}

#[test]
fn isolated_process_fixture() {
    // The normal test run performs no GUI work. Only a process explicitly
    // created on our non-input desktop enters this controlled fixture.
    if !thread_desktop_name(unsafe { GetCurrentThreadId() })
        .unwrap()
        .starts_with("wcm-isolated-")
    {
        return;
    }
    use windows::Win32::Foundation::{LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, MSG, RegisterClassW,
        ShowWindow, TranslateMessage, WNDCLASSW, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW,
    };
    unsafe extern "system" fn proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, message, wp, lp) }
    }
    let class = wide("WcmOwnedDesktopLifecycleFixture");
    let title = wide(FIXTURE_TITLE);
    let wnd = WNDCLASSW {
        lpfnWndProc: Some(proc),
        lpszClassName: PCWSTR(class.as_ptr()),
        hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
        ..Default::default()
    };
    assert_ne!(unsafe { RegisterClassW(&wnd) }, 0);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            120,
            120,
            360,
            220,
            None,
            None,
            None,
            None,
        )
    }
    .unwrap();
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
    let mut message = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut message, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        let _ = unsafe { TranslateMessage(&message) };
        let _ = unsafe { DispatchMessageW(&message) };
    }
}
