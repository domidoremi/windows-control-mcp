# Windows Control MCP

**English** · [简体中文](./README.zh-CN.md) · [日本語](./README.ja.md)

Version [0.102.0](./native/rust/Cargo.toml) · [Changelog](./CHANGELOG.md) · [Tool catalog](./native/rust/crates/wcm-core/src/catalog.rs)

Windows Control MCP is a local stdio MCP server for inspecting Windows applications, capturing selected windows, resolving controls and reading application state after supported actions.

## Capability boundary

- Native execution requires Windows 10 or 11; virtual desktop placement uses Windows 11 APIs.
- `maa.run` scans pipelines by default. Native pipeline execution returns `provider_unavailable`; mock execution reports `simulated=true`. Neither a scan nor a simulation dispatches actions (`pipelineExecuted=false`).
- Before preview or execution, `workflow.run` checks each step against its tool input schema after applying `recoveryPatches`. Nested `automation.step` plans also check replay options, expected plan IDs and budgets. A schema mismatch returns `validation_failed` with `evidence.inputPath` and `stepsRun: 0`. Passing this check does not guarantee that a window or session will still be available at execution time.
- `target.preview` only reads the cache. Supply a nonblank `targetId` and omit `includeScreenshot` or set it to `false`. Use `screenshot.capture` with `targetId` for a screenshot.
- If a response is lost, resend the same `automation.step` or `workflow.run` plan and `idempotencyKey` with `replayOnly: true` (omit `dryRun`). This checks the cache without executing steps. After restart or eviction, `idempotency_receipt_unavailable` does not mean the plan never ran.
- For a failed workflow, use audit.query (if enabled) with the same idempotencyKey, action=workflow.run, includeSummary=true and evidenceLevel=standard. Check failedStepIndex (zero-based), failedStep and sideEffectObserved. Missing records or a false flag do not establish that retrying is safe.
- `exec.run` succeeds only on exit code 0 without a timeout. Nonzero exit (`process_failed`) and timeout (`timeout`) stop the workflow. Once a process starts, a failure in that or any later step blocks reruns with the same `idempotencyKey` while cached in this runtime. Restart or eviction removes this protection. Check prior effects before retrying.
- Applied window refreshes, native event drains and frame observations count as workflow side effects. Reading cached events alone does not consume the key on failure.
- `workflow.run` records a bounded refusal after a prior step has produced a side effect or an indeterminate dispatch attempt. The same `idempotencyKey` is not replayed while that record remains cached; inspect `evidence.priorFailure` before starting recovery with a new key.
- Covered-window capture, semantic actions and compatible background messages require validation for each application, version and action. Unsupported semantic actions stop before dispatch and do not fall back to window messages or system input.
- Arbitrary applications and foreground-equivalent interaction while a window remains minimized are not guaranteed.

## Build and configure

Requires Git, Rust 1.100 or newer with Cargo, MSVC build tools and a stdio MCP client. Run in PowerShell:

~~~powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
cargo build --manifest-path native/rust/Cargo.toml --workspace --locked -j 1
(Resolve-Path .\native\rust\target\debug\windows-control-mcp-native.exe).Path
~~~

Use the printed executable path in the client configuration. The server does not require an HTTP service.

Before core-only native capture tests, rebuild wcm-mcp in the same CARGO_TARGET_DIR; testing wcm-core alone does not rebuild windows-control-mcp-native.exe. Parsed PrintWindow headers retain replyVersionExpected and replyVersionReported under printWindowWorker, including rejected versions. workerReplyHeaderParsed reports a syntactically valid JSON header, including progress and identity-rejected headers; workerReplyReceived marks an identity-accepted terminal reply. Neither field proves complete frame readback or action success. These diagnostics do not accept a mismatched frame or verify an action.

The `clipboard-station` integration test is ignored by default. Explicitly run `cargo test --manifest-path native/rust/Cargo.toml -p wcm-core --test clipboard-station -- --ignored` only with permission to create a named window station. It calls the real clipboard provider in a new non-interactive station with a current-user-only DACL. Creation or isolation failure stops before clipboard calls; it never elevates permissions or falls back to the user's clipboard. Normal PR/main CI runs this check explicitly.

The normal `owned-worker` acceptance test requires PowerShell 7 (`pwsh.exe` on PATH) with WPF. Its document-readback fixture uses a private non-input desktop, a 15-second startup deadline and a 1024 MiB Job memory limit. The server itself has no new runtime dependency.

Codex (config.toml):

~~~toml
[mcp_servers.windows-control-mcp]
command = 'C:\path\to\windows-control-mcp\native\rust\target\debug\windows-control-mcp-native.exe'
args = []
env = { WINDOWS_CONTROL_MCP_PROFILE = "manual" }
~~~

Claude Desktop and other mcpServers clients use the same executable path in JSON:

~~~json
{
  "mcpServers": {
    "windows-control-mcp": {
      "command": "C:\\path\\to\\windows-control-mcp\\native\\rust\\target\\debug\\windows-control-mcp-native.exe",
      "args": [],
      "env": { "WINDOWS_CONTROL_MCP_PROFILE": "manual" }
    }
  }
}
~~~

Restart the client after configuration changes.

For a read-only check, replace `<client-config-path>` with the path to your client’s TOML or JSON file and run this in PowerShell from the repository root:

~~~powershell
./native/rust/target/debug/windows-control-dev.exe client-config-check --config-path '<client-config-path>' --strict
~~~

`--client` accepts only `auto` (the default) or `codex`, ignoring ASCII case. Invalid values return exit code 2 before reading any configuration, including with `--config-path`. An explicit configuration path takes precedence; its existing JSON/TOML format detection is unchanged. Rust callers must set `ClientConfigOptions.client` with `ConfigClient::Auto` or `ConfigClient::Codex` instead of a string.

Without `--config-path`, `--client codex` checks `CODEX_HOME/config.toml` when `CODEX_HOME` is nonempty; otherwise it uses the user's `.codex/config.toml`. A custom home must be an existing directory. Relative paths resolve from the check's working directory, and whitespace is not trimmed. An invalid custom home returns `configStatus="path-error"` with `config_path_invalid` (exit code 1 with `--strict`), without falling back or writing files. An explicit `--config-path` remains usable with an invalid `CODEX_HOME`. The default `auto` client and `install-client` behavior are unchanged. Rust callers of `default_codex_config_path()` must now handle `Result<PathBuf, String>`.

The check recognizes `windows-control-mcp-native.exe` in this project’s `native/rust/target/debug` or `native/rust/target/release` directory. For a custom location, append `--entrypoint-path '<path-to-exe>'` with the full path to the server executable. `--strict` returns exit code 1 if the check finds issues.

Every JSON/TOML `env` member must be a string, including custom keys. A non-string custom value returns `configStatus="entry-invalid"`; diagnostics identify only its key and type, not the value. Empty strings and strings such as `"42"` remain valid. The check never rewrites the configuration or starts the server.

`hasWindowsControlMcp=true` means only that command and arguments match, not that the server can start. In Codex TOML, `enabled=false` returns `configStatus="entry-disabled"`; a non-boolean returns `entry-invalid`. The check suggests editing the field and restarting the client; it never changes the config or enables the server. A valid Cargo entry with no resolvable Cargo returns `runtime-unavailable`: make Cargo visible to the client process through PATH or configure a standalone EXE, then restart the client. Invalid, disabled or missing-entrypoint states take precedence.

To compare the effective profile, add `--expected-profile input-auto`. Names are case-insensitive and `full-auto` means `dev-auto`. Without this option the check does not require a particular profile. If you see `expected_profile_invalid`, correct the option before changing the client configuration.

For a Cargo launch, `client-config-check` and `install-client` require a file at `native/rust/Cargo.toml` under the project root. If you see `cargo_workspace_missing`, check `--root` or use `--entrypoint-path` to point to the standalone server executable.

`install-client` also requires Cargo to resolve from its process PATH. Otherwise both preview and `--apply` fail with `cargo_command_unresolved` before creating a backup or changing client configuration. Make Cargo available to the client process, or select the standalone server EXE with `--entrypoint-path`; EXE installs do not require Cargo. PATH resolution does not verify that Cargo can build or start the server.

`install-client` repairs only the selected server's launch command and arguments. Existing client fields and environment entries are preserved, including numeric literals in custom fields. An omitted `--profile` preserves the existing profile (including an absent key); a new entry defaults to `manual`. An explicit `--profile` updates only that environment key. The trusted full-auto override is retained and can take precedence over the requested profile. Invalid entry/environment shapes or non-string environment values stop both preview and apply before backup or write. Preview templates show only the launch fields and a requested/new-entry profile, not preserved custom fields or environment values; they are not replacement entries. Changed existing files receive a rollback backup; matching entries are not rewritten.

JSON repair hints invoke the actual `windows-control-dev` executable with PowerShell literal quoting, including standalone installations without Cargo sources. Existing profiles are not changed unless `--expected-profile` was specified. Invalid preserved environment data and conflicts with `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` require an explicit environment review instead of a destructive or ineffective reinstall hint. Checks never apply a repair or inspect the current client session.

### Verify the stdio connection

After building, check the executable independently of client configuration:

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run handshake --server-bin (Resolve-Path ./native/rust/target/debug/windows-control-mcp-native.exe).Path
~~~

The handshake requires an explicit, already-built `--server-bin`; it never builds through Cargo. It starts a child in the `manual` profile with audit disabled, checks `initialize`, `notifications/initialized`, `ping` and `tools/list`, then closes stdin. Success requires four passing report steps and normal server exit code 0 without forced termination. The report includes the server version, negotiated protocol, tool count and cleanup state. Each protocol request has a five-second deadline; this is not a five-second total runtime limit.

This check does not call tools, inspect windows, create observation sessions or modify client configuration. It does not verify that a third-party client can launch this executable or that an application action works. The same command is available directly as `windows-control-smoke.exe handshake --server-bin <path-to-exe>`.

For failed stdio requests or abnormal shutdown, smoke diagnostics include serverStderr: the last 8 KiB of bytes from this child process, observed/retained byte counts, truncation and read-completion state. Non-UTF-8 bytes use replacement characters. A dedicated reader drains stderr without mixing it into stdout or extending the request/cleanup deadlines. Successful normal runs omit the logs. This includes Cargo fallback diagnostics in core mode. Child stderr can contain application output; review and redact it before sharing a failed report.

Core smoke also closes the child and includes cleanup and stderr diagnostics when a response passes transport checks but fails a content check, such as an unexpected server identity or missing tool metadata. It preserves the original check error and does not continue to later checks.

To select the standalone EXE from a checked client configuration instead of repeating its path:

~~~powershell
./native/rust/target/debug/windows-control-dev.exe smoke-run client-handshake --config-path '<client-config-path>'
~~~

This command requires an explicit JSON/TOML configuration path. It first runs the same static checks as client-config-check. Invalid, disabled or mismatched entries never start a probe. Project debug/release EXEs are recognized automatically; custom locations require --entrypoint-path. Cargo entries return standalone_binary_required without building or launching Cargo. Build the smoke executable first; the dev wrapper can otherwise build its sibling through Cargo, as with other smoke-run commands.

The client.entrypoint step separates configurationValid, stdioProbeAttempted and stdioProbePassed. An eligible entry runs the same four-step handshake, for five report steps in total. The child uses manual with the trusted full-auto override and audit disabled. Client environment values are neither applied nor included in the report. The current process environment is otherwise inherited; this is not a reproduction of the third-party client's environment, working directory or launch. realClientVerified remains false. No tools are called and no configuration or backups are written. Static/probe failure returns exit code 1; invalid CLI options return 2. The default client-config-check remains static and never starts a process.

## Capture and observe

1. Call window.list with {"evidenceLevel":"standard"} and keep the target windowHandleHash. Resolve it again if the application recreates the window.
   In window.list, use {"titleContains":"Report"} for a substring (ASCII case-insensitive) or {"titleExact":"Report"} for the entire title (case-sensitive, including leading and trailing spaces). Both filters reject blank strings. Specify at most one. Filtering precedes limit. If titleFilterComplete=false, an unreadable or incomplete title is not a confirmed mismatch; an empty list does not establish absence.
   Use {"className":"#32770"} for an exact Win32 class name (case and spaces matter). Combine it with processId and either title filter. Only windows matching all filters count toward limit. An unreadable class on a possible match sets classNameFilterComplete=false and observationCompleted=false.
   Use {"processName":"notepad"} to find an app again after its process ID changes. Match the entire processName from a window row (no .exe); only ASCII letters ignore case and spaces are significant. Combine it with processId, className and one title filter. A possible match with an unreadable process name is omitted and sets processNameFilterComplete=false and observationCompleted=false.
   To recheck a known window, pass `{"windowHandleHash":"<windowHandleHash>","processId":42}` to `window.list`. The hash ignores surrounding whitespace and ASCII case. Set `includeUntitled:true` for windows without a title. Handles can be reused, so check the owner or class as well. A hash filter also qualifies as a `windowFromStep` source.
   For a long list, start with `{"processId":42,"limit":10,"evidenceLevel":"standard"}`. If `data.nextOffset` is 10, repeat the same call with `"offset":10`. The default offset is 0. Only confirmed matches count toward it. If a filter is incomplete, there is no `nextOffset` even when `truncated=true`. Each call checks live windows; their order can change. Only the first page can establish a unique match for `windowFromStep`.
   With any of these filters, a complete search with exactly one match returns summary.windowHandleHash even at the default evidence level. A truncated page with one row is not a unique match. Windows can reuse process IDs after exit.
   For observe.waitFor with window_present or window_absent, query accepts only titleExact, titleContains, processId, className, processName and windowHandleHash. Unknown fields return validation_failed. Without a handle, known title, process ID, process name or class mismatches do not count toward the 200 candidates. An unreadable title prevents confirming absence unless another selector rules out that window.
2. Call screenshot.capture with the hash, usually using minimizedStrategy: "report_only" first. Check ok, error and frame reliability before using the result. The default summary keeps the full saved PNG path in summary.path. If inline readback fails after saving, inspect evidence.path and pngReadError.
   By default, window and DOM captures in the same runtime share a one-second cooldown starting at capture completion. On budget_exceeded, wait at least evidence.retryAfterMs milliseconds before retrying just the screenshot. If evidence.degradedReason is screenshot_in_progress, the previous capture is still running and the remaining wait is unknown.

To display the PNG directly in an image-capable MCP client, call `screenshot.capture` with `includeImage: true` and the selected `windowHandleHash` or `targetId`. Even at summary level, success returns text metadata followed by one `image/png` block. Check `summary.captureReliable` and `summary.pngPlaceholder` before relying on it. The JSON output budget excludes the image. The PNG file is still saved locally by default.

Use only one inline format. For Base64 in JSON, use `includePixels: true` with `evidenceLevel: "standard"` instead. Both formats have a 16 MiB PNG limit before encoding. Omit both options for metadata only. Image blocks are available on direct MCP calls only, not inside workflows.

For repeated visual reads without screenshot files, add `saveFile: false` to a direct call with `includeImage: true` or `includePixels: true`. Native window and DOM routes return a validated PNG from bounded memory without creating a screenshot directory, temporary file or saved path. Check `fileSaved=false`, `pngSource="memory"` and `pngInlinePrepared=true`; `pngReadAttempted` and `pngReadCompleted` remain false because no saved file is read back. Capture reliability, placeholder, region, cooldown and wake rules still apply. Default `saveFile: true` keeps the existing saved-file behavior.

`saveFile: false` without inline output is rejected before capture. Workflow screenshot steps require saved-file output, including after recovery patches. `automation.step.verify` does not accept `saveFile`. This option does not delete earlier screenshots or guarantee that the selected image excludes sensitive content.

To crop a native window, pass `region` to `screenshot.capture`, e.g. `{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180}}`. Use physical pixels from the top-left of the actual captured frame. Offsets must be nonnegative integers and dimensions must be positive integers. DOM targets do not support `region`. If no real frame is available or any part of the rectangle falls outside it, the call fails without returning a placeholder or the full image.

The full-frame capture budget still applies. Only the cropped PNG is saved or sent inline. `captureRegion` reports the relative offsets and size; the result’s `left` and `top` give the crop’s top-left corner in screen coordinates. `pngDimensions` describes the output and `captureFrameDimensions` the full frame. An all-black crop is marked unreliable. Cropping does not guarantee that sensitive information is excluded.

In `automation.step`, set `verify.screenshot=true` and pass the same rectangle as `verify.region` (non-DOM targets only). For `point` and `window-region`, supply `resolve.windowHandleHash` or a window-scoped `resolve.sessionId`. The crop uses physical pixels from the top-left of the actual native window frame captured after the action. A capture failure does not undo the action. Check the action result and retry only the capture. The saved rectangle appears in `savedScreenshot.captureRegion` or, in a workflow, `savedScreenshots[index].captureRegion`.

To read text without a search term, call `ocr.read` directly with `{"windowHandleHash":"<windowHandleHash>","region":{"left":20,"top":40,"width":320,"height":180},"evidenceLevel":"standard"}`. Use a hash from `window.list`. Omit `region` for the whole frame or set `language` to an installed OCR language tag. This does not wake the window, save a screenshot or create a target. The default summary and workflow receipts omit recognized text.

Each entry in `data.lines` has a zero-based `index`, `text` (up to 512 Unicode scalar values), `textTruncated`, full-frame `frameBounds` and screen `bounds`. `totalLines` counts all recognized lines; `count` is the page size. Set `limit` to 1–50 (default 20) and pass `nextOffset` as `offset` when present. Each page captures again, so lines can repeat or be skipped if the view changes. No recognized lines does not prove the window is blank.

To locate individual words on the same line, add `"granularity":"word"` to the request. `data.words` replaces `data.lines` and uses the same text and coordinate fields. `index` counts words across the recognition result; `lineIndex` and `wordIndex` identify the line and the word within it, all zero-based. `totalWords` counts all words. `count`, `offset`, `limit` and `nextOffset` now count words. Keep the same granularity when paging. Windows OCR determines word boundaries; an OCR word is not necessarily a separate control.

To limit OCR to part of a window, set `query.region` in `target.resolve` or `automation.step.resolve` (with `kind` set to `ocr` or `text`), or in `observe.waitFor` for `text_present` or `text_absent`. Example for `target.resolve`: `{"kind":"ocr","query":{"windowHandleHash":"<windowHandleHash>","text":"Save","region":{"left":20,"top":40,"width":320,"height":180}},"evidenceLevel":"standard"}`.

Use physical pixels from the top-left of the actual captured window frame. Offsets must be nonnegative integers and dimensions must be positive integers. The full-frame capture budget applies. The frame is cropped before OCR, so only the selected region is recognized. An out-of-bounds rectangle is rejected and an all-black region is unusable. Neither proves absence. `occurrence` starts at 0 within the region, and `matchCount` counts only matches there. `frameBounds` remains relative to the full frame; `bounds` uses screen coordinates. Standard evidence shows the selected `ocrRegion`.

After a completed OCR search misses the requested occurrence, `totalLines` reports the number of recognized lines and `matchCount` reports the number of candidates. The diagnostic omits recognized lines and the search text. If `matchCount` is positive, another occurrence may still be present. To inspect the text, call `ocr.read` with the same window, region and language. It captures a new frame.

For image matching, `query.region` is intersected with the captured frame. The whole PNG template must fit, including transparent borders. A 24 × 24 template cannot be tested in a 23 × 24 area. On `image_template_does_not_fit`, compare `evidence.templateDimensions` with `evidence.searchDimensions`. Enlarge the area or use a smaller template. `image_absent` cannot confirm absence without a comparison.

To wait for a progress bar to change, pass `query.region` to `observe.waitFor`: `{"condition":"frame_changed","windowHandleHash":"<windowHandleHash>","query":{"region":{"left":20,"top":200,"width":100,"height":20}},"minChangeRatio":0.05,"evidenceLevel":"standard"}`.

The 100 × 20 region contains 2,000 pixels (`diff.sampledPixels`), so `minChangeRatio: 0.05` requires at least 100 changed pixels inside it. Changes outside it and resizing alone do not count. Use nonnegative integer offsets and positive integer dimensions in physical pixels from the captured frame’s top-left corner. `frameRegion` and `diff.changedBounds` use the same full-frame coordinates. The full-frame capture budget still applies. Both frames must contain the entire region; an out-of-bounds region returns an error rather than being clipped. Omit `query.region` to compare the full frame and count resizing as a change.

| Task | Route and default behavior |
| --- | --- |
| Covered or minimized capture | screenshot.capture uses WGC/D3D11 and an app-dependent PrintWindow worker fallback. report_only does not wake minimized targets. For Win32 capture and frame-based text/OCR/image reads, explicit background_wake may restore without activation; this changes window state and does not guarantee a fresh frame. UIA/DOM reads do not wake. Check target identity, foreground/cursor, wake and capture evidence. |
| Native, browser or compatible background interaction | UIA targets use target.resolve and action.interact; browser targets use a configured loopback CDP endpoint. Compatible Win32 messages require explicit executionMode="background" and validation for the application/action. background_wake may restore the target first and dispatch proceeds only after the required identity and foreground/cursor checks. Read dispatch, observed change and verification evidence separately; message acceptance or a visual change does not prove the intended outcome. |
| Visual lookup and change observation | WinRT OCR and PNG template matching use captured frames; image matching does not dispatch input. observe.waitFor evaluates a condition. observe.start creates a bounded session without an initial screenshot, OCR or full UIA scan; native UIA signals are opt-in, unverified and do not prove unchanged state. observe.snapshot reads or refreshes bounded window/frame observations, while observe.events pages incremental events. Stop sessions; if native callback cleanup is unacknowledged, retry observe.stop with the same sessionId, including after expiry. |

For observe.snapshot with includeFrameDiff and isolated desktop capture, a route switch starts a new pixel baseline. For the same target, PrintWindow and untimed WGC frames retain the latest valid WGC composition time. An older WGC frame returns stale_observation with visualChangeObserved=null and leaves the baseline unchanged. Isolated capture can still deliver the image.

For action.interact with executionMode=background and verifyVisualChange=true, a baseline capture must confirm unchanged foreground and cursor. Changed or incomplete samples block messages with baseline_session_unconfirmed, dispatchStage=before_dispatch and dispatched=false. Capture failure alone does not block dispatch. A failed follow-up retains the dispatch evidence and reports visualChangeObserved=null and verified=false.

The opt-in Character Map smoke test waits up to 5 s for 500 ms of quiet before launch. It checks foreground, physical cursor and last-input samples during startup, operations and cleanup. A changed or incomplete sample can fail the test even when the checkbox and layout match. The app may take focus. Samples cannot prove continuous preservation or identify the cause of a change; results apply only to the selected scenario.

The active window or a screen region is never substituted for a requested target. Dispatch, observed changes and verified outcomes are separate evidence; read application state back after an action, because a visual change alone is not proof of success. Tool arguments, provider gates and failure behavior are defined in the catalog at native/rust/crates/wcm-core/src/catalog.rs. Window titles, screenshots and recognized text may contain private data.

For UIA lookups in `target.resolve`, `automation.step.resolve` and `observe.waitFor`, use `query.name` for substring matches (ASCII case-insensitive), e.g. `{"name":"Save","controlType":"Button"}`. Use `{"nameExact":"Save","controlType":"Button"}` to exclude `Save As`. `nameExact` preserves case and surrounding spaces, including when a semantic action locates the target again. Specify at most one of `name` and `nameExact`. Other supported fields are `automationId`, `className`, `runtimeIdHash`, `windowHandleHash` and zero-based `index`. All filters must match. Omit unused selectors: unknown fields such as `nameContains` and blank strings return `validation_failed`. A window hash alone can match the window itself.

UIA clients disable `AutoSetFocus` and confirm the setting before accessing controls. Client creation or configuration failure returns `provider_unavailable`; there is no fallback to an implicitly focusing client. This prevents UIA's client-side automatic focus, not focus changes initiated by an application's own pattern implementation. Foreground/cursor evidence and independent application-state checks remain necessary.

### Find a UIA control in one window

Call each tool separately with `evidenceLevel: "standard"` to see the full rows. Substitute the values from the preceding results.

1. `window.list` — `{"evidenceLevel":"standard"}`. Choose a window from `data.windows`.
2. `target.list` — `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","evidenceLevel":"standard"}`. Choose a row from `data.controls`.
3. `target.resolve` — if the row includes `runtimeIdHash`, use it in the same window: `{"kind":"uia","windowHandleHash":"<windowHandleHash>","query":{"runtimeIdHash":"<runtimeIdHash>"},"evidenceLevel":"standard"}`.

When searching by `runtimeIdHash` with `index` omitted or set to `0`, `target.resolve` continues past controls whose IDs cannot be read. If it finds the requested ID after such a read failure, standard evidence reports `searchComplete=false` and `providerReadError`. Without a match, the read failure does not prove absence. A nonzero `index` stops the search at the first unreadable candidate ID to preserve the requested position.

If `target.resolve` returns `stale_target` with `uiaFailureStage="target_readback"`, a selected property no longer matched or could not be confirmed after the search. Check `evidence.mismatchedSelector` with `evidenceLevel="standard"`. Run `target.list` again in the same window and confirm the intended control before retrying.

`target.list` requires exactly one scope: `windowHandleHash` from `window.list`, or `rootTargetId` from a window-scoped UIA `target.resolve`. It lists descendants only, excluding the root. It never reads UIA `Value`, performs actions, caches targets or issues a `targetId`. The optional `controlType` filter matches exactly, ignoring ASCII case. `limit` accepts 1–50 (default 20); `timeoutMs` accepts 50–5000 (default 1000).

Use `{"rootTargetId":"<containerTargetId>","controlType":"Button","evidenceLevel":"standard"}` to list one container. Each page refinds its cached runtime identity and selectors (including `nameExact`) in the original window; a changed or missing root never falls back to a same-name peer or the whole window. The cache and its residence time are unchanged. Root lookup, descendant scan and before/after window-membership checks share one deadline and a total 2,000-node visit budget, including repeated visits. This does not bypass whole-window root lookup or guarantee faster discovery. If final identity or membership cannot be confirmed within the remaining budget, the call fails without rows. Keep `rootTargetId` on subsequent pages; each page observes the live tree again. `windowFromStep` cannot be combined with `rootTargetId`. In `workflow.run`, use `targetFromStep` on `target.list` to bind an earlier window-scoped UIA `target.resolve` as `rootTargetId`. Omit explicit `rootTargetId`, `targetId`, `windowHandleHash` and other step bindings. Preview validates the final patched plan without resolving or scanning; a missing source ID stops at the resolve step before intervening actions. Fresh results use `data.controlLists`; replay returns only historical `controlListSummaries` without re-resolving or listing again.

`{"windowHandleHash":"<windowHandleHash>","name":"save","controlType":"Button","evidenceLevel":"standard"}` finds buttons such as “Save” and “Save a copy”. Use `"nameExact":"Save"` instead for only the full label, including case and surrounding spaces. `name` trims the query and ignores ASCII case. Use one name filter at a time. Matching uses the full UIA name before preview truncation and pagination.

Name filters exclude protected controls. If the protection state or name cannot be read and the row might match, the page ends with `truncationReason="name_unavailable"`, `searchComplete=false` and no `nextOffset`. Remove the name filter to inspect the available fields.

To inspect controls by a stable ID, add `"automationId":"SaveCommand"`. This matches the entire AutomationId, ignoring ASCII case and trimming the requested ID, as in `target.resolve`. Combine it with name, type and state filters; all filters apply before pagination. Matching uses the full ID, not `automationIdPreview`. Protected controls are excluded. An unreadable protection state or ID on a possible match ends the page with `truncationReason="automation_id_unavailable"`, `searchComplete=false` and no `nextOffset`; omit this filter to inspect available fields. Combined filters report the first unknown condition, so `state_unknown` or `name_unavailable` can take precedence.

For an application-specific UIA class, add `"className":"Button"` to `target.list`. This matches the full class name, trims only the query and ignores only ASCII case, as in `target.resolve`. Combine it with the other filters before pagination. Class metadata alone does not exclude protected controls; name and AutomationId filters retain their protection checks. A possible match with an unreadable or unsupported class ends the page with `truncationReason="class_name_unavailable"`, `searchComplete=false` and no `nextOffset`. The existing first-unknown-filter precedence applies. This filter does not add class names to output rows.

Check `isEnabled` and `isOffscreen` in each `target.list` row or resolved UIA target. `null` means the property could not be read as a boolean. These are snapshots: `target.preview` returns cached values. To wait for an enabled control, use `observe.waitFor` with `condition="uia_enabled"`.

Filter by `isEnabled`, `isOffscreen`, or both. For example, `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","isEnabled":true,"isOffscreen":false,"evidenceLevel":"standard"}` requests enabled buttons that UIA reports as on-screen. This does not guarantee clickability. If an unknown state prevents deciding a match, the page ends with `data.truncationReason="state_unknown"`, `searchComplete=false` and no `nextOffset`. Remove the filter named by `evidence.unknownState` and restart at offset 0 to inspect those rows.

`offset` (0–1998, default 0) skips matching controls in breadth-first order after all filters. Only `data.truncationReason="result_limit"` confirms another match and returns `data.nextOffset`. If it is 20, request the next page with the same window and filter: `{"windowHandleHash":"<windowHandleHash>","controlType":"Button","offset":20,"evidenceLevel":"standard"}`.

Each call rescans the live UIA tree, so rows can repeat or be missed if the UI changes. Skipped controls still count toward time and traversal limits. `data.searchComplete` describes this scan, not the skipped rows. If it is false, a missing row does not establish absence, even when there is no `nextOffset`.

For protected controls or unknown protection status, `labelsOmitted` explains why `name` and `automationId` are absent. Labels longer than 128 characters appear as `namePreview` or `automationIdPreview`; do not use these prefixes as exact selectors.

`target.list` also returns `isSelected` from `SelectionItem.IsSelected`, without selecting an item. Use `{"windowHandleHash":"<windowHandleHash>","controlType":"TabItem","isSelected":true,"evidenceLevel":"standard"}` to discover selected tabs. `false` requests known unselected items; unsupported or unreadable states remain `null`, not false. Combine selection, enabled and offscreen filters before pagination. A possible match with an unknown requested state stops the page with `state_unknown` and no continuation.

## Set window position and size

To lay out a maximized window, first enable the hidden intrusive tool with `WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE=1`, then explicitly call `window.restore` with `{"windowHandleHash":"<windowHandleHash>","restoreMaximized":true,"acknowledgeIntrusive":true,"expectedImpact":["windowMayRestore"],"reason":"Restore the selected window to normal before layout"}`. Omitted/false `restoreMaximized` preserves minimized-only restoration and leaves maximized windows unchanged. True requests normal state, including when minimized from a maximized state; an already-normal window is a no-op. At most one `ShowWindow` call occurs, with independent readback on the same HWND/thread/process; its previous-visibility return is not a success acknowledgement. Check `verified`, `windowIdentityMatched`, `restoreApplied`, `maximizedBefore` and `maximizedAfter`; success with true requires both minimized and maximized to be false. Restoration may change foreground and layout, has no hard synchronous-call cancellation guarantee, and adds no input fallback or automatic retry. A readback/identity failure retains dispatch evidence without attributing state to a different owner. Workflow replay does not restore again. `window.setBounds` never restores implicitly.

Each live window row from `window.list` and `window.active` includes `monitor`. When `monitor.available=true`, `bounds` gives the nearest/intersecting display rectangle and `workArea` excludes the taskbar/reserved desktop area. Both use physical-screen pixels with potentially negative origins; `primary` identifies the primary display. Use these dimensions when choosing `window.setBounds` arguments. Monitor selection uses largest intersection, or nearest when off-screen; minimized windows use their pre-minimize rectangle. These are live snapshots, not a reserved placement or guarantee that a window fits. Failed monitor/DPI reads report `available=false`, null rectangles and a fixed `reason`; they do not fabricate primary-screen dimensions or invalidate an otherwise readable window row.

`window.setBounds` is visible by default and accepts a currently visible, non-minimized, non-maximized top-level window. Obtain its hash from `window.list`, then call:

```json
{"windowHandleHash":"<windowHandleHash>","left":-100,"top":40,"width":800,"height":600,"evidenceLevel":"standard"}
```

All four geometry parameters are required. Coordinates are `physical_screen` pixels and `GetWindowRect` outer bounds, including invisible resize borders, **not** the DWM visible `bounds` or `clientBounds` in `window.list`. Negative origins are valid; dimensions must be positive i32 values and right/bottom coordinates must fit i32. No clipping, centering or automatic restoration occurs.

The provider calls `SetWindowPos` at most once with `NOACTIVATE | NOZORDER | NOOWNERZORDER`, without input or another fallback. Layout changes are visible and the receipt keeps `backgroundSafe=false`. These flags do not guarantee that an application's window procedure preserves focus. The synchronous call has no hard cancellation guarantee.

`boundsSetAcknowledged` records API acknowledgement; `boundsMatched` records exact independent readback. `boundsVerified` also requires acknowledgement, eligible window state, matching identity and successful DPI-context restoration. An initial match still receives independent readback: a stable match returns `boundsAlreadyMatched=true`, `dispatched=false`, `boundsVerified=false`. Application size constraints or asynchronous layout can produce `verification_failed` after dispatch. Inspect `requestedBounds`, `boundsBefore` and `boundsAfter`; do not blindly retry.

Failure to enter PMV2 dispatches nothing. Restoration failure returns `dpiContextRestored=false` while preserving dispatch progress. HWND/thread/process checks and dispatch are non-atomic and cannot fully detect HWND reuse within the same thread/process. Workflow preflight, recovery-argument validation and same-connection idempotent replay are supported. Use `windowFromStep` to consume a complete, unique filtered `window.list` or `window_present` result in the same workflow; omit the layout step's explicit hash. Missing, ambiguous or incomplete searches stop at the source before layout. Binding does not restore, focus or authorize retries. Third-party applications and cross-monitor DPI compatibility require separate acceptance.

Example: discover a unique window and lay it out in one previewable workflow. Replace the process ID and title with the intended window selectors.

```json
{"idempotencyKey":"layout-report","steps":[
  {"tool":"window.list","arguments":{"processId":42,"titleExact":"Report"}},
  {"tool":"window.setBounds","windowFromStep":0,"arguments":{"left":-100,"top":40,"width":800,"height":600}}
]}
```

## Bring a resolved item into view

Call `action.interact` with `{"action":"scrollIntoView","targetId":"<targetId>","executionMode":"semantic"}` for an already resolved item that exposes ScrollItemPattern. `auto` also supports this action. The item itself need not expose ScrollPattern; existing `action.scroll` still scrolls a container by direction and amount.

`timeoutMs` limits target lookup, not the duration of a COM provider call. The action does not explicitly select, click or focus the item and has no message, system-input or virtualized-item realization fallback. Third-party providers may change focus; inspect foreground/cursor observations. `scrollIntoViewAcknowledged` records the API acknowledgement, `offscreenBefore/After` sample IsOffscreen, and `targetInViewObserved` reports a readable non-offscreen state. `visibilityChangeObserved` separates a changed state from an already visible item. `scrollIntoViewVerified` requires acknowledgement and a matching-identity non-offscreen sample; it does not prove full visibility, lack of occlusion or clickability. Overall `verified` remains false. Unknown samples remain null; identity loss discards samples without erasing dispatch progress. Do not blindly repeat a partial or unconfirmed dispatch.

For a resolved DOM target, the same action in auto/semantic mode makes one semantic script call with fixed instant/nearest scrolling. It re-queries the stored locator on its original page and may scroll multiple ancestor containers. It does not send CDP mouse/key input, focus, click or a wheel fallback; page event handlers can still affect state. DOM does not use the UIA IsOffscreen fields: check nullable booleans `viewportIntersectionBefore/After`, `viewportIntersectionChangeObserved` and `domTargetMatchedAfter`. These describe bounding-rectangle intersection with the page viewport, not ancestor clipping, lack of occlusion or clickability. Overall `verified` remains false. Identity loss or failed readback clears the after sample without erasing acknowledgement.

For DOM, `timeoutMs` bounds CDP transport waiting (50–5000 ms, capped at 2500 ms); it does not cancel JavaScript already received by the browser. A written but unconfirmed command reports unknown dispatch and must not be blindly retried. Resolve the target again before subsequent coordinate input because scrolling changes geometry. Background/intrusive mode and other target kinds are rejected without fallback.

## Read a control before changing it

After `target.resolve` returns a window-scoped UIA `targetId`, call `target.read` with `{"targetId":"<targetId>"}` to sample `isEnabled`, `isOffscreen`, `isReadOnly`, `isSelected` and `toggleState`. Unsupported or unreadable properties are `null`, not `false`. This is a live read; `target.preview` still reads only cached metadata. DOM targets support the separate form-state path below; point, image, OCR and desktop-wide targets are not supported.

To read an input value, explicitly pass `{"targetId":"<targetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}`. Only a confirmed non-password control may return ValuePattern text in `data.values[0].text`. Check `valueObservation`, `valueLength` (Unicode scalar count) and `valueTruncated`; an observed empty string differs from an unavailable value. Default summaries and workflow receipts omit the text. `maxChars` accepts 1–16384 and defaults to 4096.

The read re-finds the control and checks its window and runtime identity before and after sampling; identity loss discards the samples. It does not update the cached target, click, focus, write, wake, capture or fall back to OCR/clipboard. `timeoutMs` (50–5000, default 1000) bounds target search, not a hard deadline for COM calls. State is sampled, not a guarantee that it remains unchanged before a later action.

To read a document, explicitly pass `{"targetId":"<targetId>","includeText":true,"maxChars":4096,"evidenceLevel":"standard"}`. `includeText` defaults to `false` and is independent of `includeValue`. It reads only TextPattern `DocumentRange`, after confirming the control is unprotected, and returns the sample in `data.texts[0].text`. `textObservation` reports `not_requested`, `observed`, `unsupported_pattern`, `protected_control`, `protection_unknown` or `read_failed`. `textReadAttempted` marks entry into DocumentRange reading. Unsupported patterns do not fall back to another text source.

`textReturnedChars` counts returned Unicode scalars; `textTruncated` marks a sample longer than `maxChars`. Both are `null` when no sample was obtained. The provider receives a finite UTF-16 budget with an extra-scalar probe; no full document length is reported. An observed empty document returns `""`. Text remains absent from summaries, evidence and workflow/replay receipts. DocumentRange may omit auxiliary content such as headers, footnotes and annotations.

### Read document pages

For UIA document text, pass `{"targetId":"<targetId>","includeText":true,"textOffset":16384,"maxChars":16384,"evidenceLevel":"standard"}`. `textOffset` defaults to 0 and accepts 0–65536 Unicode scalars, not UTF-16 units or grapheme clusters. Explicit presence, including 0, requires `includeText=true` and document scope; DOM, selection and non-text reads reject it. Omit the field for existing DOM or selection calls.

Use `data.textNextOffset` for the next page only when it is non-null. Each request reads a bounded prefix without moving range endpoints, selection, focus or scroll. `textOffsetUnit=unicode_scalar` and `textConsistency=live_sequential_not_snapshot` describe the contract: changes between requests can duplicate or omit content. A next offset is returned only after an extra-character probe and only up to 65536. If more text exists beyond the continuation limit, `textTruncated=true`, `textContinuationLimitReached=true` and `textNextOffset=null`; this is not EOF. An observed empty tail or EOF has both flags false. Failed or protected reads discard text and cursor; protection and identity are checked around sampling. The cursor appears only in direct standard/debug data, never summaries, evidence, audit or workflow/replay receipts. Other receipt metadata describes a historical read, not a fresh observation.

### Read selected document text

For a resolved, window-scoped UIA document, call `target.read` with `{"targetId":"<targetId>","includeText":true,"textScope":"selection","maxChars":4096,"evidenceLevel":"standard"}`. Omitting `textScope` or using `document` preserves the DocumentRange behavior above. `selection` requires `includeText=true` and is not supported for DOM targets.

Read `data.texts`, an array of `{rangeIndex,text}` in provider order. At most 16 ranges share one `maxChars` Unicode-scalar budget; no separators are added. `selectionRangeCount` reports the provider array length, `selectionRangesInspected` the checked ranges and `selectionCollapsedRanges` the caret ranges skipped without reading text. A complete empty or caret-only selection returns `texts=[]`. `unsupported_selection` differs from a confirmed empty selection.

`textTruncationReason` is null, `character_limit`, `range_limit` or `character_and_range_limit`; `textTruncated=true` means incomplete character or range coverage, not a known omitted length. Any attempted range read failure discards all selection text and returns `textObservation=read_failed`; identity loss discards all samples. No selection-changing, focus, scroll or clipboard API is called, and there is no OCR fallback. Selection can change between calls; the sample is not atomic. Text remains absent from summaries, evidence and workflow/replay receipts.

### Read scroll position without scrolling

For a window-scoped UIA target or resolved DOM element, call `target.read` with `{"targetId":"<targetId>","includeScroll":true,"evidenceLevel":"standard"}`. The default is false. No scrolling, focus, input or capture API is called. UIA requires ScrollPattern and an explicitly unprotected control.

For UIA, read `data.scrollValues[0]`: `horizontalScrollable`/`verticalScrollable`, `horizontalPercent`/`verticalPercent`, and `horizontalViewSize`/`verticalViewSize`. Percent and view size are finite numbers from 0 to 100; unknown, invalid and NoScroll=-1 properties return null. `horizontalAtStart`/`horizontalAtEnd` and their vertical equivalents are only known when that axis is explicitly scrollable and its percent is known. A non-scrollable axis is not reported as having reached an endpoint.

For UIA, `scrollObservation` distinguishes `not_requested`, `unsupported_pattern`, `protected_control`, `protection_unknown`, `read_failed` and `observed`. Partial property failures retain other known fields; an entirely unknown sample is `read_failed`. `scrollReadAttempted` records whether scroll property reads began. This is a sequential sample, not an atomic snapshot or proof that an application will not add content. Samples remain absent from summaries, evidence and workflow/replay receipts; identity loss discards them.

For DOM, `data.scrollValues[0]` instead contains raw `scrollLeft`, `scrollTop`, `scrollWidth`, `scrollHeight`, `clientWidth` and `clientHeight`, with `unit="css_px"` and `scope="resolved_element"`. Only the resolved element is sampled; no scrollable ancestor or viewport is selected. Negative and fractional offsets are retained. DOM does not derive percentages, scrollability or start/end flags, including for RTL or reverse layouts. `documentElement`, `body`, input/textarea/select/option/iframe, editable regions and non-HTMLElements return `scrollObservation=unsupported_control`. An element without a layout box returns `no_layout_box`; invalid metrics return `read_failed`, without partial values or substituted zeros. The six finite metrics are sampled in the same page evaluation as requested form/text state. They appear only in direct standard/debug `data.scrollValues`, never evidence, summaries, audit, target cache or workflow/replay receipts. A stale target or failed/late read discards them. No scrolling, writing, focus or fallback is performed.

### Discover DOM candidates

Enable the DOM provider with `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` or an automation profile that includes it, and configure a loopback CDP endpoint. Use `dom.list` before resolving one of several similar elements:

```json
{"selector":"form input","pageId":"<pageId>","offset":0,"limit":20,"evidenceLevel":"standard"}
```

Read `data.candidates`, choose a candidate, and pass its `resolve` object unchanged to `target.resolve`. Then use the returned `targetId` with `target.read` or `action.interact`. Candidates report a zero-based filtered `index`, tag/type, explicit role and enabled/read-only state; they do not include field values or element text. Listing does not create cached targets, focus, click, type or capture. Candidate locators appear only in direct standard/debug data, not summaries, audit metadata or workflow receipts.

At least one non-blank `selector`, `text` or `role` is required. Matching follows `dom.find`: explicit role equality and case-insensitive text substring, combined with the selector. Only the top-level document is searched. Filtering precedes pagination; `offset` accepts 0–1999 and `limit` accepts 1–50. At most 2000 selector candidates are inspected. `truncationReason="result_limit"` and `nextOffset` require an observed extra match. `scan_limit` means the scan ended before all elements were inspected and does not provide a continuation offset. `searchComplete=false` must not be interpreted as a complete empty search.

Each reusable locator is an exact structural CSS path, bounded to 128 levels and 4096 bytes. Unavailable paths return `resolve=null` with `locatorUnavailableReason`. Paths identify a position, not a persistent node: list again after insertion, reordering or navigation. HTTP discovery pins each locator to the selected real `pageId`; an unfiltered direct page WebSocket uses the configured endpoint and never adds the placeholder `direct` as a page filter. Page lookup failure never selects another page as a fallback.

`timeoutMs` accepts 50–5000 (default 1000). Page selection and evaluation share a client CDP I/O budget of `min(timeoutMs,2500)` milliseconds. Late results are discarded; this does not cancel browser JavaScript or impose a hard deadline on CSS evaluation.

### Read DOM state and text

For a `targetId` returned by `target.resolve(kind="dom")`, `target.read` samples live form properties: `isEnabled`, `isReadOnly`, `isSelected` and `toggleState`. Unsupported properties are null; `isOffscreen` remains null. Each read re-queries the cached page WebSocket endpoint and selector/text/role locator. `identitySemantics="locator_requery"` does not assert that the same DOM node survived between calls. A missing target, failed page connection or script exception stops the read without selecting another page or using cached state.

`expansionState` is sampled in the same live page evaluation. For a native `HTMLDetailsElement`, `open=true` returns `expanded` and `open=false` returns `collapsed`, taking priority over `aria-expanded`. Other HTMLElements accept only exact `aria-expanded="true"` or `"false"`, returning `expanded` or `collapsed`. Missing, empty, differently cased, whitespace-padded or other tokens and non-HTML elements return null. DOM does not infer expansion from CSS or descendant visibility and never reports `leafNode` or `partiallyExpanded`. The read does not expand, collapse, focus, input or fall back to another method. Only the normalized scalar is returned, not the raw ARIA token; it may appear in evidence, summaries and the original workflow receipts. Replay does not reread the page or return expansion samples.

```json
{"targetId":"<domTargetId>","includeValue":true,"maxChars":4096,"evidenceLevel":"standard"}
```

Value reading is opt-in and supports only textarea or `input type="text"`; both require `autocomplete` empty, `on` or `off`. Other field types and autofill semantics do not return values. An observed empty string is valid. Values are bounded by Unicode scalar count and appear only in direct `data.values[0].text` at standard/debug level, never evidence, audit metadata, workflow receipts or the cached target. Check `valueObservation`, `valueLength` and `valueTruncated`. The read does not click, focus, write, capture or fall back to OCR/clipboard.

To read an article region or status message, call `target.read` with `includeText=true`, `evidenceLevel="standard"` and the resolved DOM target ID. `textScope` must be omitted or `document`; this means the resolved HTMLElement subtree, not the entire page. `data.texts[0].text` contains filtered text nodes in DOM order, with a newline between nonempty nodes and existing whitespace preserved. This is not browser layout, viewport visibility or occlusion verification. No iframe or shadow-tree traversal, HTML, attributes or CSS-generated content is returned.

The text path skips input/textarea/select/option, editable regions, script/style/template/noscript/iframe, and subtrees with `hidden`, `display:none` or `visibility:hidden/collapse`. Root ancestors are checked too; blocked roots report `unsupported_control` or `hidden_control` without a text sample. It does not read form values; `includeValue` is independent. `maxChars` counts Unicode scalar values including separators. `textTruncated=true` means another character was found; `textScanComplete=false` means the subtree was not fully examined. The text sampler inspects at most 2048 nodes (including ancestors), with separate ancestor and subtree depth limits of 64. These limits do not bound the existing locator matching or total browser execution. Exhausting a traversal limit returns `textObservation=incomplete` and discards the partial text. A complete empty sample returns an empty string. Inspect `textObservation`, `textReturnedChars`, `textTruncated` and `textScanComplete`. Text stays out of evidence, summaries, audit, target cache and workflow/replay receipts. DOM rejects `textScope=selection` and `includeRangeValue=true` before page access; `includeScroll` independently requests the element metrics described above.

`timeoutMs` accepts 50–5000 (default 1000); DOM uses a client CDP I/O budget of `min(timeoutMs,2500)` milliseconds. This does not cancel remote JavaScript or establish a hard browser execution deadline. Late samples are discarded. Workflow `targetFromStep` accepts a DOM resolve source with the same restrictions; replay returns historical receipts without re-querying or retaining value text.

### Wait for a web element or state

Use `condition=dom_enabled` or `dom_disabled` to wait for native HTML enabled state before a separate explicit action. Polls read `:enabled`/`:disabled`, including disabled fieldsets and the first-legend exception. Missing elements and non-applicable elements such as a plain div keep waiting; neither means disabled. Complete samples return `isEnabled` and `enabledObservation` (`observed`, `not_found` or `not_exposed`). This does not infer `aria-disabled`, visibility or clickability. The wait pins the page, re-queries the locator and rejects late or failed samples, without clicking, focusing, scrolling, capturing or changing attributes. Workflow replay returns history without another page read. Native session/window bindings and state-expectation arguments are rejected.

```json
{"condition":"dom_enabled","query":{"selector":"#submit"},"timeoutMs":3000}
```

Use `condition=dom_expansion_state` with `expectedExpansionState=expanded` or `collapsed` to wait for a disclosure or ARIA panel. Each poll reads native `details.open` first, otherwise exact `aria-expanded="true"/"false"` on an HTMLElement. Missing elements, absent/invalid ARIA and non-HTML elements keep waiting and never count as `collapsed`. Complete samples report `expansionState` and `expansionStateObservation` (`observed`, `not_found` or `not_exposed`); failed or late reads cannot match. No expand/collapse action, focus, capture or CSS inference occurs. The page is pinned but the locator is re-queried, so replacement nodes can match. Native session/window bindings and UIA-only states are rejected. Workflow replay returns history without checking the page again.

```json
{"condition":"dom_expansion_state","expectedExpansionState":"expanded","query":{"selector":"#panel"},"timeoutMs":3000}
```

Use `condition="dom_value_equals"` with `expectedValue` to wait for the current `.value` property, for example `{"condition":"dom_value_equals","expectedValue":"Ready🦀","query":{"pageId":"<pageId>","selector":"#entry"}}`. Only textarea and text inputs with autocomplete empty/on/off are supported; other or protected controls fail immediately. Comparison preserves case, whitespace and Unicode without normalization, including empty strings, up to 16384 Unicode scalars. Missing elements and readable mismatches continue polling. Actual and expected text are omitted from results, summaries, audit and workflow/replay receipts. This verifies a sampled value, not a value attribute or proof of a completed save.

With the DOM provider enabled and loopback CDP configured, call `observe.waitFor`: `{"condition":"dom_present","query":{"pageId":"<pageId>","selector":"#save-success"},"timeoutMs":5000}`. Use `dom_absent` to wait for a loading indicator to disappear. `query` accepts only `selector`, `text`, `role`, `pageId`, `pageUrl` and `pageTitle`; supplied fields must be nonblank strings, with at least one element locator. Window hashes and native observation sessionId are not accepted.

The first read must match exactly one page. pageId is exact; pageUrl/pageTitle are case-sensitive substrings. The wait pins that page's endpoint and target ID and checks identity before and after each read; losing the page never selects another page. The locator is re-queried, not a fixed node or document, and same-page navigation is not prevented. Only the top-level document is inspected, not iframe contents or shadow trees. Existence does not establish visibility, enabled state, clickability or a completed save.

For presence/absence, only a complete boolean sample can satisfy the condition. Page closure, script/transport failure or identity loss never establishes absence. Each read shares the remaining wait budget, with CDP transport capped at 2500ms; late samples cannot succeed and the client deadline does not hard-cancel remote JavaScript. Results contain found/completeness/identity diagnostics, not page text, form values or target objects. No input, focus, capture or target cache write occurs. `conditionVerified=true` verifies that sample only; overall `verified=false`. Replaying a successful workflow with the same key returns historical receipts without querying the page again.

### Read a slider or progress indicator

For a resolved window-scoped UIA target, pass `{"targetId":"<targetId>","includeRangeValue":true,"evidenceLevel":"standard"}` to `target.read`. This independently opts into RangeValuePattern reading, without setting a value or falling back to text, OCR or input. `supportedPatterns` reports `RangeValue` when available.

The sample is returned only in `data.rangeValues[0]`, with `value`, `minimum`, `maximum`, `smallChange`, `largeChange` and `isReadOnly`. Failed, unsupported or non-finite properties are `null`; zero, negative and fractional values are preserved. Reads use `GetCurrentPropertyValueEx(..., true)` with strict numeric/boolean types, without UIA default-value substitution. The same rule applies to write preconditions and readback: an unknown bound blocks the setter, and an unavailable after-value cannot verify a request for zero. `rangeValueObservation=observed` means at least one property was read, not that every property is known or that the sequential reads form an atomic snapshot. All unavailable properties produce `read_failed`. An absent pattern produces `unsupported_pattern`.

`includeRangeValue` defaults to `false`; `rangeValueReadAttempted` stays false until the first range property getter. Protected or protection-unknown controls are not sampled. Identity loss discards all samples while retaining the attempt flag. Evidence, default summaries, workflow receipts and replay omit the numeric sample; use standard/debug to receive it directly. `includeValue` and `includeText` remain separate options.

### Set a scroll position

For a resolved window-scoped UIA target exposing ScrollPattern, call action.interact with action=setScrollPercent and horizontalPercent and/or verticalPercent. Each supplied axis is a finite JSON number from 0 (start) through 100 (end); at least one is required. Omitted axes use NoScroll=-1 and remain unchanged. Only auto/semantic modes are supported. Other actions reject these fields. There is no pixel conversion, clamping, rounding, scrolling loop, DOM route, message or input fallback.

The control must be confirmed unprotected. Each requested axis must be confirmed scrollable and have a known current percentage using strict property reads without UIA default-value substitution. An exact initial match skips mutation and is independently sampled again; otherwise one ScrollPattern.SetScrollPercent call is attempted. scrollPercentAlreadyMatched requires both samples to match. scrollPercentSetAcknowledged records setter acknowledgement separately; scrollPercentVerified requires acknowledgement, matched window/runtime identity and an exact requested-axis readback. Overall verified stays false. An omitted-axis match is null; unavailable readback produces null comparisons, and identity loss revokes comparisons while retaining dispatch progress. A failed setter cannot be verified by matching readback.

Provider quantization or asynchronous layout can leave an acknowledged request unmatched. Use target.read(includeScroll=true) for a separate position sample. Lookup timeout is not a hard synchronous COM deadline; samples and identity checks are sequential, not atomic or proof of business completion. Action and workflow receipts omit numeric positions. Workflow replay returns historical receipts without setting the position again.

### Set a slider value

For a resolved window-scoped UIA target, call `action.interact` with `{"action":"setRangeValue","targetId":"<targetId>","rangeValue":25.5,"executionMode":"semantic"}`. `rangeValue` must be a finite JSON number. Only auto/semantic are accepted. No string parsing, clamping, rounding, step quantization or fallback to dragging, keys, messages or ValuePattern occurs. Other actions reject this field.

A confirmed unprotected, writable control, finite ordered bounds and an inclusive in-range request are required before one RangeValuePattern.SetValue call. Window and element identity are checked before and after dispatch. These checks are not atomic and synchronous COM calls have no hard deadline. Read-only, unknown, out-of-range or identity-failed states stop without automatic retry.

`rangeValueSetAcknowledged` reports setter acknowledgement; `expectedRangeValueObserved` compares the finite after-value exactly with the request and `rangeValueChangeObserved` compares before/after values. `rangeValueVerified` requires acknowledgement, matching identity and exact after-value equality. Overall `verified=false` does not prove application-level completion. Provider quantization is reported as a mismatch. Unavailable readback leaves comparisons null; identity loss revokes comparisons while retaining dispatch progress. Action receipts omit requested values, samples and bounds. Use explicit `target.read(includeRangeValue=true)` for actual numbers.

Setting the same value again can still have side effects. Use workflow.run below for idempotent recovery; replay does not repeat the setter.

### Set a checkbox or switch state

For a resolved window-scoped UIA target exposing TogglePattern or a native DOM checkbox, call `action.interact` with `{"action":"setToggleState","targetId":"<targetId>","toggleState":"on","executionMode":"semantic"}`. `toggleState` accepts only `on` or `off`, is required for this action and rejected by other actions. Only auto/semantic are supported. Coordinate, OCR and image targets and background/intrusive modes stop before dispatch; no key, message or system-input fallback occurs. Existing `click` still toggles.

DOM supports only native `input[type=checkbox]`. It rejects disabled controls (including disabled fieldsets, with the first-legend exception), indeterminate controls, radio buttons and ARIA/custom controls before dispatch. One page evaluation resolves the locator, checks the current state and calls `HTMLElement.click()` at most once only when necessary. A matching state performs no click or input/change events. Immediate same-node readback determines `toggleStateVerified` after a click, or `toggleAlreadySatisfied` after a no-op; cancellation, synchronous reversion and replacement are not retried. Page identity is checked before/after evaluation; this does not prevent same-page navigation or later application changes. No focus, scroll, screenshot or input fallback is added. Overall `verified` remains false. Inspect uncertain dispatch before retrying; workflow replay never clicks again.

Strict VT_I4 reads with UIA defaults disabled must establish an initial on/off state. Unknown or indeterminate states stop without cycling. A matching initial state skips Toggle and reports `noOp=true` with zero dispatch attempts; otherwise at most one Toggle call is attempted, even if a three-state control subsequently reports indeterminate. An independent second sample determines `toggleAlreadySatisfied` for a no-op. `toggleStateVerified` requires an acknowledged mutation, matching window/runtime identity and the requested after-state. `toggleSetAcknowledged` records acknowledgement separately. Overall `verified` remains false.

After an acknowledged Toggle, a known opposite state receives read-only convergence checks at 10 ms intervals, with a 250 ms scheduling budget and at most 26 total after-samples. No-op, failed acknowledgement, unknown and indeterminate states do not poll. Identity is checked before and after each additional sample; Toggle is never repeated. Inspect `toggleReadbackSamples`, `toggleReadbackMaxSamples` and `toggleReadbackBudgetMs`.

Samples and identity checks are sequential, not atomic. Identity loss discards state samples while retaining dispatch progress; failed acknowledgement is not upgraded by matching readback. Lookup timeout and the convergence budget do not bound synchronous COM calls. Inspect uncertain dispatch before retrying. Matching control state does not prove application-level completion. Workflow replay returns the previous receipt without another Toggle.

### Expand or collapse a control

For a resolved window-scoped UIA target exposing ExpandCollapsePattern, call `action.interact` with `{"action":"expand","targetId":"<targetId>","executionMode":"semantic"}` or use `collapse`. Only auto/semantic are supported; there is no click, message or system-input fallback. Existing `click` behavior is unchanged. `target.read` returns `expansionState` as `collapsed`, `expanded`, `partiallyExpanded`, `leafNode`, or null when unavailable. `target.read` expansion reads require a strict VT_I4 property with UIA default-value substitution disabled; an unreadable state must not be reported as leafNode.

An already matching state skips mutation and reports `noOp=true`, `expansionAlreadySatisfied=true` and zero dispatch attempts. Otherwise exactly one Expand or Collapse call is attempted. Leaf nodes and unknown/unreadable states stop before dispatch. The before/after samples are not atomic: a no-op records the initial match, not a guarantee that the state cannot subsequently change.

`expansionSetAcknowledged` records API acknowledgement. `expansionVerified` requires acknowledgement, matching identity and the requested after-state; it stays false for no-ops. Overall `verified` remains false. Identity loss discards state samples and comparisons while retaining acknowledgement and dispatch progress. `timeoutMs` bounds target lookup, not synchronous COM calls. Inspect uncertain dispatch before retrying; this does not guarantee application-level completion or prevent third-party provider side effects.

### Set a native DOM details state

For a resolved DOM target matching a native `<details>` element, use the same `expand` or `collapse` action in auto/semantic mode. It sets `HTMLDetailsElement.open` at most once; an already matching state is a no-op. A `<summary>` or ARIA-only custom control is rejected. No click, focus, scroll, input, ARIA rewrite or fallback is performed. Named details groups can close peers through native browser behavior. Page event handlers are not suppressed, and other page state is not guaranteed to remain unchanged.

The provider re-queries the cached locator and checks page identity before and after the request; it does not pin a node across calls. The independent after-read must still match the same connected node in that evaluation. Expansion acknowledgement, observed change and matching state use the same expansion evidence fields as UIA; overall `verified` remains false. State can change later, including asynchronous toggle handlers. There is no automatic retry or convergence loop. `timeoutMs` bounds transport waiting, capped at 2500 ms, not accepted JavaScript execution. Inspect uncertain dispatch before retrying. Workflow replay returns the historical receipt without another write.

### Wait for an expansion state

Use `observe.waitFor` to wait independently after an expansion request, without replaying the action:

```json
{"condition":"uia_expansion_state","expectedExpansionState":"expanded","windowHandleHash":"<windowHandleHash>","query":{"automationId":"FolderNode"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

`expectedExpansionState` is required only for this condition and accepts `collapsed`, `expanded`, `partiallyExpanded` or `leafNode`. A window scope and a control selector are required. Each observation requires a strict `VT_I4` from `GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)`, rejecting UIA default-value substitution; missing patterns, unknown values, failed reads or lost window identity stop the wait. A completed search with no control or a valid nonmatching state can keep waiting. Unlike expansion actions, read-only waits can match `leafNode`.

Matching sets `conditionVerified=true`, with `verified=false` and `dispatched=false`; it does not prove an earlier action caused the state. `expansionStateObservation` retains read diagnostics. No input, capture or wake is performed. Optional native UIA sessions use expansion-property signals as wakeups plus periodic rechecks; signals do not verify state or consume queued events. Synchronous COM can exceed the deadline, but a late match cannot succeed. The same condition works in workflow window/session bindings and `automation.step.verify.expected` (with `query.windowHandleHash`); replay returns the historical result without rereading.

### Wait for a numeric range

Use `observe.waitFor` to wait until a progress control's provider value reaches at least 80:

```json
{"condition":"uia_range_value","minimumRangeValue":80,"windowHandleHash":"<windowHandleHash>","query":{"automationId":"Progress"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

Only this condition accepts `minimumRangeValue` and `maximumRangeValue`. Supply at least one finite inclusive bound; when both are supplied, the minimum must not exceed the maximum. Values use the provider's original units, without percentage normalization or tolerance. Each sample requires strict `IsPassword=false`, RangeValuePattern and a finite `VT_R8` from `GetCurrentPropertyValueEx(RangeValue.Value, true)`. Unsupported properties or failed reads stop the wait; identity failure discards the sample. A completed search finding no control or a valid value outside the interval can keep waiting.

Results expose `rangeValue` and `rangeValueObservation`. Matching sets `conditionVerified=true` only, with no input, wake or capture; it does not verify an action or its cause. Native session waits and workflow window/session bindings are supported. The same condition works in `automation.step.verify.expected` with `query.windowHandleHash`; replay returns the historical observation.

### Wait for an exact control value

Use `observe.waitFor` after an asynchronous form update to wait for the control's ValuePattern text instead of capturing or recognizing pixels:

```json
{"condition":"uia_value_equals","expectedValue":"Ready","windowHandleHash":"<windowHandleHash>","query":{"automationId":"StatusEntry"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

Only this condition accepts and requires `expectedValue`, a string of at most 16384 Unicode scalar values. Empty and whitespace-only strings are valid. Comparison preserves case, whitespace and Unicode without normalization. Each read requires confirmed `IsPassword=false`, ValuePattern and strict `VT_BSTR` from `GetCurrentPropertyValueEx(Value.Value, true)`; failed or unsupported reads are not empty strings and stop the wait. A completed search with no control or a readable different value can keep waiting. Window identity loss discards the result; late matches cannot succeed.

The client validates only the VARIANT received from UIA: `VT_EMPTY`, `VT_NULL`, a null BSTR pointer, non-string variants and failed reads are not normal text. UIA may normalize a provider's null BSTR to an allocated empty BSTR; the client cannot distinguish that result from an empty string, so it can match `expectedValue=""`. The condition confirms only the value received by the client, not the provider's original representation.

Results return `valueMatches` (`true`, `false` or `null`) and `valueObservation` diagnostics, with `rawState=null`; actual and expected text are omitted from responses, receipts and audit metadata. `expectedValue` still binds the plan ID. A match sets `conditionVerified=true`, with `verified=false` and `dispatched=false`, and does not prove an earlier action caused the state. This wait performs no input, focus, screenshot or fallback. Native sessions use value-property signals as wakeups plus periodic independent reads. Workflow window/session bindings and `automation.step.verify.expected` (with `query.windowHandleHash`, no session) are supported. Replay returns the historical observation without reading again.

### Resolve, act and read in one workflow

Fresh successful workflows return each `target.read` result in `data.targetReads["<stepIndex>"]` at `evidenceLevel=standard` or `debug`. Request content with the existing `includeText`, `includeValue`, `includeRangeValue` and `includeScroll` options; omitted options do not start sampling. The default summary, step receipts and audit omit text/value/range/scroll samples. Failed workflows return no earlier read content. Idempotent replay returns historical `targetReadSummaries` with `readContentOmitted=true`, without samples or `textNextOffset`, and never reads again. Use a new read for current content; a lost fresh response cannot be recovered from the same key. Fresh document cursors retain the existing live-sequential, non-snapshot contract and output budgets report over-budget without silently clipping content.

After enabling `workflow.run`, use `targetFromStep` to pass an earlier `target.resolve` ID to `target.read`, `target.preview`, `screenshot.capture`, `action.interact`, `action.setValue` or `action.select` without a second client call. Preview this example, then set `dryRun` to `false` to execute. Replace the window hash and AutomationId with actual selectors.

```json
{
  "dryRun": true,
  "steps": [
    {"tool":"target.resolve","arguments":{"kind":"uia","windowHandleHash":"<windowHandleHash>","query":{"automationId":"SaveCommand"}}},
    {"tool":"target.read","targetFromStep":0},
    {"tool":"action.interact","targetFromStep":0,"arguments":{"action":"click","executionMode":"semantic"}},
    {"tool":"target.read","targetFromStep":0}
  ]
}
```

Preview returns `targetBindings: {"1":0,"2":0,"3":0}` without resolving controls or reading the cache. Indices are zero-based and must reference an earlier `target.resolve`, not a wait or action. A read requires a DOM source or a window-scoped UIA source, scoped directly or through existing window/session step bindings. DOM reads support filtered document text and raw element scroll metrics, and reject `textScope=selection` and `includeRangeValue=true` before execution. Actions retain their normal route, identity and permission checks; binding grants no fallback or authorization. A later read is a separate observation, not automatic verification of the action.

For form workflows, enable optional semantic actions with `WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS=1` or a profile that includes them. `action.setValue` and `action.select` accept `targetFromStep` with a DOM or UIA source and a string `value`; an empty string clears an editable control with setValue. DOM selection uses a unique exact option value; UIA containers use a unique exact item name. Existing disabled/read-only, identity and readback checks remain in force. Disabled actions or invalid patched arguments reject the entire plan before any step runs.

Bound steps must omit `arguments.targetId`, `arguments.windowHandleHash`, `windowFromStep` and `sessionFromStep`. Patched conflicts are rejected before the first step. A successful source without an ID stops at the source with `targetBindingSatisfied=false`, before intermediate or later steps. Receipts record `targetFromStep` but omit value text even when requested. Idempotent replay returns historical receipts without resolving, reading or dispatching actions again; state can still change between steps.

## Recover observation session IDs

Call `observe.list` with `{}` to find sessions retained by this server process. The default summary keeps full IDs as keys in `summary.sessions` (`data.sessions` with `evidenceLevel: "standard"`). Pass an ID to `observe.stop` to release it, or to observation reads while it is still unexpired.

Each entry reports `expiresAt`, `nativeSubscriptionRetained` and `state`: `unexpired` or `expired` describes a cached session; `cleanup_retained` identifies a native cleanup retry record. These states do not establish subscription health. Listing reads metadata only: it does not enumerate windows, return titles, hints, events or images, drain events, extend TTL, prune records or attempt native cleanup.

The default page contains up to 20 entries. Use `limit` (1–64) and `nextOffset` as the next `offset` (0–128). IDs sort lexicographically; every page takes a new snapshot, so concurrent changes can shift pages. In-flight starts and other processes are excluded. An empty list does not prove all native cleanup has completed.

## Use an observation session within a workflow

Before starting any step, `workflow.run` checks the patched image queries in `target.resolve`, `automation.step.resolve` and `observe.waitFor`. Use a nonempty `templateBase64` (takes precedence if present) or `templatePath`. In `region`, use unsigned 32-bit integers for `left`, `top`, `width` and `height`, with positive dimensions. A successful preview does not check file access, PNG contents or whether the template fits the captured frame.

Workflows also check OCR queries and `frame_changed` before the first step. For `ocr` and `text`, supply nonblank `query.text` (or `query.name` if `text` is omitted). `matchMode` accepts `contains` or `exact`, `caseSensitive` is a boolean and `language` must be nonblank when set. Visual waits require `windowHandleHash` at the top level or in `query`, not a session ID. A preview does not capture a frame or check installed OCR languages.

With `workflow.run` enabled (off by default), set `sessionFromStep` to the zero-based index of an earlier `observe.start`. This example reads the new session without refreshing windows, then releases it. Use the workflow's `idempotencyKey` for retries. Omit `requestKey` on the referenced start and `arguments.sessionId` on the consuming steps.

```json
{
  "evidenceLevel": "standard",
  "steps": [
    {"tool": "observe.start", "arguments": {"includeWindowSummary": false}},
    {"tool": "observe.snapshot", "sessionFromStep": 0, "arguments": {"cachedOnly": true}},
    {"tool": "observe.events", "sessionFromStep": 0, "arguments": {"cachedOnly": true}},
    {"tool": "observe.stop", "sessionFromStep": 0, "alwaysRun": true}
  ]
}
```

Only `observe.stop` with `sessionFromStep` accepts the boolean `alwaysRun` (default `false`). Setting it to `true` changes the `planId`. With `dryRun: true`, `data.sessionBindings` shows all session references and `data.alwaysRunStops` maps marked stops to their starts (`{"3":0}` here).

After a failure, only pending marked stops whose starts succeeded in this run are attempted, once each. The original failure stands. If step 1 fails here, step 2 is skipped and step 3 still runs: `stepsRun` is 3. `evidence.stepReceipts` keeps the original indices and read cursors (`eventCursor` or `nextCursor`), not the full event list.

When a step reads an existing session, use `arguments.sessionId` instead of `sessionFromStep`. The same cursors are available in `evidence.stepReceipts` at both summary and standard levels. For `observe.events`, pass `nextCursor` as the next `cursor`. If `missedEvents` is positive, refresh the snapshot before relying on incremental changes.

Check `observationStops` by stop index in `data` on success, `evidence` on failure, the audit `summary`, or `evidence.priorFailure` on a refused retry. Each attempted marked stop records `afterFailure` and its outcome. If release is unconfirmed, check `releasedBuffers` and, when present, `nativeHandlerRemovalAcknowledged`. Retry only `observe.stop` with `observationSessionIds[source]` from the start index. A failed start’s `observationCleanupSessionId` requires separate cleanup. Idempotent replay never reopens sessions or repeats stops.

Preflight checks the steps after recovery patches, before any step runs. Do not combine `cachedOnly: true` with `refresh: true` or `includeFrameDiff: true`. A frame comparison using `sessionFromStep` requires a `windowHandleHash` on the snapshot or its referenced start (including `hints.windowHandleHash`), or `windowFromStep` on the start. Only frame comparisons allow `background_wake`.

### Select one window before starting

Use `windowFromStep` instead of a literal window hash to scope frames, UIA waits and target resolution. Replace `42` and `Report` with the process ID and title fragment of your window. The source `window.list` can use `titleExact` alone or instead of `titleContains` alongside `processId` or `className`. To reuse the workflow after a restart, replace `"processId":42` with `"processName":"notepad"` using the name of your app.

```json
{
  "steps": [
    {"tool":"window.list","arguments":{"processId":42,"titleContains":"Report"}},
    {"tool":"observe.start","windowFromStep":0,"arguments":{"includeWindowSummary":false}},
    {"tool":"target.resolve","sessionFromStep":1,"arguments":{"kind":"uia","query":{"name":"Save","controlType":"Button"}}},
    {"tool":"observe.stop","sessionFromStep":1}
  ]
}
```

With `dryRun: true` and `evidenceLevel: "standard"`, `data.windowBindings` shows `{"1":0}` without looking up windows. Execution requires exactly one confirmed match. Zero matches, multiple matches or an incomplete search stop the workflow at `window.list`, even with `limit: 1`. Check `windowsCount`, `windowBindingSatisfied` and `result.evidence` in the list step receipt. Omit `requestKey` and all explicit window hashes on the start and its bound consumers. The match describes the window at lookup time only.

If the window may open later, replace the first step with this wait. The session uses the window found by the wait, without a second list request:

```json
{"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleContains":"Report"},"timeoutMs":10000}}
```

An unbound `window_present` needs only one definite hit. With `windowFromStep`, an ambiguous or incomplete result stops the workflow at the wait; it does not keep polling for uniqueness. Check `windowBindingSatisfied` and `result.evidence.searchComplete` in the wait receipt. Only a complete search reports `result.evidence.windowMatchCount`.

### List controls in a discovered window

Use `windowFromStep` on `target.list` to discover the window and its controls in one `workflow.run` call. This preview does not search; replace the process name and set `dryRun` to `false` to execute.

```json
{
  "dryRun":true,
  "evidenceLevel":"standard",
  "steps":[
    {"tool":"window.list","arguments":{"processName":"Editor"}},
    {"tool":"target.list","windowFromStep":0,"arguments":{"controlType":"Button","limit":10}}
  ]
}
```

The source must find exactly one window in a complete search; a filtered `window_present` wait can also supply it. Omit explicit window hashes, `targetId` and session bindings on the list step. Fresh successful standard/debug responses return `data.controlLists["1"]` with `windowHandleHash`, `controls`, `count`, pagination and completeness fields. Use a row's `runtimeIdHash` and that window hash with `target.resolve(kind="uia")`. Rows are live samples, not cached targets; check each page's `searchComplete` and `truncated`. Use a new discovery request for another page.

Summary responses and step receipts omit rows. Receipts retain page metadata under `controlList`. Audit and the idempotency cache never retain rows. Replay does not enumerate again and returns only historical `controlListSummaries` with `controlsOmitted=true`, not `controlLists`; its offsets are historical. If the first reply is lost, use a new read-only request to obtain current rows. A failed workflow does not return earlier lists. No input, focus, selection, value read or fallback is added.

### Read text from a discovered window

Set `windowFromStep` on `ocr.read` to read the window found in the same workflow. Replace the process filter; this preview does not capture a frame. Set `dryRun:false` to read.

```json
{"dryRun":true,"evidenceLevel":"standard","steps":[
  {"tool":"window.list","arguments":{"processName":"Editor"}},
  {"tool":"ocr.read","windowFromStep":0,"arguments":{"granularity":"line","limit":10}}
]}
```

The source must be a filtered first-page `window.list` or a `window_present` wait, complete with exactly one match. Omit explicit window hashes, target IDs and session bindings on the OCR step. Fresh successful standard/debug responses return the direct OCR page in `data.ocrReads["1"]`, including `lines` or `words`, coordinates and pagination. Add `region` to crop before recognition or use `granularity:"word"` to read words. Each new page request captures again; it is not a stable snapshot.

Summary responses omit recognized text. Step receipts retain only `ocrRead` metadata with `textOmitted=true`; audit and the idempotency cache never retain the text. Replay returns historical `ocrReadSummaries` with `textOmitted=true`, not `ocrReads`, without capturing again. After a lost reply, issue a new read-only request for current text. Failed workflows do not return earlier OCR pages. This adds no input, focus changes, wake, screenshot files or cached targets. Actual OCR still requires a usable frame and an available Windows OCR language.

### Find a control without starting a session

To locate Save once, use this two-step `workflow.run` plan. Replace the process name and automation ID. The preview shows `windowBindings: {"1":0}`. Set `dryRun` to `false` to resolve the control. On success, pass `data.targetIds["1"]` to `target.preview` in the same server process.

```json
{
  "dryRun":true,
  "steps":[
    {"tool":"window.list","arguments":{"processName":"Editor"}},
    {"tool":"target.resolve","windowFromStep":0,"arguments":{"kind":"uia","query":{"automationId":"save"}}}
  ]
}
```

Step 0 must find exactly one window in a complete search. You can also use `observe.waitFor` with `window_present` as the source. A directly bound `target.resolve` accepts non-DOM targets only. Omit `sessionFromStep`, `sessionId` and both window hashes.

### Wait for a control without starting a session

Use this `workflow.run` preview to check that the second step will poll the window found by the first. Replace the process ID, title and automation ID, then set `dryRun` to `false` to wait for Save to become enabled.

```json
{
  "dryRun": true, "evidenceLevel": "standard",
  "steps": [
    {"tool":"observe.waitFor","arguments":{"condition":"window_present","query":{"processId":42,"titleExact":"Report"}}},
    {"tool":"observe.waitFor","windowFromStep":0,"arguments":{"condition":"uia_enabled","query":{"automationId":"save"}}}
  ]
}
```

The source must be a filtered `window.list` starting at offset zero or a `window_present` wait. Only a complete search with one match advances. The bound `observe.waitFor` accepts UIA, text, image and `frame_changed` conditions. Omit `windowHandleHash` (including in `query`), `sessionId` and `sessionFromStep`. For native event notifications, use the session workflow above.

### Capture the matching window

For a single screenshot, bind `screenshot.capture` directly to the list or wait above. No observation session is needed. Omit `targetId` and `windowHandleHash` on the capture, including in recovery patches.

```json
{
  "dryRun": true,
  "evidenceLevel": "standard",
  "steps": [
    {"tool":"window.list","arguments":{"processId":42,"titleExact":"Report"}},
    {"tool":"screenshot.capture","windowFromStep":0}
  ]
}
```

Replace the filters and set `dryRun` to `false` to save a PNG. The workflow returns a file receipt, not an inline image. Check `data.savedScreenshots["1"].fileName`, `captureReliable` and `pngPlaceholder`. The default `report_only` leaves a minimized window minimized and can save a placeholder instead of a frame.

### Wait for a control in the session window

Replace `<windowHandleHash>` with a value from `window.list` and adjust the button name. A bound wait reuses the UIA subscription. Signals trigger a fresh read without consuming events. If the subscription fails, the workflow stops instead of switching to polling.

```json
{
  "steps": [
    {"tool":"observe.start","arguments":{"includeUiaEvents":true,"windowHandleHash":"<windowHandleHash>","includeWindowSummary":false}},
    {"tool":"observe.waitFor","sessionFromStep":0,"arguments":{"condition":"uia_present","query":{"name":"Save","controlType":"Button"},"timeoutMs":5000}},
    {"tool":"observe.stop","sessionFromStep":0,"alwaysRun":true}
  ]
}
```

Only `uia_present`, `uia_absent`, `uia_toggle_state`, `uia_expansion_state`, `uia_range_value`, `uia_value_equals`, `uia_enabled`, `uia_disabled`, `uia_onscreen`, `uia_offscreen`, `uia_selected` and `uia_unselected` support this binding. Omit the window hash on the wait or match the start window. Set `eventFallbackMs` at least as high as `intervalMs`. If the wait fails, `alwaysRun: true` still attempts to stop the session. Check `evidence.observationStops` for the outcome.

If Save is visible before it becomes available, replace the wait step’s `condition` with `uia_enabled`. Use `uia_disabled` for the reverse. Both require a window (or native session) and a control selector such as `automationId` or `nameExact`. Without a session, `observe.waitFor` polls the window. A missing control keeps the wait pending; an unreadable property fails the wait. Inspect `evidence.isEnabled` and `evidence.enabledObservation`. A match confirms the sampled state only, not a click or a successful save.

After scrolling a form, use `uia_onscreen` to wait for the same selector to report `IsOffscreen=false`, or `uia_offscreen` for `true`. Both use the same scope and selector rules as `uia_enabled`. Inspect `evidence.isOffscreen` and `evidence.offscreenObservation`. Neither wait scrolls the control into view. A missing control stays pending, and an onscreen reading does not guarantee an unobstructed or clickable control.

### Resolve a target in the same window

After a successful three-step workflow, pass `summary.targetIds["1"]` (`data.targetIds["1"]` in standard mode) to `target.preview` in the same server process. This uses the target found by the wait without another search. Waits without a target, such as `uia_absent`, have no entry.

For `uia_present` and `uia_absent` with an explicit or session window, the first read pins the window handle, thread and process. Each search checks them before and after the read. Losing the original window ends the wait without confirming either condition. Check `uiaStateIdentityMatched` and `uiaStateIdentityPhase` in standard evidence.

To locate the button again, insert this step between the wait and stop. For resolution alone, replace the wait with this step and omit `includeUiaEvents` on start.

```json
{"tool":"target.resolve","sessionFromStep":0,"arguments":{"kind":"uia","query":{"name":"Save","controlType":"Button"}}}
```

Scope the start with `windowHandleHash`, `hints.windowHandleHash` or `windowFromStep`. Omit the window hash on the resolution step or use the same value. DOM targets do not support this binding.

In the four-step example, index `"1"` identifies the wait and `"2"` the new resolution. Stopping observation does not clear the target cache. Replay returns historical IDs.

Preview reads the cache only (`cacheOnly: true`, `liveReadAttempted: false`). `cacheAgeMs` measures milliseconds since the current entry was stored. Replacing the entry under the same ID resets the age; reading it does not. Even 0 does not prove the UI is unchanged. A post-action preview in `automation.step` can still show pre-action coordinates. Resolve again for current control properties or use `observe.waitFor` to check state.

## Check a window or control after an action

Set `verify.expected` on `automation.step` to wait for a visible top-level window to match (`window_present`) or for no matching window to remain (`window_absent`). Supply at least one of `titleExact`, `titleContains`, `className`, `processName`, `processId`, `windowHandleHash` inside `query`. All supplied fields must match. As in `window.list`, use at most one title filter.

```json
{
  "verify": {
    "expected": {
      "condition": "window_present",
      "query": { "titleExact": "Save As", "className": "#32770" },
      "timeoutMs": 3000
    }
  }
}
```

To wait for a control, set `verify.expected` as shown below. Replace the hash with the value from `window.list`. The query selects the window and control independently of `resolve`.

```json
{
  "condition": "uia_enabled",
  "query": { "windowHandleHash": "<windowHandleHash>", "automationId": "Save" }
}
```

Use `uia_present` to wait for a matching control or `uia_absent` to wait until a complete search finds no match. Losing the window or failing to read the tree does not confirm absence. For example, use `uia_absent` with the progress indicator's `automationId` to wait for it to disappear.

Use `uia_disabled` for a disabled control, or `uia_toggle_state` with `expectedToggleState` set to `on`, `off` or `indeterminate`. `uia_onscreen`, `uia_offscreen`, `uia_selected`, `uia_unselected` and `uia_expansion_state` also work here; expansion requires `expectedExpansionState`. `uia_range_value` accepts the numeric bounds described above; `uia_value_equals` requires `expectedValue` as described above. All UIA conditions in `verify.expected` require `query.windowHandleHash` and a control selector. These checks poll without a session, input, capture or wake. A missing control does not count as disabled.

The wait uses one of the four steps, after the action and optional preview, before an optional screenshot. A timeout stops the screenshot. Check `evidence.conditionResult` and `actionResult` separately. `conditionVerified: true` confirms what was observed, not which action caused it. Replay returns the historical result. If the action may have run, retry only `observe.waitFor` with the same condition arguments.

### Wait for a selected tab or list item

Use `observe.waitFor` with `condition: "uia_selected"` or `"uia_unselected"` to read a control’s current selection state without selecting it. For example:

```json
{"condition":"uia_selected","windowHandleHash":"<windowHandleHash>","query":{"automationId":"DetailsTab"},"timeoutMs":3000,"evidenceLevel":"standard"}
```

Both conditions require a window scope and a control selector. They match a fresh boolean `SelectionItem.IsSelected` value, not a cached target. Unsupported, missing or non-boolean properties fail immediately; they do not count as unselected. A missing control can keep waiting but cannot satisfy either state. `selectedObservation` retains read diagnostics. Matching sets `conditionVerified=true`, not action verification or proof of cause; there is no input, wake or screenshot. An existing native session can use its normal signals and periodic rechecks; no selection event subscription is added.

The same conditions work in `automation.step.verify.expected` with `query.windowHandleHash`, and in workflow waits using existing window/session bindings. Automation replay returns the historical result without rereading.

## Recover a lost automation.step reply

Set `recordAudit: true` and a unique, non-sensitive `idempotencyKey` (up to 256 characters after trimming) on the original call. By default the step writes no audit record. Execution, including a preview or a failed resolution, can write one local record. Dry runs, preflight rejections and replays write none. Check `evidence.auditRecorded` and `auditId`; a replay can reference the original via `evidence.sourceAuditId`.

With `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1`, call `audit.query` in the same runtime directory, even after restart:

```json
{"action":"automation.step","idempotencyKey":"preview-42","includeSummary":true,"evidenceLevel":"standard"}
```

Check `summary.failedStep`, `actionDispatched` (null means unknown) and `windowEffectPossible` (window wake or state change). The record excludes target and action payloads. It does not restore the in-memory replay cache. A missing record or a failed audit write does not mean it is safe to repeat the action.

To review a specific hour with `audit.query`, include the start (`since`) and exclude the end (`before`). Both bounds are optional.

```json
{"since":"2026-05-30T09:00:00+08:00","before":"2026-05-30T10:00:00+08:00","evidenceLevel":"standard"}
```

Keep the same bounds and pass `nextCursor` as `cursor` while `scanTruncated=true`, even on empty pages. Workflow preflight checks the time interval and cursor syntax. The cursor is checked against the log only when the query runs.

## Read clipboard text

By default, `clipboard.get` returns only metadata. Check `summary.clipboard.textAvailable` first: false means Windows offers no Unicode text format; true with `length=0` means the text is empty. Other formats may still be present.

For text, pass `{"includeText":true,"maxChars":2000,"evidenceLevel":"standard"}` and read `data.clipboard.text`. The full length (`length`), limit (`maxChars`) and returned length (`returnedLength`) count UTF-16 code units. A prefix never splits a surrogate pair: with a limit of 2, `A😀B` returns `A`, `returnedLength=1` and `truncated=true`. This flag describes the read limit only. The default summary may further shorten text to a `textPreview`.

`summary.clipboard.sequenceNumber` is a nonzero 32-bit precondition value, or `null` when unavailable. It is sampled after reading/rendering text while the clipboard is still open. When clipboard writing is explicitly enabled, pass that value as `clipboard.set.expectedSequenceNumber`, alongside `text`. A changed or unknown sequence rejects the write before clearing the clipboard (`sequenceMatched=false`, `clipboardEmptied=false`, `wroteText=false`, `dispatched=false`). Re-read and confirm the current clipboard before choosing a new expectation; never silently refresh it and retry. Omitting the field keeps unconditional replacement.

This is a single pre-write version check, not a lasting lock or content comparison. Sequence numbers can wrap, delayed rendering can defer an increment, and another application can change the clipboard after the call. A successful guarded write returns `expectedSequenceNumber`, `observedSequenceNumber` and `sequenceMatched=true`; the observed value describes the check **before** replacement, not a token for another write.

After taking a known nonzero baseline from `clipboard.get`, run your explicitly authorized Copy action and wait with `observe.waitFor({"condition":"clipboard_changed","sinceSequenceNumber":123,"timeoutMs":3000,"intervalMs":100})`. Use the actual baseline, not the example value. The wait samples only the sequence: it never opens the clipboard, reads/renders text, copies, writes or clears. A different nonzero sample before the deadline returns `conditionVerified=true`, `sinceSequenceNumber`, `observedSequenceNumber` and `attempts`; zero/unavailable fails and unchanged state times out. No query, window/session scope, other expectation or visual option is accepted; other conditions reject `sinceSequenceNumber`.

A version change does not prove the source application, Copy success or text availability. Read explicitly with `clipboard.get` afterwards and inspect its status; version wrap and delayed rendering still apply. Workflow same-key replay does not sample again and cannot confirm current clipboard state; use a new key for a new observation. `automation.step.verify.expected` does not support clipboard waits.

## Send an explicitly authorized keyboard shortcut

For foreground system input, use `action.interact` with `{"action":"hotkey","executionMode":"intrusive","combo":"Ctrl+Shift+S","windowHandleHash":"<windowHandleHash>"}`. The existing acknowledgement, reason and an `expectedImpact` containing `keyboardInput` are required. Do not add consent automatically after a refusal. Auto/semantic routes never fall back to system input.

Specify either `combo` or `keys`, not both. Chords contain 2–5 keys: distinct modifier families (Ctrl, Alt, Shift, Win or supported aliases) first, then exactly one supported non-modifier. Keys go down in order and up in reverse. `targetId` is rejected. An optional window hash checks the foreground immediately before dispatch without activating it or verifying control focus; without a hash input goes to the current focus. OEM punctuation depends on the active keyboard layout.

Requested keys and all modifiers are sampled before dispatch; an observed held key stops input. `keyStateSampledCount` and `keysObservedDown` describe non-atomic samples, not complete global-state knowledge; zero can also mean an unavailable desktop. `inputStateVerified` remains false. Partial SendInput insertion fails and attempts one reverse key-up batch for every requested key. Original `inputEventsRequested`/`inputEventsInserted` remain separate from `cleanupInputEventsRequested`/`cleanupInputEventsInserted`, `cleanupDispatchAcknowledged` and `pendingReleaseCount`. Zero insertion skips cleanup. Cleanup acknowledgement does not turn the action into success or prove keys are released. Do not replay automatically; inspect the target and keyboard state first. Even full insertion leaves `verified=false`.

## Manage command descendants

`exec.run` defaults to `processScope=direct_child`; timeout termination applies only to the direct child. Opt into Windows-only `owned_tree` when the command and its descendants must not outlive the call. The process starts suspended, joins a private Job and is resumed only after membership is confirmed. Admission failure does not fall back to unmanaged execution.

```json
{"argv":["cmd.exe","/D","/C","echo ready"],"processScope":"owned_tree","timeoutMs":5000}
```

The direct child's exit ends the command; remaining Job members are terminated even after exit code 0. Timeout or wait failure also triggers cleanup. `treeCleanupCompleted=true` requires both an empty Job (`remainingOwnedProcesses=0`) and confirmed direct-child exit; termination acknowledgement alone is insufficient. Cleanup polls for up to 1500 ms after command completion, so total duration can exceed `timeoutMs`. An unconfirmed cleanup cannot succeed. Timeout and nonzero-exit errors retain precedence and cleanup diagnostics. Summary evidence and audit keep structured cleanup state, not argv or output. Workflow failure after process creation blocks the same cached idempotency key from starting again.

This manages only the call's Job members, not existing applications or processes started through external brokers. It is not a sandbox or an undo operation. Use the default scope for intentional long-lived applications. Building requires Rust 1.100 or newer.

## Runtime controls

- Without requestKey, do not automatically retry observe.start after a lost reply: each successful call creates a separate session and can evict another at capacity. When requestKey is supplied, retry only with the same key and equivalent parameters; the key is scoped to this runtime and remains bound while its session or tracked native cleanup exists. If cleanup is unconfirmed and no retry lease is available, it remains bound until the original TTL expires. It does not survive restart. In tools/list, destructiveHint=true for observe.start, observe.snapshot, observe.events and observe.stop covers changes to sessions and their bounded buffers, including draining native signals.
- observe.events reports missedEvents relative to the requested cursor (default 0), while droppedEvents counts all events evicted from the session buffer. If missedEvents is positive, refresh the snapshot before relying on incremental changes. Resume with nextCursor.
- If a native drain fails, retry observe.events with the original cursor, cachedOnly=true and refresh=false. This reads retained events without draining pending signals. Use standard evidence for raw events and advance only after reading the page.
- To inspect stored windows without taking pending UIA signals, call observe.snapshot with cachedOnly=true and evidenceLevel=standard. Omit refresh and includeFrameDiff or set both to false. Check stalenessMs and windowSummaryComplete before using knownWindows. By default, refresh=false alone still drains native signals.
- `WINDOWS_CONTROL_MCP_PROFILE` defaults to `manual`. Call `capabilities.list` with `{"includeHidden":true}` and look up entries such as `summary.optionalTools["workflow.run"]` for current visibility (`enabled`) and the switch name (`enableEnv`). The call does not enable tools.
- Set WINDOWS_CONTROL_MCP_DOM_CDP_URL for browser DOM targets. System input requires explicit authorization for the intrusive route and is never replayed after failure.
- Treat a DOM targetId as an opaque, runtime-local locator. The page endpoint, page ID, selector, text and role are separate fields, including colons in CSS or labels. DOM script actions look up the current match, not a fixed node. Resolve again after a restart or navigation.
- At resolution, dom.find and DOM target.resolve require all non-empty page filters to match. pageId is exact; pageUrl and pageTitle are case-sensitive substrings. A direct page WebSocket checks only the attached page and never switches tabs. A mismatch returns dom_page_not_found. If Target.getTargetInfo cannot confirm the page, dom_page_info_unavailable indicates that a loopback HTTP endpoint with /json/list may be needed. Neither failure runs the element query. Without filters, the direct connection's placeholder ID (direct) is not a CDP page ID for filtering.
- target.resolve and automation.step.resolve accept an optional sessionId from a live observe.start session. The session must carry an explicit windowHandleHash hint; non-DOM resolution uses it, rejects a conflicting supplied hash before routing or storage, and does not consume events or extend the session TTL. DOM targets reject sessionId. A missing or expired session returns target_not_found, while a session without the window hint returns validation_failed.
- For UIA containers, action.select (value) and isolation.session select (text) require a non-blank, exact name. Two selectable descendants with that name return ambiguous_target. An incomplete search also blocks selection. Resolve the item directly to disambiguate. Direct mode selects that item without searching by name. If the container already expanded, inspect it before proceeding.
- For DOM targets, action.setValue writes only to editable native inputs and textareas. Use action.select for a single-select. Disabled controls also reject action.click. These control restrictions return unsupported_target and dispatched=false. Check domActionBlockedReason for disabled, read_only or unsupported_control.
- For a native input, supply the exact string the browser can retain (e.g. 1234 instead of 1,234 for a number). If the browser would clear or normalize it, action.setValue returns validation_failed, domActionBlockedReason=value_would_change and dispatched=false without changing the field or firing input/change events. This check does not run application validation or verify saving.
- Win32 background typeText sends one carriage return per CRLF, CR or LF without synthesizing Enter key events. Use pressKey for a key action. Unicode windows receive UTF-16 character messages in order, including surrogate pairs. A queue acknowledgement does not verify the text. After a partial send, check the control before continuing.
- For DOM scripts, UIA actions and Win32 background messages, a failure with confirmed or possible dispatch returns error.recoverable=false. Do not repeat the action. Inspect the target and any pending releases. If only verification failed in automation.step, check actionResult.evidence.dispatched and repeat only the observation. A failed screenshot does not undo a click.
- For DOM pointer input without x/y, action.interact checks that the saved center hits the current query match or a descendant before input and each press. Check domHitTestPhase and domHitTestMatched. A failed check stops further input. If dispatched=null, inspect the page without replaying: a move or first click may already have occurred. The check is not atomic and does not prove node identity. Explicit x/y are viewport coordinates without this check.
- For action.interact with executionMode=intrusive, review the effect before providing acknowledgeIntrusive=true, a reason and an expectedImpact array including "pointerClicked" for click or "keyboardInput" for typeText, pressKey and hotkey. On intrusive_ack_required, do not fill in consent or retry automatically. Review any existing impacts rather than replacing them.
- System keyboard input cannot address an element. Intrusive typeText, pressKey and hotkey in action.interact reject targetId. Use a supported semantic action for a specific control. A windowHandleHash checks the foreground window just before SendInput without activating it. If keyboardForegroundMatched is false (mismatch) or null (unavailable), no keys are sent. A match does not verify control focus or delivery. Checking and sending are not atomic. Without a window hash, input still goes to the current focus.
- In action.interact, intrusive click only supports a left click in screen pixels. For DOM targets, provide explicit screen x and y. Other buttons, client coordinates and implicit DOM bounds return validation_failed before authorization or cursor movement.
- For intrusive click with an explicit or target-bound windowHandleHash, the top-level window at the physical screen point must match before movement and again before button input. If pointerWindowMatched is false (mismatch) or null (unavailable), no click is sent. Check pointerWindowCheckPhase: before_move stops before movement; before_click means the cursor may already have moved. Do not replay automatically. A match does not prove which control received the input; the check and click are not atomic.
- Win32 system input checks the cursor position after movement and skips the click if the sample is missing or differs. This check is not atomic with the click. inputEventsRequested and inputEventsInserted count SendInput events, not characters. Partial dispatch returns dispatched=null. Failed readback can follow a completed action (dispatched=true). Neither proves an application outcome. On either failure, inspect the target and key or button state without repeating the action.
- window.isolation manages virtual desktop placement and does not create an isolated execution plane. The hidden isolation.session tool requires WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION=1; explicit startWorker also requires the exec acknowledgement and a reason. It uses an owned non-input desktop and kill-on-close Job for limited, app-dependent capture and UIA work. It does not switch desktops, provide system input or message fallback, guarantee arbitrary-app support, or form a security boundary. Close owned isolation sessions and stop observation sessions; inspect cleanup evidence and retry observe.stop with the same sessionId when native callback removal is unacknowledged, including after expiry. TTL cleanup is retained separately as ttlCleanup with dispatch acknowledgements and available foreground/cursor observations; it does not replace lastOperation or fabricate a caller request. Subsequent inspect reports cleanupAttempted=false; repeated close does too after successful TTL cleanup. Failed TTL cleanup remains inspectable and explicit close can retry it. A launch rejected by an already sealed session reports cleanupAttempted=false and preserves its original cleanupReason and ttlCleanup; only explicit close retries cleanup.
- For window.isolation with action=move_to_desktop, pass an 8-4-4-4-12 hexadecimal desktopId, optionally in one pair of braces. If the move fails after dispatch or dispatch is uncertain, use action=inspect with the same windowHandleHash to check the current desktop. Do not automatically repeat the move.
- For isolation.session, a missing reply, confirmed or possible dispatch, or a failed capture after waking a window returns error.recoverable=false. Do not replay automatically. Use inspect with sessionId and compare lastOperation.requestId with the failed requestId. For queue expiry, inspect without sessionId and check expiredRequestReceipts. Only requestExpiredBeforeExecution=true confirms expiry before execution; a missing entry proves nothing.
