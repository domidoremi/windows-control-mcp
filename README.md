# Windows Control MCP

Languages: [English](./README.md) | [简体中文](./README.zh-CN.md) | [日本語](./README.ja.md)

Windows Control MCP provides a local stdio MCP server for Windows desktop automation. It runs under the same Windows user account as the MCP client and exposes bounded tools for desktop observation, single-step closed-loop automation, target resolution, UI Automation actions, screenshot capture, optional DOM/CDP resolution, optional Maa integration, controlled local execution, and serial workflows.

The project scope is local automation on trusted Windows desktops. It must not be used as a remote administration service and must not bypass Windows permission boundaries.

## Project Scope

- The MCP server must run locally through stdio.
- The Windows host must run on the same machine as the MCP client.
- The default profile must prioritize observation, metadata, and low-impact action routing.
- Optional providers must extend capability without making the default runtime dependent on DOM/CDP or Maa.
- Machine-specific client configuration must be generated on the target machine.

## Architecture

- `native/go` implements the default local stdio MCP control-plane entrypoint.
- `native/go/internal/core` implements the formal tool catalog, capability gates, result model, provider routing, observation sessions, target cache, `automation.step`, and workflow runtime.
- `native/go/internal/core/maa_provider.go` implements the formal optional Maa mock and Win32 provider boundary that is available from the Go runtime.
- `packages/mcp`, `packages/core`, `packages/agent`, and `packages/maa-provider` remain archived private metadata-only package manifests. They must not keep package source directories, generated outputs, TypeScript configs, package scripts, dependencies, public entrypoints, publish metadata, `main`, `types`, `exports`, or `bin` surfaces.
- Windows window, screenshot, clipboard, pointer, keyboard, and UIA provider routes are implemented in Go under `native/go/internal/core`; no external host process is required.
- `native/go/internal/devinstall`, `native/go/internal/devcheck`, and the Go command entrypoints implement installation, rollback, client configuration, and smoke validation.
- MCP clients invoke the resolved Go executable directly with `-C <repo>\native\go run ./cmd/windows-control-mcp-native`; no CMD launcher or client working-directory setting is required.
- Native Go smoke coverage must preserve default tool ordering, metadata, annotations, `structuredContent` parity, response-budget metadata, hidden-tool failure behavior, Go-native window read/foreground/restore probes, Go-native screenshot probes, Go-native clipboard read/write probes, Go-native pointer/keyboard fallback probes, Go-native UIA-compatible resolve/click/scroll/value/select probes, and Go in-process Windows Host diagnostic provider visibility.

### Native Rewrite Status

- `native/go` is the default local Go control-plane path for MCP stdio initialization, tool catalog publication, response shaping, policy gating, `provider.health`, Go-native window read/foreground/restore, Go-native screenshot capture, clipboard read/write probes, Go-native pointer/keyboard fallback, Go-native UIA-compatible target resolution/click/scroll/value/select actions, optional DOM/CDP provider health, optional Maa mock provider health, Go-native Maa Win32 provider health/window-region/capture/click/scroll routes, `automation.step` dry-run, observe-only preview execution, UIA low-impact action execution, configured DOM target resolution/action/capture routes, Maa mock target resolution/action/capture routes, expected verification, screenshot verification, and `workflow.run` dry-run/execution planning.
- Native Go `automation.step` execution accepts preview plans, Go Win32/Provider screenshot verification, Go-native UIA click/scroll/setValue/select routes, configured DOM/CDP click, scroll, setValue, select, and screenshot capture routes, Maa mock click/scroll routes when `WINDOWS_CONTROL_MCP_MAA_MOCK=1`, and Go-native Maa Win32 window-region/capture/click/scroll routes. Provider routes that are not ported, including Maa OCR/template semantic adapters and Maa pipeline real execution, must still return explicit native boundary failures.
- Current local acceptance evidence is `go test ./...`, `corepack pnpm smoke:native-go`, and `corepack pnpm check:all`.
- Hidden window focus/restore actions and hidden pointer/keyboard intrusive actions are ported through the Go Win32 provider and remain gated by automation profile or explicit env plus acknowledgement evidence. UIA-compatible target resolution, HWND-backed Button `action.click`, HWND-backed `action.scroll`, HWND-backed `action.setValue`, and HWND-backed `action.select` are ported through the Go Win32 provider. DOM/CDP provider actions are ported for configured `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` plus `WINDOWS_CONTROL_MCP_CDP_ENDPOINT`; Maa mock text/image/window-region resolution, mock click/scroll/capture, and `maa.run` pipeline scan/dry-run/mock execution are ported for `WINDOWS_CONTROL_MCP_MAA_MOCK=1`; Maa Win32 window-region resolution, `PrintWindow` background capture, and `PostMessageW` click/scroll are ported through the Go Win32 provider. Maa OCR/template semantic adapters and Maa pipeline real task execution must return explicit native boundary failures from Go until their providers are ported and validated. Generic `not-ported` catalog fallthrough is not an accepted state.
- Window metadata, window foreground/restore, screenshot capture, pointer/keyboard fallback, clipboard read/write operations, UIA-compatible target resolution, UIA Button click operations, UIA HWND scroll operations, UIA HWND value operations, and UIA HWND selection operations are served by the Go Win32 provider. No non-Go host compatibility surface remains in the runtime path.

## Capability Boundary

- Default `tools/list` must expose bounded read, observe, `automation.step`, target preview, low-impact action routing, screenshot, window read, and clipboard read tools.
- `automation.step` must remain the only default high-level closed-loop tool. It resolves one target, runs one optional preview/click/scroll/setValue/select action, runs optional preview or screenshot verification, and returns bounded step summaries.
- `capabilities.list` must return a compact `policyManifest` with the active automation profile, public/visible/hidden tool counts, response-control and plan-identity contract, audit-required tools, explicit env-only tools, profile gate previews, and current profile gate state without expanding the default tool surface.
- Top-level `policyManifest.hiddenToolScope` must be `profile-gateable-hidden-tools`; `hiddenToolCount` and `hiddenToolsPreview` must not include explicit env-only tools.
- Profile gate manifests must set `profileGateToolScope=profile-gateable-hidden-tools` and expose excluded explicit env-only tools. `allHiddenTools` applies only to profile-gateable hidden tools.
- Hidden tools must remain unavailable until their capability gate or an automation profile enables them.
- Hidden tools include Go-native clipboard write, Go-native window foreground/restore fallback, Go-native pointer fallback, Go-native keyboard fallback, argv-only command execution, admin request records, Maa pipelines, DOM lookup, optional semantic actions, and serial workflows. Compact audit query remains explicit env-gated surface and must not be enabled by automation profiles alone.
- Windows host status evidence must use `windowsStatus` values `available`, `unsupported`, `unavailable`, `permission_denied`, `host_unreachable`, and `timeout`. Tool error code `permission_boundary` remains the failure code for Windows permission rejections.
- Automation profiles are `desktop-auto`, `input-auto`, `system-auto`, and `dev-auto`.
- Legacy `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` and `WINDOWS_CONTROL_MCP_PROFILE=full-auto` map to `dev-auto`.
- Automation profiles record `automationProfile` and `trustedFullAuto=true` for profile-waived acknowledgement.
- The MCP adapter must not auto-start the HTTP agent. Agent lifecycle must use explicit `start:agent`, `status:agent`, and `stop:agent` commands.

## Default Behavior

- Client configuration sets only the automation profile by default; the Go stdio runtime uses in-process Windows providers.
- Runtime artifacts default to `%LOCALAPPDATA%\WindowsControlMcp`.
- Screenshot capture is throttled with a minimum 1000 ms interval.
- Screenshot capture requires `targetId` or `windowHandleHash`; untargeted desktop screenshots are rejected.
- Browser targets must use DOM/CDP content capture when available. DOM/CDP page selection must be unique; when multiple pages are exposed, callers must pass `pageId`, `pageUrl`, or `pageTitle`. Stale DOM targets must return `stale_target` instead of falling back to another page.
- Window handles returned to clients are redacted or hashed.
- Clipboard read defaults to metadata-only output. It may return text only when `includeText=true`, and clipboard text must not be logged as evidence.
- DOM/CDP and Maa providers are optional. `desktop-auto`, `input-auto`, `system-auto`, and `dev-auto` enable DOM lookup and Maa low-impact action routing without exposing system execution unless the selected profile allows it.
- UIA targets resolved without `windowHandleHash` must expose `targetScope=foreground-or-root` and `captureReliable=false`. Reliable window evidence requires an explicit `windowHandleHash`.
- `target.preview includeScreenshot=true` must return `validation_failed`; screenshot evidence must be requested with `screenshot.capture`.
- Maa mock targets and mock captures must return `captureReliable=false` and `fallbackRequired=true`. Native Maa Win32 background capture may return `captureReliable=true` only when the native capture succeeds.

## Input and Output Contract

- MCP input is accepted through tool arguments and environment variables.
- Local command execution accepts argv-only input and must not execute shell strings.
- MCP tool arguments accept `evidenceLevel` with `summary`, `standard`, or `debug`, plus optional `maxOutputTokens` as a client output budget hint.
- `summary` is the default MCP response level and returns bounded summaries plus compact evidence without bulky `data`.
- Every response produced by `applyEvidenceLevel` must include `outputBudget` with `evidenceLevel`, `payloadBytes`, `estimatedTokens`, `estimateMethod=utf8-json-bytes-div-4`, `dataIncluded`, `summaryBytes`, `evidenceBytes`, `dataBytes`, `errorBytes`, `warningBytes`, `warningCount`, `status`, `recommendedEvidenceLevel`, `canReduceEvidenceLevel`, and `minimumEvidenceLevelReached`. `payloadBytes` must estimate the returned JSON before adding `outputBudget`; `estimatedTokens` must be `ceil(payloadBytes / 4)`. When `maxOutputTokens` is supplied, `outputBudget` must include `requestedMaxTokens` and set `status=within-budget` or `status=over-budget`; otherwise it must set `status=not-requested`. Over-budget responses must set `canReduceEvidenceLevel=true` only when a lower evidence level can be selected. Over-budget `summary` responses must set `minimumEvidenceLevelReached=true`. Budget hints must not truncate or remove evidence. Callers must use this metadata for evidence-level escalation decisions instead of requesting `debug` by default.
- Top-level `summary` scalar strings, including name, version, limit scope, route, window state, capture method, action preflight state, and verification status, must preserve short values and convert long values to `Length` and `Preview` fields.
- `summary` returns compact `verification` status, `verificationCheckCount`, `verificationFailedCount`, `verificationFailedCheckNameCount`, bounded `verificationFailedCheckNamesPreview`, and at most 4 `verificationChecks`; `standard` and `debug` preserve complete verification details.
- `summary.verificationChecks` must preserve short check names, convert long check names to `nameLength` and `namePreview`, preserve short scalar values, truncate long strings to `{ type, length, preview }`, summarize arrays by type and length, and summarize objects as `{ type, keyCount, keysPreview }` with bounded key preview items.
- `summary.verification` status and nested provider fields, plus `summary.pipeline` mode and execution state, must preserve short values and convert long values to `Length` and `Preview` fields.
- String preview fields in `summary` and `summary.evidence`, including string lists and string fields inside object previews, must cap both item count and item length. Each string preview item must be at most 80 characters.
- Scalar allowlists in `summary` and `summary.evidence` must copy only number, boolean, and null values. Object, array, and string values must use explicit summary functions or be omitted.
- Nested verification `artifactRef` fields and `summary.execution.cwd` must preserve short values and convert long values to `Length` and `Preview` fields.
- `summary` returns compact `stepSummary` for automation steps and must not return full `stepResults` or `plannedStepResults`; `standard` and `debug` preserve complete step details.
- `summary` returns compact `targetSummary` and `actionSummary` for `automation.step` and must not return full `resolvedTarget` or `actionResult`; `standard` and `debug` preserve complete target and action details.
- Target, action, window, and provider preview object string fields must preserve short values and convert long values to `Length` and `Preview` fields.
- `summary.windowsPreview` must contain at most 5 entries and only stable window fields: `processId`, `processName`, `titleLength`, `titlePreview`, `handleHash`, `windowState`, `minimized`, `maximized`, and `visible`; full window titles must remain in `standard` and `debug`.
- `summary` responses must expose top-level `warningCount` and at most 4 top-level `warnings`; provider arrays must expose `providerCount` and at most 4 `providersPreview` entries. Provider summaries must expose `warningCount` and at most 4 `warningsPreview` entries, not full provider warning arrays. `provider.health` summary data must include provider status counts, bounded `issueProvidersPreview`, bounded `providerActionHintsPreview`, and bounded `unknownRequestedProvidersPreview`; `standard` and `debug` preserve full provider arrays, full provider action hints, and full unknown requested provider arrays.
- `summary.execution` must expose `argvCount` and at most 4 `argvPreview` entries, not the full `argv` array or stdout/stderr text.
- `summary.pipeline` must expose `blockedActionCount`, at most 4 `blockedActionsPreview` entries, and `executionState`; blocked action preview `path`, `type`, and `reason` fields must preserve short values and convert long values to `Length` and `Preview` fields. It must not return full `blockedActions` or nested `execution` details.
- `summary.bounds` must contain only `left`, `top`, `width`, and `height`. `summary.budget` and `summary.evidence.budget` must contain only stable budget scalar fields: `maxSteps`, `maxScreenshots`, `plannedSteps`, `plannedScreenshots`, `screenshotAllowed`, and `screenshotRequested`.
- `summary` must summarize catalog arrays with count and preview fields for `tools`, `defaultTools`, `visibleTools`, and `hiddenTools`; capability arrays must return `capabilityCount` and bounded `capabilityPreview`, not full capability records. Capability preview string fields must preserve short values and convert long values to `Length` and `Preview` fields.
- `summary` must expose free-form automation `goal` text as `goalLength` and `goalPreview`, not the full `goal` value.
- `summary.evidence` must expose free-form call `reason` text as `reasonLength` and `reasonPreview`, not the full `reason` value. Enumerated `auditSummary.reason` and `recoverySummary.reason` values remain unchanged.
- `summary.evidence` runtime scalar strings, including automation profile, policy, environment key, impact, capture method, window state, mode, route, direction, preflight state, verification status, failed trace id, and provider fields, must preserve short values and convert long values to `Length` and `Preview` fields. Runtime side-effect booleans, including `pointerMoved`, `pointerClicked`, and `foregroundChanged`, must be preserved.
- Screenshot throttle failures must expose `minIntervalMs`, `elapsedMs`, and computed `retryAfterMs` in `summary.evidence` so callers can wait without inspecting full evidence.
- `summary.error` must preserve `code` and `recoverable`; `capability`, `provider`, `message`, and `nextAction` must preserve short values and convert long values to `Length` and `Preview` fields. `standard` and `debug` preserve complete error text.
- Nested `planSummary`, `auditSummary`, `recoverySummary`, `executionSummary`, and `policyClassification` objects in `summary` and `summary.evidence` must use an allowlist of stable scalar fields. Unknown fields, nested objects, and non-approved arrays must not be returned by `summary`.
- `summary` and `summary.evidence` must preserve short identifier/reference strings and must convert long identifier/reference strings to `Length` and `Preview` fields. This applies to `sessionId`, `artifactRef`, `planId`, `previousPlanId`, `expectedPlanId`, `idempotencyKey`, `auditId`, `sourceAuditId`, and `targetId`, including nested `targetSummary.targetId` and `actionSummary.targetId`.
- `summary.evidence` must expose required automation profile lists as `requiredProfilesCount` and bounded `requiredProfilesPreview`, required impact lists as `requiredImpactCount` and bounded `requiredImpactPreview`, and expected impact lists as `expectedImpactCount` and bounded `expectedImpactPreview`, not full `requiredProfiles`, `requiredImpact`, or `expectedImpact` arrays.
- `summary.evidence` must expose Maa blocked action evidence as `blockedActionCount` and at most 4 `blockedActionsPreview` entries. Blocked action preview `path`, `type`, and `reason` fields must preserve short values and convert long values to `Length` and `Preview` fields; full `blockedActions` arrays must remain in `standard` and `debug`.
- `summary` and `summary.evidence` must expose side-effect lists as `sideEffectCount` and bounded `sideEffectsPreview`; full `sideEffects` arrays, including nested `planSummary.sideEffects` and `policyClassification.sideEffects`, must remain in `standard` and `debug`.
- `summary.evidence` must summarize object-shaped runtime evidence without returning raw selectors or provider payloads. `query` and `providerEvidence` must return `{ type, keyCount, keysPreview }`; `requested` provider lists must return count and bounded preview fields; `guardBounds` and `bounds` must return only `left`, `top`, `width`, and `height`.
- `standard` returns structured `data` and full evidence. `debug` preserves full runtime detail and adds a summary.
- `tools/list` must expose each visible tool with its input schema, stable `outputSchema`, MCP annotations, and `windows-control-mcp/*` metadata for `capability`, `provider`, `risk`, `defaultVisible`, and optional `enableEnv`.
- MCP MCP annotations must mark read and observe tools as `readOnlyHint=true`, `destructiveHint=false`, and `idempotentHint=true`; all other tools must set `destructiveHint=true`.
- `tools/call` must return the bounded JSON `ToolResult` in both text content and `structuredContent`. `structuredContent` must match the parsed text payload so clients can consume either MCP response path without losing output-budget or evidence-level metadata.
- `check:smoke-contract` must keep stdio smoke coverage for `outputSchema`, annotations, `structuredContent` parity, and `validation_failed` error-code evidence.
- `automation.step` accepts `resolve`, optional `action`, optional `verify`, optional `budget`, optional `dryRun`, optional `expectedPlanId`, optional `idempotencyKey`, optional `goal`, and optional `reason`. It returns `planId`, `planAccepted`, `idempotencyKey`, `planSummary`, `planDiff`, `auditSummary`, `recoverySummary`, `executionSummary`, `resolvedTarget`, `actionResult`, `verification`, `verificationStatus`, `verificationChecks`, `stepResults`, `plannedStepResults`, `budget`, `plannedSteps`, `plannedScreenshots`, `auditRequired`, and `policyClassification`.
- `automation.step` must return the stored completed result with `replay=true` when the same `idempotencyKey` is reused with the same current `planId` in the same runtime instance.
- `automation.step` must return `validation_failed` before running internal steps when the same `idempotencyKey` is reused with a different current `planId`.
- `automation.step` replay summary evidence must preserve `sourceAuditId`, `auditSummary.state`, and `recoverySummary.action=use-replay` when the stored completed result has audit provenance.
- `automation.step` idempotency changed-plan summary evidence must preserve `previousPlanId`, `sourceAuditId`, `auditSummary.state`, and `recoverySummary.nextInputPath=idempotencyKey` when the conflicting stored completed result has audit provenance.
- Idempotency replay records must use an internal tool namespace. The same external `idempotencyKey` value may be used by `automation.step` and `workflow.run` without cross-tool replay, plan mismatch, or cache eviction coupling. Replay cache eviction must apply independently per tool namespace with a default maximum of 100 completed records.
- `automation.step dryRun=true` must return the plan, compact `planSummary`, policy classification, side effects, and budget without resolving targets, running actions, capturing screenshots, or writing audit files. Summary evidence must preserve the current `planId`, `stepSummary.plannedTools`, and `recoverySummary.nextInputValue` so callers can submit the accepted step plan without requesting standard evidence.
- `automation.step` with a non-matching `expectedPlanId` must return `validation_failed` before resolving targets or running actions, set `recoverySummary.action=refresh-plan`, and expose `recoverySummary.nextInputPath=expectedPlanId` with the current `planId`. Summary evidence must preserve the current `planId` and `recoverySummary.nextInputValue` so callers can resubmit without requesting standard evidence.
- `automation.step` dry-run, `expectedPlanId` mismatch, and idempotency changed-plan conflict evidence must include compact `planDiff`. `planDiff` status values are `baseline`, `matched`, and `changed`; it must expose `comparison`, `currentPlanId`, `expectedPlanId`, `previousPlanId` when changed, `expectedPlanRefreshRequired`, `idempotencyBindingAffected`, bounded `plannedTools`, bounded `planInputFields`, and `responseControlArgsExcluded`. Idempotency conflicts must set `comparison=idempotencyKey`, `nextInputPath=idempotencyKey`, `nextInputFeasible=false`, and `expectedPlanRefreshRequired=false`. `evidenceLevel` and `maxOutputTokens` must be reported as excluded response-control args and must not participate in plan identity.
- `planSummary` must include `status`, `readyToRun`, `willExecute`, `blockedReason`, and `recommendedAction`. Status values are `ready`, `budget-blocked`, `plan-blocked`, and `replay`; recommended actions are `execute`, `submit-plan`, `adjust-budget`, `refresh-plan`, `change-idempotency-key`, and `use-replay`.
- `planSummary` must include `expectedCheckCount` and bounded `expectedCheckNamesPreview` when `verify.expected` is present. It must not include expected values or full expected check name arrays in the summary.
- `auditSummary` must include `state`, `required`, `willWrite`, `written`, and `reason`. State values are `not-required`, `skipped-dry-run`, `skipped-budget`, `skipped-plan-blocked`, `replay-not-written`, and `written`.
- `auditSummary` must include `outcome` and `auditId` after an audit record is written. Summary evidence must expose `auditSummary` without requiring callers to inspect `auditPath`.
- Successful `automation.step` and `workflow.run` summary evidence must preserve `auditSummary.auditId`, `auditSummary.outcome=success`, `recoverySummary.action=none`, `recoverySummary.nextRetryClass=none`, and `executionSummary.state=completed` when an audit record is written.
- Failed `automation.step` and `workflow.run` summary evidence must preserve `auditSummary.auditId`, `auditSummary.outcome=failure`, `recoverySummary.action`, `recoverySummary.failedStep`, `executionSummary.state=stopped`, `executionSummary.failedStep`, and `executionSummary.errorCode` when a failure audit record is written.
- Replay responses must set `auditSummary.state=replay-not-written`, must not write a new audit record, and must expose `sourceAuditId` when the stored completed record has an audit id.
- Idempotency changed-plan failures must expose `previousPlanId` and must expose `sourceAuditId` when the conflicting stored completed record has an audit id.
- `summary.evidence` must not return full `auditPath`; it must expose `auditPathPresent=true` when a full audit path exists. `standard` and `debug` preserve full audit paths.
- `recoverySummary` must include `status`, `action`, `recoveryState`, `nextTool`, `nextEvidenceLevel`, `retryable`, `reason`, and `nextPlanRequired`. Action values are `none`, `submit-plan`, `use-replay`, `adjust-budget`, `wait-and-retry`, `refresh-plan`, `change-idempotency-key`, `refine-target`, `refine-verification`, and `inspect-step-results`. Automation recovery states must use stable machine labels: `not-needed`, `ready-to-submit`, `use-replay`, `idempotency-conflict`, `inspect-step-results`, `refresh-plan-id`, `refresh-plan`, `adjust-budget`, `adjust-step-budget`, `adjust-screenshot-budget`, `wait-and-retry`, `wait-for-screenshot-throttle`, `provider-health`, `refine-target`, `refine-target-input`, `refine-action-target`, `refine-verification-input`, and `refine-tool-input`. Workflow recovery states must use stable machine labels: `not-needed`, `ready-to-submit`, `use-replay`, `idempotency-conflict`, `inspect-step-results`, `refresh-plan-id`, `invalid-recovery-patch`, `refine-workflow-input`, and `refresh-plan`. `automation.step` recovery summaries must set `nextTool=automation.step` for recommended actions and `null` for `none`; `workflow.run` recovery summaries must set `nextTool=workflow.run` for recommended actions and `null` for `none`; `nextEvidenceLevel` must be `standard` for `inspect-step-results` and `summary` otherwise.
- `recoverySummary` must include `nextInputPath`, `nextInputValue`, and `nextInputFeasible`. Automatically fillable hints must use stable `automation.step` argument paths: `budget.maxSteps`, `budget.maxScreenshots`, and `expectedPlanId`. `idempotencyKey`, `resolve.query`, and `verify.expected` may be marked with `nextInputFeasible=false` when a caller must generate or refine input. Verification failures may expose failed `verify.expected.<check>` paths. Target refinement failures must expose stable kind-specific `nextInputPaths`: DOM `resolve.query.selector`, `resolve.query.text`, `resolve.query.role`; UIA `resolve.query.name`, `resolve.query.automationId`, `resolve.query.controlType`, `resolve.query.className`; Maa text/image `resolve.query.text`, `resolve.query.templateRef`, `resolve.query.templatePath`; window-region `resolve.bounds`, `resolve.query.windowTitle`, `resolve.query.className`; plus `resolve.kind` and `action.type`.
- `recoverySummary` must include `nextRetryClass`, `retryDelayMs`, and `retryBudgetHint`. Retry classes are `none`, `budget-adjustment`, `wait`, `plan-refresh`, `idempotency-refresh`, `input-refinement`, `provider-health`, and `inspect`. Screenshot throttle failures inside `automation.step` must use `action=wait-and-retry`, `nextRetryClass=wait`, a computed `retryDelayMs`, and `retryBudgetHint=screenshot.throttle`. Provider failures must use `nextRetryClass=provider-health` and may expose bounded `nextInputPaths` for target/action refinement.
- Recovery actions must derive a stable default `nextRetryClass`: `adjust-budget=budget-adjustment`, `wait-and-retry=wait`, `submit-plan` and `refresh-plan=plan-refresh`, `change-idempotency-key=idempotency-refresh`, `refine-target` and `refine-verification=input-refinement`, `inspect-step-results=inspect`, and `none` or `use-replay=none`.
- `provider_unavailable` failures must override the default `inspect-step-results` retry class with `nextRetryClass=provider-health`.
- `provider_unavailable` recovery summaries must include `nextDiagnosticTool=provider.health` and `nextDiagnosticEvidenceLevel=summary`. When the failing provider maps to a provider.health filter, they must include `nextDiagnosticInputPath=providers`, `nextDiagnosticInputFeasible=true`, and bounded `nextDiagnosticProvidersPreview`. When exactly one diagnostic provider is available, they must include scalar `nextDiagnosticInputValue` with that provider name. `standard` and `debug` preserve the full `nextDiagnosticProviders` array.
- `recoverySummary` must include `failedStep` when an internal step fails and `failedCheckNameCount` plus bounded `failedCheckNamesPreview` when expected verification fails. It must not include full step data, expected values, or full failed check name arrays.
- `executionSummary` must include `state`, `serial`, `plannedSteps`, `plannedScreenshots`, `stepsRun`, and `stoppedAt`. State values are `dry-run`, `blocked`, `replay`, `completed`, and `stopped`.
- `executionSummary` must include `lastStep` on completed runs and `failedStep`, `failedTraceId`, and `errorCode` on stopped runs. It must not replace `stepResults`; callers must use it as the compact first-read execution state.
- `stepSummary` must include `plannedCount`, `runCount`, `failedCount`, bounded `plannedTools`, bounded `runTools`, optional bounded `lastTool`, and bounded failed step previews with `index`, bounded `tool`, and bounded `errorCode`.
- `targetSummary` must include only stable target routing and eligibility fields: `targetId`, `route`, `confidence`, `stalenessMs`, `actionEligible`, optional reliability fields, and bounded `bounds`.
- `actionSummary` must include only action outcome fields: `type`, `provider`, `route`, `targetId`, optional scroll values, semantic input `valueLength`, reliability fields, pointer/foreground side-effect flags such as `pointerMoved`, `pointerClicked`, and `foregroundChanged`, and bounded `bounds`.
- `automation.step` must reject a non-matching `expectedPlanId` before running internal steps.
- `automation.step` must enforce `budget.maxSteps` before resolving the target. The default `maxSteps` is 4 and the accepted range is 1-4.
- `automation.step` must enforce `budget.maxScreenshots` before resolving the target. The default `maxScreenshots` is 1 and the accepted range is 0-1.
- `verify.expected` must count as one planned internal `automation.verify` step and must be blocked by `budget.maxSteps` like target, action, preview, and screenshot steps.
- `automation.step` must evaluate `verify.expected` against existing resolve, action, preview, and screenshot evidence. Supported checks are `route`, `actionEligible`, `minConfidence`, `maxStalenessMs`, `previewCaptureReliable`, `screenshotCaptureReliable`, `actionType`, `actionProvider`, `pointerMoved`, `pointerClicked`, `foregroundChanged`, and `valueLength`. It returns `verification_failed` before caching `idempotencyKey` when any expected check fails.
- `automation.step` must stop before click, scroll, setValue, or select execution when the resolved target has `actionEligible=false`; it returns `intrusive_fallback_required` with `actionPreflight=actionEligibility`.
- `policyClassification.level` must be `observe-only`, `verification-capture`, or `low-impact-action`. It must include `actionType`, `auditRequired`, side-effect summary fields, and `verificationRequired` in `summary`; `standard` and `debug` must preserve full `sideEffects`.
- Tool output returns structured success data or structured failure data.
- Screenshot output includes reliability fields such as `captureReliable` and `fallbackRequired`.
- Screenshot output must identify the requested target and capture method. Captures that can include occluding windows must not return `captureReliable=true`.
- Provider output records provider status and observable fallback state when a provider is missing, unsupported, blocked, or timed out.

## Failure Behavior

- A hidden tool called without an enabled gate returns `capability_disabled`.
- A gated intrusive, exec, admin, or workflow tool called outside an automation profile without acknowledgement returns `intrusive_ack_required`.
- Preflight `capability_disabled` and `intrusive_ack_required` failures must include compact `planSummary`, `auditSummary`, `recoverySummary`, and `executionSummary` evidence before any tool execution starts. These summaries must set `auditSummary.state=skipped-plan-blocked`, `executionSummary.state=blocked`, and expose the next input path required to enable the capability, submit acknowledgement, or provide a reason. Disabled hidden-tool evidence must expose `explicitEnvOnly`, `profileGateable`, and `profileGateProfiles` so callers do not attempt profile escalation for env-only tools. Disabled hidden-tool `recoverySummary` must expose the same `profileGateProfiles`; summary evidence must return `profileGateProfileCount` and `profileGateProfilesPreview`, not the full array.
- A low-impact action that requires pointer, keyboard, foreground, or restore fallback returns `intrusive_fallback_required`.
- A provider boundary rejection returns `permission_boundary`.
- A visible MCP tool call with arguments that do not match the published `inputSchema` returns structured `validation_failed` before runtime execution, with bounded evidence for `inputPath`, `validationReason`, `expected`, and `actual`.
- An unknown MCP tool call returns structured `validation_failed` with `error.capability=unknown`, `error.recoverable=false`, and a `nextAction` that directs callers to `capabilities.list` or `tools/list`.
- A missing, crashed, timed-out, unsupported, or unconfigured provider returns `provider_unavailable`.
- An uncaught MCP adapter or runtime exception returns structured `internal_error`, reports the exception through `server.onerror`, and must not surface as an unstructured protocol failure.
- A minimized or unreliable screenshot path returns `captureReliable=false` and `fallbackRequired=true`.
- `automation.step` stops at the first failed internal step and records `stoppedAt`, `stepResults`, `failedTraceId`, `actionPreflight` when present, and audit evidence when audit is required.
- `automation.step` stopped failures must include compact `executionSummary` evidence with `state=stopped`, `stepsRun`, `stoppedAt`, `failedStep`, `failedTraceId`, and `errorCode`.
- Failed expected verification records `verificationStatus=failed`, `verificationCheckCount`, `verificationFailedCount`, `verificationFailedCheckNameCount`, bounded `verificationFailedCheckNamesPreview`, bounded `verificationChecks`, and compact audit evidence.
- A missing observation session or stale target cache entry returns `target_not_found` or `stale_target`.
- A budget or throttle violation returns `budget_exceeded`.
- `automation.step` budget failures must include compact `planSummary` evidence so callers can revise plans without inspecting full runtime data.
- `automation.step` budget failures must include compact `auditSummary` evidence with `state=skipped-budget` when an audit would otherwise be required.
- `automation.step` failures must include compact `recoverySummary` evidence so callers can select the next automation action without inspecting full runtime data.
- `automation.step` returns `budget_exceeded` without running internal steps when `plannedSteps` exceeds `budget.maxSteps`.
- `automation.step` returns `budget_exceeded` without running internal steps when `plannedScreenshots` exceeds `budget.maxScreenshots`.

## Risk Control

- Default execution must not move the pointer, focus windows, restore minimized windows, type keyboard input, run local commands, or request elevation.
- `automation.step` must reuse existing target, action, screenshot, and provider gates. It must not add a separate path around low-impact, intrusive, exec, admin, workflow, DOM, Maa, or screenshot controls.
- Automation profiles must be configured only for a trusted local client.
- `desktop-auto` may automate desktop semantic actions and window fallback. `input-auto` additionally allows pointer and keyboard fallback. `system-auto` allows exec, admin request records, workflow, and Maa pipeline tools. `dev-auto` exposes all hidden tools for local development.
- `window.focus` and `window.restore` must use the Go Win32 in-process provider. `window.focus` returns `permission_boundary` when Windows rejects foreground activation. Minimized-window focus returns `intrusive_fallback_required` with `restoreRecommended=true` and `restoreApplied=false`. `window.restore` returns `restoreRecommended`, `restoreApplied`, `foregroundChanged`, and `boundsChanged`.
- `pointer.move` and `pointer.click` must use the Go Win32 in-process provider. They remain intrusive input fallback. Outside automation profiles, `pointer.move` requires `pointerMoved` expected impact and `pointer.click` requires `pointerClicked` expected impact. Both return pointer side-effect evidence with `hostTransport=in-process`.
- `input.type` and `input.key` must use the Go Win32 in-process provider. They remain intrusive input fallback. Outside automation profiles, both require `keyboardInput` expected impact and return keyboard side-effect evidence with `hostTransport=in-process`.
- `target.resolve kind=uia` must use the Go Win32 in-process UIA-compatible resolver and return `provider=windows-go`. It resolves HWND-backed windows and controls by bounded selector fields and returns `captureReliable=true` only when an explicit `windowHandleHash` scopes the query.
- Exec, admin, workflow, and Maa pipeline calls must write audit records under the runtime directory.
- `workflow.run` allowlist includes desktop recovery actions `window.focus` and `window.restore`; their own capability/profile gates and intrusive-impact preflight still apply to the inner step.
- `workflow.run` accepts optional `recoveryPatches` containing up to 8 `{ path, value }` entries. Paths must target `steps.<index>.arguments...`, values must be JSON scalars, and unsupported paths such as `env.*`, `external.*`, `automationProfile`, and provider filters must be rejected before executing any step or writing audit records. Requested, applied, and unapplied patch counts, `recoveryPatchState`, `recoveryPatchComplete`, rejected index, and bounded patch paths must be exposed in `planSummary`, top-level evidence, and returned data when present. `recoveryPatchState` values are `complete`, `partial`, and `rejected`; `partial` means at least one patch was applied before a later patch was rejected, and the workflow remains blocked before step execution and audit writing. Summary evidence for rejected or partial patch sets must preserve `recoveryPatchRejectedIndex` and `recoverySummary.nextInputPath=recoveryPatches` so callers can regenerate the patch set without requesting standard evidence. Generated patch provenance fields such as `sourceStepIndex` and `sourceInputPath`, and `recoveryPatchSourceAuditId`, may link the patch set to the failure audit and inner recovery hint that produced it; this provenance must be exposed in evidence, data, and audit summaries where applicable and must not participate in `planId`, replay, or idempotency binding.
- `workflow.run dryRun=true` must validate the allowlist and profile boundary, return `planId`, compact `planSummary`, `auditSummary`, `recoverySummary`, and `executionSummary`, set `auditSummary.state=skipped-dry-run`, set `recoverySummary.action=submit-plan`, and must not execute steps or write an audit record. Summary evidence must preserve the current `planId`, `stepSummary.plannedTools`, and `recoverySummary.nextInputValue` so callers can submit the accepted plan without requesting standard evidence.
- `workflow.run` allowlist and automation-profile preflight failures must return compact `planSummary`, `auditSummary`, `recoverySummary`, and `executionSummary` before executing any workflow step. Disallowed workflow tools must set `blockedReason=workflowAllowlist` and expose `recoverySummary.nextInputPath=steps.<index>.tool`; system-tool profile mismatches must set `blockedReason=automationProfile`, expose `recoverySummary.nextInputPath=automationProfile`, and require `system-auto` or `dev-auto`; physical-input profile mismatches must set `blockedReason=automationProfile`, expose `recoverySummary.nextInputPath=automationProfile`, expose required profiles `input-auto` and `dev-auto`, and return `recoverySummary.nextInputValue=dev-auto`.
- Workflow plan-blocked summary evidence must expose `failedStepIndex` and bounded `stepTool` when a specific step causes the block.
- `workflow.run` with a non-matching `expectedPlanId` must return `validation_failed` before executing steps, set `auditSummary.state=skipped-plan-blocked`, set `recoverySummary.action=refresh-plan`, and expose `recoverySummary.nextInputPath=expectedPlanId` with the current `planId`. Summary evidence must preserve the current `planId` and `recoverySummary.nextInputValue` so callers can resubmit without requesting standard evidence.
- `workflow.run` dry-run, `expectedPlanId` mismatch, and idempotency changed-plan conflict evidence must include compact `planDiff` with the same response-control exclusion, plan refresh, idempotency impact, planned tool, and plan input field semantics as `automation.step`.
- `workflow.run` with the same `idempotencyKey` and current `planId` must return the stored completed result with `replay=true`, set `auditSummary.state=replay-not-written`, and must not execute steps or write another audit record. Summary evidence for replay responses must preserve `sourceAuditId`, `auditSummary.state`, and `recoverySummary.action=use-replay` so callers can trust the stored outcome without requesting standard evidence. Replays of completed recovery-patch runs must preserve stored patch counts, `recoveryPatchState`, `recoveryPatchComplete`, bounded patch paths, and `recoveryPatchSourceAuditId` even when the replay request omits provenance. Reusing the same `idempotencyKey` with a different current `planId` must return `validation_failed` before executing steps and set `recoverySummary.action=change-idempotency-key`; summary evidence must preserve `previousPlanId`, `sourceAuditId`, `auditSummary.state=skipped-plan-blocked`, and `recoverySummary.nextInputPath=idempotencyKey`. When either the stored record or current request contains recovery patches, the conflict evidence must expose stored `recoveryPatch*` fields and current `currentRecoveryPatch*` fields, including `currentRecoveryPatchState`, `currentRecoveryPatchUnappliedCount`, and `currentRecoveryPatchComplete`, with bounded path previews.
- `workflow.run` must return compact `planSummary`, `auditSummary`, `recoverySummary`, and `executionSummary` evidence after serial execution starts. Started workflow failures must write a failure audit record, set `recoverySummary.action=inspect-step-results`, set `recoverySummary.nextTool=workflow.run`, set `recoverySummary.nextEvidenceLevel=standard`, and expose bounded `stepSummary` in `summary` without returning full `stepResults`. When the failed inner step returns its own `recoverySummary`, workflow failure evidence must expose bounded `innerRecovery*` hints inside the outer `recoverySummary`, including `innerRecoveryState`; inner tool argument input hints must also expose workflow-scoped patch paths as `innerRecoveryWorkflowInputPath` or bounded `innerRecoveryWorkflowInputPathsPreview` using `steps.<index>.arguments...`. When a workflow-scoped patch path exists, `innerRecoveryWorkflowInputFeasible` must mirror whether the value can be filled automatically from the current result; a scalar inner value must be exposed as `innerRecoveryWorkflowInputValue`. When the mapped path and scalar value are auto-fillable, standard/debug evidence must expose `innerRecoveryWorkflowInputPatchReady=true` and `innerRecoveryWorkflowInputPatches`, and summary evidence must expose `innerRecoveryWorkflowInputPatchReady=true` plus bounded `innerRecoveryWorkflowInputPatchesPreview`. Generated patch entries must include bounded provenance fields `sourceStepIndex` and `sourceInputPath`; `workflow.run` recovery patch input validation must continue to execute only `path` and `value`. External configuration inputs such as `env.*`, `external.*`, `automationProfile`, and provider filters must not be mapped to workflow argument patch paths.
- `automation.step` must write a compact audit record when it attempts click, scroll, setValue, select, expected verification, or screenshot verification. Preview-only calls must set `auditRequired=false` and must not write an audit file.
- `automation.step` audit records must include the same `planId`, `planAccepted`, `policyClassification`, `auditSummary`, `recoverySummary`, `executionSummary`, action preflight state, verification status, verification counts, and failed verification check names returned to the caller.
- Admin elevation must be represented as a pending request record; the MCP server must not elevate itself.
- Maa pipeline execution must scan the pipeline before execution and block high-risk or unsupported actions.
- Public repository content must not include local evidence, client config backups, machine-specific paths, secrets, or project-agent instructions.

## Requirements

- Windows 10 or Windows 11.
- Node.js `>=22 <25`.
- Corepack.
- Claude Desktop or another stdio MCP client.

## Installation

```powershell
git clone https://github.com/domidoremi/windows-control-mcp.git
cd windows-control-mcp
corepack enable
corepack pnpm install
corepack pnpm install:dev -- --apply
corepack pnpm check:client-config --strict
corepack pnpm check:codex-config
corepack pnpm check:agent-session
```

The Go installer writes a JSON `mcpServers` client entry for the current machine. It resolves the target machine's Go executable, validates `native/go/cmd/windows-control-mcp-native/main.go` as the native Go stdio entrypoint, writes the resolved executable as `command`, writes `-C <nativeGoDir> run ./cmd/windows-control-mcp-native` as `args`, returns `serverEntry` and `nativeGoDir` evidence in dry-run and apply output, returns `clientTarget` evidence for the `mcpServers` JSON config path, defaults to the Claude Desktop config path, marks custom `--config-path` targets as `custom-mcpServers-json`, and sets `sessionReloadRequired=true` because an already-running AI/agent session must reload its client configuration before the server becomes available there. It enables `desktop-auto` for the local client. Use `--profile input-auto`, `--profile system-auto`, or `--profile dev-auto` to install a broader automation profile. `windows-control-dev install-client` must not write Codex `config.toml`; Codex uses TOML under `[mcp_servers.windows-control-mcp]`.

`check-client-config` runs through the Go `windows-control-dev client-config-check` CLI and returns machine-readable `configStatus`, `issues`, `nextActions`, `clientTarget`, `serverEntry`, `expectedEntry`, and `observedEntry` fields. `clientTarget` returns `client`, `configFormat`, `serverName`, `defaultConfigPath`, `defaultConfigPathKind`, `configPath`, `sessionReloadRequired`, and `currentSessionInspected=false`; it diagnoses the config file target and does not claim that the current running AI/agent session has already loaded the server. The default target is Claude Desktop JSON. `--client codex` targets `$HOME\.codex\config.toml`, reports `client=codex` and `configFormat=codex-toml`, and reads `[mcp_servers.windows-control-mcp]` plus its `.env` table. `check:codex-config` runs that Codex TOML diagnostic for the current machine. `--strict`/`-Strict` exits non-zero when the Go command, native Go entrypoint shape, client config, command, Go module arguments, or automation profile does not match the expected local installation state. Legacy client entries with `WINDOWS_CONTROL_MCP_PROFILE=full-auto` or `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` are normalized to observed `automationProfile=dev-auto` and `trustedFullAuto=true`. `configStatus` values include `configured`, `go-command-unresolved`, `server-missing`, `server-entry-invalid`, `missing-config`, `parse-error`, `missing-entry`, and `entry-invalid`. `go-command-unresolved` records `go_command_unresolved` and returns `fix-go-path`. `server-missing` records `server_missing` and returns `restore-go-entrypoint`. `server-entry-invalid` records `server_entry_invalid` and returns `restore-go-entrypoint` when the native Go `main.go` entrypoint is missing required stdio server markers. `entry-invalid` covers `old_client_source_path`, `command_mismatch`, `server_path_mismatch`, `profile_invalid`, and `profile_mismatch`. Old-path diagnostics expose `clientConfigHasOldOpenClawPath`, `activeFileOldOpenClawPathCount`, and `activeFileOldOpenClawPathLocations`.

`check:agent-session` returns the client-config diagnostic plus current-machine runtime process evidence. It reports `currentSession.sessionReadinessStatus`, `sessionReadinessSummary`, `clientSurfaceVerificationRequired`, `runtimeProcessStatus`, `runtimeProcessCount`, bounded `runtimeProcesses`, `launcherProcessCount`, bounded `launcherProcesses`, `processPreviewLimit`, `runtimeProcessListTruncated`, `launcherProcessListTruncated`, `duplicateRuntimeProcessRisk`, `sessionReloadRequired`, `warningCount`, `warnings`, and `currentSessionToolListInspected=false` when no client-surface evidence is supplied. Duplicate runtime process evidence and missing runtime evidence are warnings by default instead of success blockers; the script can inspect configuration files and OS processes, but it must not claim that the active AI/agent conversation tool list already contains the MCP server. After a client restart, verify the active tool namespace from the client surface. When the caller supplies `--client-tool-list-json <path>`, the script checks caller-supplied tool-list evidence and reports `client-surface-required-tools-observed` or missing-tool diagnostics through `currentSessionToolListRequiredTools`, `currentSessionToolListMissingTools`, `currentSessionToolListNamespaceObserved`, and `client_surface_required_tools_missing`.

Live Windows process evidence must use the Go/Win32 `win32-native-process-snapshot` backend. It must not invoke PowerShell; inaccessible processes retain bounded PID, parent PID, and executable-name evidence.

Copying another machine's `claude_desktop_config.json` is not supported. Each target machine requires a local install run.

## Client Configuration

```json
{
  "command": "C:\\Path\\To\\Go\\bin\\go.exe",
  "args": ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"],
  "env": {
    "WINDOWS_CONTROL_MCP_PROFILE": "desktop-auto"
  }
}
```

Codex clients use TOML:

```toml
[mcp_servers.windows-control-mcp]
type = "stdio"
command = "C:\\Path\\To\\Go\\bin\\go.exe"
args = ["-C", "C:\\Path\\To\\windows-control-mcp\\native\\go", "run", "./cmd/windows-control-mcp-native"]

[mcp_servers.windows-control-mcp.env]
WINDOWS_CONTROL_MCP_PROFILE = "dev-auto"
```

## Configuration

- `WINDOWS_CONTROL_MCP_PROFILE=desktop-auto` enables desktop semantic automation and window fallback tools.
- `WINDOWS_CONTROL_MCP_PROFILE=input-auto` also enables pointer and keyboard fallback tools.
- `WINDOWS_CONTROL_MCP_PROFILE=system-auto` enables exec, admin request, workflow, and Maa pipeline tools.
- `WINDOWS_CONTROL_MCP_PROFILE=dev-auto` enables all hidden tools for local development.
- `WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO=1` and `WINDOWS_CONTROL_MCP_PROFILE=full-auto` remain legacy aliases for `dev-auto`.
- Standard Go stdio client entries must not set a host transport override.
- `WINDOWS_CONTROL_MCP_RUNTIME_DIR` overrides the runtime artifact directory.
- `WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER=1` enables the optional DOM/CDP provider when `WINDOWS_CONTROL_MCP_CDP_ENDPOINT` is reachable.
- `WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY=1` enables compact local audit query as an explicit env-gated capability.
- `WINDOWS_CONTROL_MCP_MAA_MOCK=1` enables mock Maa validation without a live Maa controller profile.
- `evidenceLevel=summary` is the default per-call MCP output detail. Use `evidenceLevel=debug` for full troubleshooting output.

## Acceptance Criteria

Baseline validation:

```powershell
corepack pnpm check:validation-matrix
corepack pnpm check:validation-self-test
corepack pnpm check:diff-whitespace
corepack pnpm check:workspace
corepack pnpm check:workspace-self-test
corepack pnpm check:script-references
corepack pnpm check:script-references-self-test
corepack pnpm check:smoke-contract
corepack pnpm check:smoke-contract-self-test
corepack pnpm check:workflow-recovery-contract
corepack pnpm check:workflow-recovery-contract-self-test
corepack pnpm check:provider-host-contract
corepack pnpm check:provider-host-contract-self-test
corepack pnpm check:readme-commands
corepack pnpm check:readme-commands-self-test
corepack pnpm check:client-config-self-test
corepack pnpm check:install-diagnostics-contract
corepack pnpm check:install-diagnostics-contract-self-test
corepack pnpm check:agent-readiness
corepack pnpm check:agent-readiness-self-test
corepack pnpm check:lightweight
corepack pnpm check:go-unit
corepack pnpm check:core-smoke
corepack pnpm check:host-provider
corepack pnpm check:all
corepack pnpm test
corepack pnpm smoke
corepack pnpm smoke:optional
corepack pnpm smoke:install-rollback
corepack pnpm check:client-config
corepack pnpm check:codex-config
corepack pnpm check:agent-session
corepack pnpm check:agent-session-self-test
corepack pnpm check:publication-self-test
```

`check:validation-matrix` returns the long-term execution tracks, summary counts, validation phases, aggregate validation entrypoints, phase-reachable commands, package-script coverage, package script classification, unclassified package scripts, phase script mapping, schema uniqueness diagnostics, resource-state read attempts, and matrix issues. It must reference only package scripts that exist, validate unique track ids, unique phase ids, unique phase scripts, and unique commands within each phase, validate that every track acceptance command is reachable through a validation phase, retry transient resource self-state JSON parse failures before reporting `readError`, include `readAttempts`/`readError` in medium/high `resource_state_missing` issues, validate that phase entrypoint package scripts run their declared matrix phase and resource allowance, validate that aggregate entrypoint package scripts run their declared matrix mode and resource allowance, treat workspace filter commands that match no projects as phase failures, and keep lightweight checks separate from provider release validation. `check:validation-self-test` must verify the matrix describe and summary contract, schema duplicate detection, resource gates, run-all resource gates, run-all phase/run mode conflict detection, BOM-tolerant self-state parsing, invalid self-state retry evidence, invalid medium self-state issue evidence, missing package-script detection, unreachable acceptance-command detection, phase-script mismatch detection, aggregate-script mismatch detection, expected validation script-file detection, and no-projects failure normalization. `check:diff-whitespace` must run `git diff --check` so whitespace errors and conflict markers fail the lightweight phase. `check:workspace` must verify the pinned pnpm package manager, root type=module, root Node engine, root lockfile boundary, workspace selector, absence of root external Node dependencies, Go-native root build/test aliases, absence of `build:ts`, absence of TypeScript toolchain dependencies, absence of root TypeScript config files, workspace package version consistency, archived metadata-only workspace package manifests, and absence of package scripts, dependencies, source directory, test directory, dist output, and package tsconfig contracts; `check:workspace-self-test` must verify package-manager, root type=module, Node engine, root external dependency, lockfile, selector, Go-native build command, archived package metadata, forbidden TypeScript toolchain/build/config/source surfaces, package-version, and package boundary failure paths. `check:script-references` must verify that package scripts reference existing local `scripts/*.mjs`, PowerShell script files, PowerShell-command local script files, filtered pnpm-exec local script files, pnpm -C/--dir/--dir= cwd-selected local script files, and invoked package scripts in the root, workspace, or package scope selected by each `pnpm` command while ignoring generated dist outputs and test globs; `check:script-references-self-test` must verify missing Node, filtered pnpm-exec Node, pnpm -C/--dir/--dir= exec Node, PowerShell-command Node, chained Node, chained PowerShell, workspace package Node, PowerShell, package-script, root-scope package-script, pnpm -C/--dir/--dir= package-script, outside-root, and outside-pnpm-dir failure paths. `check:smoke-contract` must verify that `native/go/internal/smoke/core.go` retains default and dev/full-auto MCP stdio client coverage, real agent decision stdio simulation, ToolResult output schema checks, metadata checks, annotations checks, structuredContent parity, unknown-tool validation, argument validation, hidden-tool gating, full-auto exec coverage, and agent lifecycle coverage; `check:smoke-contract-self-test` must verify complete-contract, missing-source, missing-stdio-marker, missing-structuredContent-marker, missing agent-decision marker, and missing-annotations failure paths. `check:agent-readiness` must verify agent integration readiness markers for `capabilities.list`, `provider.health`, `evidenceLevel`, `maxOutputTokens`, `recoverySummary`, dry-run plan gates, `expectedPlanId`, `idempotencyKey`, hidden dangerous tools, risk annotations, summary evidence, real stdio-client smoke coverage, and agent decision stdio simulation for discovery, recovery, provider diagnostics, accepted plan retries, and `idempotencyKey` evidence; `check:agent-readiness-self-test` must verify complete-contract, missing-file, missing response-control, missing discovery-hint, missing MCP output-budget, missing unit-recovery, missing smoke plan-marker, and missing agent-decision smoke-marker failure paths. `check:workflow-recovery-contract` must verify that `workflow.run` retains `expectedPlanId`, `idempotencyKey`, `recoveryPatches`, and `innerRecoveryWorkflowInputPatches` contract markers for plan identity, replay, audit provenance, and recovery-patch handoff. `check:provider-host-contract` must verify that `provider.health`, `windows-host`, DOM, Maa, `captureReliable`, and `fallbackRequired` contract markers remain present in runtime, unit coverage, MCP summary coverage, and provider smoke entrypoints. `check:readme-commands` must verify that localized README `corepack pnpm` command sets stay synchronized, include validation-matrix aggregate entrypoints, phase entrypoints, track acceptance commands, matrix summary contract, and required prose markers for matrix resource policy, Go-native workspace boundary, MCP protocol smoke coverage, agent integration readiness, workflow recovery coverage, provider coverage, install diagnostics coverage, and publication metadata contracts, and reference only package scripts or allowed pnpm builtins; `check:readme-commands-self-test` must verify unknown-command, localized-mismatch, missing-required-command, missing required prose marker, missing matrix aggregate-entrypoint, missing matrix phase-entrypoint, missing matrix acceptance-command, missing matrix describe tracks, missing matrix describe summary, matrix describe summary mismatch, and missing/mismatched matrix resource policy failure paths. `check:client-config-self-test` must verify the Go client-config checker for configured, legacy full-auto, invalid-entry, invalid-server-entry, Codex TOML, and missing-config fixtures, including status and evidence shape. `check:agent-session-self-test` must verify agent session runtime process diagnostics, `currentSessionToolListInspected=false` boundary evidence, require-running failure behavior, and client-config failure handoff. `check:install-diagnostics-contract` must verify lightweight install-diagnostics markers for install, rollback, server-entry detection, `configStatus`, `issues`, `nextActions`, and strict-mode non-zero failure behavior. `check:lightweight` runs the lightweight phase serially and must complete `check:validation-matrix`, `check:validation-self-test`, `check:diff-whitespace`, `check:workspace-self-test`, `check:workspace`, `check:script-references-self-test`, `check:script-references`, `check:smoke-contract-self-test`, `check:smoke-contract`, `check:agent-readiness-self-test`, `check:agent-readiness`, `check:workflow-recovery-contract-self-test`, `check:workflow-recovery-contract`, `check:provider-host-contract-self-test`, `check:provider-host-contract`, `check:readme-commands-self-test`, `check:readme-commands`, `check:client-config-self-test`, `check:agent-session-self-test`, `check:install-diagnostics-contract-self-test`, `check:install-diagnostics-contract`, `check:publication-self-test`, `check:publication`, and `check:client-config` before heavier gates are started. `check:all` runs every validation phase serially through `validation-matrix --run-all --allow-resource high` and requires resource preflight evidence with `risk=ok` before the high host/provider phase runs.

Validation phase commands must run with `executionMode=direct-process`. Empty commands must fail, shell operators must fail as `shell_operator_not_supported`, and the runner must not invoke `cmd.exe` or `sh -c`.

`check:smoke-contract` must also validate `internal_error` adapter failure coverage and `server.onerror` reporting through MCP catalog unit coverage. It runs through the Go `windows-control-dev smoke-contract-check` CLI; the removed Node smoke-contract check scripts must not be restored.

`check:workflow-recovery-contract` must verify that `workflow.run` retains `expectedPlanId`, `idempotencyKey`, `recoveryPatches`, and `innerRecoveryWorkflowInputPatches` contract markers for plan identity, replay, audit provenance, and recovery-patch handoff. It runs through the Go `windows-control-dev workflow-recovery-contract-check` CLI; the removed Node workflow-recovery check scripts must not be restored.

`check:provider-host-contract` must verify that `provider.health`, `windows-host`, DOM, Maa, `captureReliable`, and `fallbackRequired` contract markers remain present in runtime, unit coverage, MCP summary coverage, and provider smoke entrypoints. It runs through the Go `windows-control-dev provider-host-contract-check` CLI; the removed Node provider-host check scripts must not be restored.

`check:agent-readiness` must verify agent integration readiness markers for `capabilities.list`, `provider.health`, `evidenceLevel`, `maxOutputTokens`, `recoverySummary`, dry-run plan gates, `expectedPlanId`, `idempotencyKey`, hidden dangerous tools, risk annotations, summary evidence, real stdio-client smoke coverage, and agent decision stdio simulation. It runs through the Go `windows-control-dev agent-readiness-check` CLI; the removed Node agent-readiness check scripts must not be restored.

`check:script-references` must validate local script-file references and package-script invocations from root, workspace, package, chained, PowerShell-command, filtered `pnpm exec`, and `pnpm -C/--dir/--dir=` command surfaces. It runs through the Go `windows-control-dev script-reference-check` CLI; the removed Node script-reference check scripts must not be restored.

`check:validation-matrix --describe` must expose reachable validation coverage and sufficient resource coverage for every supporting/manual package script classification. It must also expose `expectedScriptFiles`, `packageCheckScriptFileReferences`, and empty `untrackedCheckScriptFileReferences`; untracked check-script file references must fail as `untracked_check_script_file`.

`check:workspace` must also validate the Go-native workspace boundary, reject `build:ts` aliases, reject TypeScript toolchain dependencies, reject root TypeScript config files, keep archived metadata-only package manifests free of package scripts, dependencies, and source directory content, and reject root external Node dependencies. It runs through the Go `windows-control-dev workspace-check` CLI; the removed Node workspace-check scripts must not be restored.

`check:validation-matrix --describe` must expose the runnable resource policy: default low-resource allowance, serial execution, medium self-state requirement, 600-second self-state max age, high `risk=ok` requirement, and danger-risk blocking for non-low phases. Medium and high phases must return `resource_state_stale` before running commands when self-state evidence is older than the policy limit. `check:readme-commands` must fail when that describe resource policy is missing or mismatched.

Phase entrypoints are `check:lightweight`, `check:go-unit`, `check:core-smoke`, and `check:host-provider`; the aggregate entrypoint is `check:all`. Medium and high resource phases must run only after resource preflight allows them.

`smoke:install-rollback` validates the Go installer, rollback, Go client-config checker, configured-state diagnostics, `clientTarget` metadata, `sessionReloadRequired` diagnostics, `codex-toml` target diagnostics, runtime process diagnostics, `sessionReadinessStatus` diagnostics, `processPreviewLimit` diagnostics, `runtimeProcessListTruncated` diagnostics, `launcherProcessListTruncated` diagnostics, `warningCount` diagnostics, duplicate runtime process diagnostics, `currentSessionToolListInspected=false` boundary evidence, `--client-tool-list-json` client-surface diagnostics, `client-surface-required-tools-observed`, `currentSessionToolListRequiredTools`, `currentSessionToolListMissingTools`, `currentSessionToolListNamespaceObserved`, go-command-unresolved diagnostics, restore-go-entrypoint diagnostics, missing-config diagnostics, missing-entry diagnostics, parse-error diagnostics, stale path diagnostics, invalid profile diagnostics, expected profile mismatch diagnostics, server-missing diagnostics, server-entry-invalid diagnostics, and strict-mode non-zero failure behavior. `check:install-diagnostics-contract` must preserve those diagnostics markers in lightweight validation. It runs through the Go `windows-control-dev install-diagnostics-contract-check` CLI; the removed Node install-diagnostics check scripts must not be restored.

`check:provider-host-contract` must preserve low-resource static coverage for provider.health, windows-host status evidence, DOM/CDP provider coverage, Maa provider coverage, captureReliable/fallbackRequired reliability fields, minimized-window policy, and provider smoke entrypoints before high-resource provider smoke runs.

Provider-specific validation:

```powershell
corepack pnpm smoke:native-go
corepack pnpm smoke:desktop-diagnostics
corepack pnpm smoke:uia-action
corepack pnpm smoke:minimized-window
corepack pnpm smoke:dom-provider
corepack pnpm smoke:maa-provider
corepack pnpm smoke:maa-native-health
corepack pnpm smoke:maa-native-win32
```

Publication validation:

```powershell
corepack pnpm check:publication
corepack pnpm check:publication-self-test
```

`check:publication` returns machine-readable `trackedDocs`, `trackedInternalPaths`, `ignoredPaths`, `packageManifestBoundary`, and `issues`. It must return only localized README files as tracked Markdown documents and must mark `.env`, `.env.local`, `.codex/config.toml`, `.codex/agents/project-architect.toml`, `AGENTS.md`, `WINDOWS_CONTROL_MCP_FUNCTION_SPEC.md`, `docs/evidence/client-config-backups/claude_desktop_config.example.json`, and `docs/evidence/RECOVERY_EVIDENCE.md` as ignored and untracked. The workspace root package must remain `private=true`, declare the validated Node engine range, and declare a git repository metadata source. Every discovered `packages/*` archived private package manifest must explicitly declare `private=true` and must not declare package `scripts`, `dependencies`, `devDependencies`, `optionalDependencies`, `peerDependencies`, `files`, public entrypoints, or publish metadata, including `main`, `types`, `exports`, `bin`, or `publishConfig`. `check:publication` runs through the Go `windows-control-dev publication-check` CLI; the removed Node publication-check scripts must not be restored. `check:publication-self-test` must verify the allowlisted README-only success case, unexpected tracked docs failure, unignored internal-path failure, unignored Codex context failure, tracked internal-path failure, root package privacy and metadata failures, package private flag failure, archived package forbidden metadata failure, archived private package manifests public-entrypoint failure, archived private package manifests privacy failure, and dynamically discovered package failure in temporary git repositories.

## Contribution Boundary

- Contributions must preserve capability gates for hidden and intrusive tools.
- Contributions must include focused validation commands for changed runtime, host, provider, or installer behavior.
- Contributions must not commit local client configuration backups, acceptance evidence dumps, machine-specific paths, secrets, or generated runtime artifacts.
- User-facing behavior changes must update every localized README.
