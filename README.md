# Windows Control MCP

Languages: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP is a Windows 11-first local stdio MCP server for Windows desktop automation written in native Rust. It runs under the same Windows user account as the MCP client and exposes 34 bounded tools (19 default-visible, 14 hidden, 1 explicit-env-only `audit.query`) for target-window capture, compatibility-dependent background input and semantic control, WinRT OCR and image template resolution, incremental observation and condition waiting, virtual desktop membership management, loopback DOM/CDP automation, optional Maa integration, controlled local execution, and serial workflows.

Cargo workspace version: `0.10.3`.

The project scope is local automation on trusted Windows desktops. It must not be used as a remote administration service and must not bypass Windows permission boundaries.

## Architecture

- `native/rust/Cargo.toml` is the sole Cargo workspace boundary (Rust edition 2024).
- `crates/wcm-core` implements the 34-tool catalog, profile gating, `evidenceLevel` (`summary` / `standard` / `debug`) and `outputBudget` shaping, `RwLock`-synchronized `Runtime`, deterministic `planId` / `planDiff` / `idempotencyKey` / `recoveryPatches`, audit storage, and native Windows 11 background-first providers:
  - **Capture & DPI**: `Windows.Graphics.Capture` (WGC) + D3D11 primary capture with explicit `PrintWindow(PW_RENDERFULLCONTENT)` fallback (no screen-copy `BitBlt`), call-scoped Per-Monitor V2 physical geometry, DWM extended frame bounds, and opt-in minimized wake (`SW_SHOWNOACTIVATE` + `HWND_BOTTOM`) with state and session observations.
  - **Background Input & Semantic Control**: `action.interact` (`executionMode`: `auto` / `background` / `semantic` / `intrusive`), application-dependent mouse/keyboard message primitives (`bg_input`), COM `IUIAutomation` patterns, and loopback CDP `Input.*` + DOM selector dispatch. Provider acknowledgement does not verify the intended outcome.
  - **Visual & Incremental Observation**: Windows 11 native WinRT OCR (`target.resolve(kind="text"|"ocr")`), PNG template matching (`target.resolve(kind="image")`), frame-diff and condition waiting (`observe.waitFor`, with explicit session-backed UIA signal wakeups), bounded window/frame comparison, and opt-in native UIA structure/property signals (`observe.start` / `observe.snapshot` / `observe.events`).
  - **Virtual Desktop Metadata & Routing Hints**: `window.isolation` provides `IVirtualDesktopManager` inspection/migration and unvalidated framework routing candidates. An independent input desktop/session execution plane is not implemented. Opt-in CDP discovery probes configured/default loopback ports; it is not process-aware automatic attachment.
- `crates/wcm-mcp` (`windows-control-mcp-native`) implements the JSON-RPC 2.0 stdio MCP server (`initialize`, `ping`, `tools/list`, `tools/call`, `inputSchema` validation, `outputSchema`, `structuredContent`, `annotations`).
- `crates/wcm-agent` (`windows-control-agent`) implements the optional local HTTP agent on `127.0.0.1:43127` (`/health`, `/tools`, `/call` with Bearer token auth) and `start` / `status` / `stop` / `serve` lifecycle management using native Win32 `OpenProcess` + `GetExitCodeProcess` liveness checks.
- `crates/wcm-dev` (`windows-control-dev`) implements JSON `mcpServers` client installation, uninstallation, rollback, read-only Codex TOML config inspection, `workspace-check`, `publication-check`, `client-config-check`, and `smoke-run`.
- `crates/wcm-smoke` (`windows-control-smoke`) implements end-to-end stdio MCP smoke validation (`core`, `install-rollback`).

## Capability Boundary

- Default `tools/list` exposes 19 bounded tools: health/capability/provider inspection, incremental observation and `observe.waitFor`, `automation.step`, `target.resolve` / `target.preview`, `action.click` / `action.scroll` / `action.interact`, `screenshot.capture`, `window.list` / `window.active` / `window.isolation`, and `clipboard.get`.
- `window.isolation` retains these tool counts but uses capability `window.isolation` and risk `low-impact`: its explicit `move_to_desktop` action changes placement. MCP `readOnlyHint` and `idempotentHint` are `false` for the mixed inspection/migration tool.
- Intrusive actions (`executionMode="intrusive"`, `window.focus`, raw `SendInput`) remain separate and gated. Background routes must not automatically activate the target or inject system input.
- Occluded-window capture must capture the target window itself through WGC or a reported compatibility fallback. Screen-region pixels are not evidence of the occluded target.
- Minimized targets default to `report_only`: no fresh-frame guarantee and no implicit restore. `background_wake` explicitly attempts restoration without activation and placement at the bottom of the Z-order; results report the state change, wake errors and session observations. Missing/changed wake foreground samples or failed Z-order placement block subsequent capture/message dispatch. It does not preserve the target's minimized state.
- `action.interact` in `auto` or `semantic` mode requires a supported UIA/DOM target. Failed semantic operations retain their provider error and must not fall through to window messages or system input. Compatible message operations require explicit `executionMode="background"`; application acceptance remains unverified until checked independently.
- Framework classification is heuristic. `frameworkCapabilities.validationStatus="unvalidated"` and `bgMessageInputReliability="unvalidated"` are routing hints, not measured compatibility. `cdpAttachCandidate` identifies a candidate; `cdpAttachSupported=null` does not claim an endpoint exists.
- Automation profiles are `manual`, `desktop-auto`, `input-auto`, `system-auto`, and `dev-auto`. Legacy `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` and `WINDOWS_CONTROL_MCP_PROFILE=full-auto` map to `dev-auto`.
- `audit.query` requires explicit `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1` (or `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`) and is never enabled by automation profiles alone.
- `tools/list` always evaluates against the `Runtime`'s injected `RuntimeEnv` rather than mutating global process state.
- The MCP server does not auto-start `windows-control-agent`. Agent lifecycle uses explicit `start`, `status`, `stop`, and `serve` commands.

## Default Behavior

- Runtime artifacts default to `%LOCALAPPDATA%\WindowsControlMcp`.
- Cursor endpoint samples use `GetPhysicalCursorPos` inside a call-scoped PMv2 thread context, then restore the host's original context. Session sampling must not set the host process's default DPI awareness. Entry, read, or explicit restoration failure returns a missing sample rather than falling back to an undeclared coordinate space. The scope also attempts restoration during unwind; missing samples do not prove cursor preservation or background safety.
- Window outer/client geometry and physical screen/client conversions use call-scoped PMv2 queries, not the host's inherited thread context. `geometryCoordinateSpace="physical_screen"` and `dpiAwareness="per_monitor_v2_scoped"` describe the query path, not the target application's DPI awareness. Missing geometry omits the corresponding rectangle and returns `geometryComplete=false` / `geometryErrors`; it must not fabricate zero bounds. `window.restore` returns `boundsChanged=null` when either bounds query is unavailable. Native executables declare their process default at startup; embedded provider paths must not change the host process default.
- Physical client bounds use scoped `GetWindowInfo.rcClient`, shared by window metadata and Maa click-boundary validation. A virtualized `GetClientRect` round-trip must not truncate the last physical row/column. Clients must not apply `dpiScale` again to physical coordinate inputs.
- `virtualDesktop.onCurrentDesktop` is `true`, `false`, or `null` when unknown. `queryErrors` retains failed operations and HRESULTs while independent successful metadata remains available; indexed `queryErrorDetails` also retains these diagnostics in summary evidence. COM manager creation failure returns unknown metadata with its original operation and HRESULT. `queryComplete=true` means the query calls reported no errors; it does not verify migration or isolated execution. Metadata `verified=false` remains fixed.
- `window.isolation(action="move_to_desktop")` uses `route="windows-virtual-desktop"` and reads placement before and after through the same COM manager. `desktopId` is the canonical requested ID; `virtualDesktopBefore` and `virtualDesktop` contain actual metadata. `desktopChanged` and legacy `moved` compare the two known IDs (`true` / `false` / `null`), without attributing a change to the API. `expectedDesktopObserved` compares the final ID with the requested ID; only this independent check can set top-level `verified=true`. It does not verify isolated execution or application interaction.
- API acknowledgement and desktop verification remain separate: a confirmed move keeps `dispatched=true` even when readback is unavailable or mismatched, which returns a failure. A failed API keeps its original error/HRESULT and `dispatched=null`; a final matching ID may still set `verified=true` without clearing that failure. Already matching initial placement skips the move (`noOp=true`, `dispatched=false`, zero primitive calls) and still requires final readback. The route never retries migration, activates the target, switches desktops, or injects system input. Inspection/migration derive `backgroundSafe` from actual foreground/cursor endpoint comparisons and retain minimized-state observations on failures.
- WGC and OCR use call-scoped, thread-bound WinRT initialization; incompatible apartments return provider errors. Acquired capture pools, sessions, frames, OCR bitmaps and writers close before apartment teardown, including subsequent failure paths. Only native D3D11 devices/contexts are cached; WinRT device wrappers are call-scoped, and immediate-context access uses serialization and multithread protection.
- WGC loads `GraphicsCapture.dll` from System32 and pins that module once for the server process lifetime to prevent observed late callbacks from executing unloaded code after COM teardown. `wgcRuntimeLifetime="process_pinned_system_module"` records this policy. Frames, pools, sessions, bitmaps, and event subscriptions remain call-scoped; no fixed delay or additional process is used. The system module remains loaded until process exit.
- WGC resolves the absolute system-module path and validates the loaded module path before PIN. Every failed `GetDeviceRemovedReason` invalidates the cached D3D11 device. Frame readback copies only `ContentSize`; content exceeding the surface returns `frame_content_size_exceeds_surface` instead of clipped or undefined pixels. The existing capture router records any compatibility fallback.
- Screenshot capture is throttled (1000 ms minimum interval), requires `targetId` or `windowHandleHash`, defaults `minimizedStrategy` to `report_only` (optional `background_wake`), and emits `route`, `captureReliable`, `backgroundSafe`, `degradedReason`, `intrusiveFallbackRequired`, `foregroundPreserved`, `cursorPreserved`, `windowStateChanged`, and `wokeFromMinimized`. Wake metadata must survive a subsequent capture failure.
- `action.interact` reports `dispatched=true` only for a completed provider acknowledgement/message sequence, never as proof of application-level processing. Provider errors may return `dispatched=null` with `partialDispatchPossible=true`; inspect target state before retrying. Current generic interaction routes return `verified=false`.
- `action.click`, `action.scroll`, optional `action.setValue` / `action.select`, and their UIA/DOM/CDP/Maa providers must preserve the same dispatch/outcome distinction. Actual action routes are `uia-semantic`, `dom-script`, `cdp-input`, or `win32-bg-message` (`adapter="maa"` for the legacy compatibility adapter). `dispatchStage` is `before_dispatch`, `not_dispatched`, `partial_or_unconfirmed`, or `acknowledged`; `dispatchPrimitiveAttempts` counts adapter primitive calls and `dispatchPrimitiveAcknowledgements` counts their confirmations. Neither count verifies the intended outcome.
- A failure before a mutating API call, a rejected first `PostMessageW`, or an explicit DOM pre-mutation response returns `dispatched=false` / `partialDispatchPossible=false`. A failed UIA mutation, a later lookup failure after expansion, or a CDP failure after command-write attempt retains `dispatched=null`, partial evidence, and the original error. `cdpRequestWriteAttempted=false` establishes that the CDP command was not written; JavaScript exceptions remain in `providerScriptError`. `PostMessageW` success confirms queue acceptance only. These legacy/semantic providers record minimized-state transitions and endpoint session observations but do not request a wake (`minimizedWakeAttempted=false`).
- The explicit background message engine also retains original primitive attempts/acknowledgements and error-path session observations. A rejected first message returns `dispatched=false`; a failed later message retains `dispatched=null` and the original error. `win32Message` / `win32Error` identify a queue rejection; access denial, an invalid target, and other provider errors have distinct codes. Null/broadcast targets are rejected before dispatch.
- Win32 background `action.interact` screen and top-level client inputs are physical pixels; DOM/CDP retains application-specific coordinates. Background/native Maa messages also encode physical pixels (`messageCoordinateUnits="physical_pixels"`), in the actual receiver's client space for pointer actions and physical screen space for wheel actions. `clientPoint`, `fromClient`, and `toClient` describe sender-side encoded physical coordinates, not independently observed native receiver coordinates. Original and cleanup posts run in a scoped PMv2 sender context; Win32 translates recognized mouse messages to the receiver's DPI units. Providers must not pre-scale those values into receiver-native logical units.
- A message scope reports `messageDpiAwareness`, `dpiContextRestored`, and `messageSequenceCompleted`. Entry failure returns `provider_unavailable` / `message_dpi_context_unavailable`, `dpiContextRestored=null`, and no original or cleanup posts. Restoration failure after a completed sequence returns an error with `messageSequenceCompleted=true`, `dispatched=true`, retained acknowledgements, `backgroundSafe=false`, and `verified=false`. A sequence failure retains the original error and cleanup evidence; an additional restoration failure remains in `dpiContextError`. Context restoration must not discard or retry already acknowledged actions.
- A requested visual comparison stops after a provider error. A retained baseline reports `verification.status="not_performed"` with `reason="provider_failed_after_dispatch"` when dispatch was acknowledged; other dispatch failures retain `reason="action_dispatch_failed"`. Neither branch fabricates an after-frame, visual change, or verified outcome.
- Encoded message coordinates must fit signed 16-bit values (`-32768..32767`). Overflow returns `validation_failed` / `message_coordinate_out_of_range`, the original `messagePoint`, `messageCoordSpace`, `messageCoordinateUnits`, and `messageCoordinateRange`, with zero dispatched primitives; coordinates must not wrap or clamp. Both drag endpoints are validated in the start receiver's physical space before DOWN. Nonzero screen-space wheel overflow is rejected before wake/frame capture; client/child conversion can fail after an explicit wake and must preserve that state change. Zero-delta scroll skips message encoding.
- Original and cleanup posts sample the receiver's initial thread/process (`targetIdentityScope="thread_process"`). A missing/changed identity blocks the actual post and reports `targetIdentityMatched=false`, `targetIdentityCheckPhase` (`prepare`, `dispatch`, or `cleanup`), and `failedPrimitivePostAttempted=false`; an attempted queue rejection reports `true`. Primitive attempt counts include a guarded call even when no post occurs. Identity sampling is not atomic with PostMessage and does not prove HWND generation. Native Maa shares the message sequence/release mechanism while retaining its top-level receiver and two-message click.
- When a message sequence fails, each acknowledged down without an acknowledged up receives at most one additional target-window release attempt, in reverse order. Cleanup checks the original target thread/process, never uses system input, and never activates the target. `cleanupPrimitiveAttempts` / `cleanupPrimitiveAcknowledgements` are separate from original dispatch counts; `cleanupDispatchAcknowledged` is `null` when no cleanup ran. `pendingReleaseCount` counts releases still unacknowledged, not measured application key/button state. Cleanup errors remain in `cleanupErrors`, and cleanup success cannot clear the original failure or set `inputStateVerified=true` / `verified=true`. Thread/process identity does not prove HWND generation.
- Drag coordinates remain in the start receiver's client space even when the endpoint lies over another child. A failure releases at the last acknowledged mouse position. Ordinary `WM_KEYDOWN` / `WM_KEYUP` messages set context bit 29 to 0, including Ctrl+Alt combinations; compatibility and application acceptance remain application-specific.
- Zero-delta background scroll is a successful no-op: `noOp=true`, `noOpReason="zero_scroll_delta"`, `dispatched=false`, and zero original primitive calls. It does not wake a minimized target or capture verification frames. A requested visual check returns `verification.status="not_performed"` / `reason="action_not_dispatched"`.
- `verifyVisualChange=true` applies to successful explicit background message dispatch. `verifyDelayMs` (20–1000, default 80) and `verifyMinChangeRatio` (0.0001–1, default 0.001) control before/after frame observation. `visualChangeObserved` and `verification.method="frame-diff-observation"` must not set `verified=true`; animation or resize can change the frame independently of the requested action. Capture errors and fallback routes remain in `verification`.
- `foregroundPreserved` and `cursorPreserved` are endpoint comparisons (`true` / `false` / `null` for unavailable samples). For capture and interaction, `backgroundSafe=true` requires a permitted background route and both comparisons to be `true`. Observed changes set `sessionObservationReason`; endpoint changes do not establish whether the user or the provider caused them.
- When an `action.interact` provider interval differs from the router's wider endpoint comparison, `providerObservation` retains the original session and window-state samples. Wider preserved endpoints must not erase a narrower observed change.
- OCR, image matching, UIA search, and `observe.waitFor` retain capture routes, reliability, fallback errors, window state, and session observations. Content absence requires `observationCompleted=true` and `observationStatus="not_found"`; missing windows, capture/recognition errors, property-read failures, and truncated searches do not establish absence. A matched wait condition returns `conditionVerified=true` and `verified=false`; this observes a condition without verifying the cause or an earlier action. Timeouts retain `lastObservation`. Native synchronous provider calls are checked against the deadline after returning and cannot be forcibly cancelled by `timeoutMs`.
- `observe.snapshot(includeFrameDiff=true)` requires an explicit window hash or session hint. Capture and hashing run outside the runtime state write lock. The first frame or a target switch establishes a baseline; a failed capture clears it and records `frame_capture_failed`. Requested frame failure returns an error with refreshed window metadata, `frameObservation`, and `deltaEvents`; cached reads do not retry capture. All frame attempts, including failures, count toward `screenshotsStarted`. Baselines and frame changes remain `verified=false`; resizing returns `diff=null` rather than fabricated pixel statistics.
- Window summaries mark `windowSummaryComplete` and cover visible titled top-level windows only. Enumeration failure preserves the previous summary and events. Truncated summaries must not establish `window_closed`, and a new entry after an incomplete summary is `window_observed` rather than `window_opened`. These events describe membership in the enumeration scope, not confirmed creation or destruction. Unknown active-window samples are reported as unavailable/observed, not a confirmed `active_window_changed`; window sampling timestamps are not refreshed by a later frame capture.
- Window summaries retain per-window geometry availability and errors. `window_bounds_changed` requires two known rectangles; loss and recovery use `window_bounds_unavailable` / `window_bounds_observed`, with `verified=false`. Membership completeness does not establish geometry completeness, and missing/recovered geometry must not be reported as window movement.
- `observe.start(includeUiaEvents=true)` requires a target through `windowHandleHash` or `hints.windowHandleHash`; the direct argument takes precedence. Registration covers that target's UIA subtree only: no desktop-root fallback, window wake, or system input. Default `includeUiaEvents=false` does not create an event thread. Registration failures return the original error, actual `route="uia-native-events"`, and session/minimized-state observations without silent fallback.
- Native UIA registration uses one lazily created, process-shared MTA thread; all Add/Remove calls run on that thread. Capacity is 64 retained targets and 64 pending commands, with a 2-second startup/command acknowledgement deadline that cannot forcibly cancel COM calls. Startup failure is cached for the process; health queries must not create replacement threads. The thread remains until process exit after the final subscription closes. `provider.health` reports registration/cleanup state, `inFlightCommand`, and stopped-thread state; `heavyProvidersAutoStarted=false` is separate from the resident thread's started state.
- Native callbacks only enqueue up to 256 signals; they do not read the UIA tree, sender properties, property values, or runtime IDs. Events are `uia_structure_changed` / `uia_property_changed`, with Name, IsEnabled, IsOffscreen, and ValueValue property coverage, `eventSource="uia-native"`, local callback-receipt timestamps, and `verified=false`. `nativeEventsComplete=false` and `propertyValuesCaptured=false` remain fixed: receipt does not establish a state change, and no event does not establish unchanged state or content absence. Overflow increments `eventsDropped`.
- `observe.snapshot` / `observe.events` merge native signals with common sequence numbers, `nativeEventRoute`, and foreground/cursor endpoint observations even when `refresh=false`; no additional UIA tree scan, screenshot, or OCR starts. Draining signals alone must not update the earlier window sample's `lastRefreshedAt`.
- `observe.waitFor(window_present/window_absent)` with a window hash uses `route="win32-window-query"`: it filters handles before reading metadata, retaining any additional selectors. `count` counts hash-selected candidates, not all windows. Queries without a hash retain `win32-window-list`. Both routes cover visible top-level windows; failed or truncated enumeration does not establish absence.
- `observe.waitFor(sessionId=...)` explicitly reuses a live `observe.start(includeUiaEvents=true)` subscription for `uia_present` / `uia_absent`. The query uses the session's window; a different target, unsupported condition, missing session, or non-native session returns an error without fallback. Omitting `sessionId` retains interval polling. Signals only wake an independent UIA condition read; receipt alone never fulfills the condition.
- Native waiting coalesces signals until `intervalMs` after the previous read completes (default 200 ms, range 50–2000). `eventFallbackMs` performs periodic reads even without signals (default 2000 ms, range 50–10000, must be at least `intervalMs`). `intervalMs` is not the UIA scan budget: each scan uses a fixed `min(timeoutMs, 800)` ms budget, with the provider's 50 ms minimum; incomplete scans return their failure instead of establishing absence. The overall deadline is checked after each synchronous read, and a late match must not fulfill the condition. Waiting creates no subscription, does not wake the window, and does not consume the session's event queue (`nativeEventsConsumed=false`). Its receipt cursor is separate from the Runtime paging sequence. Stop, TTL, or eviction cancels a wait with `observation_cancelled`; buffer failure returns the original error, and synchronous UIA calls remain non-cancellable.
- Concurrent stop requires calls to the same Runtime or HTTP Agent instance. The stdio server dispatches calls serially: a queued stop on that connection does not interrupt an in-flight wait. TTL cancellation remains independent of request dispatch. The MCP error schema includes `observation_cancelled` and `timeout`.
- Wait results report `waitRoute`, `nativeEventWakeups`, `periodicRechecks`, `lastWakeReason`, native registration state, minimized-state observations, and foreground/cursor endpoints. `uia-native-events-with-periodic-recheck` differs from `interval-polling`. A later status sample cannot overwrite a native failure snapshot; changes are retained as `nativeUiaEventsAfterWait`. A narrower provider interval remains in `providerObservation`; a differing native-wait interval remains in `waitObservation`. Neither a wakeup nor a condition match verifies an earlier action or its cause.
- `observe.stop` cancels callbacks and awaits separate removal of both handlers before deleting Runtime buffers. Failure retains a live session for explicit stop retry. TTL, eviction, and final lease release also cancel late callbacks and schedule cleanup. `callbacksCancelled=true` does not establish handler release; `cleanupAttempts` / `cleanupAcknowledgements`, `pendingHandlerCount`, bounded diagnostics, and `cleanupPendingTargets` must remain visible. Failed removals retain registration capacity. Cleanup without a live session, or cached startup failure, requires process restart; no process-wide `RemoveAllEventHandlers` is used.
- Runtime storage failure returns `sessionStored=false`, not a successful session creation. Any native subscription already created is cleaned up outside the state write lock, with cleanup outcomes retained. Capacity eviction must retain the newly created session even when its TTL is shorter than existing sessions.
- Delayed concurrent observations must not overwrite newer frame baselines or window summaries. They record `frame_observation_discarded` / `window_observation_discarded`; `windowRefreshApplied=false` identifies a discarded window refresh. Discarded frame attempts still count toward the capture budget.
- Window handles returned to clients are hashed (`handleHash` and `windowHandleHash`), enriched with `className`, `dpi`, `dpiScale`, `uiFramework`, `frameworkCapabilities`, and `virtualDesktop` metadata.
- Clipboard read defaults to metadata-only output unless `includeText=true`; clipboard text is not logged as evidence.
- `evidenceLevel=summary` is the default per-call response level with `outputBudget` metadata; use `standard` or `debug` when full payloads are needed.
- `automation.step` and `workflow.run` enforce deterministic `planId`, `dryRun`, `expectedPlanId`, `idempotencyKey` replay, and bounded per-namespace idempotency key eviction.

## Requirements

- Windows 10 or Windows 11.
- Rust toolchain with Edition 2024 support (`rustc` / `cargo`) and MSVC build tools.
- Claude Desktop, Codex, or another stdio MCP client.

## Installation

```console
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 2
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- install-client --apply --profile desktop-auto
cargo run --manifest-path native/rust/Cargo.toml --bin windows-control-dev -- client-config-check --strict
```

`windows-control-dev install-client` writes JSON `mcpServers` configs only and explicitly refuses to write `.toml` / Codex `config.toml`. Use `client-config-check --client codex` for read-only inspection of Codex TOML `[mcp_servers.windows-control-mcp]`.

## Client Configuration

JSON `mcpServers` (e.g., Claude Desktop):

```json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "cargo",
      "args": [
        "run",
        "--quiet",
        "--manifest-path",
        "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml",
        "--bin",
        "windows-control-mcp-native"
      ],
      "env": {
        "WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"
      }
    }
  }
}
```

Codex TOML (`~/.codex/config.toml`):

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "cargo"
args = ["run", "--quiet", "--manifest-path", "C:\\Path\\To\\windows-control-mcp\\native\\rust\\Cargo.toml", "--bin", "windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "desktop-auto"
```

You can also point `command` directly to a built `windows-control-mcp-native.exe` binary with `args = []`.

## Configuration

- `WINDOWS_CONTROL_MCP_PROFILE`: `manual` (default), `desktop-auto`, `input-auto`, `system-auto`, or `dev-auto`.
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT=1`: explicitly enables `audit.query`.
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR`: overrides the runtime artifact directory.
- `WINDOWS_CONTROL_MCP_DOM_CDP_URL` (or `WINDOWS_CONTROL_MCP_CDP_URL`): configures a loopback DOM/CDP endpoint (`http://127.0.0.1:...`); set `WINDOWS_CONTROL_MCP_CDP_AUTO_DISCOVER=1` to opt into automatic loopback port discovery.
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1`: enables Maa mock provider validation.

## Acceptance Criteria

Run low-concurrency validation commands serially:

```console
cargo clippy --manifest-path native/rust/Cargo.toml --all-targets -j 1 -- -D warnings
cargo test --manifest-path native/rust/Cargo.toml -j 1 -- --test-threads=1
cargo build --manifest-path native/rust/Cargo.toml --workspace -j 1
native\rust\target\debug\windows-control-dev.exe workspace-check
native\rust\target\debug\windows-control-dev.exe publication-check
native\rust\target\debug\windows-control-dev.exe smoke-run core
native\rust\target\debug\windows-control-dev.exe smoke-run install-rollback
```

Live Win32 fixtures assert target pixels, message-driven state changes, cross-child drag receiver coordinates, pointer/wheel overflow before dispatch, Ctrl+Alt message context, minimized no-op behavior, minimized-state policy, wake failure metadata, and exact foreground/cursor endpoint preservation. Controlled regressions cover signed coordinate limits, drag interpolation, first/later rejection, identity changes without calling the post sender, blocked cleanup, reverse releases, cleanup errors, unwinding, and independent dispatch/cleanup counts; these do not establish real-application acceptance. The session-preservation assertions require a desktop interval without concurrent input. A failed assertion must remain a failed check; input observed during an idle control sample does not establish provider-caused movement. Partial checks must not be reported as a passing full suite.

Hidden, owned Win32 DPI fixtures cover PMv2/unaware hosts and targets, physical outer/client geometry, Maa's last-client-row boundary, child hit testing, pointer/drag/wheel message delivery, and host-context restoration. The receiver independently projects native message points back to physical screen pixels. Controlled failure tests retain completed dispatch and original/cleanup errors after a simulated restoration failure; completion metadata must not override typed dispatch progress. These fixtures must not be reported as real-application compatibility or strict foreground/cursor acceptance.

The native UIA fixture exposes a test-owned non-activating window through a full `IRawElementProviderSimple` and `WM_GETOBJECT`. It raises real property-change and structure-invalidation signals and separately checks consumer events, the expected Name read, MCP sequencing/pagination, duplicate-registration ownership, explicit removal, and TTL. Native-wait checks cover independent expected-state reads after a signal, periodic reads for a mutation without raised events, unrelated signals that must time out, retained paging events, and stop/TTL cancellation. The host provider is used only by `HostRawElementProvider`, not as a full event-raising provider. Controlled regressions cover null senders/property-value omission, late callback cancellation, poisoned buffers, capacity, cleanup failure/timeouts, final lease release, cancellation with outstanding observation clones, live cleanup health, receipt/wait races, signal coalescing, and notifications without receipts. All MCP signals remain unverified. These fixture checks do not establish event coverage for WPF, WinUI, or other real applications.

Controlled desktop-placement regressions must distinguish acknowledged calls, unchanged/wrong/unknown final IDs, no-op readback races, and API failure with an observed change. Summary evidence must retain query HRESULTs and session fields. These regressions do not move real user windows or establish live cross-desktop migration support.

| Application class | Occluded capture | Minimized target | Control and validation boundary |
| --- | --- | --- | --- |
| Synthetic Win32 fixture | WGC target-pixel regression | `report_only`, explicit `background_wake`, and zero-delta no-op fixtures | Message primitives, cross-child drag coordinates, click count and repaint checks; live session acceptance requires controlled input |
| UIA applications, including WPF/WinUI | Target WGC capture requires application validation | New frames after wake require application validation | Exposed UIA patterns only; application-specific acceptance remains unverified |
| Browser/Electron/WebView2 | Selected-page CDP or target-window WGC | Page/window rendering policy requires validation | CDP requires an exposed loopback endpoint; real-application compatibility remains unverified |
| Self-drawn/DirectX applications | Target capture requires application validation | No new-frame guarantee while minimized | Application API or a separately provided isolated session; generic private input and an isolated execution plane are not implemented |

## Contribution Boundary

- Preserve capability gates for hidden and intrusive tools and keep `clippy::unwrap_used`, `clippy::expect_used`, and `clippy::panic` denied in runtime code.
- Never stage or commit `AGENTS.md`, local client config backups, evidence dumps, secrets, or generated `target/` artifacts.
- Keep `README.md`, `README.zh-CN.md`, and `README.ja.md` synchronized when user-facing commands or contracts change.
