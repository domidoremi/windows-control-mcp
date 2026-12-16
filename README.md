# Windows Control MCP

**English** · [简体中文](./README.zh-CN.md) · [日本語](./README.ja.md)

Windows Control MCP runs on your PC. Connect it to an AI assistant that supports MCP. Ask it to take a screenshot of one window, read text, click a supported button, or check what changed.

Say your browser covers your editor. Ask your assistant, “Does my editor say ‘Saved’?” It can check the editor window while you keep reading in the browser.

If the window is minimized, capture reports that state by default. You can explicitly request a restore. Some apps pause updates or ignore input in the background.

## Quick start

Use Windows 10 or 11, a Rust 2024 toolchain with Cargo and MSVC build tools, and an MCP client that supports stdio. Build the development branch covered by this guide.

```powershell
git clone --branch codex/background-control-095 https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
```

Choose one configuration. Replace `command` with the absolute path printed above and restart your client. Escape backslashes in JSON. The stdio server runs without an HTTP service.

**Codex** · `config.toml`

```toml
[mcp_servers.windows-control-mcp]
command = 'C:\src\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
```

**Claude Desktop and other JSON clients** · `mcpServers`

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\src\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": []
    }
  }
}
```

`windows-control-dev install-client` writes JSON only. Edit Codex TOML manually and inspect it with the read-only `windows-control-dev client-config-check --client codex` command.

## First capture

Try asking your assistant, “List my open windows. After I choose one, take a screenshot of just that window. If it’s minimized, tell me and leave it that way.”

1. Call `health` to check the version and profile. Use `capabilities.list` to see which tools are available. Request `evidenceLevel="standard"` for `data`. The `summary` level omits it.
2. Call `window.list` with `{"evidenceLevel":"standard"}`. Identify the target and copy its `windowHandleHash`. Select it again if the app recreates the window.
3. Replace `WINDOW_HASH` below and pass these arguments to `screenshot.capture`. This call requests neither a wake nor keyboard or pointer input.

```json
{
  "windowHandleHash": "WINDOW_HASH",
  "minimizedStrategy": "report_only",
  "captureCursor": false,
  "includePixels": false,
  "evidenceLevel": "standard"
}
```

Check `structuredContent.ok`, `error` and `evidence` first. `includePixels=false` still allows a local PNG. Set it to `true` to read `data.pngBase64`. The PNG file can be up to 16 MiB before Base64 encoding. Use only on trusted desktops. Window titles, images and recognized text can contain private data.

<details>
<summary>Troubleshoot a failed capture or a placeholder image</summary>

`captureOutputCompleted=true` means the PNG was saved. Before returning an inline image, the server checks the file size and compares the SHA-256 hashes at write time and read time. A failed check returns `captureOutputDelivered=false` and no inline image.

For native and DOM screenshots with `includePixels=true`, `foregroundPreserved` and `cursorPreserved` compare session samples before capture and after inline preparation, including failed reads. If the provider’s samples differ, `providerObservation` retains its earlier result. `backgroundSafe=true` requires both intervals to pass and the capture route to be safe. The window state samples still end at capture.

If file metadata cannot be read after the PNG is saved, the response reports `captureStage=output_metadata`, `captureOutputCompleted=true` and `captureOutputDelivered=false`. It retains available WGC driver, lifecycle, border, cursor and cleanup details. PrintWindow results retain the source dimensions, resampling status and any original `wgcError`.

When WGC rejects a non-positive item or frame size, `wgcError` includes the signed width and height (for example, `0x0`). If the first readback after lowering still shows a minimized target, `wakeError` records that state unless a more specific error is already present.

- `inline_png_size_mismatch` means the file was empty or the size could not be confirmed. Compare `bytes` with `pngBytesRead`.
- `inline_png_content_mismatch` means the sizes matched and the server could not confirm that the contents matched. This check covers the file only. It cannot confirm that the app redrew the window or completed an action.

A covered window can still pass the Win32 visibility check. If the check fails after target lookup and before pixel capture, the provider returns `window_not_visible` and skips WGC and PrintWindow.

Before switching to PrintWindow, the tool checks the original window’s thread and process again. `visualTargetIdentityPhase=before_fallback` means it lost the target at this step. It keeps the WGC result and skips PrintWindow. If this happens before an action, nothing is sent. If it happens afterward, the dispatch record remains and visual change is unknown.

`worker_before_capture` means the PrintWindow worker started and lost the target before drawing. The result shows `printWindowFallbackAttempted=true` and no new image. On an isolated desktop, `lastOperation` also records this phase.

If a PrintWindow progress or final reply fails the identity check, `printWindowWorker.replyIdentityMismatch` identifies the first mismatched field. No image is delivered. For `version`, check that the capture worker and caller use the same version. Rebuild the debug binaries before running local tests.

After PrintWindow reads a frame, a failed DPI context restore, a failed target identity recheck or unconfirmed worker desktop cleanup withholds the pixels. The error retains `printWindowSourceDimensions` and `printWindowResampled` when known. `captureFrameReadbackCompleted=true` can coexist with `captureOutputDelivered=false`.

For an isolated capture with `includePixels=true`, a PNG encoding failure returns `budget_exceeded` without `pngBase64`. The worker result, outer response and `lastOperation` retain `captureFrameReadbackCompleted=true`, `captureOutputDelivered=false` and `visualChangeObserved=null`. Only this target loses its baseline. Its next successful frame establishes a new baseline.

`worker_after_readback` means the worker read the pixels and could no longer confirm the original window. It discards the image and returns an error with `captureFrameReadbackCompleted=true` and `captureOutputDelivered=false`.

For window captures, `pngPlaceholder=true` means the file contains a transparent 1×1 placeholder. Skip it for visual checks. `pngDimensions` gives the file dimensions, which can differ from the window bounds. If writing the placeholder fails, `pngPlaceholderReason` records why no frame was available.

When saving a window screenshot, the tool checks the window handle, thread and process. If it loses the target, it returns `target_not_found`. Check `visualTargetIdentityPhase`. `before_output` means the tool stopped before writing and left any existing file untouched. `after_capture` means the final check failed. If `captureOutputCompleted=true`, a local file was written. The tool withholds the inline image. Skip this screenshot.

</details>

## Choose a route

| Target | Behavior and limits |
| --- | --- |
| Covered window | `screenshot.capture` uses WGC and D3D11 first. The `PrintWindow` fallback runs in a separate process and relies on the app to draw. Capture never substitutes a screen region or the active window. |
| Minimized window | `report_only` leaves it minimized. Explicit `background_wake` attempts to restore it without activation and put it at the bottom of the Z order. Check the wake result and the frame content. A restore can leave the window open without a fresh frame. |
| Native control | Locate it with `target.resolve`. Use `auto` or `semantic` in `action.interact` for supported UIA patterns. Read the control value back after a write. |
| Semantic route unavailable | `semantic_route_unavailable` means no semantic route was selected. `semantic_action_unsupported` means the UIA route does not support the action. Both return `fallbackAttempted=false` without sending window messages or system input. |
| Browser | Configure a loopback CDP endpoint for DOM targets. Check the page identity and its state after the action. |
| Custom UI or game | Locate text with WinRT OCR or match a PNG template. Use `executionMode="background"` for window messages only with tested app and action combinations. If unreliable, stop and evaluate an app API or an isolated desktop. |

For a UIA target, `action.interact` with `click` invokes the default control action only when `button` is omitted or set to `left`. In `auto` and `semantic`, `right` and `middle` return `semantic_action_unsupported` without dispatch or fallback.

For Win32 background messages and CDP, `rightClick` defaults to `right`. Other mouse button actions default to `left`. An explicit `button` overrides either default. Provider dispatch receipts retain the planned `button` even on failure. Check `dispatched` separately.

When `action.interact` includes `targetId`, the ID must resolve after trimming. An empty or whitespace-only value returns `validation_failed` at `$.targetId` before wake, capture or dispatch, even with `windowHandleHash` or coordinates. Omit `targetId` for window-only requests.

For Win32 background pointer actions, the center of a UIA, OCR or image target uses screen pixels. Omit `coordSpace` or use `coordSpace="screen"` to use that center. With `coordSpace="client"`, provide both `x` and `y` relative to the top-level client area. Omitting both returns `validation_failed` at `$.coordSpace` before wake, capture or dispatch.

For Win32 background scroll, `action.interact` retains the parsed `deltaX` and `deltaY` in success and failure receipts, including the default `(0, -120)`. Target lookup, minimized-window policy and visual preflight failures preserve this plan without claiming that a wheel message was queued. Check `dispatchPrimitiveAttempts` and `dispatchPrimitiveAcknowledgements` separately.

For UIA scroll, `action.interact` accepts a single nonzero axis. The sign of `deltaX` or `deltaY` selects the direction. `amount` is the planned count of three small steps. Provider failures retain the deltas, `direction`, `amount` and `timeoutMs`. Check `dispatchPrimitiveAcknowledgements` for acknowledged calls. A percentage change alone cannot verify completion or exact distance.

After CDP scroll arguments are parsed, receipts retain the planned `deltaX` and `deltaY` even on failure. Positive `deltaY` means up. Only the outgoing CDP request reverses this sign. If the reply is lost, `dispatched=null` leaves delivery unconfirmed. Read back the page position before retrying. A CDP input call is confirmed only by a matching id, no error, and an object `result`; an empty object is valid. Missing, null, and non-object results leave dispatch and cleanup unconfirmed, with an outstanding button release kept in `pendingReleaseCount`.

The optional legacy `action.scroll` also retains the requested `direction`, `amount` and `timeoutMs` on UIA provider failure. Read `dispatchPrimitiveAcknowledgements` separately from the planned count.

`SendInput` can affect your current session. System input requires explicit authorization for the `intrusive` route. On `intrusiveFallbackRequired`, inspect the failure before proceeding. Avoid automatic escalation or replay.

## Interpret results

Suppose you ask the assistant to click Save. `dispatched=true` means it sent the click. `visualChangeObserved=true` means the screen changed. To confirm that the file was saved, check the save status in the editor.

<details>
<summary>Action, capture and session fields</summary>

| Evidence | What it establishes |
| --- | --- |
| `route`, `captureRoute`, `captureReliable`, `degradedReason` | Actual action and capture paths, frame reliability and reason for degradation. Inspect these on failure too. |
| `evidence.provider` | Browser captures and actions handled by `dom` keep that value even on failure. For screenshots, the top-level `provider=capture-router` identifies the tool that selects the capture path. |
| `allBlackFrame` | A placeholder has `allBlackFrame=null` because there is no window frame to inspect. Detection checks RGB only. A black frame from `print-window` retains its source and has `captureReliable=false`. For non-black frames, verify the window identity and freshness separately. |
| `dispatched=true` | The provider dispatched the action. Check how the application handled it separately. |
| `targetIdentityMatched=false` | The tool could not confirm the identity of the window or control receiving messages. It returns `backgroundSafe=false` and records the main window’s minimized state separately. |
| `pendingReleaseCount` | The number of key or mouse button releases still awaiting dispatch confirmation for window messages or CDP. A positive count sets `backgroundSafe=false`. Check the app before retrying. |
| `dispatchStage=before_dispatch` | If minimized-window policy blocks a background message or the wake check fails, the dispatch attempt count is zero and `captureAttempted=false`. Check `minimizedWakeApplied` because the window may already be restored. |
| `verification.reason` | After a successful baseline capture, background messages with `dispatched=null` skip comparison and report `action_dispatch_partial_or_unconfirmed`. Some messages may already be queued. Check the target before retrying. |
| `interactionPlan` | For parsed isolated interactions, the receipt and `lastOperation` record `operation` and `timeoutMs`. Scroll also records `direction` and planned `units`. The plan excludes text and selectors. Check `dispatchPrimitiveAcknowledgements` and the independent readback separately. |
| `dispatchStage`, `lastDispatchPrimitive` | Isolated UIA replies and `lastOperation` retain the reported dispatch stage and last attempted method. `partial_or_unconfirmed` can follow a partial action. Inspect the target before retrying. |
| `route`, `workerNativeRoute` | Isolated replies and `lastOperation` show the request path and the path reported by the worker. If a queued capture, find or interaction gets no valid reply, the worker path, dispatch and visual change are `null`, and `backgroundSafe=false`. Check the target before retrying. |
| `workerRequestSubmitted` | For isolated captures, searches and actions, the manager receives the request first. `true` means it queued the request for the worker. `false` means it did not. If the manager never replies, the value is `null`. A queued action can still fail. |
| `workerReady` | `startWorker` tracks process creation and assignment to the Windows job. Initialization can fail after both succeed. The reply keeps the acknowledged counts and returns `workerReady=false`. Check `workerCleanup` for cleanup results. |
| `cleanupAttempted`, `workerProcessHandleRetained` | After an isolated session closes successfully, top-level `workerProcessHandleRetained=false` means the session released its worker object. OS handle closure is not independently verified. Inspecting an archived session or closing it again returns `cleanupAttempted=false`. `workerCleanup` retains the observations from the previous cleanup. Archived inspections and repeated closes report zero dispatch attempts, `dispatched=false` and `partialDispatchPossible=false`, even if a previous termination went unacknowledged. |
| `workerCleanup` | `workerExitObserved` records process exit. `workerRequestThreadReleased` and `workerStderrThreadReleased` record whether the session has released each thread handle. Both must be true for `workerIoReleased=true`. `workerRequestThreadPanicked` and `workerStderrThreadPanicked` are `null` until the respective thread is joined. A newly detected panic fails cleanup even if both handles were released. A later close retains the failure in `cleanupErrors`. |
| `workerExitObservedBeforeJobCleanup` | On explicit close, the controller disconnects a ready worker and waits up to 250 ms for exit before job cleanup. `workerPreCleanupWaitFailure` explains an unknown sample. Thread release is checked after process cleanup. |
| `activeJobProcesses` | `activeJobProcessesBeforeClose` records the first job count after the worker check. With no application launches and an observed ready-worker exit, the controller uses the remaining grace period to recheck a nonzero count. `activeJobProcessesBeforeTermination` records the decision sample. A positive count triggers job termination. |
| `workerCleanup` | `workerTerminationPreviouslyAcknowledged` records a prior successful direct termination call. The controller skips repeating that call and still checks exit. `workerTerminationAttempted` and `workerTerminationAcknowledged` cover this close only. Direct calls count toward `dispatchPrimitiveAttempts` and `dispatchPrimitiveAcknowledgements` alongside process and job termination. An acknowledgement does not establish exit. |
| `owned-fixture-desktop-close` | The test controller records its own handle closure separately. `cleanup_retry` runs at most once on failure and preserves the first error. `desktopObjectDestroyed` remains `null`. |
| `owned-capture-close` | The `--capture-close-fixture` test requests one baseline from its own native window. `expectedMarkerVerified` requires a reliable capture and a red marker in the decoded PNG. `visualChangeObserved` remains `null` for this baseline. `owned-session-close` records cleanup separately. |
| `wgcCleanup` | WGC checks item dimensions and the frame budget before using the D3D device pool. When this check stops capture, `primitiveAttempts` is zero and `apiAcknowledged` is `null`. On request EOF, the isolated worker drops its cached D3D references. Check `workerExitObserved` separately. |
| `firstFailedCapture` | Visual wait tests retain `wakeTargetIdentityPhase`, `zOrderLowered`, `wakeZOrderAboveShell`, `wakeZOrderBoundary`, `wakeSettledZOrder`, `wakeSettledMinimized` and `sessionObservationReason` when available. A restored window or a confirmed stacking order alone does not verify capture or cursor preservation. |
| `workerInitializationVerified` | On first startup, `workerRequestCompleted=true` means a matching reply arrived. The initialization check returns `true` for a pass, `false` for a rejection or mismatch, and `null` without a valid reply. `workerInitializationMismatch` names the field that failed the check. |
| `uiaFailureStage`, `uiaSearchTiming` | Isolated replies and `lastOperation` retain search failure stage and timing. `workerForegroundPreserved` and `workerCursorPreserved` record worker observations separately from the host. A failed post-search identity check removes the target from the reply. |
| `visualChangeObserved` | `true` means a visible difference, `false` means none detected and `null` means no valid comparison. Animation can also change a frame. |
| `observe.waitFor` | Put the window ID in `windowHandleHash` or `query.windowHandleHash`. The tool trims surrounding whitespace. Blank or conflicting IDs stop the request before it looks up a session, captures a frame or wakes a window. |
| `frame_changed` | `frame_changed` checks the top-level handle, thread and process before and after each capture against the original target. A missing or different target stops the wait with `target_not_found`. `visualTargetIdentityPhase` identifies the failed check. Earlier comparisons remain in `visualChangeObservedDuringWait`. |
| `older_wgc_composition` | `frame_changed` and fixed-window text and image waits remember the latest valid WGC composition time. They skip older frames and count them in `olderCompositionCount`. Skipped frames never reach recognition or establish presence or absence. Missing times and route changes keep this record. For `frame_changed`, a WGC frame that differs from the baseline route and predates the latest WGC time increments both `routeMismatchCount` and `olderCompositionCount`. The wait skips pixel comparison and reports `capture_route_changed` as the reason. Pixel and size checks still use the first frame. If a post-action frame predates the pre-action frame, the check keeps the dispatch result and reports `visualChangeObserved=null` and `verified=false`. |
| `lastCompletedVisualObservation` | If the latest text or image check skipped a frame or failed, this field summarizes the last completed check, if any. It cannot satisfy the wait. It contains no target ID, coordinates or recognized text. When available, the summary retains `printWindowSourceDimensions`, `printWindowResampled` and `wgcCleanup` for that check. |
| `visualChangeObservedDuringWait` | For `frame_changed`, any valid comparison that detects a change sets this to `true`, even if the frame returns to baseline or the wait times out. It is `false` if all valid comparisons found no change and `null` if none were possible. Check `conditionVerified` for a match before the deadline. |
| `evidence.diff` | For same-route, same-size frames, `frame_changed` counts a pixel when any RGB channel differs by at least `channelThreshold`. A positive `changedRatio` records a change. The ratio must reach `minChangeRatio` to qualify. A resize also qualifies and reports `resized=true` and `diff=null`. |
| `visualTargetIdentityPhase=after_wake` | `action.interact` checks the top-level handle, thread and process between wake and message dispatch even with visual checks off. Identity loss here retains the wake record, returns `target_not_found` with unknown final window state and skips capture and dispatch. When identity matches, a recheck that finds the window minimized (`true`) or its state unavailable (`null`) records `windowMinimizedAtWakeRecheck` separately from the final state. `minimized_wake_failed` blocks capture and dispatch. |
| `visualTargetIdentityMatched`, `visualTargetIdentityPhase` | With `verifyVisualChange`, both captures use the checked top-level handle directly. If identity is lost during capture, the discarded frame retains readback progress with `captureOutputDelivered=false` and `captureReliable=false`. The handle, thread and process are checked before and after each capture. A mismatch or missing sample at baseline blocks dispatch and preserves any capture diagnostics in `evidence`. Later loss preserves the dispatch result, records the failure in `verification` and leaves `visualChangeObserved=null`. Samples cannot exclude reuse on the same thread or changes after a check. |
| `target_minimized_during_baseline`, `windowMinimizedAtBaselineRecheck` | With `verifyVisualChange`, Win32 background messages are blocked if the baseline reports `minimized_no_frame`, the target is minimized at capture end, or the bound window is minimized on recheck. The tool retains the baseline in `verification` and does not wake the window again. The window can still change after the check. |
| `message_coordinate_out_of_range` | For nonzero background scrolling in screen coordinates, x and y must both be between −32768 and 32767. If preflight rejects the point, the tool skips wake, capture and dispatch. It returns `visualChangeObserved=null` and `verified=false`. |
| `message_wheel_delta_out_of_range` | For Win32 background wheel messages, `deltaX` and `deltaY` must each be between −32768 and 32767 in either coordinate space. If either axis exceeds the range, `validation_failed` retains both deltas and skips wake, capture and dispatch for both axes. UIA and CDP retain their own scrolling rules. |
| `windowHandleHash` | `target.resolve`, the `resolve` step of `automation.step`, `screenshot.capture` and `action.interact` ignore ASCII case and surrounding whitespace when comparing window hashes. Conflicts stop the request before wake, capture or dispatch. DOM resolution rejects hashes both outside and inside `query`. Use `query.pageId`, `query.pageUrl` or `query.pageTitle` to select the page. |
| `enumerationComplete`, `searchComplete` | For `window_present` and `window_absent`, even a complete enumeration can leave a required selector unreadable. If no definite match is found and other fields cannot exclude the candidate, `observe.waitFor` returns `provider_unavailable`, `searchComplete=false` and `conditionVerified=false`. `degradedReason` identifies the first unreadable field as `window_title_unavailable`, `window_class_name_unavailable` or `window_process_name_unavailable`. |
| `titleReadComplete`, `titleFilterComplete` | `window.list` retries a full title buffer once. Read errors and titles longer than 65,535 UTF-16 code units set `titleReadComplete=false`. When excluding untitled windows, skipping an unreadable title sets `titleFilterComplete=false` and `observationCompleted=false`. An incomplete summary cannot establish that a window closed. |
| `verification.observationCompleted` | `true` means the tool compared the frames. A failed or skipped comparison returns `false`. Check `dispatched` to see whether the message was sent. |
| `verification.changeRatioMet` | With `verifyVisualChange` on the `action.interact` background message route, any RGB channel difference of at least 16 counts as a changed pixel. The field is `true` when the fraction reaches `verifyMinChangeRatio` and `false` below it. Resized or incomparable frames have no pixel ratio. Meeting the threshold does not verify the action. |
| `verified`, `valueVerified`, `conditionVerified` | Each tool checks a specific outcome. A matching control value confirms its current contents. Saving a file needs a separate check. |
| `valueChangeObserved`, `expectedValueObserved` | On web pages, optional `action.setValue` checks the same text box before filling it and after synchronous event handlers run. An already correct value gives `false` and `true`, respectively. This covers connected text inputs and textareas with `autocomplete` empty, `on` or `off`. If the comparison is unavailable, both flags are `null` and `valueVerified=false`. The response omits the text read back. |
| `selectionChangeObserved`, `selectionVerified` | The first flag tracks a change in the requested item's selection. The second confirms that the item was selected on readback. An already selected item can give `false` and `true`. UIA uses `SelectionItemPattern.Select` for confirmation. `InvokePattern` only records changes. |
| `action.select` on web pages | Use an enabled, single-choice HTML `select`. Pass the option's exact `value`. A missing, duplicate or disabled option stops the action before any change. If the page replaces the option, `itemSelectedAfter` is `null` and `selectionVerified` is `false`. |
| `expansionChangeObserved`, `expansionVerified` | UIA invoke via `ExpandCollapsePattern` skips leaf nodes and unknown states. Verification requires acknowledgement and the requested final state. A partial change alone leaves verification false. |
| `windowState` | Win32 pre-capture state (`minimized`, `visible` or `hidden`). Summaries and subsequent errors retain the sample. Omitted if unavailable. Check `windowMinimizedAfter` for the final sample. |
| `minimizedWakeAttempted`, `minimizedWakeApplied`, `windowStateChanged` | Wake attempt, observed restore and difference in minimized state between samples. |
| `wakeObservationScope` | Frame, text and image waits remember earlier wake attempts. The latest wake details describe either a check without a restore request (`latest_wake_preflight`) or a restore attempt (`latest_recorded_wake_attempt`). Ordinary captures keep that label. |
| `background_wake` during visual waits | Before restoring a minimized window, frame, text and image waits check its thread and process against the target selected for capture. If either changed or cannot be read, the server skips restore and bottom placement. |
| `windowStateChangeObserved` | A confirmed restore or an intermediate minimized sample with a non-minimized endpoint sets this to `true`, even if `minimizedWakeApplied` is `false`. `windowStateChanged` compares only the first and last samples. It is `false` for matching endpoints and `null` if either is missing. If a wake preflight confirms the same target is already restored and either endpoint of that capture is minimized, `windowStateChangeObserved` is `true`. That sample records `minimizedWakeAttempted=false` and `minimizedWakeApplied=false`. The cause of the restore is unknown. |
| `postWakeWindowIdentityVerified` | On an owned non-input desktop, the worker checks the original thread and process before restore. It rechecks the lease after each desktop check before restore and capture. The receipt and `lastOperation` record the target check after wake and before capture. `null` means no check result is available. Missing foreground or cursor samples leave background safety unconfirmed. |
| `wakeZOrderBoundary`, `wakeSettledZOrder` | The first field records placement just after lowering. After a restore, shared and owned desktops wait 50 ms and check again. The second field records `atBottom`, `aboveShell` and `boundary`. Both checks must find the window at the bottom or directly above the bottom Shell window. A minimized window or an unconfirmed position blocks capture and dispatch. An expired lease stops the owned capture. |
| `wakeSettledMinimized` | The 50 ms check records whether the target is minimized, independently of the final sample. Identity loss at this check returns `null`. The field is omitted if the check did not run. |
| `wakeForegroundPreserved`, `wakeCursorPreserved` | On the shared desktop, compare the foreground window and physical cursor position with their pre-wake values after restoration. If the first checks pass, repeat the comparison after 50 ms. Any `false` or `null` blocks capture and message dispatch. Samples cannot identify the cause or exclude transient changes between checks. |
| `wakeTargetIdentityMatched`, `wakeTargetIdentityPhase` | After reading the minimized state, the server checks ownership again before restoring the window. If this check fails, `before_wake` and `minimizedWakeAttempted=false` indicate that it skipped both restore and Z-order changes. Record the last check of the window's thread and process during wake. A mismatch (`false`) or missing sample (`null`) blocks capture and dispatch. Losing the target during restore readback leaves `minimizedWakeApplied` unknown. Loss at `after_settle` preserves the confirmed restore and leaves the final window state unknown. Checks cannot detect reuse on the same thread or changes after the check. |
| `captureCursorRequested`, `wgcCursorSettingAcknowledged` | `captureCursor` applies only to WGC. OCR, template matching and frame waits request cursor exclusion. The setter reports `true` on success, `false` with `wgcCursorSettingError` on failure, and `null` if skipped. Check the final route and cursor pixels separately. |
| `wgcFrameTiming.withinCaptureInterval` | When WGC receives a frame, `true` means Windows composed it during this capture. `false` means the timestamp falls outside the interval. `null` means the timing is unknown. See `reason` for details. Even with `captureReliable=true`, app redraw remains unverified (`applicationRedrawVerified=false`). After a PrintWindow fallback, this timing applies only to the earlier WGC frame. |
| `wgcCursorSettingFailureCount`, `lastWgcCursorSettingError` | For frame changes and fixed-window OCR or template searches, `observe.waitFor` counts failed setter calls and retains the latest error. Skipped calls do not count. Later success does not reset the count. |
| `wgcErrorCount`, `lastWgcError` | For `frame_changed` and fixed-window OCR or template waits, `observe.waitFor` counts samples with a string `wgcError`, including successful PrintWindow fallbacks. Later success preserves the count and latest error. The current frame reports its own route and reliability. |
| `foregroundPreserved`, `cursorPreserved` | Top-level `observe.waitFor` fields compare the foreground window and cursor at the start and end of the call. When present, `foregroundChanged` and `pointerMoved` use the same endpoints and return `null` if either sample is missing. Matching endpoints cannot rule out changes in between. |

UIA waits, frame waits and fixed-window OCR and template waits also track each field across samples. For UIA, `lastObservation` retains the individual read when available. When the aggregate differs from the call endpoints, check `providerObservation` (or `waitObservation` if the provider already supplied its own record). Any observed change yields `false`. Otherwise a missing sample yields `null`, and only consistent samples yield `true`.

A single screenshot reports `dispatched=false`, `visualChangeObserved=null`, and `verified=false`. Check `captureAttempted` for the capture attempt and `minimizedWakeApplied` for a window restore.

</details>

### Wait for a condition

Use `observe.waitFor` for text, template, UIA or window conditions. For repeated checks, create a session with `observe.start`, refresh with `observe.snapshot`, read changes with `observe.events` and call `observe.stop` when done. With `includeUiaEvents=true`, subscribe to a specific window and recheck the state after each signal.

`observe.events` returns historical frame observations for the current page in `evidence.frameReceipts`. Top-level foreground and cursor samples cover the read. For failed WGC cleanup, `summary` reports `errorsCount` under `wgcCleanup`. `standard` retains each resource and HRESULT. The nested `frameObservation`, each frame event and its receipt report `dispatched=false` and `verified=false` even if capture fails. A requested wake is recorded separately.

`observe.events` also returns the requested page's window and foreground event objects in `evidence.windowReceipts`, keyed by event `seq`. The scope includes foreground changes, observations and unavailable samples; window opening, observations and closure; title, minimized-state and bounds changes; bounds observations and unavailable samples; and discarded window observations. If native-event draining fails, the error retains the cached requested page's window receipts and cursor bounds. `summary` retains scalar fields and nested objects; long strings and arrays follow the normal preview and count rules.

`observe.snapshot` retains window events from its current delta in the same field, including when capture or a subsequent native-event drain fails. Cached snapshots without a delta and event pages without window events omit `windowReceipts`. Each event remains `verified=false`. Top-level foreground and cursor samples describe the current read and must not be interpreted as the historical `active_window_changed` event or verification of an expected application result.

<details>
<summary>Wait conditions, timeouts and cleanup</summary>

UIA searches return `captureRoute=none`, `minimizedWakeAttempted=false`, `dispatched=false`, `visualChangeObserved=null` and `verified=false`. When available, `observe.waitFor` includes `requestedIndex` and `uiaSearchTiming` for the sampled search.

`condition="uia_toggle_state"` requires `expectedToggleState="off"`, `"on"` or `"indeterminate"`; other conditions reject this argument. Supply a window through `windowHandleHash`, `query.windowHandleHash` or a native session. Each state read creates fresh UIA automation, resolves the query and reads `CurrentToggleState` without waking, capturing or sending input. Interval polling is the default. An explicit `sessionId` reuses native UIA event wakeups and periodic rechecks; signals alone cannot satisfy the condition.

A matching `toggleState` establishes only `conditionVerified=true`; `verified=false`, `dispatched=false` and `visualChangeObserved=null` remain. It does not verify an earlier click, establish cause or change its immediate receipt. `toggleStateObservation` preserves `method`, `readAttempted`, `readCompleted`, `rawState`, `hresult`, `error` and `elapsedMs`. The wait pins the original top-level window handle, thread and process and checks identity before and after every state read, retaining `uiaStateIdentityScope`, `uiaStateIdentityPhase` and `uiaStateIdentityMatched`.

Read failure, an unknown state, a missing `TogglePattern` or changed identity ends the wait immediately without retry or fallback. A completed query that finds no element can continue waiting, as can a valid state that differs from the requested value. Synchronous COM can overrun the overall deadline; a late match cannot succeed.

`uiaSearchTiming.windowLookupMs` measures the window lookup. `elementFromHandleMs` measures the UIA binding call. Skipped steps report `null`. Both share the search deadline. If the window lookup exhausts the budget, the search skips binding. A synchronous call already in progress can finish late. `traversalDeadlineOperation` identifies the property read or tree navigation step whose samples straddled the deadline. It is `null` when no such step was observed.

`uiaFailureStage` identifies failures during root resolution, walker initialization, traversal or target readback. A search that reaches its deadline returns `timeout` and cannot confirm presence or absence. The budget excludes COM initialization and target readback. It cannot interrupt synchronous calls.

When a native UIA subscription expires or is cancelled, `observation_cancelled` leaves `conditionVerified=false`. A previous `lastObservation` cannot confirm absence after interruption.

A successful `uia_present` wait returns a `targetId` usable by `action.interact` in `auto` or `semantic` mode. If UIA returns an unusable ID, the wait or `target.resolve` reports `uia_target_id_missing` and stores no target.

Single OCR and template searches check the window handle, thread and process before and after capture. If the target changes or cannot be confirmed, the search discards the frame and returns `target_not_found`. `visualTargetIdentityPhase` identifies the failed check. Waits repeat these checks and return `conditionVerified=false` on identity loss, even for `text_absent` and `image_absent`.

For OCR, `ocrRecognitionAttempted` records a call to `RecognizeAsync`, `ocrRecognitionCompleted` means the recognition result was fully read, and `ocrResultDelivered` means it was available for matching. Failed capture leaves all three false. Failed native cleanup can withhold a completed result.

Windows keeps the validated system OCR DLL loaded until process exit. Each call closes its own bitmap and data writer. If either side exceeds `ocrMaxImageDimension`, OCR reports `ocr_image_dimension_exceeded` and `ocrImageDimensions` before pixel conversion. No resizing or cropping is applied.

OCR word bounds round the native fractional rectangle outward: left/top down, right/bottom up, then derive width/height. Line bounds enclose the word boxes. `frameBounds` uses frame pixels; `bounds` adds the capture origin to give screen pixels. These bounds do not verify an input action.

OCR ranks matching candidates and selects `query.occurrence` (default `0`, the first result). A word and an identical single-word line at the same position count once. A wider line can match separately. For `text_absent`, a missing second candidate (`occurrence=1`) can satisfy the condition even if `matchCount=1`. Use `0` to check for no matches.

When `target.resolve` finds an OCR or image target, `data` and `evidence` report the resolver and capture routes, `dispatched=false`, `visualChangeObserved=null` and `verified=false`. A missing target ID prevents caching and returns `visual_target_id_missing`.

Each image wait decodes its PNG once. Replacing or removing `templatePath` during the wait leaves the comparison unchanged. Start a new wait to load a different template. Template read or decode failures report `minimizedWakeAttempted=false`, `captureAttempted=false` and `conditionVerified=false`.

The `observe.start` timer (`ttlMs`) starts before the initial window list is read. If the session expires during UIA registration or at storage, the call returns `timeout` with `sessionStored=false`. `registrationOutcomeUnconfirmed=true` means no registration reply arrived. Check cleanup details in `nativeUiaEvents` before retrying. Windows may still be removing handlers after callbacks stop.

If registration fails before the first handler attempt, `registrationState` stays `failed` even when a queued close arrives later. `pendingHandlerCount` and `cleanupAttempts` remain zero. An unconfirmed registration still requires a cleanup request. After a handler attempt, removal reports `closed` on acknowledgment or `cleanup_failed` if any handler remains pending.

If listing windows fails, `windowEnumerationAttempted=true` shows that the call tried to read the window list. `observe.start` creates no session or UIA subscription. `observe.snapshot` and `observe.events` leave the cache and event buffer untouched. They skip wake and capture. `captureRoute=none` means no capture started.

Both reads collect subscribed UIA signals even with `refresh=false`. `uia_property_changed.property` reports `name`, `enabled`, `offscreen`, `value` or `toggleState`; a signal requires an independent state read for condition verification. If collection fails, `windowRefreshApplied` reports whether the window summary was updated and `nativeEventBufferDrained` reports whether this call drained the native queue. Start a new session if the old one is unavailable.

`observe.snapshot` with `includeFrameDiff=true` compares frames from the same window and route. It checks the handle, thread and process before and after capture. Identity loss fails the sample and reports `visualTargetIdentityPhase`. The first sample, a route switch or a concurrent change of baseline target establishes a new baseline with `visualChangeObserved=null`.

Request a wake explicitly for each sample that needs it. After listing windows, the snapshot checks the session again. If it has stopped or expired, the snapshot skips wake and capture. A capture that passed this check can still finish after the session stops. On `observation_session_unavailable`, check `evidence.frameObservation` for any capture or wake that took place.

When a newer frame has already been applied, the older sample reports `stale_observation` and `baselineUnchanged=true`. A failed capture still returns its error. A failed sample for a different target keeps the current target's baseline, reports `baselineReset=false`, and advances the sample ordering time. A later sample of the current target can still detect its frame change. Check `windowRefreshApplied` separately for the window summary.

For an existing baseline under the same window hash, a failed sample with a missing or different window identity is discarded with `observationStatus=stale_observation`, `discardedReason=frame_identity_does_not_match_baseline` and `baselineUnchanged=true`. The baseline hash, route, identity, WGC composition time and sample ordering time remain unchanged. Budget accounting still records the request and its attempt status. The response remains failed and retains the original error and foreground, cursor and `backgroundSafe` observations, with `visualChangeObserved=null` and `verified=false`. An in-order failure bound to the current baseline identity still resets that baseline.

Snapshots and isolated captures remember the latest valid WGC composition time for the same window. A frame without a timestamp can still update the pixels used for comparison. If an older frame arrives later, the baseline stays in place and the result shows `discardedReason=older_wgc_composition` and `visualChangeObserved=null`. Switching capture methods or rebuilding the baseline resets the time record.

`isolation.session` captures the window using the handle the worker checked. The worker rechecks the handle and window ownership after a background wake and at the end of the operation. If a check fails, it withholds the image and clears that window’s baseline.

For an older frame, the worker keeps the baseline and returns the image if requested. The receipt and `lastOperation` report `observationStatus=stale_observation`, `baselineUnchanged=true`, `discardedReason=older_wgc_composition` and `visualChangeObserved=null`.

In `budgetUsage`, `screenshotsStarted` counts frame requests recorded by the session, including preflight failures and late samples. `captureAttempts` counts samples with `captureAttempted=true`, including failures. A fallback counts once with its original request. `captureAttemptsUnknown` counts samples with missing or unknown attempt status.

A UIA wait with a missing session or subscription returns `attempts=0` and `conditionVerified=false`. Check `degradedReason` for `observation_session_unavailable` or `native_uia_subscription_unavailable`. No polling fallback runs.

`observe.stop` reports `releasedBuffers=true` only when this call removes a session. `sessionExpired=true` means it had already expired. Check `nativeHandlerRemovalAcknowledged` for UIA cleanup. If confirmation is missing, retry while the session still exists. A retry uses the recorded result when the subscription is closed and no handlers remain.

</details>

## Permissions and isolation

- `WINDOWS_CONTROL_MCP_PROFILE` defaults to `manual` with 19 tools. `desktop-auto`, `input-auto`, `system-auto` and `dev-auto` expose additional groups. Call `capabilities.list` with `includeHidden=true` to inspect gates. Enable only the permissions you need.
- Set `WINDOWS_CONTROL_MCP_DOM_CDP_URL` to a loopback endpoint and `WINDOWS_CONTROL_MCP_RUNTIME_DIR` to override the runtime directory. `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1` enables `audit.query` separately.
- `window.isolation` manages virtual desktop membership. `WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1` enables `isolation.session` for a separate non-input desktop and its processes. An explicitly started worker supports limited capture and UIA operations. Isolated system input and message fallback are unavailable.

## Checks and reference

Run these local checks from the repository root. They do not package or publish builds.

```powershell
cargo clippy --manifest-path native/rust/Cargo.toml --workspace --all-targets --locked -j 1 -- -D warnings
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
cargo test --manifest-path native/rust/Cargo.toml --workspace --locked -j 1 -- --test-threads=1
.\native\rust\target\debug\windows-control-dev.exe workspace-check
.\native\rust\target\debug\windows-control-dev.exe publication-check
```

For live acceptance, use a test window with recognizable content. Test occlusion and minimization separately. Check target identity, new content after waking, the expected control state, foreground and physical cursor. Record failures and unverified cases per app and action. Static checks cannot establish app compatibility.

The native Toggle state wait fixture logs each complete wait receipt, foreground, physical cursor, last-input tick and state write counts before its assertions. After an assertion fails, it still explicitly stops the created observation session, joins the fixture thread and independently checks that the window no longer exists. The UIA toggle wait cleanup record keeps handler removal, thread release, window state and session samples around cleanup separately. Cleanup then resumes the original assertion; a cleanup failure must not replace that failure or turn the acceptance into a pass. Endpoint samples do not establish continuous session safety.

The `charmap` suite requires explicit execution and an already built server. It creates a new instance of the system Character Map executable, retains its process identity, and controls only that instance. Startup retries only the read-only `BM_GETCHECK` within the original 5-second startup deadline, retains read failures, and never replays input. It does not run in the default tests.

```powershell
.\native\rust\target\debug\windows-control-smoke.exe charmap --root . --server-bin .\native\rust\target\debug\windows-control-mcp-native.exe
```

`--scenario` defaults to `full`, which retains the complete sequence and stops at the first failed operation. `capture-wake` runs occlusion, minimized report-only capture and explicit wake without interaction. `semantic` and `background` each run occlusion and only the selected checkbox interaction. Each invocation creates a new application instance and records the selected scenario, planned operations and actual failures. Focused reports use distinct suite names and `fullSuiteAcceptancePerformed=false`; their success must not replace a failed or unexecuted full acceptance. Session checks, independent result reads and cleanup remain required in every scenario.

- Application interaction resolves the Advanced view checkbox by UIA automation ID `119` and requires `TogglePattern` for the semantic click. The explicit background click uses independently read physical screen coordinates and requires `resolvedChildHash` to match that checkbox. Neither path sends system input or uses the clipboard.
- Occlusion acceptance creates a dedicated nonactivating cover, checks rectangle containment and Z-order adjacency, then compares the target capture with its baseline. The route and dimensions must match; content checks reject a blank baseline or the magenta cover. `applicationRedrawVerified=false` remains: matching content cannot prove a new application redraw.
- Minimization is a separate phase. `report_only` must leave the native window minimized without attempting a wake or producing a reliable frame. Explicit `background_wake` requires matching wake receipts, independently observed restoration, and target content comparable with the baseline captured immediately before minimization. Differences from the initial baseline are recorded separately with `observationOnly=true` and `causeEstablished=false`; the suite does not attribute an unestablished cause. Further interactions run only after restoration. `interactionWhileMinimizedVerified=false` remains.
- The suite preserves the original click's immediate UIA Toggle receipt, including `verified=false` when reported. It independently polls `BM_GETCHECK` and `IsWindowVisible` for up to 3 seconds to verify the expected checkbox and layout state, then runs `uia_toggle_state` as a separate condition check. A matching read establishes `conditionVerified=true` without rewriting the click receipt or establishing cause. Dispatch, `visualChangeObserved`, provider `verified`/`providerVerified`, and `expectedResultVerified` remain separate. After an interaction request fails or session observations change, the suite still reads the native result, preserves the failure, and never replays that click.
- Foreground and physical cursor endpoint samples are required around operations and during native readback. These samples do not establish continuous session safety (`strictSessionAcceptancePerformed=false`). Cleanup stops the MCP consumer, closes the occluder, restores the application's initial checkbox state and confirms process exit, then removes the runtime outputs only after cleanup succeeds. Compatibility remains limited to the recorded application version, control and operations; arbitrary applications remain unverified.

`win32-fixture` requires one acknowledged UIA `Invoke` on the resolved button with no fallback. It reports RGB changes in `visualChangeObserved` and the expected color transition at the original marker coordinates in `markerTransitionVerified`. If the capture route or frame size changes, these fields are `null` and `false` respectively. `comparisonSkippedReason` reports `capture_route_changed` or `frame_dimensions_changed`. `expectedResultVerified=true` also requires a receipt from the button handler and an independent read of the updated button name.

The default UIA search budget is 50 ms per lookup. For a separate run, `--uia-search-ms` accepts an integer from 50 to 5000. Both `data` and `evidence` must echo the selected `timeoutMs`. The search checks each candidate before fetching the next sibling. Matches retain breadth-first order and `query.index` selects the zero-based match. On a structured lookup failure, the report keeps the search details and the separate `.session` check. `win32.failure` preserves any confirmed dispatch and sets `expectedResultVerified=false`. The fixture never replays the click.

The MCP server and isolated worker drop cached D3D references when the request loop returns, including on error. `mcp.shutdown` records `serverExitGraceMs` and `serverExitObservedBeforeTermination` even on failure. A failed exit query yields `null` for that sample. `serverTerminationAcknowledged` records the termination response. Only `serverExitObserved` confirms exit.

If process exit or I/O thread release remains unconfirmed after shutdown, `mcp.shutdown.recheck` or `fixture.shutdown.recheck` checks the retained handles once with a shared 1 second budget per process. The check sends no requests or termination signals. The first failure still fails the suite. `runtime.cleanup` requires confirmed exit and thread release without a recorded thread panic for both processes.

`.session` lists missing fields in `missingEndpointFields` and fields present without a positive result in `unconfirmedEndpointFields`. Either list blocks acceptance when nonempty. A failure with only `evidence` lacks the `data` samples. Missing samples do not establish a foreground or cursor change.

If a structured screenshot response fails validation, the failed step keeps filtered `detail.capture`, `detail.validationError` and a separate `.session` step. If the second frame cannot be compared after confirmed dispatch, `dispatched=true`, `visualChangeObserved=null` and `expectedResultVerified=false`.

Before the fixture requests a change, `visual_wait_failure.phase` reports `capture_before_mutation` if a capture failed and `wait_before_mutation` otherwise. A failed command or missing reply reports `fixture_mutation`.

The visual wait fixture records `fixtureCommand.stage`, `sent` and `executionAcknowledged`. A timeout or a disconnected reply after sending leaves acknowledgment `null`. When execution is unconfirmed, `visual_wait_failure` records the wait and capture observations. Acknowledgment alone cannot verify the expected result. The owned-worker acceptance fixture guards setup from the moment it receives a session ID. Setup failure receipts omit session IDs, window titles and pixels. On stack unwinding it releases any controller desktop handle before attempting session close and marks `owned-session-close` with `fixtureUnwinding=true`. Only a failed close with matching session and `cleanupPending=true` permits one `cleanup_retry`. The initial failure remains recorded.

Owned setup failure receipts keep `requestExecutionStarted` and `requestExpiredBeforeExecution`. Memory admission failures also report `availablePhysicalBytes` in bytes and `memoryLimitMiB` in MiB. Missing values remain `null`.

The owned fixture emits `owned-invoke-receipt`, `owned-invoke-title`, `owned-invoke-capture` and `owned-invoke-marker` as each stage runs. `verified` describes the provider result. The follow-up capture reports `visualChangeObserved`. Independent checks leave `expectedTitleObserved` and `expectedMarkerResultVerified` at `null` until each has a result.

After a verified list selection, `owned-selection-preflight-frame-comparison` compares two consecutive captures before the missing-item search. Both this pair and the pair spanning the search require pixel equality. `beforeListPixels` and `afterListPixels` report color counts in the projected list client area. The fixture verifies selection by reading the native index. A frame difference alone cannot identify its cause.

After scrolling, the fixture requests a redraw of the list only (`postScrollRedrawTarget` = `listWindow`). `owned-read-only-preflight-frame-comparison` reports the label separately under `fixtureRegions.regions.listLabel` and requires both full frames to match before the read-only check.

The fixture checks the foreground window and cursor at both ends of each screenshot, UIA lookup and click. Each `.session` step requires `foregroundPreserved`, `cursorPreserved` and `backgroundSafe` to be true in `data`, `evidence` and any `providerObservation`. A failed check before the click skips input. A later failure fails the suite and preserves the independent button and image results. These samples cannot rule out brief changes between checks (`strictSessionAcceptancePerformed=false`).

`win32.failure` identifies the failed step in `failureStage`. Before any click request, `clickRequestAttempted=false` and `dispatched=false`. Once a request starts, `dispatched` stays `null` unless both receipt sections agree on a boolean. A missing reply does not justify retrying the click. `visualChangeObserved` stays `null` until two frames can be compared. A changed image alone leaves `expectedResultVerified=false`.

[Tool definitions and parameters](./native/rust/crates/wcm-core/src/catalog.rs) · [Detailed contracts and acceptance history through 0.10.107](https://github.com/domidoremi/windows-control-mcp/blob/0670d197c8539e95685b4f37c6fc73edf23889c3/README.md)
