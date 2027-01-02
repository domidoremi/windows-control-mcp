use std::collections::{BTreeMap, HashSet};
use std::sync::{LazyLock, OnceLock};

use serde_json::{Value, json};

use crate::types::{JsonObject, RuntimeEnv, ToolDefinition, ToolRisk};

pub const AUTOMATION_PROFILE_NAMES: &[&str] = &[
    "manual",
    "desktop-auto",
    "input-auto",
    "system-auto",
    "dev-auto",
];

pub const DEFAULT_TOOL_NAMES: &[&str] = &[
    "health",
    "capabilities.list",
    "provider.health",
    "observe.list",
    "observe.start",
    "observe.snapshot",
    "observe.events",
    "observe.stop",
    "observe.waitFor",
    "automation.step",
    "target.list",
    "target.resolve",
    "target.read",
    "target.preview",
    "action.click",
    "action.scroll",
    "action.interact",
    "screenshot.capture",
    "ocr.read",
    "window.list",
    "window.active",
    "window.isolation",
    "clipboard.get",
    "window.setBounds",
];

pub const HIDDEN_TOOL_NAMES: &[&str] = &[
    "clipboard.set",
    "window.focus",
    "window.restore",
    "input.type",
    "input.key",
    "pointer.move",
    "pointer.click",
    "exec.run",
    "admin.request",
    "maa.run",
    "workflow.run",
    "dom.find",
    "dom.list",
    "action.setValue",
    "action.select",
];

pub const AUDIT_REQUIRED_TOOL_NAMES: &[&str] = &[
    "exec.run",
    "admin.request",
    "workflow.run",
    "maa.run",
];

pub const INTERNAL_QUERY_TOOL_NAMES: &[&str] = &["audit.query"];

pub const EXPLICIT_ENV_ONLY_TOOL_NAMES: &[&str] = &["audit.query", "isolation.session"];

fn object_schema(properties: Value, required: &[&str]) -> JsonObject {
    let mut schema = JsonObject::new();
    schema.insert("type".to_string(), json!("object"));
    schema.insert("properties".to_string(), properties);
    schema.insert("required".to_string(), json!(required));
    schema.insert("additionalProperties".to_string(), json!(false));
    schema
}

fn observation_start_schema(properties: Value) -> JsonObject {
    let mut schema = object_schema(properties, &[]);
    schema.insert("if".into(), json!({
        "required":["includeUiaEvents"], "properties":{"includeUiaEvents":{"const":true}},
        "not":{
            "required":["hints"],
            "properties":{"hints":{"type":"object", "required":["windowHandleHash"]}}
        }
    }));
    schema.insert("then".into(), json!({"required":["windowHandleHash"]}));
    schema
}

fn interaction_schema(properties: Value) -> JsonObject {
    let mut schema = object_schema(properties, &["action"]);
    let range_condition = json!({
        "required":["action"], "properties":{"action":{"const":"setRangeValue"}}
    });
    let range_requirements = json!({
        "required":["targetId","rangeValue"],
        "not":{"required":["toggleState"]},
        "properties":{"executionMode":{"enum":["auto","semantic"]}}
    });
    let other_actions = json!({
        "not":{"required":["rangeValue"]},
        "if":{"required":["action"],"properties":{"action":{"const":"setToggleState"}}},
        "then":{"required":["targetId","toggleState"],"properties":{"executionMode":{"enum":["auto","semantic"]}}},
        "else":{
            "not":{"required":["toggleState"]},
            "if":{"required":["action"],"properties":{"action":{"enum":["expand","collapse"]}}},
            "then":{"required":["targetId"],"properties":{"executionMode":{"enum":["auto","semantic"]}}}
        }
    });
    let legacy = json!({
        "if":range_condition,
        "then":range_requirements,
        "else":other_actions,
        "not":{"anyOf":[{"required":["horizontalPercent"]},{"required":["verticalPercent"]}]}
    });
    schema.insert("if".into(), json!({"properties":{"action":{"const":"setScrollPercent"}},"required":["action"]}));
    schema.insert("then".into(), json!({
        "required":["targetId"],
        "anyOf":[{"required":["horizontalPercent"]},{"required":["verticalPercent"]}],
        "not":{"anyOf":[{"required":["rangeValue"]},{"required":["toggleState"]}]},
        "properties":{"executionMode":{"enum":["auto","semantic"]}}
    }));
    schema.insert("else".into(), legacy);
    schema
}

fn observation_session_schema(mut properties: Value) -> JsonObject {
    properties["sessionId"] = json!({
        "type": "string", "minLength": 1, "pattern": "\\S"
    });
    object_schema(properties, &["sessionId"])
}

fn observation_read_schema(properties: Value) -> JsonObject {
    let supports_frames = properties.get("includeFrameDiff").is_some();
    let mut schema = observation_session_schema(properties);
    let refresh = json!({"required":["refresh"], "properties":{"refresh":{"const":true}}});
    let live_read = json!({"properties":{"cachedOnly":{"const":false}}});
    if supports_frames {
        // Match the runtime's error paths: a live read rules out cachedOnly, and
        // background_wake is valid only when a frame was explicitly requested.
        schema.insert("if".into(), json!({
            "required":["includeFrameDiff"], "properties":{"includeFrameDiff":{"const":true}}
        }));
        schema.insert("else".into(), json!({
            "properties":{"minimizedStrategy":{"const":"report_only"}},
            "if":refresh, "then":live_read
        }));
    } else {
        schema.insert("if".into(), refresh);
    }
    schema.insert("then".into(), live_read);
    schema
}

fn bounds_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "left": { "type": "number" },
            "top": { "type": "number" },
            "width": { "type": "number", "minimum": 0 },
            "height": { "type": "number", "minimum": 0 }
        },
        "required": ["left", "top", "width", "height"],
        "additionalProperties": false
    })
}

fn guard_bounds_schema() -> Value {
    let mut schema = bounds_schema();
    schema["description"] = json!("At resolution, require the entire reported target rectangle inside this area (DOM: viewport CSS pixels; UIA, OCR and image: screen pixels). Dynamic matches without positive-area bounds are rejected before caching or acting. Dry runs check only supplied geometry. Later movement is not tracked.");
    schema
}

fn resolve_window_hash_schema() -> Value {
    json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Supply here or in query.windowHandleHash. Both must match after trimming and ignoring ASCII case. Conflicts stop planning and resolution before provider lookup. For DOM, omit both and select a page using query.pageId (exact), query.pageUrl or query.pageTitle (case-sensitive substrings). All non-empty filters must match, including on a direct page WebSocket."
    })
}

fn resolve_session_id_schema() -> Value {
    json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Use a live observation session's explicit windowHandleHash as the non-DOM resolution scope. Any supplied windowHandleHash must match. This does not consume events or extend session TTL; sessionId is not supported for DOM targets."
    })
}

pub(crate) static UIA_QUERY_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let selector = json!({"type":"string", "minLength":1, "pattern":"\\S"});
    // The provider validates index against the native usize range and reports the
    // original value and type even on failure. Do not preempt those diagnostics.
    let mut schema = object_schema(json!({
        "windowHandleHash": selector,
        "name": selector,
        "nameExact": selector,
        "automationId": selector,
        "controlType": selector,
        "className": selector,
        "runtimeIdHash": selector,
        "index": {"description":"Zero-based non-negative integer match index, default 0."}
    }), &[]);
    schema.insert("not".into(), json!({"required":["nameExact", "name"]}));
    schema.insert("description".into(), json!("All supplied UIA selectors must match. Use name for a substring or nameExact for the full name including case and surrounding spaces, never both. Other comparisons ignore ASCII case; automationId, controlType, className and runtimeIdHash are exact. A window scope alone can match the window itself."));
    schema
});

pub(crate) static UIA_CONTROL_QUERY_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let mut schema = UIA_QUERY_SCHEMA.clone();
    schema.insert("anyOf".into(), json!([
        {"required":["name"]}, {"required":["nameExact"]}, {"required":["automationId"]},
        {"required":["controlType"]}, {"required":["className"]}, {"required":["runtimeIdHash"]}
    ]));
    schema.insert("description".into(), json!("Supply at least one control selector. A window hash or index alone does not select a control. All supplied selectors must match; use name for a substring or nameExact for the full name, never both."));
    schema
});

fn resolve_schema() -> JsonObject {
    let mut schema = object_schema(json!({
        "kind": { "type": "string", "enum": ["uia", "dom", "text", "ocr", "image", "window-region", "point"] },
        "query": visual_query_schema(),
        "bounds": bounds_schema(),
        "guardBounds": guard_bounds_schema(),
        "windowHandleHash": resolve_window_hash_schema(),
        "sessionId": resolve_session_id_schema(),
        "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800, "description": "UIA search uses a shared deadline. uiaSearchTiming reports windowLookupMs and elementFromHandleMs separately, with null for skipped steps. In-flight provider calls may return after the deadline." }
    }), &["kind"]);
    schema.insert("if".into(), json!({"required":["kind"], "properties":{"kind":{"const":"uia"}}}));
    schema.insert("then".into(), json!({"properties":{"query": &*UIA_QUERY_SCHEMA}}));
    schema.insert("else".into(), ocr_region_constraint("kind", ["ocr", "text"]));
    schema
}

// Image templates have separate region semantics.
fn ocr_region_constraint(field: &str, values: [&str; 2]) -> Value {
    let mut region = CAPTURE_REGION_SCHEMA.clone();
    region.insert("description".into(), json!("OCR only: recognize this rectangle in physical pixels from the captured frame's top left. The full frame is captured first. Out-of-bounds or all-black regions cannot confirm absence. occurrence and matchCount apply within ocrRegion. frameBounds remain relative to the whole frame; bounds use screen coordinates."));
    json!({
        "if":{"required":[field], "properties":{(field):{"enum":values}}},
        "then":{"properties":{"query":{"properties":{"region":region}}}}
    })
}

fn boolean_wait_constraint() -> Value {
    let nonblank = &UIA_QUERY_SCHEMA["properties"]["windowHandleHash"];
    json!({
        "required": ["query"],
        "properties": {
            "query": &*UIA_CONTROL_QUERY_SCHEMA,
            "windowHandleHash": nonblank,
            "sessionId": nonblank
        },
        "if": {
            "required": ["query"],
            "not": {"required":["sessionId"]},
            "properties": {"query":{"not":{"required":["windowHandleHash"]}}}
        },
        "then": {"required":["windowHandleHash"]}
    })
}

fn expansion_wait_constraint() -> Value {
    let mut schema = boolean_wait_constraint();
    schema["required"] = json!(["query", "expectedExpansionState"]);
    schema
}

fn add_range_wait_constraint(schema: &mut JsonObject, scope: Value) {
    let mut prior = JsonObject::new();
    for key in ["if", "then", "else"] {
        if let Some(value) = schema.remove(key) {
            prior.insert(key.into(), value);
        }
    }
    prior.insert("properties".into(), json!({
        "minimumRangeValue": {"not":{}},
        "maximumRangeValue": {"not":{}}
    }));
    let mut upper_only = scope.clone();
    upper_only["required"] = json!(["query", "maximumRangeValue"]);
    schema.insert("if".into(), json!({
        "required":["condition"], "properties":{"condition":{"const":"uia_range_value"}}
    }));
    schema.insert("then".into(), json!({
        "properties":{"expectedToggleState":{"not":{}}, "expectedExpansionState":{"not":{}}},
        "if":{"required":["minimumRangeValue"]},
        "then":scope,
        "else":upper_only
    }));
    schema.insert("else".into(), Value::Object(prior));
}

fn add_value_wait_constraint(schema: &mut JsonObject, mut scope: Value) {
    let mut prior = JsonObject::new();
    for key in ["if", "then", "else"] {
        if let Some(value) = schema.remove(key) {
            prior.insert(key.into(), value);
        }
    }
    prior.insert("properties".into(), json!({"expectedValue":{"not":{}}}));
    scope["required"] = json!(["query", "expectedValue"]);
    for field in ["expectedToggleState", "expectedExpansionState", "minimumRangeValue", "maximumRangeValue"] {
        scope["properties"][field] = json!({"not":{}});
    }
    schema.insert("if".into(), json!({
        "required":["condition"], "properties":{"condition":{"const":"uia_value_equals"}}
    }));
    schema.insert("then".into(), scope);
    schema.insert("else".into(), Value::Object(prior));
}

fn wait_region_constraint() -> Value {
    let mut region = CAPTURE_REGION_SCHEMA.clone();
    region.insert("description".into(), json!("frame_changed only: compare this rectangle in physical pixels from each captured frame's top left. Capture still covers the full window. Both frames must contain the entire rectangle. diff.sampledPixels is its area; diff.changedBounds stays relative to the full frame. frameRegion reports the selected rectangle."));
    json!({
        "if":{"required":["condition"], "properties":{"condition":{"const":"frame_changed"}}},
        "then":{"properties":{"query":{"properties":{"region":region}}}},
        "else":ocr_region_constraint("condition", ["text_present", "text_absent"])
    })
}

pub(crate) static DOM_WAIT_QUERY_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let nonblank = json!({"type":"string", "minLength":1, "pattern":"\\S"});
    let mut schema = object_schema(json!({
        "selector": nonblank, "text": nonblank, "role": nonblank,
        "pageId": nonblank, "pageUrl": nonblank, "pageTitle": nonblank
    }), &[]);
    schema.insert("anyOf".into(), json!([
        {"required":["selector"]}, {"required":["text"]}, {"required":["role"]}
    ]));
    schema.insert("description".into(), json!("DOM waits require the enabled DOM provider, at least one non-blank selector/text/role, and one uniquely matching CDP page. pageId is exact; pageUrl/pageTitle are case-sensitive substrings. The first page endpoint and target ID are pinned for this wait, not a node or document. Queries inspect the top-level document only, not iframe contents or shadow trees. A completed boolean existence sample can satisfy dom_present/dom_absent. dom_enabled/dom_disabled read native HTML :enabled/:disabled and report isEnabled plus enabledObservation (observed/not_found/not_exposed); missing elements and non-applicable states keep waiting, without aria-disabled or clickability inference. dom_expansion_state requires expectedExpansionState=expanded/collapsed. It reads HTMLDetailsElement.open before exact aria-expanded=true/false on other HTMLElements, without changing attributes or inferring state from CSS. Missing elements keep waiting; unsupported, unavailable, invalid or incomplete states cannot match. No sessionId, window scope, native query selector or other state expectation is accepted. dom_value_equals requires expectedValue and compares the current value property of a text input or textarea with autocomplete empty/on/off. Other controls and protected values fail without fallback. Comparison is exact, preserving case, whitespace and Unicode; only valueMatches/valueObservation diagnostics leave the page, not actual or expected text. Missing elements and valid nonmatching values keep waiting. Page loss, transport/script failure and incomplete samples never establish a condition. No input, focus, capture or target cache write. Client transport uses the remaining wait budget capped at 2500ms per read; remote JavaScript is not hard-cancelled and late samples cannot succeed."));
    schema
});

fn add_dom_wait_constraint(schema: &mut JsonObject) {
    let mut prior = JsonObject::new();
    for key in ["if", "then", "else"] {
        if let Some(value) = schema.remove(key) { prior.insert(key.into(), value); }
    }
    schema.insert("if".into(), json!({
        "required":["condition"], "properties":{"condition":{"enum":["dom_present","dom_absent","dom_value_equals","dom_expansion_state","dom_enabled","dom_disabled"]}}
    }));
    schema.insert("then".into(), json!({
        "required":["query"],
        "properties":{
            "query": &*DOM_WAIT_QUERY_SCHEMA, "windowHandleHash":{"not":{}},
            "sessionId":{"not":{}}, "expectedToggleState":{"not":{}},
            "minimumRangeValue":{"not":{}}, "maximumRangeValue":{"not":{}}
        },
        "if":{"required":["condition"], "properties":{"condition":{"const":"dom_expansion_state"}}},
        "then":{
            "required":["expectedExpansionState"],
            "properties":{"expectedExpansionState":{"enum":["expanded","collapsed"]},
                "expectedValue":{"not":{}}}
        },
        "else":{
            "properties":{"expectedExpansionState":{"not":{}}},
            "if":{"required":["condition"], "properties":{"condition":{"const":"dom_value_equals"}}},
            "then":{"required":["expectedValue"]},
            "else":{"properties":{"expectedValue":{"not":{}}}}
        }
    }));
    schema.insert("else".into(), Value::Object(prior));
}

fn add_clipboard_wait_constraint(schema: &mut JsonObject) {
    let mut prior = JsonObject::new();
    for key in ["if", "then", "else"] {
        if let Some(value) = schema.remove(key) { prior.insert(key.into(), value); }
    }
    schema.insert("if".into(), json!({
        "required":["condition"], "properties":{"condition":{"const":"clipboard_changed"}}
    }));
    schema.insert("then".into(), json!({
        "properties":{"condition":{},"sinceSequenceNumber":{},"timeoutMs":{},"intervalMs":{},
            "evidenceLevel":{},"maxOutputTokens":{}},
        "required":["sinceSequenceNumber"], "additionalProperties":false
    }));
    prior.insert("not".into(), json!({"required":["sinceSequenceNumber"]}));
    schema.insert("else".into(), Value::Object(prior));
}

fn visual_query_schema() -> Value {
    json!({
        "type": "object",
        "description": "Image queries require a window and a non-empty templateBase64 (takes precedence) or templatePath. Optional image region: unsigned 32-bit left, top, width and height; width and height must be positive. OCR requires nonblank text (or name if text is omitted); matchMode accepts contains or exact, caseSensitive is boolean and language must be nonblank. Visual waits require windowHandleHash instead of a session. Workflow preflight checks these inputs without loading the PNG or capturing a frame. OCR word bounds enclose the native fractional rectangle: floor the left/top edges and ceil the right/bottom edges before deriving width/height. Line bounds use the union of these word boxes; screen bounds add the capture origin. Bounds do not verify an input action.",
        "properties": {
            "occurrence": {
                "type": "integer",
                "minimum": 0,
                "default": 0,
                "description": "OCR only. Zero-based index into ranked candidates. A matching word and its identical single-word line at the same bounds count once. A larger matching line can count separately. A completed text_absent check applies to the selected occurrence. Misses report matchCount and totalLines without returning recognized lines. Use ocr.read to inspect text."
            },
            "minScore": {
                "type": "number",
                "minimum": 0.1,
                "maximum": 1.0,
                "default": 0.9,
                "description": "Image-template similarity threshold. The whole template must fit inside the intersection of query.region (default: full frame) and the captured frame. Otherwise image_template_does_not_fit cannot verify absence. Only an omitted field uses 0.9; invalid values are rejected before template decoding, capture or wake. Each image search shares a fixed 50000000 alpha>=128 pixel RGB comparison budget across phases, excluding capture, PNG decode and mask preparation. Exhaustion returns budget_exceeded with incomplete imageMatch evidence, not image absence. An exact perfect match can complete early; tied locations have no positional guarantee. Image observation reports dispatched=false, verified=false and visualChangeObserved=null; it does not dispatch input or verify actions. Non-image providers do not use this threshold."
            },
            "minimizedStrategy": {
                "type": "string",
                "enum": ["report_only", "background_wake"],
                "default": "report_only",
                "description": "Default report_only does not wake minimized targets. Explicit background_wake permits non-activating restoration for text/OCR/image/frame-change capture only; UIA/DOM queries do not wake. Shared-desktop wake requires wakeTargetIdentityMatched=true (thread/process), wakeForegroundPreserved=true and wakeCursorPreserved=true. After a successful shared-desktop restore, after 50 ms recheck foreground and cursor against pre-wake samples and require a confirmed wakeSettledZOrder.boundary (absolute_bottom or immediate_shell_predecessor). wakeSettledMinimized records the minimized state at this check, is null on identity loss and is omitted when the check did not run. Failures retain actual wake state, foreground/cursor observations and WGC/OCR cleanup. OCR reports ocrRecognitionAttempted for a RecognizeAsync call, ocrRecognitionCompleted for a fully read result and ocrResultDelivered for delivery to matching. Capture failure leaves all three false. A frame exceeding the WinRT per-side limit returns ocr_image_dimension_exceeded, ocrMaxImageDimension and ocrImageDimensions before pixel conversion. Wake acknowledgement does not verify minimized rendering or a new frame."
            }
        },
        "additionalProperties": true
    })
}

fn replay_only_schema() -> Value {
    json!({
        "type": "boolean",
        "description": "Require a cached receipt for this plan and idempotencyKey. Never execute on a miss. A miss does not prove the plan never ran. Cannot be combined with dryRun=true."
    })
}

fn idempotency_key_schema() -> Value {
    json!({
        "type": "string",
        "minLength": 1,
        "description": "Optional non-blank key, trimmed and scoped to this tool and Runtime. Concurrent reuse is rejected. Only completed successes are replayed while cached. A failed workflow that started a process blocks reuse while cached. Inspect prior dispatch before retrying a failure."
    })
}

fn expected_impact_schema() -> Value {
    json!({
        "type": "array",
        "items": { "type": "string" },
        "default": []
    })
}

fn interaction_impact_schema() -> Value {
    let mut schema = expected_impact_schema();
    schema["description"] = json!("For intrusive mode, review and include pointerClicked for click or keyboardInput for typeText, pressKey and hotkey. Also provide acknowledgeIntrusive=true and a reason.");
    schema
}

fn process_id_schema(description: &str) -> Value {
    json!({ "type": "integer", "minimum": 1, "maximum": u32::MAX, "description": description })
}

pub(crate) static CAPTURE_REGION_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let offset = json!({ "type": "integer", "minimum": 0, "maximum": u32::MAX });
    let size = json!({ "type": "integer", "minimum": 1, "maximum": u32::MAX });
    let mut schema = object_schema(json!({
        "left": offset, "top": offset, "width": size, "height": size,
    }), &["left", "top", "width", "height"]);
    schema.insert("description".into(), json!("Optional rectangle in physical pixels from the top-left of the actual captured window frame. The entire rectangle must fit; out-of-bounds regions are rejected, not clipped. Capture still uses the full-frame budget. Only the selected pixels appear in the saved and inline PNG. Not supported for DOM targets."));
    schema
});

fn ocr_read_schema() -> JsonObject {
    let mut region = CAPTURE_REGION_SCHEMA.clone();
    region.insert("description".into(), json!("Recognize only this rectangle in physical pixels from the captured frame's top left. The entire frame is captured first. The rectangle must fit inside the frame. Both line and word frameBounds remain relative to the full frame, not this region."));
    object_schema(json!({
        "windowHandleHash": {
            "type": "string", "minLength": 1, "pattern": "\\S",
            "description": "Required window scope from window.list."
        },
        "language": {
            "type": "string", "minLength": 1, "pattern": "\\S",
            "description": "Optional Windows OCR language tag, for example en-US."
        },
        "region": region,
        "granularity": {
            "type": "string", "enum": ["line", "word"], "default": "line",
            "description": "Return data.lines (default) or data.words in recognition order. Word pages include totalWords and each word's zero-based lineIndex and wordIndex within that line. Offset and limit count items at the selected granularity."
        },
        "offset": {
            "type": "integer", "minimum": 0, "maximum": u32::MAX, "default": 0,
            "description": "Skip this many recognized lines or words. Pass nextOffset as offset to continue with the same granularity. Each page captures and recognizes the window again; changed content can skip or repeat items."
        },
        "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 }
    }), &["windowHandleHash"])
}

fn control_list_schema(mut properties: Value) -> JsonObject {
    properties["rootTargetId"] = json!({
        "type":"string", "minLength":1, "pattern":"\\S",
        "description":"Cached UIA container from target.resolve. Mutually exclusive with windowHandleHash. Refinds the same runtime identity in its original window, lists descendants only and never falls back to the window. Root lookup and descendant scan share the time and 2000-node budget. Does not refresh the cache."
    });
    properties["name"] = json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Match a substring of the full UIA name, trimming the query and ignoring ASCII case. Omit nameExact."
    });
    properties["nameExact"] = json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Match the full UIA name including case and surrounding spaces. Omit name."
    });
    let mut schema = object_schema(properties, &[]);
    schema.insert("not".into(), json!({"required":["nameExact", "name"]}));
    schema.insert("if".into(), json!({"required":["rootTargetId"]}));
    schema.insert("then".into(), json!({"not":{"required":["windowHandleHash"]}}));
    schema.insert("else".into(), json!({"required":["windowHandleHash"]}));
    schema
}

fn window_selector_schema(mut properties: Value) -> JsonObject {
    properties["processName"] = json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Match the full processName from a window.list row (executable filename without .exe). Only ASCII letters ignore case. Spaces are significant."
    });
    properties["titleExact"] = json!({
        "type": "string", "minLength": 1, "pattern": "\\S",
        "description": "Match the complete, readable window title. Case and surrounding spaces are significant. Cannot be combined with titleContains."
    });
    let mut schema = object_schema(properties, &[]);
    schema.insert("if".into(), json!({"required":["titleContains"]}));
    schema.insert("then".into(), json!({"not":{"required":["titleExact"]}}));
    schema
}

pub(crate) static WINDOW_QUERY_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let selector = json!({"type":"string", "minLength":1, "pattern":"\\S"});
    window_selector_schema(json!({
        "windowHandleHash": selector,
        "titleContains": selector,
        "className": selector,
        "processId": process_id_schema("Windows can reuse process IDs after exit.")
    }))
});

pub(crate) static EXPECTED_CONDITION_SCHEMA: LazyLock<JsonObject> = LazyLock::new(|| {
    let mut window = WINDOW_QUERY_SCHEMA.clone();
    window.insert("not".into(), json!({"const":{}}));
    let mut control = UIA_CONTROL_QUERY_SCHEMA.clone();
    control.insert("required".into(), json!(["windowHandleHash"]));
    // Reject malformed indices before dispatch, even on hosts with a wider usize.
    control["properties"]["index"] = json!({"type":"integer", "minimum":0, "maximum":u32::MAX});
    let mut schema = object_schema(json!({
        "condition": {"type":"string", "enum":["window_present", "window_absent", "uia_present", "uia_absent", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected", "uia_toggle_state", "uia_expansion_state", "uia_range_value", "uia_value_equals"]},
        "query": {"type":"object"},
        "expectedToggleState": {"type":"string", "enum":["off", "on", "indeterminate"]},
        "expectedExpansionState": {"type":"string", "enum":["collapsed", "expanded", "partiallyExpanded", "leafNode"]},
        "expectedValue": {"type":"string", "maxLength":16384, "description":"Required only for uia_value_equals. Exact Unicode comparison preserves case and whitespace, including empty strings. No actual or expected text is returned."},
        "minimumRangeValue": {"type":"number", "description":"Inclusive finite lower bound, only for uia_range_value. Supply at least one bound; minimumRangeValue must not exceed maximumRangeValue."},
        "maximumRangeValue": {"type":"number", "description":"Inclusive finite upper bound, only for uia_range_value. Supply at least one bound; minimumRangeValue must not exceed maximumRangeValue."},
        "timeoutMs": {"type":"integer", "minimum":50, "maximum":30000, "default":3000},
        "intervalMs": {"type":"integer", "minimum":50, "maximum":2000, "default":200}
    }), &[]);
    schema.insert("if".into(), json!({
        "required":["condition"], "properties":{"condition":{"const":"uia_expansion_state"}}
    }));
    schema.insert("then".into(), json!({
        "required":["query", "expectedExpansionState"],
        "properties":{"query":control},
        "not":{"required":["expectedToggleState"]}
    }));
    // Preserve the original empty object as a no-op and existing toggle contracts.
    schema.insert("else".into(), json!({
        "not":{"required":["expectedExpansionState"]},
        "if":{"required":["condition"]},
        "then":{
            "required":["query"],
            "if":{"properties":{"condition":{"enum":["uia_present", "uia_absent", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected", "uia_toggle_state"]}}},
            "then":{
                "properties":{"query":control},
                "if":{"properties":{"condition":{"const":"uia_toggle_state"}}},
                "then":{"required":["expectedToggleState"]},
                "else":{"not":{"required":["expectedToggleState"]}}
            },
            "else":{
                "properties":{"query":window},
                "not":{"required":["expectedToggleState"]}
            }
        },
        "else":{"const":{}}
    }));
    add_range_wait_constraint(&mut schema, json!({
        "required":["query"], "properties":{"query":control}
    }));
    add_value_wait_constraint(&mut schema, json!({
        "required":["query"], "properties":{"query":control}
    }));
    schema.insert("description".into(), json!("After the action and optional preview, before any screenshot, poll for window presence/absence (nonempty window query) or UIA control presence, absence or state (query.windowHandleHash and at least one control selector, e.g. automationId). uia_absent requires a completed search with no matching control; losing the window does not count. uia_onscreen and uia_offscreen require a fresh IsOffscreen=false or true respectively, not a missing control. uia_selected and uia_unselected require a fresh SelectionItem.IsSelected=true or false respectively; unsupported selection is neither. Only uia_toggle_state requires and accepts expectedToggleState. Only uia_range_value accepts minimumRangeValue and maximumRangeValue; at least one finite inclusive bound is required and minimumRangeValue must not exceed maximumRangeValue. The fresh RangeValue.Value must be within the supplied bounds; values are not normalized to percentages. Only uia_expansion_state requires and accepts expectedExpansionState (collapsed, expanded, partiallyExpanded or leafNode), read through GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true) without expanding or collapsing the control. Only uia_value_equals requires and accepts expectedValue, a string of at most 16384 Unicode scalar values including empty or whitespace-only values. It requires query.windowHandleHash and a control selector, confirmed IsPassword=false, ValuePattern and strict VT_BSTR from GetCurrentPropertyValueEx(Value.Value, true). Comparison is exact, preserving case, whitespace and Unicode without normalization. A failed read is not an empty string. Only valueMatches and valueObservation diagnostics are returned; rawState is null and actual/expected text is omitted. Matching verifies a sampled condition only, not an action or cause. No input, focus, capture or fallback is performed. No session, wake or capture during this automation wait. Costs one step. Empty object skips the wait. conditionVerified describes an observation, not causation. Replay returns the historical result without checking again."));
    schema
});

fn evidence_level_schema() -> Value {
    json!({
        "type": "string",
        "enum": ["summary", "standard", "debug"],
        "default": "summary",
        "description": "Controls MCP response detail. summary omits bulky data, standard includes data and evidence, debug preserves full runtime detail."
    })
}

fn max_output_tokens_schema() -> Value {
    json!({
        "type": "number",
        "minimum": 1,
        "maximum": 200000,
        "description": "Optional client output budget hint. Results are not truncated; outputBudget reports whether the selected evidenceLevel exceeded this estimate."
    })
}

pub fn with_mcp_response_control_properties(schema: &JsonObject) -> JsonObject {
    let mut next = schema.clone();
    add_mcp_response_control_properties(&mut next);
    next
}

fn add_mcp_response_control_properties(schema: &mut JsonObject) {
    let mut properties = match schema.remove("properties") {
        Some(Value::Object(properties)) => properties,
        _ => JsonObject::new(),
    };
    properties.insert("evidenceLevel".to_string(), evidence_level_schema());
    properties.insert("maxOutputTokens".to_string(), max_output_tokens_schema());
    schema.insert("properties".to_string(), Value::Object(properties));
}

// Definitions are immutable. Visibility always depends on the calling runtime.
pub(crate) static TOOL_CATALOG: LazyLock<Vec<ToolDefinition>> = LazyLock::new(build_tool_catalog);

pub fn tool_catalog() -> Vec<ToolDefinition> {
    TOOL_CATALOG.clone()
}

fn build_tool_catalog() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "health",
            title: "Health",
            description: "Return MCP adapter health without starting the agent or heavy providers.",
            capability: "core.health",
            provider: "core",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(json!({}), &[]),
        },
        ToolDefinition {
            name: "capabilities.list",
            title: "List Capabilities",
            description: "List default and optional capabilities, gates, visible tools, risk levels, and the active profile policy manifest.",
            capability: "core.capabilities",
            provider: "core",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "includeHidden": {
                        "type": "boolean", "default": false,
                        "description": "Return summary.optionalTools keyed by tool name, with current visibility (enabled) and the switch name (enableEnv). Does not enable any tools."
                    }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "provider.health",
            title: "Provider Health",
            description: "Return provider health and native UIA registration/cleanup status without starting providers.",
            capability: "provider.health",
            provider: "core",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "providers": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Filter health entries by case-sensitive name. Omit or pass [] for all. Unmatched entries are counted in unmatchedProviderCount and produce one warning; matching statuses are still returned."
                    }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "observe.list",
            title: "List Observation Sessions",
            description: "List retained observation session IDs in this runtime, including expired sessions and native cleanup retry handles. Reads cached registry metadata only: no window enumeration, event consumption, subscription status read, TTL extension, pruning or cleanup. A retained unexpired session is not proof of a healthy native subscription. Reservations and starts not yet stored are not listed. Use a returned sessionId with observe.snapshot, observe.events or observe.stop as appropriate.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(json!({
                "offset": {
                    "type":"integer", "minimum":0, "maximum":crate::runtime::MAX_SESSIONS + crate::runtime::MAX_PENDING_NATIVE_CLEANUPS, "default":0,
                    "description":"Skip retained IDs in lexicographic order. Each call takes a fresh registry snapshot; concurrent starts, stops and expiry cleanup can change pages."
                },
                "limit": {"type":"integer", "minimum":1, "maximum":64, "default":20}
            }), &[]),
        },
        ToolDefinition {
            name: "observe.start",
            title: "Start Observation",
            description: "Create a bounded observation session without screenshot, OCR, or full UIA scan. An optional requestKey makes same-parameter retries idempotent within this runtime while its session or tracked native cleanup exists; if cleanup is unconfirmed and no retry lease is available, the key remains bound until its TTL expires. Keys do not survive restart. includeUiaEvents opt-in requires an explicit target window or hint and registers native structure/property signals without waking it. Signals do not verify state or an action; registration failures do not fall back. If nativeCleanupRetryAvailable=true after failure, use its sessionId with observe.stop to retry pending handler removal. Initial enumeration failure reports sessionStored=false and nativeUiaSubscriptionAttempted=false.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: observation_start_schema(
                json!({
                    "requestKey": { "type": "string", "minLength": 1, "maxLength": 128, "pattern": "\\S", "description": "Optional per-runtime idempotency key. Repeating the same key with equivalent parameters reuses the original result while its session or tracked native cleanup remains. If cleanup is unconfirmed and no retry lease is available, the key remains bound until its TTL expires. Keys do not survive runtime restart." },
                    "ttlMs": { "type": "integer", "minimum": 1000, "maximum": 1800000, "default": 300000, "description": "Includes initial enumeration and registration. Expiry during registration or at storage returns timeout with sessionStored=false and any native cleanup diagnostics. registrationOutcomeUnconfirmed=true means the registration reply was unavailable." },
                    "includeUiaEvents": { "type": "boolean", "default": false, "description": "Opt in to native target-subtree signals; no event is not proof of unchanged state." },
                    "windowHandleHash": { "type": "string", "minLength": 1, "pattern": "\\S", "description": "Nonblank target for frames and native UIA. Overrides hints.windowHandleHash. Required directly or in hints when includeUiaEvents=true." },
                    "hints": {
                        "type": "object", "additionalProperties": true,
                        "properties": { "windowHandleHash": { "type": "string", "minLength": 1, "pattern": "\\S" } }
                    },
                    "includeWindowSummary": { "type": "boolean", "default": true }
                }),
            ),
        },
        ToolDefinition {
            name: "observe.snapshot",
            title: "Observation Snapshot",
            description: "Read or refresh bounded window observations and an optional per-window frame baseline. budgetUsage counts recorded frame requests (screenshotsStarted), samples with captureAttempted=true (captureAttempts) and missing or unknown attempt status (captureAttemptsUnknown). Fallbacks count once per request. By default, drain opt-in native UIA signals even with refresh=false, without a tree scan. Set cachedOnly=true to leave queued signals pending. Enumeration failure skips capture and event draining. Native read failures report windowRefreshApplied and nativeEventBufferDrained separately. evidence.windowReceipts retains this refresh's window delta events by sequence even in summary mode and on later capture or native-read failure. evidence.nativeUiaReceipts retains newly drained UIA signals by sequence even in summary mode. window_observation_unavailable marks a previously observed window missing from an incomplete sample, not a closure. Frames and signals do not verify an action.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: observation_read_schema(
                json!({
                    "refresh": { "type": "boolean", "default": false },
                    "cachedOnly": { "type": "boolean", "default": false, "description": "Read the stored window summary and eventCursor without draining native signals. Requires refresh=false and includeFrameDiff=false. The snapshot may be stale." },
                    "includeFrameDiff": { "type": "boolean", "default": false, "description": "Compare consecutive frame hashes for the same window and capture route. For the same target, PrintWindow and untimed WGC frames preserve WGC time ordering. Discard older WGC compositions before any route reset (older_wgc_composition). Recheck the session after enumeration, before entering capture or wake. Losing the session later does not cancel an admitted capture. Check the handle, thread and process before and after capture. Identity loss fails the sample with visualTargetIdentityPhase. A route switch or concurrent baseline identity change establishes a new baseline with visualChangeObserved=null. Older samples discarded after a newer frame report stale_observation and baselineUnchanged=true even on capture failure. Check windowRefreshApplied separately. Recorded samples remain in evidence.frameObservation even if native event collection subsequently fails." },
                    "minimizedStrategy": {
                        "type": "string", "enum": ["report_only", "background_wake"], "default": "report_only",
                        "description": "Only explicit background_wake with includeFrameDiff=true permits a non-activating restore for this frame. Restoration changes window state and does not guarantee a fresh frame. Inspect frameObservation for wakeTargetIdentityMatched (thread/process) and wake and session observations."
                    },
                    "windowHandleHash": { "type": "string", "minLength": 1, "pattern": "\\S", "description": "Nonblank explicit frame target. Omit to use the session window hint." }
                }),
            ),
        },
        ToolDefinition {
            name: "observe.events",
            title: "Observation Events",
            description: "Read bounded observation events from a cursor and drain opt-in native UIA signals without a tree scan. Enumeration failure skips capture and event draining. Native read failures report windowRefreshApplied and nativeEventBufferDrained separately and retain the requested cached page receipts and cursor bounds. evidence.windowReceipts, evidence.frameReceipts and evidence.nativeUiaReceipts keep only this page's window events, frame outcomes and native UIA signals by sequence even in summary mode. Top-level session samples describe the read. window_observation_unavailable records a previously observed window missing from an incomplete sample, not a closure. Signals remain unverified and incomplete. Truncated enumeration must not establish closure, and unknown focus samples must not establish a focus change.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: observation_read_schema(
                json!({
                    "cursor": { "type": "integer", "minimum": 0, "default": 0 },
                    "cachedOnly": { "type": "boolean", "default": false, "description": "Read retained events without draining native signals. Requires refresh=false. After a drain failure retry the original cursor, not nextCursor." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "default": 25 },
                    "refresh": { "type": "boolean", "default": false }
                }),
            ),
        },
        ToolDefinition {
            name: "observe.stop",
            title: "Stop Observation",
            description: "Cancel native callbacks and wait for individual handler removals before reporting releasedBuffers=true. Unacknowledged cleanup returns diagnostics; retry observe.stop with the same sessionId. TTL, expired reads and eviction end observation and retain pending native cleanup for stop retries. A retry reuses completed removal only for a closed subscription with no pending handlers. If observe.start fails during registration or storage, nativeCleanupRetryAvailable reports whether its sessionId can be used for stop retries.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: observation_session_schema(json!({})),
        },
        ToolDefinition {
            name: "observe.waitFor",
            title: "Wait For Condition",
            description: "Observe a condition without activating a window. Frame waits retain sampled wake/state/session evidence across captures; beforeCapture and afterCapture retain the baseline and latest capture, including failures. A baseline alone does not complete a comparison. Frame, text and image waits check the original top-level handle, thread and process before and after each capture. Missing or changed identity ends the wait with target_not_found and visualTargetIdentityPhase. frame_changed keeps its baseline and skips route changes (routeMismatchCount) and WGC frames older than the latest usable composition time seen in this wait (olderCompositionCount). Fixed-window text and image waits also skip older WGC frames before recognition and count them in olderCompositionCount. Missing times and route changes do not reset this bound. If the latest fixed-window text or image sample is incomplete, lastCompletedVisualObservation summarizes the last completed read when available. It cannot satisfy the wait. Frame and fixed-window visual waits report wgcCursorSettingFailureCount and lastWgcCursorSettingError across samples. wgcErrorCount counts samples with a wgcError string, including successful PrintWindow fallbacks. lastWgcError retains the latest such error after recovery. Optional sessionId reuses a live native UIA target subscription for uia_present/uia_absent/uia_toggle_state/uia_expansion_state/uia_range_value/uia_value_equals/uia_enabled/uia_disabled/uia_onscreen/uia_offscreen/uia_selected/uia_unselected; signals trigger independent condition reads with bounded periodic rechecks and do not consume events. Default is interval polling. UIA state waits resolve the query afresh and read CurrentToggleState, GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true), IsEnabled, IsOffscreen or SelectionItem.IsSelected without wake, capture or input. uia_value_equals and dom_value_equals require and accept expectedValue, a string of at most 16384 Unicode scalar values including empty or whitespace-only values. UIA value comparison requires a window or native session and a control selector, confirmed IsPassword=false, ValuePattern and strict VT_BSTR from GetCurrentPropertyValueEx(Value.Value, true). Comparison is exact, preserving case, whitespace and Unicode without normalization. A failed read is not an empty string. Only valueMatches and valueObservation diagnostics are returned; rawState is null and actual/expected text is omitted. Matching verifies a sampled condition only, not an action or cause. No input, focus, capture or fallback is performed. Range-value waits require RangeValuePattern, read a finite RangeValue.Value within at least one inclusive minimumRangeValue/maximumRangeValue bound, and report rangeValue plus rangeValueObservation. Values are not normalized to percentages. UIA expansion-state waits require ExpandCollapsePattern, accept VT_I4 only, ignore UIA default values and never invoke Expand or Collapse. dom_expansion_state instead accepts expectedExpansionState=expanded/collapsed and a DOM query only: native HTMLDetailsElement.open takes priority over exact aria-expanded=true/false on other HTMLElements. It does not infer CSS state, expand, collapse, focus, capture or fall back. Missing elements keep waiting; unsupported, invalid, incomplete or late samples cannot match. dom_enabled/dom_disabled sample native HTML :enabled/:disabled, including fieldset/legend semantics, and report isEnabled with enabledObservation. Missing elements and controls without either pseudo-class keep waiting; aria-disabled and clickability are not inferred. No action, focus or capture occurs. DOM waits pin the first page endpoint and target ID, not a node or document, and reject sessionId, window scopes and native selectors. These waits and window-scoped uia_present/uia_absent pin the top-level handle, thread and process on the first read. A changed or lost identity before or after a search cannot confirm presence or absence. See uiaStateIdentityPhase and uiaStateIdentityMatched. Matching state sets conditionVerified=true with verified=false, dispatched=false and visualChangeObserved=null; it does not verify an action, establish cause or rewrite an earlier click receipt. Cancellation/errors do not fall back. Absence requires a completed negative read; conditionVerified does not verify an action or cause. Same-connection stdio stop is queued; TTL or concurrent same-Runtime stop can cancel.",
            capability: "observe.session",
            provider: "core",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: {
                let mut query = visual_query_schema();
                query["properties"]["processId"] = process_id_schema(
                    "Only for window_present and window_absent. Match the processId from window.list alone or together with a title filter, className, processName or windowHandleHash. Windows can reuse process IDs after exit.",
                );
                let mut schema = object_schema(
                    json!({
                        "condition": {
                            "type": "string",
                            "description": "image_present and image_absent reuse the first decoded PNG for this wait. A new wait reads the template again. Template input and decoding failures return minimizedWakeAttempted=false, captureAttempted=false and conditionVerified=false. For window_present and window_absent, enumerationComplete does not guarantee searchComplete. A complete search reports windowMatchCount. Only a complete window_present match with windowMatchCount=1 can supply windowFromStep. If no definite match exists and a remaining candidate lacks a required field, return conditionVerified=false with window_title_unavailable, window_class_name_unavailable, window_process_name_unavailable or window_process_id_unavailable. uia_toggle_state, uia_expansion_state, uia_range_value, uia_value_equals, uia_enabled, uia_disabled, uia_onscreen, uia_offscreen, uia_selected and uia_unselected require an explicit windowHandleHash, query.windowHandleHash or native session window. uia_value_equals and dom_value_equals require and accept expectedValue, a string of at most 16384 Unicode scalar values including empty or whitespace-only values. UIA value comparison requires a window or native session and a control selector, confirmed IsPassword=false, ValuePattern and strict VT_BSTR from GetCurrentPropertyValueEx(Value.Value, true). Comparison is exact, preserving case, whitespace and Unicode without normalization. A failed read is not an empty string. Only valueMatches and valueObservation diagnostics are returned; rawState is null and actual/expected text is omitted. Matching verifies a sampled condition only, not an action or cause. No input, focus, capture or fallback is performed. uia_range_value requires at least one inclusive minimumRangeValue/maximumRangeValue bound and a control selector, reads a finite RangeValue.Value and reports rangeValue and rangeValueObservation. Values are not normalized to percentages. dom_enabled/dom_disabled read native HTML :enabled/:disabled without aria-disabled inference; missing/non-applicable states keep waiting and a match does not prove clickability. dom_expansion_state requires expectedExpansionState=expanded/collapsed and a DOM selector/text/role query with optional page filters, without sessionId, window scope or native selectors. It samples native HTMLDetailsElement.open before exact aria-expanded=true/false on other HTMLElements without CSS inference, mutation or fallback. Missing elements keep waiting; unsupported, invalid, incomplete or late samples cannot match. uia_toggle_state requires expectedToggleState and reports toggleState. uia_expansion_state requires expectedExpansionState and a control selector, reads GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true) and reports expansionState (collapsed, expanded, partiallyExpanded or leafNode). uia_enabled and uia_disabled require a control selector in query and match isEnabled=true and false respectively. uia_onscreen and uia_offscreen require a control selector and match isOffscreen=false and true respectively. uia_selected and uia_unselected match isSelected=true and false respectively. This does not prove visibility or clickability. All three boolean properties require a VT_BOOL from GetCurrentPropertyValueEx with ignoreDefaultValue=true. Missing or unavailable is neither disabled, offscreen nor unselected. enabledObservation, offscreenObservation, selectedObservation, toggleStateObservation and expansionStateObservation retain method, readAttempted, readCompleted, rawState, hresult, error and elapsedMs. uiaStateIdentityScope, uiaStateIdentityPhase and uiaStateIdentityMatched retain identity evidence. Read failures, unknown states, missing TogglePattern/ExpandCollapsePattern/RangeValuePattern or identity changes end immediately without retry or fallback. A completed query finding no element or a valid nonmatching state can keep waiting; incomplete or failed reads cannot count as nonmatches. Synchronous COM can exceed the overall deadline; late matches cannot succeed.",
                            "enum": [
                                "text_present", "text_absent",
                                "image_present", "image_absent",
                                "frame_changed",
                                "clipboard_changed",
                                "uia_present", "uia_absent", "uia_toggle_state", "uia_expansion_state", "uia_range_value", "uia_value_equals",
                                "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected",
                                "window_present", "window_absent",
                                "dom_present", "dom_absent", "dom_value_equals", "dom_expansion_state", "dom_enabled", "dom_disabled"
                            ]
                        },
                        "sinceSequenceNumber": {"type":"integer", "minimum":1, "maximum":u32::MAX, "description":"Required only for clipboard_changed: a known nonzero sequence from clipboard.get. Only samples the clipboard version; never opens the clipboard, reads/renders text, writes, clears or copies. A different nonzero version verifies a sampled change, not its source, copy success or text availability. Zero/unavailable fails; late samples cannot succeed. No query, window, native session, other expectation or visual parameter is accepted."},
                        "expectedToggleState": { "type": "string", "enum": ["off", "on", "indeterminate"], "description": "Required only for condition=uia_toggle_state; other conditions reject this argument. A matching independent CurrentToggleState read establishes conditionVerified only and leaves the original click receipt unchanged." },
                        "expectedExpansionState": { "type": "string", "enum": ["collapsed", "expanded", "partiallyExpanded", "leafNode"], "description": "Required only for condition=uia_expansion_state or dom_expansion_state; other conditions reject this argument. UIA independently reads GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true) and accepts all four states. DOM accepts only expanded/collapsed, using native HTMLDetailsElement.open before exact aria-expanded true/false on other HTMLElements. A match establishes conditionVerified only, without input, wake, capture, expansion/collapse dispatch or action replay." },
                        "expectedValue": {"type":"string", "maxLength":16384, "description":"Required only for uia_value_equals or dom_value_equals. Exact Unicode comparison preserves case and whitespace, including empty strings. No actual or expected text is returned."},
                        "minimumRangeValue": {"type":"number", "description":"Inclusive finite lower bound, accepted only for condition=uia_range_value. Supply at least one bound; minimumRangeValue must not exceed maximumRangeValue. No percentage normalization or tolerance is applied."},
                        "maximumRangeValue": {"type":"number", "description":"Inclusive finite upper bound, accepted only for condition=uia_range_value. Supply at least one bound; minimumRangeValue must not exceed maximumRangeValue. No percentage normalization or tolerance is applied."},
                        "sessionId": { "type": "string", "description": "Explicit native UIA waiting through an observe.start(includeUiaEvents=true) session. The query must use that session's window. Only uia_present/uia_absent/uia_toggle_state/uia_expansion_state/uia_range_value/uia_value_equals/uia_enabled/uia_disabled/uia_onscreen/uia_offscreen/uia_selected/uia_unselected are supported. Signals wake independent reads with periodic rechecks; they do not prove the requested condition." },
                        "windowHandleHash": { "type": "string", "description": "Supply here or in query.windowHandleHash. Both are trimmed and must be non-empty when provided. If both are supplied, they must match ignoring ASCII case. Invalid values stop the wait before session lookup, capture or wake." },
                        "query": query,
                        "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 30000, "default": 3000 },
                        "intervalMs": { "type": "integer", "minimum": 50, "maximum": 2000, "default": 200, "description": "Polling interval, or minimum delay between native-triggered condition reads; not the UIA scan budget." },
                        "eventFallbackMs": { "type": "integer", "minimum": 50, "maximum": 10000, "default": 2000, "description": "Periodic condition recheck when sessionId selects native waiting; must be at least intervalMs. Missing UIA signals never prove unchanged state or content absence." },
                        "minChangeRatio": { "type": "number", "minimum": 0.0001, "maximum": 1.0, "default": 0.01, "description": "Minimum changed pixel fraction for frame_changed. A smaller nonzero fraction still reports visualChangeObserved=true for that sample. With query.region the fraction uses only selected pixels and a resize alone does not qualify. Without a region a resize qualifies without a pixel diff. visualChangeObservedDuringWait records any change across valid comparisons, or null if none could be compared. Only an omitted field uses 0.01. Invalid types or values outside 0.0001..=1.0 are rejected before capture, wake or native-session admission. Other conditions do not use this threshold, but an explicitly invalid value is still rejected." },
                        "channelThreshold": { "type": "integer", "minimum": 1, "maximum": 255, "default": 16, "description": "A pixel counts as changed when any RGB channel differs by at least this value. Alpha is ignored. For comparable frames, evidence.diff reports both thresholds and the measured changedRatio." }
                    }),
                    &["condition"],
                );
                schema.insert(
                    "if".to_string(),
                    json!({
                        "properties": { "condition": { "const": "uia_toggle_state" } },
                        "required": ["condition"]
                    }),
                );
                schema.insert(
                    "then".to_string(),
                    json!({
                        "required": ["expectedToggleState"],
                        "properties": {"query": &*UIA_QUERY_SCHEMA},
                        "not": {"required":["expectedExpansionState"]}
                    }),
                );
                schema.insert(
                    "else".to_string(),
                    json!({
                        "not": { "required": ["expectedToggleState"] },
                        "if": {
                            "required": ["condition"],
                            "properties": {"condition":{"const":"uia_expansion_state"}}
                        },
                        "then": expansion_wait_constraint(),
                        "else": {
                            "not": {"required":["expectedExpansionState"]},
                            "if": {
                                "required": ["condition"],
                                "properties": {"condition":{"enum":["window_present", "window_absent"]}}
                            },
                            "then": {
                                "description": "Window conditions match all supplied selectors. Unknown query fields are rejected. Without a top-level windowHandleHash, supply at least one query field.",
                                "properties": {
                                    "query": &*WINDOW_QUERY_SCHEMA,
                                    "windowHandleHash": WINDOW_QUERY_SCHEMA["properties"]["windowHandleHash"]
                                },
                                "if": {"not":{"required":["windowHandleHash"]}},
                                "then": {"required":["query"], "properties":{"query":{"not":{"const":{}}}}}
                            },
                            "else": {
                                "if": {
                                    "required": ["condition"],
                                    "properties": {"condition":{"enum":["uia_present", "uia_absent"]}}
                                },
                                "then": {"properties":{"query": &*UIA_QUERY_SCHEMA}},
                                "else": {
                                    "if": {
                                        "required": ["condition"],
                                        "properties": {"condition":{"enum":["uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"]}}
                                    },
                                    "then": boolean_wait_constraint(),
                                    "else": wait_region_constraint()
                                }
                            }
                        }
                    }),
                );
                add_range_wait_constraint(&mut schema, boolean_wait_constraint());
                add_value_wait_constraint(&mut schema, boolean_wait_constraint());
                add_dom_wait_constraint(&mut schema);
                add_clipboard_wait_constraint(&mut schema);
                schema
            },
        },
        ToolDefinition {
            name: "automation.step",
            title: "Automation Step",
            description: "Resolve a target, preview or act, then optionally observe. Do not repeat the step on error.recoverable=false. If observation fails after possible dispatch, inspect actionResult.evidence.dispatched and retry only the observation. Preview does not dispatch input. Replayed targetId is historical: targetCacheStatus=cached means the snapshot matched at completion and remains cached, not that the UI is unchanged. For missing, replaced or unknown use target.resolve, not another step.",
            capability: "automation.step",
            provider: "automation",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "goal": { "type": "string" },
                    "reason": { "type": "string" },
                    "dryRun": { "type": "boolean", "default": false },
                    "expectedPlanId": { "type": "string" },
                    "idempotencyKey": idempotency_key_schema(),
                    "replayOnly": replay_only_schema(),
                    "recordAudit": {
                        "type": "boolean", "default": false,
                        "description": "Append local recovery metadata after execution, including preview and failures. Use a non-sensitive idempotencyKey (up to 256 trimmed characters). Check evidence.auditRecorded and auditId. No write on dry run, rejection or replay. Missing records do not imply safe retry."
                    },
                    "resolve": resolve_schema(),
                    "action": {
                        "type": "object",
                        "properties": {
                            "type": { "type": "string", "enum": ["preview", "click", "scroll", "setValue", "select"] },
                            "value": { "type": "string" },
                            "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                            "amount": { "type": "integer", "minimum": 1, "maximum": 20, "default": 3 },
                            "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 }
                        },
                        "required": ["type"],
                        "additionalProperties": false
                    },
                    "verify": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "preview": {
                                "type": "boolean",
                                "default": false,
                                "description": "Read the cached target after a non-preview action. No live read; the snapshot may predate the action. Use verify.expected for a supported state check."
                            },
                            "screenshot": {
                                "type": "boolean",
                                "default": false,
                                "description": "Run screenshot.capture after the action without setting verified=true. Required for verify.region. Region bounds are checked against the post-action window frame; a failed capture does not undo the action. savedScreenshot identifies the fileName under the runtime screenshots directory and optional captureRegion. Replay does not recheck the file or the target."
                            },
                            "minimizedStrategy": {
                                "type": "string",
                                "enum": ["report_only", "background_wake"],
                                "default": "report_only",
                                "description": "Explicit minimized-window policy forwarded when verify.screenshot=true."
                            },
                            "region": &*CAPTURE_REGION_SCHEMA,
                            "expected": &*EXPECTED_CONDITION_SCHEMA
                        }
                    },
                    "budget": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "maxSteps": { "type": "integer", "minimum": 1, "maximum": 4, "default": 4 },
                            "maxScreenshots": { "type": "integer", "minimum": 0, "maximum": 1, "default": 1 }
                        }
                    }
                }),
                &["resolve"],
            ),
        },
        ToolDefinition {
            name: "target.list",
            title: "List UIA Controls",
            description: "List UIA descendants of either an explicit windowHandleHash or a cached UIA rootTargetId, never both. The root itself is excluded. Container mode refinds the original runtime identity in its original window; it never substitutes a peer or falls back to the whole window. Lookup, scan and identity checks share one deadline and a total 2000-node visit budget; this is not a faster cached traversal. Does not read Value, refresh the cache or perform actions. Use evidenceLevel=standard for data.controls. isEnabled, isOffscreen and isSelected are snapshots; null means unknown or unsupported. They do not prove an action can succeed. isSelected reads SelectionItem.IsSelected without selecting an item. Pass nextOffset as offset for the next page. Each call scans the live tree again; positions can change. searchComplete describes the scan, not skipped rows. Call target.resolve with kind=uia, the same windowHandleHash and the selected control's runtimeIdHash in query.runtimeIdHash.",
            capability: "target.list",
            provider: "windows-rust",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: control_list_schema(
                json!({
                    "windowHandleHash": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Window scope from window.list. Required unless rootTargetId selects a cached UIA container; omit when rootTargetId is present."
                    },
                    "controlType": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Match a UIA control type exactly, ignoring ASCII case as in target.resolve."
                    },
                    "className": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Match the full UIA ClassName, trimming the query and ignoring ASCII case as in target.resolve. An unreadable possible match makes the scan incomplete. This technical metadata filter does not exclude protected controls."
                    },
                    "automationId": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Match the full UIA AutomationId, trimming the query and ignoring ASCII case as in target.resolve. Protected controls are excluded. An unreadable possible match makes the scan incomplete."
                    },
                    "isEnabled": {
                        "type": "boolean", "description": "Match the observed UIA enabled state. Omit to include any state."
                    },
                    "isOffscreen": {
                        "type": "boolean", "description": "Match the observed UIA offscreen state. False does not guarantee visibility or clickability."
                    },
                    "isSelected": {
                        "type": "boolean", "description": "Match the observed SelectionItem.IsSelected state without selecting an item. Unknown or unsupported is not false. Combine with controlType to exclude unrelated controls before state filtering."
                    },
                    "offset": {
                        "type": "integer", "minimum": 0, "maximum": crate::providers::uia::MAX_LIST_OFFSET, "default": 0,
                        "description": "Skip matches in breadth-first order after all filters. Skipped nodes consume traversal budgets. Name and automationId filters exclude protected controls. An undecidable state or label stops the page with state_unknown, name_unavailable, automation_id_unavailable or class_name_unavailable and no nextOffset. A partial search cannot establish absence."
                    },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 1000 }
                }),
            ),
        },
        ToolDefinition {
            name: "target.resolve",
            title: "Resolve Target",
            description: "Resolve UIA, DOM, OCR, image, guarded point, or window-region targets with evidence. UIA isEnabled and isOffscreen are null if unreadable or unsupported. Optional sessionId scopes non-DOM resolution to the explicit windowHandleHash hint of a live observation session; any supplied windowHandleHash must match. It does not consume observation events or extend the session TTL.",
            capability: "target.resolve",
            provider: "resolver",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: resolve_schema(),
        },
        ToolDefinition {
            name: "target.read",
            title: "Read Control State",
            description: "Read current state of one cached DOM target or window-scoped UIA target without clicking, focusing, writing, waking or capturing. UIA re-finds the control and checks its runtime identity. DOM re-queries the cached page endpoint and locator; identitySemantics=locator_requery does not establish the same node across reads. DOM form state is live; includeValue reads only textarea or type=text input with autocomplete empty/on/off. DOM includeText=true reads filtered DOM-order text nodes from the resolved HTMLElement subtree, not layout-accurate or onscreen text. Newline separators count toward maxChars; input/textarea/select/option, editable and hidden subtrees are excluded. Node/depth exhaustion discards text with textObservation=incomplete. DOM rejects textScope=selection and includeRangeValue=true before page access. DOM includeScroll reads six raw CSS-pixel element metrics only; it preserves negative/fractional offsets and derives no percentages or endpoints. Unknown or unsupported properties return null. includeValue is false by default; on UIA, explicit true reads ValuePattern only after a confirmed non-password check. includeText is independently opt-in and reads a bounded TextPattern sample: textScope=document (default) or selection. Selection reads up to 16 ranges under one shared maxChars budget; it does not call selection-changing APIs. includeRangeValue is independently opt-in for RangeValuePattern numeric state. On UIA, includeScroll is independently opt-in for ScrollPattern scrollability, position percent, view size and known start/end boundaries, without scrolling; samples are sequential, not atomic. On UIA, expansionState reads ExpandCollapsePattern as collapsed, expanded, partiallyExpanded, leafNode or null. DOM samples expansionState in the same evaluation: native HTMLDetailsElement.open maps to expanded/collapsed and takes priority over aria-expanded; other HTMLElements accept only exact aria-expanded tokens true/false. Missing, empty or other tokens and non-HTML elements return null. DOM never infers expansion from CSS or descendant visibility and never reports leafNode or partiallyExpanded. Raw ARIA tokens are not returned; the normalized scalar may appear in evidence, summaries and the original workflow receipts. Replay neither rereads nor returns expansion samples. No expansion action, focus, input, mutation or fallback. Sampled content is returned only in data.values/data.texts/data.rangeValues/data.scrollValues with evidenceLevel standard/debug, never evidence, summaries or workflow receipts. No OCR or clipboard fallback. timeoutMs bounds UIA target search, not a hard COM-call deadline. DOM uses a client CDP I/O budget of min(timeoutMs,2500ms), without cancelling remote JavaScript or a hard browser execution deadline.",
            capability: "target.read",
            provider: "resolver",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: { let mut schema = object_schema(json!({
                "targetId":{"type":"string","minLength":1,"pattern":"\\S"},
                "includeValue":{"type":"boolean","default":false,"description":"Explicitly read a bounded value. UIA requires an unprotected ValuePattern control. DOM supports textarea and type=text input only when autocomplete is empty/on/off. No fallback; values appear only in direct data.values at standard/debug level."},
                "includeText":{"type":"boolean","default":false,"description":"Read bounded text explicitly. UIA uses TextPattern after confirming the control is unprotected. DOM uses filtered_dom_text_nodes in DOM order with newline separators, without layout/viewport/occlusion guarantees, with sampler limits of 2048 inspected nodes including ancestors and separate ancestor/subtree depths of 64, excluding existing locator matching or total browser execution; input/textarea/select/option, editable and hidden subtrees do not return text. Check textObservation, textReturnedChars, textTruncated and textScanComplete. DOM accepts document only. textScope defaults to document; UIA selection reads selected ranges without changing them. No fallback. Text is returned only in data.texts at standard/debug evidence level."},
                "textScope":{"type":"string","enum":["document","selection"],"default":"document","description":"Text source: document for UIA or the resolved DOM HTMLElement subtree; selection is UIA only and requires includeText=true. Reads at most 16 current ranges in provider order under a shared maxChars Unicode-scalar budget, without input, selection changes or clipboard fallback. Empty/caret-only selection returns texts=[]; unsupported selection is not an empty sample. Partial read failures discard all selected text."},
                "textOffset":{"type":"integer","minimum":0,"maximum":65536,"default":0,"description":"UIA document text only: skip this many Unicode scalars before returning at most maxChars. Explicit presence, including zero, requires includeText=true and textScope omitted or document; DOM and selection reads reject it. Each page is a new live read, not a stable snapshot. A continuation is returned only when a probe confirms more text and the next offset is at most 65536. Reaching the offset cap does not establish end of document; inspect textTruncated. No scrolling, selection change or clipboard fallback."},
                "includeScroll":{"type":"boolean","default":false,"description":"Read scroll state without scrolling, focus, writing, input or fallback. UIA requires an explicitly unprotected ScrollPattern control; axis scrollability, percent and view size use strict finite 0..100 numbers, with NoScroll=-1 or unknown values returning null. UIA start/end flags require scrollable=true and a known percent. DOM reads scrollLeft, scrollTop, scrollWidth, scrollHeight, clientWidth and clientHeight from the resolved element only, with unit=css_px and scope=resolved_element; no ancestor/viewport selection. Negative/fractional offsets remain unchanged; no percent, scrollability or endpoint derivation. DOM rejects documentElement/body, input/textarea/select/option/iframe, editable regions and non-HTMLElements with unsupported_control. No layout box returns no_layout_box; invalid metrics return read_failed without partial values or substituted zeros. Samples appear only in direct standard/debug data.scrollValues, never summaries, evidence, audit, target cache or workflow/replay receipts. Failed/late reads and identity loss discard samples. Sequential sample, not an atomic snapshot or proof that no more content will be added."},
                "includeRangeValue":{"type":"boolean","default":false,"description":"UIA only; DOM rejects true before page access. Read RangeValuePattern value, minimum, maximum, smallChange, largeChange and isReadOnly after confirming the control is unprotected. Independent of includeValue/includeText. Numeric properties are returned only in data.rangeValues at standard/debug level, never evidence, summaries or workflow receipts. GetCurrentPropertyValueEx(..., true) requires finite VT_R8 numbers or a VT_BOOL flag, without UIA default-value substitution. Unsupported, failed or non-finite properties are null. This is a sequential sample, not an atomic snapshot. No fallback or write."},
                "maxChars":{"type":"integer","minimum":1,"maximum":16384,"default":4096},
                "timeoutMs":{"type":"integer","minimum":50,"maximum":5000,"default":1000}
            }), &["targetId"]);
                schema.insert("if".into(), json!({"required":["textScope"],"properties":{"textScope":{"const":"selection"}}}));
                schema.insert("then".into(), json!({"required":["includeText"],"properties":{"includeText":{"const":true}},"not":{"required":["textOffset"]}}));
                schema.insert("else".into(), json!({
                    "if":{"required":["textOffset"]},
                    "then":{"required":["includeText"],"properties":{"includeText":{"const":true},"textScope":{"const":"document"}}}
                }));
                schema
            },
        },
        ToolDefinition {
            name: "target.preview",
            title: "Preview Target",
            description: "Return the cached target without reading the live UI, executing an action or capturing frames. cacheAgeMs measures time since this entry was stored, not UI freshness. Resolve again for current properties. includeScreenshot=true is rejected; use screenshot.capture(targetId=...) for explicit target capture.",
            capability: "target.preview",
            provider: "resolver",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "targetId": { "type": "string", "minLength": 1, "pattern": "\\S" },
                    "includeScreenshot": {
                        "type": "boolean",
                        "const": false,
                        "default": false,
                        "description": "Must be omitted or false. target.preview never captures screenshots; includeScreenshot=true returns validation_failed."
                    }
                }),
                &["targetId"],
            ),
        },
        ToolDefinition {
            name: "action.click",
            title: "Click Target",
            description: "Click a resolved UIA/DOM target or explicitly selected compatible Maa target. DOM rejects disabled controls before calling click. Reports route, acknowledgements and session observations. UIA TogglePattern reports toggleChangeVerified for an acknowledged state transition only. SelectionItemPattern reports selectionChangeObserved and selectionVerified for the same item. ListItem InvokePattern only observes selection when readable. ExpandCollapsePattern invoke reports expansionChangeObserved and requires acknowledgement and the requested state for expansionVerified. No automatic intrusive fallback.",
            capability: "action.click",
            provider: "action-router",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "targetId": { "type": "string" },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 },
                    "acknowledgeIntrusive": { "type": "boolean", "default": false },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["targetId"],
            ),
        },
        ToolDefinition {
            name: "action.scroll",
            title: "Scroll Target",
            description: "Scroll a resolved UIA/DOM target or explicitly selected compatible Maa target. Reports route, primitive acknowledgements and session observations. UIA scrollDirectionVerified requires all acknowledgements and a matching change in scroll percentage. Exact distance remains unverified. No automatic intrusive fallback.",
            capability: "action.scroll",
            provider: "action-router",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "targetId": { "type": "string" },
                    "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                    "amount": { "type": "integer", "minimum": 1, "maximum": 20, "default": 3 },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 },
                    "acknowledgeIntrusive": { "type": "boolean", "default": false },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["targetId", "direction"],
            ),
        },
        ToolDefinition {
            name: "action.interact",
            title: "Background-First Human Interaction",
            description: "Dispatch mouse and keyboard actions through UIA/CDP. Compatible Win32 messages require explicit background mode. Reports route, session observations and dispatch status. Win32 background messages retain the preflight top-level thread/process identity through preparation and every original or cleanup post. A failed sampled top-level identity check, including cleanup failure, leaves final window state unknown; checks are not atomic and do not prove HWND generation. Parsed Win32 scroll deltas remain in failure receipts. UIA typeText reports valueChangeObserved and expectedValueObserved separately. valueVerified covers only the immediate control value. TogglePattern clicks report toggleChangeObserved and toggleChangeVerified. SelectionItemPattern clicks report selectionChangeObserved and selectionVerified. ListItem InvokePattern only observes selection when readable. ExpandCollapsePattern invoke reports expansionChangeObserved and requires acknowledgement and the requested state for expansionVerified. Visual changes do not prove the intended outcome. System input requires intrusive authorization. CDP input calls require a matching response id, no error, and an object result to confirm dispatch or release cleanup; a pending release remains recorded.",
            capability: "action.interact",
            provider: "action-router",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: interaction_schema(
                json!({
                    "action": {
                        "type": "string",
                        "description": "expand/collapse require a resolved window-scoped UIA target or native DOM details in auto/semantic mode. An already matching expansion state skips mutation; otherwise one ExpandCollapsePattern call or DOM open assignment is attempted. DOM rejects summary and ARIA-only controls; it does not click, focus, scroll, rewrite ARIA or fall back. Named details groups can close peers. DOM confirms the page before/after and the same connected node within evaluation, not across calls. Later asynchronous changes remain possible; no automatic retry. Workflow replay does not write again. No fallback. target.read reports expansionState; acknowledgement and matching readback do not prove application-level completion. scrollIntoView supports a resolved UIA item or DOM target in auto/semantic mode. DOM uses one Runtime.evaluate with fixed instant/nearest scrolling, without Input.*, focus, click or wheel fallback. Reports nullable viewportIntersectionBefore/After, viewportIntersectionChangeObserved and domTargetMatchedAfter; rectangle intersection does not prove ancestor visibility, no occlusion or clickability. DOM timeoutMs bounds transport waiting, capped at 2500 ms, and does not cancel accepted JavaScript. Unknown dispatch must not be blindly retried. Re-resolve before coordinate input after scrolling. The following ScrollItemPattern/IsOffscreen fields apply only to UIA. Calls ScrollItemPattern.ScrollIntoView without explicit selection, click or focus. Reports scrollIntoViewAcknowledged, offscreenBefore/After and targetInViewObserved. A non-offscreen sample does not prove full visibility or lack of occlusion; verified remains false. No messages, system input or virtualized-item realization fallback.",
                        "enum": [
                            "click",
                            "doubleClick",
                            "rightClick",
                            "longPress",
                            "drag",
                            "hover",
                            "scroll",
                            "scrollIntoView",
                            "setRangeValue",
                            "setToggleState",
                            "setScrollPercent",
                            "expand",
                            "collapse",
                            "typeText",
                            "pressKey",
                            "hotkey"
                        ]
                    },
                    "executionMode": {
                        "type": "string",
                        "enum": ["auto", "background", "semantic", "intrusive"],
                        "description": "auto and semantic require a supported semantic target and action. An unavailable route or unsupported UIA action stops before dispatch with fallbackAttempted=false. No window messages or system input are sent as a fallback. For intrusive input, inspect dispatched and inputEventsInserted. Partial input or failed readback after dispatch must not be replayed.",
                        "default": "auto"
                    },
                    "windowHandleHash": {
                        "type": "string",
                        "description": "Must match the window bound to targetId, if any, after trimming and ignoring ASCII case. Omit for DOM targets. Conflicts stop before wake, capture or dispatch. For intrusive typeText, pressKey and hotkey, a supplied hash must match the foreground window just before SendInput. keyboardForegroundMatched does not verify control focus or delivery. For intrusive click, the supplied or target-bound hash must match the top-level window at the screen point before movement and before button input. Inspect pointerWindowMatched and pointerWindowCheckPhase. A match does not verify the recipient or outcome. No automatic activation or fallback."
                    },
                    "targetId": { "type": "string", "minLength": 1, "pattern": "\\S", "description": "Omit when using only a window or coordinates. A supplied ID must resolve after trimming. Intrusive typeText, pressKey and hotkey reject targetId because system keyboard input cannot address a specific element." },
                    "x": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "y": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "toX": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "toY": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "coordSpace": {
                        "type": "string",
                        "enum": ["screen", "client"],
                        "default": "screen",
                        "description": "For Win32 background routing: physical pixels in screen space or relative to the top-level target client. UIA, OCR and image target bounds are in screen pixels. For these targets, client pointer actions require explicit x and y. Messages use a scoped PMv2 sender; receiver-native units may differ. DOM/CDP explicit x and y are viewport coordinates, not checked against the element. Otherwise the cached center must hit the current DOM query match or a descendant before input and before each press. Inspect domHitTestMatched and domHitTestPhase. A match does not verify the action. Intrusive click requires screen coordinates and explicit x and y for DOM targets."
                    },
                    "button": {
                        "type": "string",
                        "enum": ["left", "right", "middle"],
                        "description": "For Win32 background and CDP mouse button actions, an explicit button overrides the default (right for rightClick, left otherwise). For UIA click, omit button or specify left to invoke the default action. Right and middle return semantic_action_unsupported without dispatch or fallback. Intrusive click accepts only left (default)."
                    },
                    "durationMs": { "type": "integer", "minimum": 0, "maximum": 10000 },
                    "steps": { "type": "integer", "minimum": 1, "maximum": 200, "default": 10 },
                    "deltaX": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64, "description": "Positive scrolls right. Omitted means zero. UIA accepts one nonzero axis and uses only its sign to request three small steps. On provider failure, amount is the planned step count. See dispatchPrimitiveAcknowledgements for acknowledged steps. Win32 background wheel messages require -32768 through 32767 on both axes before wake or dispatch." },
                    "deltaY": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64, "description": "Positive scrolls up. Omitted means zero when deltaX is present, otherwise -120. After parsing, CDP receipts retain both planned deltas in tool coordinates even on failure. Only the CDP request reverses deltaY. Win32 background wheel messages require -32768 through 32767 on both axes before wake or dispatch." },
                    "text": { "type": "string", "description": "Win32 background typeText queues one carriage return per CRLF, CR or LF, without Enter key events. Unicode windows receive UTF-16 WM_CHAR units. Use pressKey for a key action. Queue acknowledgement does not verify the resulting text." },
                    "rangeValue": { "type": "number", "description": "Required only for setRangeValue on a resolved window-scoped UIA target in auto/semantic mode. Calls RangeValuePattern.SetValue once after confirming an unprotected, writable control, finite ordered bounds and an in-range request. Preconditions and readback use strict property reads with UIA defaults disabled; unknown bounds or read-only state stop before dispatch, and an unavailable after-value cannot verify zero. No string parsing, clamping, rounding, step quantization or fallback. Readback compares finite values exactly. Receipts include acknowledgement and comparison flags, not numeric samples. Use target.read(includeRangeValue=true) for an explicit sample." },
                    "toggleState": { "type": "string", "enum": ["on", "off"], "description": "Required only for setToggleState on a resolved window-scoped UIA target or native DOM checkbox in auto/semantic mode. DOM supports only binary native input[type=checkbox], rejects disabled/indeterminate/radio/custom controls before dispatch, and checks and clicks at most once in the same evaluation. Matching state causes no click/events. Immediate same-node readback confirms state; no polling, focus, scroll, screenshot or input fallback. Cancellation/reversion is not retried. Page identity checks do not prevent same-page navigation. Workflow replay does not repeat the click. For UIA, a matching known state skips Toggle; otherwise at most one Toggle is attempted, followed by independent strict readback. An acknowledged mutation with a known opposite state receives read-only convergence checks at 10 ms intervals, with a 250 ms scheduling budget and at most 26 after-samples. No polling for no-op, failed acknowledgement, unknown or indeterminate state. Identity is rechecked before/after additional samples. The budget is not a hard COM-call deadline. Unknown or indeterminate initial state stops before dispatch. No cycling or fallback. toggleAlreadySatisfied requires a matching second sample; toggleStateVerified requires an acknowledged mutation and matching readback. Neither proves application-level completion or atomicity." },
                    "horizontalPercent": { "type":"number", "minimum":0, "maximum":100, "description":"Only for setScrollPercent on a resolved window-scoped UIA target in auto/semantic mode. At least one axis is required. Omitted axes remain unchanged via ScrollPattern.NoScroll. Specified axes must be confirmed scrollable with a known current percentage. One SetScrollPercent call at most; no clamping, rounding, fallback or pixel conversion. A matching state skips mutation and is sampled again. Readback is strict and compares requested percentages exactly; provider quantization can leave a successful dispatch unmatched. Receipts contain comparison flags only; target.read(includeScroll=true) explicitly samples positions. Samples are sequential, not atomic or proof of application completion." },
                    "verticalPercent": { "type":"number", "minimum":0, "maximum":100, "description":"Vertical setScrollPercent position; 0 is start and 100 is end. See horizontalPercent for shared constraints. Omitted means leave this axis unchanged." },
                    "key": { "type": "string" },
                    "keys": {
                        "type": "array",
                        "description": "Hotkey key names. Intrusive mode accepts 2–5 keys: distinct modifier families first, exactly one non-modifier last, and no combo field. Samples requested keys and all modifiers before dispatch; an observed held key stops input. Sends one down/reverse-up batch. Partial insertion attempts one reverse key-up cleanup batch; check cleanup acknowledgements and pendingReleaseCount, never replay automatically. Samples and SendInput counts do not verify global key state, focus, delivery or application outcome.",
                        "items": { "type": "string" }
                    },
                    "combo": { "type": "string", "description": "Hotkey keys separated by +. In intrusive mode, use either combo or keys, not both; the same bounded modifier-first rules apply. Example: Ctrl+Shift+S. No activation or automatic fallback." },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 },
                    "minimizedStrategy": {
                        "type": "string",
                        "enum": ["report_only", "background_wake"],
                        "default": "report_only",
                        "description": "Applies to explicit background messages. background_wake attempts to restore without activation. minimizedWakeApplied records the wake. A lost or changed top-level handle, thread or process at handoff blocks dispatch with visualTargetIdentityPhase=after_wake even when verifyVisualChange is off. Continuing requires wakeTargetIdentityMatched=true (thread/process), wakeForegroundPreserved=true and wakeCursorPreserved=true. After a successful shared-desktop restore, after 50 ms recheck foreground and cursor against pre-wake samples and require a confirmed wakeSettledZOrder.boundary (absolute_bottom or immediate_shell_predecessor). wakeSettledMinimized records the minimized state at this check, is null on identity loss and is omitted when the check did not run. windowStateChanged compares initial and final minimized states, or is null if either sample is missing. A minimized policy block or failed wake check reports dispatchStage=before_dispatch and captureAttempted=false, even if the window was restored."
                    },
                    "verifyVisualChange": { "type": "boolean", "default": false, "description": "Compare reliable before/after frames from the same capture route for explicit background messages. Check the top-level HWND, thread and process across each capture. Capture directly from the checked HWND. If identity is lost during capture, preserve readback progress but mark the discarded sample captureOutputDelivered=false and captureReliable=false. Identity loss before dispatch blocks messages. Later identity loss preserves dispatch and skips comparison. A baseline capture that cannot confirm unchanged foreground and cursor blocks messages with baseline_session_unconfirmed and dispatchStage=before_dispatch. Capture failure alone does not block dispatch. Follow-up failures preserve dispatch evidence. Inspect visualTargetIdentityMatched and visualTargetIdentityPhase in evidence or verification. Route changes return visualChangeObserved=null. After a successful baseline, partial or unconfirmed dispatch skips comparison with verification.reason=action_dispatch_partial_or_unconfirmed. Inspect the target before retrying. Every recorded capture must report backgroundSafe=true for the action to report backgroundSafe=true. verification.observationCompleted is false if comparison failed or was skipped. Frame differences never verify the intended action." },
                    "verifyDelayMs": { "type": "integer", "minimum": 20, "maximum": 1000, "default": 80 },
                    "verifyMinChangeRatio": { "type": "number", "minimum": 0.0001, "maximum": 1.0, "default": 0.001, "description": "With verifyVisualChange, verification.changeRatioMet compares the changed pixel fraction to this threshold. Smaller changes still set visualChangeObserved=true. A resize or incomparable frames yield no pixel ratio. Meeting the threshold does not verify the action." },
                    "acknowledgeIntrusive": { "type": "boolean", "default": false },
                    "expectedImpact": interaction_impact_schema(),
                    "reason": { "type": "string" }
                }),
            ),
        },
        ToolDefinition {
            name: "screenshot.capture",
            title: "Capture Screenshot",
            description: "Capture an explicitly selected window or DOM page with reliability, wake and session observations. The default cooldown is shared across both routes. On budget_exceeded, wait evidence.retryAfterMs milliseconds when present; screenshot_in_progress has no known finish time. DOM capture validates the first PNG frame and stream end, retaining CDP and file-output stages without replay. Win32 PrintWindow fallback normalizes complete target-native frames to physical outer bounds, reports source dimensions/resampling, and rejects oversized bounds instead of clipping. Rejected worker reply identities report the first mismatched field in printWindowWorker.replyIdentityMismatch. Parsed worker headers retain printWindowWorker.replyVersionExpected and replyVersionReported, including rejected versions. printWindowWorker.workerReplyHeaderParsed marks a syntactically valid JSON header, including progress and identity-rejected headers; printWindowWorker.workerReplyReceived marks an identity-accepted terminal reply. Neither field proves complete frame readback or action success. These diagnostics do not admit a mismatched frame or verify an action. printWindowWorker.workerReportedError retains the validated worker-reported code/message/payload alongside later IPC/exit failures; it does not verify delivery or actions. Produced pixels do not verify intended actions. Does not fall back to the active foreground window.",
            capability: "screenshot.capture",
            provider: "capture-router",
            risk: ToolRisk::Observe,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "windowHandleHash": { "type": "string", "description": "When combined with targetId, the target must identify the same window after trimming and ignoring ASCII case. Omit for DOM targets. Conflicts stop before wake or capture." },
                    "targetId": { "type": "string" },
                    "region": &*CAPTURE_REGION_SCHEMA,
                    "saveFile": { "type": "boolean", "default": true, "description": "Set false only for a direct screenshot.capture with includePixels=true or MCP includeImage=true. Returns the validated PNG from bounded memory without creating a screenshot file or path. fileSaved=false and pngSource=memory distinguish this output from saved-file readback. Workflow steps require the default saved-file mode." },
                    "includePixels": { "type": "boolean", "default": false, "description": "Prepare the completed PNG as data.pngBase64. Use evidenceLevel=standard or debug for pixels. The summary reports only pngBase64Length for the encoded image. The PNG limit is 16 MiB before Base64 encoding. For window captures, check pngDimensions and skip transparent 1x1 placeholders (pngPlaceholder=true, allBlackFrame=null). Read, size, content or budget failure returns an error with capture evidence and captureOutputDelivered=false. With pngSource=file, compare bytes and pngBytesRead for inline_png_size_mismatch. Memory output does not perform file readback. inline_png_content_mismatch means the SHA-256 check could not confirm the provider output. pngInlinePrepared reports local preparation only." },
                    "captureCursor": { "type": "boolean", "default": false, "description": "Request cursor inclusion on WGC only. wgcCursorSettingAcknowledged reports setter success, failure or null when not attempted. Check captureRoute separately. Cursor pixels are not verified." },
                    "minimizedStrategy": {
                        "type": "string",
                        "description": "For Win32 captures, background_wake requests restoration without activation. Continuing requires wakeTargetIdentityMatched=true (thread/process), wakeForegroundPreserved=true and wakeCursorPreserved=true. After a successful shared-desktop restore, after 50 ms recheck foreground and cursor against pre-wake samples and require a confirmed wakeSettledZOrder.boundary (absolute_bottom or immediate_shell_predecessor). wakeSettledMinimized records the minimized state at this check, is null on identity loss and is omitted when the check did not run. When sampled, evidence.windowState records the pre-capture state (minimized, visible or hidden). A covered window can be visible. Check windowMinimizedAfter for the final sample.",
                        "enum": ["report_only", "background_wake"],
                        "default": "report_only"
                    },
                    "reason": { "type": "string" }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "ocr.read",
            title: "Read Window Text",
            description: "Read OCR lines or words from one capture of an explicit window without waking it, saving a screenshot or creating a target. Use evidenceLevel=standard or debug for data.lines or data.words; summary omits recognized text. Each item includes index, text (up to 512 Unicode scalar values), textTruncated, frameBounds in full-frame pixels and bounds in screen coordinates.",
            capability: "ocr.read",
            provider: "windows-rust",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: ocr_read_schema(),
        },
        ToolDefinition {
            name: "window.list",
            title: "List Windows",
            description: "List visible top-level windows through the Rust Win32 provider. Filter by windowHandleHash, processName, processId, titleContains or titleExact, and className before applying offset and limit. If a possible match needs an unreadable process name, processNameFilterComplete=false and observationCompleted=false. An unreadable or possibly truncated title has titleReadComplete=false. When a possible match needs that title, titleFilterComplete=false and observationCompleted=false independently of the result limit. Each row includes monitor bounds, workArea and primary in physical_screen pixels when monitor.available=true. Selection uses largest intersection or nearest when off-screen, and pre-minimize bounds for minimized windows. Failed monitor/DPI reads return null geometry with an independent reason, without primary-screen fallback. These are live snapshots, not reserved layouts.",
            capability: "window.read",
            provider: "windows-rust",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: window_selector_schema(
                json!({
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 50 },
                    "offset": {
                        "type": "integer", "minimum": 0, "maximum": u32::MAX, "default": 0,
                        "description": "Skip this many confirmed matches. Use nextOffset with the same filters for the next page. An incomplete filter suppresses nextOffset. Each call enumerates live windows, so rows can move between pages. Only offset=0 can establish a unique match for windowFromStep."
                    },
                    "includeUntitled": { "type": "boolean", "default": false },
                    "windowHandleHash": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Recheck a visible window from an earlier result. Outer whitespace and ASCII case are ignored. Combine with processId, processName, className or a title to narrow the match. Handles can be reused. Set includeUntitled=true to include windows without a title."
                    },
                    "processId": process_id_schema(
                        "Return only windows owned by this process. Combine with a title filter and includeUntitled before applying limit. A complete search with exactly one match returns summary.windowHandleHash. An unreadable process ID on a possible match sets processIdFilterComplete=false and observationCompleted=false. Windows can reuse process IDs after exit."
                    ),
                    "className": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Exact, case-sensitive Win32 class name, as in window_present and window_absent. Spaces are significant. A complete search with exactly one match returns summary.windowHandleHash. An unreadable class on a possible match sets classNameFilterComplete=false and observationCompleted=false."
                    },
                    "titleContains": {
                        "type": "string", "minLength": 1, "pattern": "\\S",
                        "description": "Match a non-blank literal substring before applying limit. ASCII letters ignore case. Spaces are significant. Only readable matching titles qualify, even with includeUntitled=true. A complete search with exactly one match returns summary.windowHandleHash. Use standard evidence for the full rows."
                    }
                }),
            ),
        },
        ToolDefinition {
            name: "window.active",
            title: "Active Window",
            description: "Return foreground window metadata and permission boundary evidence through the Rust Win32 provider. The window row includes monitor bounds, workArea and primary in physical_screen pixels when monitor.available=true. Selection uses largest intersection or nearest when off-screen, and pre-minimize bounds for minimized windows. Failed monitor/DPI reads return null geometry with an independent reason, without primary-screen fallback. This is a live snapshot, not a reserved layout.",
            capability: "window.read",
            provider: "windows-rust",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(json!({}), &[]),
        },
        ToolDefinition {
            name: "window.isolation",
            title: "Window Desktop Placement & Routing",
            description: "Inspect Windows 11 virtual desktop placement, framework routing hints or loopback CDP endpoints. Explicit move_to_desktop changes window placement and independently reads back the target desktop ID; it does not create an isolated execution plane.",
            capability: "window.isolation",
            provider: "windows-rust",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "action": {
                        "type": "string",
                        "enum": ["inspect", "capability_matrix", "discover_cdp", "move_to_desktop"],
                        "default": "inspect"
                    },
                    "windowHandleHash": { "type": "string" },
                    "desktopId": { "type": "string", "description": "For move_to_desktop: 8-4-4-4-12 hexadecimal UUID with one optional pair of braces. If dispatch is confirmed or uncertain on failure, use inspect instead of repeating the move." },
                    "cdpPorts": {
                        "type": "array",
                        "items": { "type": "integer", "minimum": 1, "maximum": 65535 },
                        "maxItems": 16
                    },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 2000, "default": 150 }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "isolation.session",
            title: "Owned Desktop Control Session",
            description: "Own a bounded non-input Win32 desktop and kill-on-close Job. Explicit startWorker requires the exec acknowledgement and reason, then capture/find/interact use a private native worker and independently scoped owned-job windows. UIA invoke/value/scroll/select and target capture are compatibility-dependent. Switching capture routes resets the frame baseline for that target only, with visualChangeObserved=null. PrintWindow and untimed WGC frames retain the latest valid WGC composition time for this target across route switches. Older WGC frames keep the image available and report stale_observation, baselineUnchanged=true and visualChangeObserved=null. Capture defaults to report_only; explicit background_wake can change window state and retains failed safety checks and capture failures. Manager queue deadlines block expired requests before execution; inspect without sessionId retains up to eight expiredRequestReceipts keyed by requestId. Admitted calls are not cancelled by the reply deadline. TTL expiry runs cleanup without a caller request and stores its dispatch and available foreground/cursor observations as ttlCleanup; it does not replace lastOperation. Failed TTL cleanup remains inspectable and explicit close can retry. A launch rejected by an already sealed session reports cleanupAttempted=false and preserves the original cleanupReason and ttlCleanup; only explicit close retries cleanup. Missing manager/worker replies retain unknown native progress; parent endpoints alone do not establish background safety. No desktop switch, system input, message fallback or arbitrary-app guarantee is provided. This same-user plane is not a security sandbox.",
            capability: "isolation.process",
            provider: "windows-rust",
            risk: ToolRisk::Exec,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_ISOLATED_EXECUTION"),
            input_schema: object_schema(json!({
                "action": { "type": "string", "enum": ["create", "launch", "inspect", "close", "startWorker", "capture", "find", "interact"], "default": "inspect", "description": "Missing replies, confirmed or possible dispatch, or an applied wake on failure return recoverable=false. Do not replay automatically. Match requestId to lastOperation or expiredRequestReceipts; requestExpiredBeforeExecution=true confirms no execution. After close succeeds, workerProcessHandleRetained=false indicates that the session released its worker object. An archived inspect or repeated close reports cleanupAttempted=false and keeps the prior workerCleanup observations. Check workerExitObserved separately from workerRequestThreadReleased and workerStderrThreadReleased. workerIoReleased does not rule out workerRequestThreadPanicked or workerStderrThreadPanicked. A panic status is null until the thread has been joined." },
                "sessionId": { "type": "string" },
                "windowHandleHash": { "type": "string", "description": "Owned window hash returned by this session's inspect; not imported into ordinary desktop tools." },
                "ttlMs": { "type": "integer", "minimum": 1000, "maximum": 600000, "default": 60000 },
                "memoryLimitMiB": { "type": "integer", "minimum": 128, "maximum": 1024, "default": 512 },
                "executable": { "type": "string", "description": "Absolute local .exe path; no shell or PATH lookup." },
                "arguments": { "type": "array", "items": { "type": "string" }, "maxItems": 64 },
                "cwd": { "type": "string" },
                "includePixels": { "type": "boolean", "default": false, "description": "For capture, use evidenceLevel=standard or debug to read data.workerResult.pngBase64. The summary reports only pngBase64Length for the encoded image." },
                "minimizedStrategy": { "type": "string", "enum": ["report_only", "background_wake"], "default": "report_only", "description": "Capture only. Explicit background_wake may restore the target without activation; failed safety checks retain the resulting state and do not continue capture." },
                "operation": { "type": "string", "enum": ["invoke", "setValue", "scroll", "select"], "default": "invoke", "description": "UIA readback is separate from dispatch. valueVerified, selectionVerified, scrollDirectionVerified and invoke via TogglePattern (toggleChangeVerified) or SelectionItemPattern (selectionVerified) require acknowledgement, matching state or movement and a successful post-dispatch window identity check. ListItem InvokePattern only observes selection when readable. ExpandCollapsePattern invoke reports expansionChangeObserved and requires acknowledgement and the requested state for expansionVerified." },
                "executionMode": { "type": "string", "enum": ["semantic"], "default": "semantic" },
                "selectors": { "type": "object", "properties": {
                    "name": { "type": "string" }, "automationId": { "type": "string" },
                    "controlType": { "type": "string" }, "className": { "type": "string" },
                    "runtimeIdHash": { "type": "string" }
                }, "additionalProperties": false },
                "text": { "type": "string", "description": "For select on a UIA container, supply a non-blank exact name matching one selectable descendant. Duplicate names return ambiguous_target. Direct selection acts on the target itself." },
                "direction": { "type": "string", "enum": ["up", "down", "left", "right"], "default": "down" },
                "units": { "type": "integer", "minimum": 1, "maximum": 20, "default": 3, "description": "Planned UIA small scroll steps. See interactionPlan in the receipt and lastOperation. dispatchPrimitiveAcknowledgements counts acknowledged calls. scrollDirectionVerified covers only the observed direction after all steps and the window identity check." },
                "timeoutMs": { "type": "integer", "minimum": 0, "maximum": 2000, "default": 1000 },
                "acknowledgeIntrusive": { "type": "boolean" },
                "reason": { "type": "string" }
            }), &[]),
        },
        ToolDefinition {
            name: "clipboard.get",
            title: "Read Clipboard",
            description: "Read Win32 clipboard metadata. clipboard.sequenceNumber is the nonzero write-precondition token, or null when unavailable; it is sampled after text rendering while the clipboard is open. clipboard.textAvailable distinguishes an available Unicode text format (even empty) from no text format. Only includeText=true returns text, returnedLength and truncated. Use standard evidence for the provider result; the default summary may show a shorter textPreview. Clipboard text is not logged.",
            capability: "clipboard.read",
            provider: "windows-rust",
            risk: ToolRisk::Read,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(
                json!({
                    "includeText": { "type": "boolean", "default": false },
                    "maxChars": {
                        "type": "integer", "minimum": 0, "maximum": 200000, "default": 200000,
                        "description": "Limit the requested text prefix in UTF-16 code units. length counts the full text; returnedLength excludes any split surrogate pair. truncated indicates a shortened prefix before summarization."
                    }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "clipboard.set",
            title: "Write Clipboard",
            description: "Write clipboard text through the Rust Win32 provider when clipboard write capability is explicitly enabled. Optional expectedSequenceNumber checks the current sequence while the clipboard is open, before clearing; mismatch or unknown sequence leaves it unchanged. Omission preserves unconditional replacement. This is a single pre-write check, not a lasting lock or content comparison; 32-bit sequence numbers can wrap and delayed rendering can defer changes. The replacement is prepared before clearing existing text. If setting new text fails after the clear, evidence includes clipboardEmptied=true and the call is non-recoverable; inspect the clipboard before any manual retry.",
            capability: "clipboard.write",
            provider: "windows-rust",
            risk: ToolRisk::Optional,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_CLIPBOARD_WRITE"),
            input_schema: object_schema(
                json!({
                    "text": { "type": "string", "description": "Text without NUL (U+0000) characters." },
                    "expectedSequenceNumber": { "type": "integer", "minimum": 1, "maximum": 4294967295_u64, "description": "Use a non-null clipboard.sequenceNumber from clipboard.get. A mismatch or unavailable current sequence rejects the write without clearing. Re-read and confirm before choosing a new expectation; never retry by silently refreshing it. observedSequenceNumber in a guarded write receipt is the pre-write sample, not a token for a later write." }
                }),
                &["text"],
            ),
        },
        ToolDefinition {
            name: "window.setBounds",
            title: "Set Window Bounds",
            description: "Move and resize a visible, non-minimized, non-maximized top-level window once without requesting activation or Z-order changes. Coordinates are physical_screen GetWindowRect outer bounds, including invisible resize borders, not window.list DWM visible bounds. Negative origins are allowed; no clipping, centering, restoration, input or fallback. SetWindowPos acknowledgement and exact independent readback are separate. A matching no-op is not dispatched or verified. Application constraints can cause verification_failed after dispatch; never blindly repeat. Synchronous application window procedures are not hard-cancelled. Layout changes are visible; NOACTIVATE does not guarantee application focus preservation.",
            capability: "window.geometry",
            provider: "windows-rust",
            risk: ToolRisk::LowImpact,
            default_visible: true,
            enable_env: None,
            input_schema: object_schema(json!({
                "windowHandleHash": {"type":"string", "minLength":1},
                "left": {"type":"integer", "minimum":i32::MIN, "maximum":i32::MAX},
                "top": {"type":"integer", "minimum":i32::MIN, "maximum":i32::MAX},
                "width": {"type":"integer", "minimum":1, "maximum":i32::MAX},
                "height": {"type":"integer", "minimum":1, "maximum":i32::MAX}
            }), &["windowHandleHash", "left", "top", "width", "height"]),
        },
        ToolDefinition {
            name: "window.focus",
            title: "Focus Window",
            description: "Focus a top-level window through the Rust Win32 provider; intrusive and hidden by default.",
            capability: "window.foreground",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_WINDOW_FOREGROUND"),
            input_schema: object_schema(
                json!({
                    "windowHandleHash": { "type": "string" },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["windowHandleHash"],
            ),
        },
        ToolDefinition {
            name: "window.restore",
            title: "Restore Window",
            description: "Restore a minimized top-level window through the Rust Win32 provider; restoreMaximized=true explicitly requests normal (not minimized or maximized) state. May change foreground and layout; intrusive and hidden by default. No automatic retry or input fallback.",
            capability: "window.restore",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_WINDOW_RESTORE"),
            input_schema: object_schema(
                json!({
                    "windowHandleHash": { "type": "string" },
                    "restoreMaximized": { "type": "boolean", "default": false, "description": "False preserves minimized-only restoration, including a maximized restore destination. True requests normal state with at most one ShowWindow call and independent identity-bound readback; normal windows are no-ops. ShowWindow previous-visibility return is not success acknowledgement. Confirm minimized=false and maximized=false before window.setBounds. Workflow replay does not repeat restoration." },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["windowHandleHash"],
            ),
        },
        ToolDefinition {
            name: "input.type",
            title: "Type Text",
            description: "Intrusive keyboard fallback; hidden by default. inputEventsInserted counts Win32 events, not characters. Do not repeat partially inserted text.",
            capability: "input.keyboard",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD"),
            input_schema: object_schema(
                json!({
                    "text": { "type": "string" },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["text"],
            ),
        },
        ToolDefinition {
            name: "input.key",
            title: "Press Key",
            description: "Intrusive keyboard fallback; hidden by default. Partial Win32 input returns dispatched=null. Check key state before continuing.",
            capability: "input.keyboard",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_KEYBOARD"),
            input_schema: object_schema(
                json!({
                    "key": { "type": "string" },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["key"],
            ),
        },
        ToolDefinition {
            name: "pointer.move",
            title: "Move Pointer",
            description: "Intrusive Win32 pointer movement; hidden by default. Cursor readback must match the requested position. Failure can still report dispatched=true.",
            capability: "input.pointer",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER"),
            input_schema: object_schema(
                json!({
                    "x": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "y": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["x", "y"],
            ),
        },
        ToolDefinition {
            name: "pointer.click",
            title: "Pointer Click",
            description: "Intrusive Win32 left click; hidden by default. Checks cursor position before sending button events. Inspect pointerClicked and inputEventsInserted after failure. Do not repeat a partial or acknowledged action.",
            capability: "input.pointer",
            provider: "windows-rust",
            risk: ToolRisk::Intrusive,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_INTRUSIVE_POINTER"),
            input_schema: object_schema(
                json!({
                    "x": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "y": { "type": "integer", "minimum": -2147483648_i64, "maximum": 2147483647_i64 },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["x", "y"],
            ),
        },
        ToolDefinition {
            name: "exec.run",
            title: "Run Command",
            description: "Run a local argv command; hidden by default. Success requires exit code 0 without timeout. Nonzero exit (process_failed) and timeout stop workflows. processScope defaults to direct_child, which does not manage descendants. Windows-only owned_tree admits a suspended process to a private Job before resuming, then ends remaining descendants when the direct child exits, times out or fails. It requires confirmed tree cleanup for success and never falls back to unmanaged execution. Check evidence.dispatched and treeCleanupCompleted before retrying. Standard or debug evidence includes captured output even on nonzero exit or timeout.",
            capability: "exec.run",
            provider: "exec",
            risk: ToolRisk::Exec,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_EXEC"),
            input_schema: object_schema(
                json!({
                    "argv": { "type": "array", "items": { "type": "string" }, "minItems": 1 },
                    "cwd": { "type": "string" },
                    "processScope": { "type": "string", "enum": ["direct_child", "owned_tree"], "default": "direct_child" },
                    "timeoutMs": { "type": "integer", "minimum": 100, "maximum": 60000, "default": 5000 },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "reason": { "type": "string" }
                }),
                &["argv"],
            ),
        },
        ToolDefinition {
            name: "admin.request",
            title: "Admin Request",
            description: "Create a pending admin request without elevating the agent. The request file retains supplied expectedImpact. Evidence includes requestCreated, requestId, status, elevated and auditRecorded on success. An audit failure does not undo a created request; do not resubmit it.",
            capability: "admin.request",
            provider: "admin-broker",
            risk: ToolRisk::Admin,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_ADMIN_REQUEST"),
            input_schema: object_schema(
                json!({
                    "action": { "type": "string" },
                    "reason": { "type": "string" },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema()
                }),
                &["action"],
            ),
        },
        ToolDefinition {
            name: "maa.run",
            title: "Scan Maa Pipeline",
            description: "Scan a gated Maa pipeline without dispatch (dryRun defaults to true). Native execution (dryRun=false and execute=true) returns provider_unavailable. Mock execution reports simulated=true. A successful scan or simulation does not execute the pipeline.",
            capability: "maa.pipeline",
            provider: "maa",
            risk: ToolRisk::Workflow,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_MAA_PIPELINE"),
            input_schema: object_schema(
                json!({
                    "pipeline": { "type": "object", "additionalProperties": true },
                    "windowHandleHash": { "type": "string" },
                    "dryRun": { "type": "boolean", "default": true },
                    "execute": { "type": "boolean", "default": false },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "expectedImpact": expected_impact_schema(),
                    "reason": { "type": "string" }
                }),
                &["pipeline"],
            ),
        },
        ToolDefinition {
            name: "workflow.run",
            title: "Run Workflow",
            description: "Run a gated serial workflow of allowlisted tools. Preview and execution validate patched step arguments against tool schemas before any step runs. Check evidence.inputPath on validation failure. Results include adminRequestIds, observationSessionIds and savedScreenshots by zero-based step index. Fresh successful workflows return target.list pages in data.controlLists by step index at standard/debug evidence level. They also return ocr.read pages in data.ocrReads and target.read samples in data.targetReads by step index. Target samples require their existing includeText/includeValue/includeRangeValue/includeScroll options. Sample arrays and textNextOffset are omitted from summary, step receipts, audit and replay cache. Replay returns historical targetReadSummaries with readContentOmitted=true, never targetReads or a live continuation cursor; use a new read for current content. Failed workflows return no earlier read content. OCR text is omitted from summary, step receipts, audit and replay cache. Replay returns historical ocrReadSummaries with textOmitted=true, never ocrReads or recognized text; a new read captures again. Summary and step receipts omit controls; audit and replay cache never retain rows. Replay returns historical controlListSummaries with controlsOmitted=true, not controlLists; pagination metadata is historical. To recover rows after a lost reply, issue a new read-only discovery request; the same key never enumerates again. Successful workflows also return targetIds by step index for target.resolve and observe.waitFor matches that yield a target, usable for target.preview in the same runtime. IDs are historical on replay; resolve again for current state. Check evidence on failure or evidence.priorFailure on a refused retry. A failed start's observationCleanupSessionId is only for observe.stop. After a lost reply, check audit.query with includeSummary=true for recovery IDs. savedScreenshots records PNGs written by screenshot.capture or automation.step verification: fileName is under the runtime screenshots directory; check captureReliable and pngPlaceholder before use. Replay returns historical receipts, not current file, approval or session status. evidence.auditRecorded reports the workflow audit write, not request creation. Do not resubmit requests after an audit failure.",
            capability: "workflow.run",
            provider: "workflow",
            risk: ToolRisk::Workflow,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_WORKFLOW"),
            input_schema: object_schema(
                json!({
                    "steps": {
                        "type": "array",
                        "maxItems": 20,
                        "items": {
                            "type": "object",
                            "properties": {
                                "tool": { "type": "string" },
                                "arguments": { "type": "object" },
                                "targetFromStep": {
                                    "type": "integer", "minimum": 0, "maximum": 18,
                                    "description": "For target.read, target.preview, screenshot.capture, action.interact, action.setValue or action.select: use the target ID from an earlier target.resolve in this run (zero-based index). target.list also accepts it, binding rootTargetId instead of targetId, and requires a window-scoped UIA resolve source. Omit its explicit rootTargetId. Omit arguments.targetId, arguments.windowHandleHash, windowFromStep and sessionFromStep. target.read requires a DOM or window-scoped UIA source. DOM accepts filtered document text and raw resolved-element scroll metrics; it rejects explicit textOffset (including zero), textScope=selection and includeRangeValue=true before execution. action.setValue and action.select require a DOM or UIA source and the optional semantic actions switch; value must be a string (setValue accepts an empty string). Actions retain their normal route, identity and permission checks; binding grants no fallback or authorization. Missing source IDs stop at the source before later steps. Preview shows targetBindings without resolving targets. Replays retain historical receipts without rereading or repeating actions. Values stay out of workflow receipts."
                                },
                                "windowFromStep": {
                                    "type": "integer", "minimum": 0, "maximum": 18,
                                    "description": "For observe.start, screenshot.capture, window.setBounds, target.list, ocr.read, non-DOM target.resolve or polling observe.waitFor (UIA, text, image or frame_changed): reference an earlier filtered window.list with offset=0 or observe.waitFor with condition=window_present (zero-based index). Execution stops at that step unless the search is complete with exactly one match. Omit sessionId and sessionFromStep on directly bound steps. Omit window hashes on bound steps and their sessionFromStep consumers. Omit requestKey on the start and targetId on the capture, target.list or window.setBounds. Bound window.setBounds still requires left, top, width and height; it retains normal geometry, identity and independent readback checks without input or fallback. Preview shows windowBindings without selecting or moving a window. Replays retain historical receipts without searching again or repeating layout changes."
                                },
                                "sessionFromStep": {
                                    "type": "integer", "minimum": 0, "maximum": 18,
                                    "description": "For observe.snapshot, observe.events, observe.waitFor, observe.stop or target.resolve: use the session from an earlier observe.start without requestKey (zero-based index). Omit arguments.sessionId. A bound target.resolve requires a non-DOM kind and the start's explicit window scope. A bound observe.waitFor requires includeUiaEvents=true and uia_present, uia_absent, uia_toggle_state, uia_expansion_state, uia_range_value, uia_value_equals, uia_enabled, uia_disabled, uia_onscreen, uia_offscreen, uia_selected or uia_unselected on the same window. uia_range_value independently reads RangeValue.Value within at least one inclusive minimumRangeValue/maximumRangeValue bound. uia_expansion_state independently reads ExpandCollapsePattern state and requires expectedExpansionState; no input, wake, capture or action replay. Plan retries use the workflow idempotencyKey. Preview shows sessionBindings. Stop explicitly; failure skips later steps by default. Inspect observationSessionIds for cleanup."
                                },
                                "alwaysRun": {
                                    "type": "boolean",
                                    "description": "Only on observe.stop with sessionFromStep. When true, also attempt this stop after an earlier step fails, only if its start succeeded in this run. Preview shows alwaysRunStops. Inspect observationStops by stop index for releasedBuffers and nativeHandlerRemovalAcknowledged where applicable. Retry an unconfirmed stop separately with observationSessionIds[source]. Replays never run cleanup."
                                }
                            },
                            "required": ["tool"],
                            "additionalProperties": false
                        }
                    },
                    "recoveryPatches": {
                        "type": "array",
                        "maxItems": 8,
                        "items": {
                            "type": "object",
                            "properties": {
                                "stepIndex": { "type": "integer", "minimum": 0, "maximum": 19 },
                                "arguments": { "type": "object", "additionalProperties": true }
                            },
                            "required": ["stepIndex"],
                            "additionalProperties": false
                        }
                    },
                    "dryRun": { "type": "boolean" },
                    "expectedPlanId": { "type": "string" },
                    "idempotencyKey": idempotency_key_schema(),
                    "replayOnly": replay_only_schema(),
                    "recoveryPatchSourceAuditId": { "type": "string" },
                    "acknowledgeIntrusive": { "type": "boolean" },
                    "reason": { "type": "string" }
                }),
                &["steps"],
            ),
        },
        ToolDefinition {
            name: "audit.query",
            title: "Query Audit",
            description: "Query local audit records newest first. Use standard evidence for records. When scanTruncated=true, pass nextCursor as cursor even if count=0. unreadableRecords counts invalid lines on this page and, with since or before, missing or invalid timestamps. scanComplete requires reaching the start of the log without unreadable records on any page. Filter by action and idempotencyKey with includeSummary=true. For automation.step (recordAudit=true), check summary.actionDispatched (null if unknown), windowEffectPossible and failedStep. For workflow.run: Check summary.adminRequestIds and observationSessionIds even on failure. For observe.stop only, check observationCleanupSessionId. IDs are historical. Failed runs can include summary.failedStepIndex (zero-based), failedStep and sideEffectObserved (includes uncertain dispatch). Missing IDs or a false flag do not prove retry safety.",
            capability: "audit.query",
            provider: "audit",
            risk: ToolRisk::Read,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_AUDIT_QUERY"),
            input_schema: object_schema(
                json!({
                    "auditId": { "type": "string" },
                    "planId": { "type": "string" },
                    "idempotencyKey": { "type": "string" },
                    "sourceAuditId": { "type": "string" },
                    "recoveryPatchSourceAuditId": { "type": "string" },
                    "action": { "type": "string" },
                    "outcome": { "type": "string", "enum": ["success", "failure"] },
                    "since": { "type": "string", "description": "Inclusive RFC 3339 timestamp with UTC offset (e.g. 2026-05-30T00:00:00Z). Blank omits this bound." },
                    "before": { "type": "string", "description": "Exclusive RFC 3339 upper bound with UTC offset. Must be later than since. Blank omits this bound. Retain both bounds when paging." },
                    "cursor": { "type": "string", "minLength": 1, "maxLength": 90, "description": "Use nextCursor with the same filters for older records. You may change limit, maxScan and includeSummary. Omit cursor to see new entries or restart after log replacement." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 10 },
                    "maxScan": { "type": "integer", "minimum": 1, "maximum": 1000, "default": 200 },
                    "includeSummary": { "type": "boolean", "default": false }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "dom.find",
            title: "Find DOM Node",
            description: "Optional CDP DOM resolver; hidden unless DOM provider is enabled. The runtime-local targetId identifies a page and locator, not a fixed node. DOM script actions re-evaluate the locator.",
            capability: "dom.provider",
            provider: "dom",
            risk: ToolRisk::Optional,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER"),
            input_schema: object_schema(
                json!({
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "role": { "type": "string" },
                    "pageId": { "type": "string", "description": "Exact CDP page ID. All non-empty page filters must match. A direct WebSocket checks only its attached page using Target.getTargetInfo." },
                    "pageUrl": { "type": "string", "description": "Case-sensitive substring of the page URL, not the WebSocket endpoint." },
                    "pageTitle": { "type": "string", "description": "Case-sensitive substring of the page title." }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "dom.list",
            title: "List DOM Candidates",
            description: "Optional bounded CDP DOM candidate discovery; enabled with the DOM provider. Requires a non-blank selector, text or role and applies all non-empty page filters. Returns form metadata without labels or values; no click, focus, input, capture or target cache write. Inspects at most the first 2000 selected elements, filters before pagination, and reports incomplete scans without claiming absence. nextOffset requires an observed additional match. Candidate resolve arguments use structural selectors for current page positions, not persistent node identity. Re-list after insertion, reordering or navigation. A path deeper than 128 levels or longer than 4096 characters returns resolve=null rather than a shortened selector. Only top-level document elements are listed, not iframe contents or shadow trees. Client CDP I/O uses min(timeoutMs,2500ms); late samples are discarded, but remote JavaScript is not hard-cancelled. Candidates appear only in direct standard/debug data, never evidence or summaries.",
            capability: "dom.provider",
            provider: "dom",
            risk: ToolRisk::Optional,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER"),
            input_schema: object_schema(
                json!({
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "role": { "type": "string" },
                    "pageId": { "type": "string", "description": "Exact CDP page ID. All non-empty page filters must match. A direct WebSocket checks only its attached page." },
                    "pageUrl": { "type": "string", "description": "Case-sensitive substring of the page URL." },
                    "pageTitle": { "type": "string", "description": "Case-sensitive substring of the page title." },
                    "offset": { "type": "integer", "minimum": 0, "maximum": 1999, "default": 0 },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50, "default": 20 },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 1000 }
                }),
                &[],
            ),
        },
        ToolDefinition {
            name: "action.setValue",
            title: "Set Value",
            description: "Optional UIA/DOM set-value action, hidden by default. UIA samples only explicitly unprotected values. DOM requires a native editable input or textarea. Disabled, read-only and unsupported controls return unsupported_target with domActionBlockedReason before writing or sending events. If a native input would clear or normalize the supplied string, validation_failed (domActionBlockedReason=value_would_change) leaves the control untouched. Supply the exact format accepted by the input. Use action.select for a single-select. DOM compares the same connected text input or textarea before and after synchronous input/change handlers, only with empty, on or off autocomplete. valueChangeObserved and expectedValueObserved are null when unavailable. valueVerified requires acknowledgement and an exact immediate readback. No readback text is returned. Saving is not verified.",
            capability: "action.semantic.optional",
            provider: "action-router",
            risk: ToolRisk::Optional,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS"),
            input_schema: object_schema(
                json!({
                    "targetId": { "type": "string" },
                    "value": { "type": "string" },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 }
                }),
                &["targetId", "value"],
            ),
        },
        ToolDefinition {
            name: "action.select",
            title: "Select",
            description: "Optional UIA/DOM select action, hidden by default. UIA direct mode selects the target itself. UIA containers require a non-blank exact name and a complete search with one selectable descendant matching it. For ambiguous_target, resolve the intended item directly. DOM requires an enabled native single-select and one enabled option with a unique exact value. selectionChangeObserved compares the same item's selected state before and after dispatch. selectionVerified requires acknowledgement and itemSelectedAfter=true. Retains partial expansion and session observations.",
            capability: "action.semantic.optional",
            provider: "action-router",
            risk: ToolRisk::Optional,
            default_visible: false,
            enable_env: Some("WINDOWS_CONTROL_MCP_ENABLE_OPTIONAL_SEMANTIC_ACTIONS"),
            input_schema: object_schema(
                json!({
                    "targetId": { "type": "string" },
                    "value": { "type": "string" },
                    "timeoutMs": { "type": "integer", "minimum": 50, "maximum": 5000, "default": 800 }
                }),
                &["targetId", "value"],
            ),
        },
    ]
}

pub fn tool_by_name(name: &str) -> Option<ToolDefinition> {
    tool_by_name_ref(name).cloned()
}

pub(crate) fn tool_by_name_ref(name: &str) -> Option<&'static ToolDefinition> {
    TOOL_CATALOG.iter().find(|tool| tool.name == name)
}

/// Parse an explicit profile name without applying runtime overrides or defaults.
pub fn parse_automation_profile(raw: &str) -> Option<&'static str> {
    if raw.eq_ignore_ascii_case("full-auto") {
        return Some("dev-auto");
    }
    AUTOMATION_PROFILE_NAMES.iter().copied().find(|name| raw.eq_ignore_ascii_case(name))
}

pub fn resolve_automation_profile(env: &RuntimeEnv) -> &'static str {
    if env
        .get("WINDOWS_CONTROL_MCP_TRUSTED_FULL_AUTO")
        .is_some_and(|v| v == "1")
    {
        return "dev-auto";
    }
    env.get("WINDOWS_CONTROL_MCP_PROFILE")
        .and_then(|raw| parse_automation_profile(raw))
        .unwrap_or("manual")
}

pub fn is_trusted_full_auto(env: &RuntimeEnv) -> bool {
    resolve_automation_profile(env) != "manual"
}

pub fn is_explicit_env_only_tool_name(name: &str) -> bool {
    EXPLICIT_ENV_ONLY_TOOL_NAMES.contains(&name)
}

pub fn list_automation_profile_tool_names(profile: &str) -> Vec<&'static str> {
    let desktop = [
        "clipboard.set",
        "window.focus",
        "window.restore",
        "dom.find",
        "dom.list",
        "action.setValue",
        "action.select",
    ];
    match profile {
        "desktop-auto" => desktop.to_vec(),
        "input-auto" => {
            let mut out = desktop.to_vec();
            out.extend_from_slice(&["input.type", "input.key", "pointer.move", "pointer.click"]);
            out
        }
        "system-auto" => {
            let mut out = desktop.to_vec();
            out.extend_from_slice(&["exec.run", "admin.request", "maa.run", "workflow.run"]);
            out
        }
        "dev-auto" => HIDDEN_TOOL_NAMES.to_vec(),
        _ => Vec::new(),
    }
}

pub fn list_profile_gate_profiles(tool_name: &str) -> Vec<&'static str> {
    if is_explicit_env_only_tool_name(tool_name) {
        return Vec::new();
    }
    AUTOMATION_PROFILE_NAMES
        .iter()
        .copied()
        .filter(|profile| list_automation_profile_tool_names(profile).contains(&tool_name))
        .collect()
}

pub fn is_tool_enabled_by_profile(tool: &ToolDefinition, env: &RuntimeEnv) -> bool {
    if is_explicit_env_only_tool_name(tool.name) {
        return false;
    }
    let profile = resolve_automation_profile(env);
    list_automation_profile_tool_names(profile).contains(&tool.name)
}

pub fn is_tool_enabled(tool: &ToolDefinition, env: &RuntimeEnv) -> bool {
    let env_enabled = tool
        .enable_env
        .and_then(|key| env.get(key))
        .is_some_and(|v| v == "1");
    if is_explicit_env_only_tool_name(tool.name) {
        return tool.default_visible || env_enabled;
    }
    tool.default_visible || is_tool_enabled_by_profile(tool, env) || env_enabled
}

pub(crate) fn iter_visible_tools(env: &RuntimeEnv) -> impl Iterator<Item = &'static ToolDefinition> {
    TOOL_CATALOG
        .iter()
        .filter(move |tool| is_tool_enabled(tool, env))
}

pub fn list_visible_tool_definitions(env: &RuntimeEnv) -> Vec<ToolDefinition> {
    iter_visible_tools(env).cloned().collect()
}

pub fn list_mcp_tool_definitions(env: &RuntimeEnv) -> Vec<ToolDefinition> {
    iter_visible_tools(env).map(mcp_tool_definition).collect()
}

pub fn mcp_tool_definition(raw: &ToolDefinition) -> ToolDefinition {
    let mut tool = raw.clone();
    add_mcp_response_control_properties(&mut tool.input_schema);
    // Only a direct MCP call can return a separate image content block.
    let schema = &mut tool.input_schema;
    if tool.name == "screenshot.capture" && let Some(properties) = schema.get_mut("properties") {
        properties["includeImage"] = json!({
            "type": "boolean", "default": false,
            "description": "Return a separate MCP image/png block, even with summary evidence. Do not enable includePixels as well. Uses the same 16 MiB PNG limit. outputBudget covers structured metadata only. Check captureReliable and pngPlaceholder before using the image."
        });
        schema.insert("if".into(), json!({
            "required":["includeImage"], "properties":{"includeImage":{"const":true}}
        }));
        schema.insert("then".into(), json!({"properties":{"includePixels":{"const":false}}}));
    }
    tool
}

pub fn visible_mcp_tool_by_name(name: &str, env: &RuntimeEnv) -> Option<&'static ToolDefinition> {
    // One slot per catalog entry: a first call to health need not copy every schema.
    static MCP_TOOLS: LazyLock<Vec<OnceLock<ToolDefinition>>> = LazyLock::new(|| {
        TOOL_CATALOG.iter().map(|_| OnceLock::new()).collect()
    });
    let (index, raw) = TOOL_CATALOG.iter().enumerate().find(|(_, tool)| tool.name == name)?;
    is_tool_enabled(raw, env).then(|| MCP_TOOLS[index].get_or_init(|| mcp_tool_definition(raw)))
}

pub fn profile_gate_manifest(profile: &str) -> JsonObject {
    let enabled_hidden = list_automation_profile_tool_names(profile);
    let enabled_set: HashSet<&str> = enabled_hidden.iter().copied().collect();
    let physical_input = ["input.type", "input.key", "pointer.move", "pointer.click"]
        .iter()
        .any(|name| enabled_set.contains(name));
    let system_exec = ["exec.run", "admin.request"]
        .iter()
        .any(|name| enabled_set.contains(name));

    let mut out = JsonObject::new();
    out.insert("profile".to_string(), json!(profile));
    out.insert(
        "profileGateToolScope".to_string(),
        json!("profile-gateable-hidden-tools"),
    );
    out.insert(
        "toolCount".to_string(),
        json!(DEFAULT_TOOL_NAMES.len() + enabled_hidden.len()),
    );
    out.insert("enabledHiddenToolCount".to_string(), json!(enabled_hidden.len()));
    out.insert("enabledHiddenTools".to_string(), json!(enabled_hidden));
    out.insert(
        "excludedExplicitEnvOnlyToolCount".to_string(),
        json!(EXPLICIT_ENV_ONLY_TOOL_NAMES.len()),
    );
    out.insert(
        "excludedExplicitEnvOnlyTools".to_string(),
        json!(EXPLICIT_ENV_ONLY_TOOL_NAMES),
    );
    out.insert("acknowledgementWaived".to_string(), json!(profile != "manual"));
    out.insert("physicalInputFallback".to_string(), json!(physical_input));
    out.insert("systemExecution".to_string(), json!(system_exec));
    out.insert(
        "workflowExecution".to_string(),
        json!(enabled_set.contains("workflow.run")),
    );
    out.insert(
        "maaPipeline".to_string(),
        json!(enabled_set.contains("maa.run")),
    );
    let all_hidden = enabled_hidden.len() == HIDDEN_TOOL_NAMES.len();
    out.insert("allProfileGateableHiddenTools".to_string(), json!(all_hidden));
    out.insert("allHiddenTools".to_string(), json!(all_hidden));
    out
}

pub fn list_profile_gate_manifests() -> Vec<JsonObject> {
    AUTOMATION_PROFILE_NAMES
        .iter()
        .map(|profile| profile_gate_manifest(profile))
        .collect()
}

// Keep tool-level gates addressable in summaries, which only count arrays of objects.
pub(crate) fn optional_tool_states(env: &RuntimeEnv) -> JsonObject {
    TOOL_CATALOG.iter().filter(|tool| !tool.default_visible).map(|tool| {
        (tool.name.to_owned(), json!({
            "enabled": is_tool_enabled(tool, env),
            "enableEnv": tool.enable_env,
        }))
    }).collect()
}

pub fn list_capability_states(env: &RuntimeEnv) -> Vec<JsonObject> {
    struct CapEntry {
        enabled: bool,
        default_visible: bool,
        tools: Vec<&'static str>,
        risk: &'static str,
        enable_env: Option<&'static str>,
    }

    let mut order: Vec<&'static str> = Vec::new();
    let mut entries: BTreeMap<&'static str, CapEntry> = BTreeMap::new();

    for tool in TOOL_CATALOG.iter() {
        let enabled = is_tool_enabled(tool, env);
        if let Some(existing) = entries.get_mut(tool.capability) {
            existing.enabled = existing.enabled || enabled;
            existing.default_visible = existing.default_visible || tool.default_visible;
            existing.tools.push(tool.name);
        } else {
            order.push(tool.capability);
            entries.insert(
                tool.capability,
                CapEntry {
                    enabled,
                    default_visible: tool.default_visible,
                    tools: vec![tool.name],
                    risk: tool.risk.as_str(),
                    enable_env: tool.enable_env,
                },
            );
        }
    }

    let mut result = Vec::with_capacity(order.len());
    for capability in order {
        if let Some(entry) = entries.remove(capability) {
            let mut obj = JsonObject::new();
            obj.insert("capability".to_string(), json!(capability));
            obj.insert("enabled".to_string(), json!(entry.enabled));
            obj.insert("defaultVisible".to_string(), json!(entry.default_visible));
            obj.insert("tools".to_string(), json!(entry.tools));
            obj.insert("risk".to_string(), json!(entry.risk));
            if let Some(enable_env) = entry.enable_env {
                obj.insert("enableEnv".to_string(), json!(enable_env));
            }
            result.push(obj);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_read_text_offset_requires_explicit_document_text_and_bounded_integer() {
        let tool = tool_by_name("target.read").unwrap();
        let schema = &tool.input_schema;
        assert_eq!(schema["properties"]["textOffset"]["type"], "integer");
        assert_eq!(schema["properties"]["textOffset"]["minimum"], 0);
        assert_eq!(schema["properties"]["textOffset"]["maximum"], 65536);
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, schema, "$");
        for args in [
            json!({"targetId":"t"}),
            json!({"targetId":"t","includeText":false}),
            json!({"targetId":"t","includeText":true,"textScope":"selection"}),
            json!({"targetId":"t","includeText":true,"textOffset":0}),
            json!({"targetId":"t","includeText":true,"textOffset":65536,"textScope":"document"}),
            json!({"targetId":"t","includeText":true,"textOffset":3.0}),
        ] {
            assert!(validate(&args).is_none(), "{args}");
        }
        for offset in [json!(-1),json!(65537),json!(1.5),json!("0"),Value::Null,json!(false),json!({})] {
            let args = json!({"targetId":"t","includeText":true,"textOffset":offset});
            assert_eq!(validate(&args).unwrap().path, "$.textOffset", "{args}");
        }
        for offset in [0, 65536] {
            for include in [None, Some(json!(false)), Some(Value::Null)] {
                let mut args = json!({"targetId":"t","textOffset":offset});
                if let Some(include) = include { args["includeText"] = include; }
                assert_eq!(validate(&args).unwrap().path, "$.includeText", "{args}");
            }
            let args = json!({"targetId":"t","includeText":true,"textOffset":offset,"textScope":"selection"});
            assert_eq!(validate(&args).unwrap().path, "$.textOffset");
        }
        assert_eq!(validate(&json!({"targetId":"t","textScope":"selection"})).unwrap().path, "$.includeText");
    }

    const VISUAL_QUERY_PATHS: &[(&str, &str)] = &[
        ("target.resolve", "/properties/query"),
        ("observe.waitFor", "/properties/query"),
        ("automation.step", "/properties/resolve/properties/query"),
    ];

    #[test]
    fn dom_list_shares_the_dom_gate_and_advertises_bounded_discovery() {
        let tool = tool_by_name("dom.list").unwrap();
        let find = tool_by_name("dom.find").unwrap();
        assert_eq!(tool.enable_env, find.enable_env);
        assert_eq!(tool.capability, find.capability);
        assert_eq!(tool.risk, ToolRisk::Optional);
        assert!(!tool.default_visible);
        assert!(HIDDEN_TOOL_NAMES.contains(&tool.name));
        for profile in AUTOMATION_PROFILE_NAMES {
            let names = list_automation_profile_tool_names(profile);
            assert_eq!(names.contains(&tool.name), names.contains(&find.name), "{profile}");
        }
        for (value, enabled) in [("0", false), ("1", true)] {
            let env = RuntimeEnv::from([("WINDOWS_CONTROL_MCP_ENABLE_DOM_PROVIDER".into(), value.into())]);
            assert_eq!(is_tool_enabled(&tool, &env), enabled);
        }
        let schema = Value::Object(tool.input_schema);
        assert_eq!(schema["additionalProperties"], false);
        for key in ["selector", "text", "role", "pageId", "pageUrl", "pageTitle"] {
            assert_eq!(schema["properties"][key]["type"], "string");
        }
        for (key, min, max, default) in [("offset", 0, 1999, 0), ("limit", 1, 50, 20), ("timeoutMs", 50, 5000, 1000)] {
            let field = &schema["properties"][key];
            assert_eq!(field["type"], "integer");
            assert_eq!(field["minimum"], min);
            assert_eq!(field["maximum"], max);
            assert_eq!(field["default"], default);
        }
    }

    #[test]
    fn visual_queries_advertise_zero_based_ocr_occurrence() {
        for &(name, path) in VISUAL_QUERY_PATHS {
            let schema = Value::Object(tool_by_name(name).unwrap().input_schema);
            let occurrence = &schema.pointer(path).unwrap()["properties"]["occurrence"];
            assert_eq!(occurrence["type"], "integer", "{name}");
            assert_eq!(occurrence["minimum"], 0, "{name}");
            assert_eq!(occurrence["default"], 0, "{name}");
        }
    }

    #[test]
    fn image_min_score_schema_advertises_optional_numeric_bounds() {
        for &(name, path) in VISUAL_QUERY_PATHS {
            let tool = tool_by_name(name).unwrap();
            let schema = Value::Object(tool.input_schema);
            let query = schema.pointer(path).unwrap();
            let score = &query["properties"]["minScore"];
            assert_eq!(score["type"], json!("number"), "{name}");
            assert_eq!(score["minimum"], json!(0.1), "{name}");
            assert_eq!(score["maximum"], json!(1.0), "{name}");
            assert_eq!(score["default"], json!(0.9), "{name}");
            assert_eq!(query["additionalProperties"], json!(true), "{name}");
            assert!(!query.get("required").and_then(Value::as_array)
                .is_some_and(|required| required.contains(&json!("minScore"))));
        }
    }

    #[test]
    fn visual_queries_advertise_explicit_minimized_strategy() {
        for &(name, path) in VISUAL_QUERY_PATHS {
            let tool = tool_by_name(name).unwrap();
            let schema = Value::Object(tool.input_schema);
            let query = schema.pointer(path).unwrap();
            let strategy = &query["properties"]["minimizedStrategy"];
            assert_eq!(strategy["type"], json!("string"), "{name}");
            assert_eq!(
                strategy["enum"],
                json!(["report_only", "background_wake"]),
                "{name}",
            );
            assert_eq!(strategy["default"], json!("report_only"), "{name}");
            assert!(
                strategy["description"]
                    .as_str()
                    .is_some_and(|description| !description.is_empty()),
                "{name}",
            );
        }
    }

    #[test]
    fn visual_queries_keep_strategy_optional_and_other_fields_open() {
        for &(name, path) in VISUAL_QUERY_PATHS {
            let tool = tool_by_name(name).unwrap();
            let schema = Value::Object(tool.input_schema);
            let query = schema.pointer(path).unwrap();
            assert_eq!(query["type"], json!("object"), "{name}");
            assert_eq!(query["additionalProperties"], json!(true), "{name}");
            assert!(
                !query
                    .get("required")
                    .and_then(Value::as_array)
                    .is_some_and(|fields| fields.contains(&json!("minimizedStrategy"))),
                "{name}",
            );
        }
    }

    #[test]
    fn wait_for_schema_advertises_toggle_state_condition_and_values() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let schema = Value::Object(tool.input_schema);
        let conditions = schema["properties"]["condition"]["enum"]
            .as_array()
            .unwrap();
        for name in ["uia_toggle_state", "uia_expansion_state", "uia_range_value", "uia_value_equals", "uia_enabled", "uia_disabled", "uia_onscreen", "uia_offscreen", "uia_selected", "uia_unselected"] {
            assert!(conditions.contains(&json!(name)));
            assert!(schema["properties"]["sessionId"]["description"]
                .as_str()
                .is_some_and(|description| description.contains(name)));
        }
        let expected = &schema["properties"]["expectedToggleState"];
        assert_eq!(expected["type"], json!("string"));
        assert_eq!(expected["enum"], json!(["off", "on", "indeterminate"]));
        assert!(expected.get("default").is_none());
        assert_eq!(tool.risk, ToolRisk::Observe);
    }

    #[test]
    fn wait_for_schema_requires_toggle_expectation_only_for_toggle_condition() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$");
        let mut args = json!({"condition":"uia_toggle_state",
            "query":{"windowHandleHash":"w","automationId":"Toggle"}});
        assert!(validate(&args).is_some());
        for state in ["off", "on", "indeterminate"] {
            args["expectedToggleState"] = json!(state);
            assert!(validate(&args).is_none(), "{args}");
        }
        args["expectedExpansionState"] = json!("expanded");
        assert!(validate(&args).is_some());
        for mut args in [json!({"condition":"window_present","windowHandleHash":"w"}),
            json!({"condition":"dom_present","query":{"selector":"#saved"}}),
            json!({"condition":"uia_enabled","query":{"windowHandleHash":"w","automationId":"Toggle"}})] {
            assert!(validate(&args).is_none(), "{args}");
            args["expectedToggleState"] = json!("on");
            assert!(validate(&args).is_some(), "{args}");
        }
    }

    #[test]
    fn wait_for_schema_advertises_scoped_independent_expansion_state_reads() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let expected = &tool.input_schema["properties"]["expectedExpansionState"];
        assert_eq!(expected["type"], "string");
        assert_eq!(expected["enum"], json!(["collapsed", "expanded", "partiallyExpanded", "leafNode"]));
        assert!(expected.get("default").is_none());
        assert!(expected["description"].as_str().unwrap().contains("conditionVerified only"));
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$");
        for scope in [
            json!({"windowHandleHash":"w", "query":{"automationId":"Tree"}}),
            json!({"query":{"windowHandleHash":"w", "automationId":"Tree"}}),
            json!({"sessionId":"native-session", "query":{"automationId":"Tree"}}),
        ] {
            let mut args = scope;
            args["condition"] = json!("uia_expansion_state");
            args["expectedExpansionState"] = json!("expanded");
            assert!(validate(&args).is_none(), "{args}");
        }
        for args in [
            json!({"condition":"uia_expansion_state", "query":{"windowHandleHash":"w", "automationId":"Tree"}}),
            json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"automationId":"Tree"}}),
            json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "windowHandleHash":"w"}),
            json!({"condition":"uia_expansion_state", "expectedExpansionState":"expanded", "query":{"windowHandleHash":"w"}}),
        ] {
            assert!(validate(&args).is_some(), "{args}");
        }
    }

    #[test]
    fn dom_enabled_wait_schema_accepts_dom_queries_and_rejects_native_scope_and_expectations() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$");
        for condition in ["dom_enabled", "dom_disabled"] {
            let base = json!({"condition":condition,"query":{"selector":"#submit","pageId":"page"}});
            assert!(validate(&base).is_none());
            for query in [json!({"text":"Submit","pageUrl":"https://example.invalid"}),
                json!({"role":"button","pageTitle":"Example"})] {
                let mut args = base.clone(); args["query"] = query;
                assert!(validate(&args).is_none(), "{args}");
            }
            for query in [json!({}), json!({"selector":" "}), json!({"pageId":"page"}),
                json!({"selector":"#submit","windowHandleHash":"w"}),
                json!({"selector":"#submit","automationId":"button"})] {
                let mut args = base.clone(); args["query"] = query;
                assert!(validate(&args).is_some(), "{args}");
            }
            for (field, value) in [("sessionId",json!("native")), ("windowHandleHash",json!("w")),
                ("expectedExpansionState",json!("expanded")), ("expectedToggleState",json!("on")),
                ("expectedValue",json!("")), ("minimumRangeValue",json!(0)), ("maximumRangeValue",json!(100))] {
                let mut args = base.clone(); args[field] = value;
                assert!(validate(&args).is_some(), "{args}");
            }
        }
    }

    #[test]
    fn dom_expansion_wait_schema_requires_two_states_and_dom_query_only() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$");
        assert!(tool.input_schema["properties"]["condition"]["enum"].as_array().unwrap()
            .contains(&json!("dom_expansion_state")));
        let base = json!({"condition":"dom_expansion_state", "expectedExpansionState":"expanded",
            "query":{"selector":"details","pageId":"page"}});
        for state in ["expanded", "collapsed"] {
            for query in [json!({"selector":"details"}), json!({"text":"Section","pageUrl":"https://example.invalid"}),
                json!({"role":"treeitem","pageTitle":"Example"})] {
                let mut args = base.clone();
                args["expectedExpansionState"] = json!(state);
                args["query"] = query;
                assert!(validate(&args).is_none(), "{args}");
            }
        }
        let mut missing = base.clone();
        missing.as_object_mut().unwrap().remove("expectedExpansionState");
        assert!(validate(&missing).is_some());
        for state in [json!("partiallyExpanded"), json!("leafNode"), json!("Expanded"), json!(" expanded "),
            json!(""), Value::Null, json!(true), json!(1)] {
            let mut args = base.clone();
            args["expectedExpansionState"] = state;
            assert!(validate(&args).is_some(), "{args}");
        }
        for (field, value) in [("sessionId",json!("native")), ("windowHandleHash",json!("w")),
            ("expectedToggleState",json!("on")), ("expectedValue",json!("")),
            ("minimumRangeValue",json!(0)), ("maximumRangeValue",json!(100))] {
            let mut args = base.clone();
            args[field] = value;
            assert!(validate(&args).is_some(), "{args}");
        }
        for query in [json!({}), json!({"selector":" "}), json!({"pageId":"page"}),
            json!({"selector":"details","windowHandleHash":"w"}),
            json!({"selector":"details","automationId":"tree"}),
            json!({"selector":"details","className":"tree"}),
            json!({"selector":"details","index":0})] {
            let mut args = base.clone();
            args["query"] = query;
            assert!(validate(&args).is_some(), "{args}");
        }
        for mut args in [
            json!({"condition":"dom_present","query":{"selector":"details"}}),
            json!({"condition":"dom_absent","query":{"selector":"details"}}),
            json!({"condition":"dom_value_equals","expectedValue":"","query":{"selector":"input"}}),
            json!({"condition":"uia_present","query":{"windowHandleHash":"w","automationId":"tree"}}),
            json!({"condition":"uia_enabled","query":{"windowHandleHash":"w","automationId":"tree"}}),
            json!({"condition":"uia_toggle_state","expectedToggleState":"on","query":{"windowHandleHash":"w","automationId":"tree"}}),
            json!({"condition":"uia_range_value","minimumRangeValue":0,"query":{"windowHandleHash":"w","automationId":"tree"}}),
            json!({"condition":"uia_value_equals","expectedValue":"","query":{"windowHandleHash":"w","automationId":"tree"}}),
            json!({"condition":"window_present","windowHandleHash":"w"}),
            json!({"condition":"frame_changed","windowHandleHash":"w"}),
        ] {
            assert!(validate(&args).is_none(), "{args}");
            args["expectedExpansionState"] = json!("expanded");
            assert!(validate(&args).is_some(), "{args}");
        }
        // The DOM branch must not narrow the existing native four-state contract.
        for state in ["expanded","collapsed","partiallyExpanded","leafNode"] {
            assert!(validate(&json!({"condition":"uia_expansion_state","expectedExpansionState":state,
                "query":{"windowHandleHash":"w","automationId":"tree"}})).is_none());
        }
        let automation = tool_by_name("automation.step").unwrap();
        let mut args = json!({"resolve":{"kind":"uia","query":{"windowHandleHash":"w","automationId":"tree"}},
            "action":{"type":"click"},"verify":{"expected":{"condition":"uia_expansion_state",
                "expectedExpansionState":"expanded","query":{"windowHandleHash":"w","automationId":"tree"}}}});
        assert!(crate::schema_validation::validate_against_schema(&args, &automation.input_schema, "$").is_none());
        args["verify"]["expected"] = base;
        assert!(crate::schema_validation::validate_against_schema(&args, &automation.input_schema, "$").is_some());
    }

    #[test]
    fn range_wait_schema_requires_scoped_control_and_at_least_one_numeric_bound() {
        let tool = tool_by_name("observe.waitFor").unwrap();
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &tool.input_schema, "$");
        for scope in [
            json!({"windowHandleHash":"w", "query":{"automationId":"Progress"}}),
            json!({"query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"sessionId":"native-session", "query":{"automationId":"Progress"}}),
        ] {
            for bounds in [
                json!({"minimumRangeValue":50}),
                json!({"maximumRangeValue":-0.5}),
                json!({"minimumRangeValue":50, "maximumRangeValue":50}),
            ] {
                let mut args = scope.clone();
                args["condition"] = json!("uia_range_value");
                args.as_object_mut().unwrap().extend(bounds.as_object().unwrap().clone());
                assert!(validate(&args).is_none(), "{args}");
            }
        }
        for args in [
            json!({"condition":"uia_range_value", "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":10, "query":{"automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":10, "windowHandleHash":"w"}),
            json!({"condition":"uia_range_value", "minimumRangeValue":10, "query":{"windowHandleHash":"w"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":"10", "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "maximumRangeValue":null, "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":10, "expectedToggleState":"on", "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":10, "expectedExpansionState":"expanded", "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
        ] {
            assert!(validate(&args).is_some(), "{args}");
        }
        for condition in ["window_present", "uia_present", "uia_toggle_state", "uia_expansion_state", "uia_enabled"] {
            for bound in ["minimumRangeValue", "maximumRangeValue"] {
                let mut args = json!({"condition":condition, "query":{"windowHandleHash":"w", "automationId":"Progress"}});
                args[bound] = json!(10);
                if condition == "uia_toggle_state" { args["expectedToggleState"] = json!("on"); }
                if condition == "uia_expansion_state" { args["expectedExpansionState"] = json!("expanded"); }
                assert!(validate(&args).is_some(), "{args}");
            }
        }
    }

    #[test]
    fn automation_expected_range_schema_requires_explicit_window_and_numeric_bounds() {
        let validate = |args: &Value| crate::schema_validation::validate_against_schema(args, &EXPECTED_CONDITION_SCHEMA, "$.expected");
        assert!(validate(&json!({})).is_none());
        for bounds in [json!({"minimumRangeValue":0}), json!({"maximumRangeValue":100}), json!({"minimumRangeValue":42, "maximumRangeValue":42})] {
            let mut args = json!({"condition":"uia_range_value", "query":{"windowHandleHash":"w", "automationId":"Progress"}});
            args.as_object_mut().unwrap().extend(bounds.as_object().unwrap().clone());
            assert!(validate(&args).is_none(), "{args}");
        }
        for args in [
            json!({"minimumRangeValue":0}),
            json!({"condition":"uia_range_value", "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":0, "query":{"automationId":"Progress"}}),
            json!({"condition":"uia_range_value", "minimumRangeValue":false, "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
            json!({"condition":"uia_enabled", "maximumRangeValue":100, "query":{"windowHandleHash":"w", "automationId":"Progress"}}),
        ] {
            assert!(validate(&args).is_some(), "{args}");
        }
    }

    #[test]
    fn mcp_catalog_preserves_toggle_state_wait_contract() {
        let raw = Value::Object(tool_by_name("observe.waitFor").unwrap().input_schema);
        let exported = list_mcp_tool_definitions(&RuntimeEnv::new())
            .into_iter()
            .find(|tool| tool.name == "observe.waitFor")
            .unwrap();
        let exported = Value::Object(exported.input_schema);
        for path in [
            "/properties/condition",
            "/properties/expectedToggleState",
            "/properties/expectedExpansionState",
            "/properties/expectedValue",
            "/properties/minimumRangeValue",
            "/properties/maximumRangeValue",
            "/properties/sessionId",
            "/if",
            "/then",
            "/else",
        ] {
            assert_eq!(exported.pointer(path), raw.pointer(path), "{path}");
        }
        assert_eq!(exported["additionalProperties"], json!(false));
    }

    #[test]
    fn owned_tool_schemas_and_mcp_controls_do_not_change_raw_definitions() {
        let mut tool = tool_by_name("health").unwrap();
        tool.input_schema.clear();
        let mut exported = list_mcp_tool_definitions(&RuntimeEnv::new());
        let properties = &mut exported[0].input_schema["properties"];
        assert_eq!(properties["evidenceLevel"]["default"], "summary");
        assert_eq!(properties["maxOutputTokens"]["minimum"], 1);
        properties["extra"] = json!({"type": "boolean"});

        assert_eq!(tool_by_name("health").unwrap().input_schema["properties"], json!({}));
        let next = list_mcp_tool_definitions(&RuntimeEnv::new());
        assert!(next[0].input_schema["properties"].get("extra").is_none());
        assert!(tool_by_name("missing.tool").is_none());
    }

    #[test]
    fn shared_call_schemas_match_the_published_catalog_and_respect_each_runtime() {
        let enabled: RuntimeEnv = TOOL_CATALOG
            .iter()
            .filter_map(|tool| tool.enable_env)
            .map(|key| (key.to_string(), "1".to_string()))
            .collect();
        let manual = RuntimeEnv::new();
        let published = list_mcp_tool_definitions(&enabled);
        assert_eq!(published.len(), TOOL_CATALOG.len());
        for tool in published {
            let shared = visible_mcp_tool_by_name(tool.name, &enabled).unwrap();
            assert_eq!(shared.name, tool.name);
            assert_eq!(shared.input_schema, tool.input_schema, "{}", tool.name);
            assert_eq!(
                visible_mcp_tool_by_name(tool.name, &manual).is_some(),
                tool.default_visible,
                "{}", tool.name,
            );
        }
        assert!(visible_mcp_tool_by_name("missing.tool", &enabled).is_none());
    }

    #[test]
    fn mcp_catalog_preserves_visual_queries_and_default_tools() {
        let env = RuntimeEnv::new();
        let visible = list_visible_tool_definitions(&env);
        let mcp = list_mcp_tool_definitions(&env);
        assert_eq!(tool_catalog().len(), 41);
        assert_eq!(DEFAULT_TOOL_NAMES.len(), 24);
        assert_eq!(visible.len(), 24);
        assert_eq!(mcp.len(), 24);
        let names: Vec<&str> = mcp.iter().map(|tool| tool.name).collect();
        assert_eq!(names.as_slice(), DEFAULT_TOOL_NAMES);
        for &(name, path) in VISUAL_QUERY_PATHS {
            let raw = visible.iter().find(|tool| tool.name == name).unwrap();
            let exported = mcp.iter().find(|tool| tool.name == name).unwrap();
            let raw_schema = Value::Object(raw.input_schema.clone());
            let exported_schema = Value::Object(exported.input_schema.clone());
            assert_eq!(
                exported_schema.pointer(path),
                raw_schema.pointer(path),
                "{name}",
            );
            assert_eq!(
                exported_schema["additionalProperties"],
                json!(false),
                "{name}",
            );
        }
    }

    #[test]
    fn automation_step_keeps_non_read_only_risk() {
        let tool = tool_by_name("automation.step").unwrap();
        assert_eq!(tool.risk, ToolRisk::LowImpact);
        assert!(!tool.risk.is_read_only());
    }
}
