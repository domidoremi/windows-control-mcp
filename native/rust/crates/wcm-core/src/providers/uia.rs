const MAX_TRAVERSAL_NODES: usize = 2_000;
// The root counts toward the visit budget but never toward the descendant offset.
pub(crate) const MAX_LIST_OFFSET: usize = MAX_TRAVERSAL_NODES - 2;

pub(crate) fn parse_index(value: &serde_json::Value) -> Result<usize, &'static str> {
    crate::plan::integral_json_usize(value)
        .ok_or("UIA query.index must be a non-negative integer representable as usize.")
}

#[derive(Default)]
pub(crate) struct ControlFilter<'a> {
    pub control_type: Option<&'a str>,
    pub class_name: Option<&'a str>,
    pub automation_id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub exact_name: bool,
    pub is_enabled: Option<bool>,
    pub is_offscreen: Option<bool>,
    pub is_selected: Option<bool>,
}

pub(crate) enum ControlListRoot<'a> {
    Window(&'a str),
    Target(&'a crate::types::JsonObject),
}

fn attach_scroll_item_readback(
    out: &mut crate::types::JsonObject, before: Option<bool>, after: Option<bool>, acknowledged: bool,
) {
    use serde_json::json;
    out.insert("scrollIntoViewAcknowledged".into(), json!(acknowledged));
    out.insert("offscreenBefore".into(), json!(before));
    out.insert("offscreenAfter".into(), json!(after));
    out.insert("visibilityChangeObserved".into(), json!(before.zip(after).map(|(a, b)| a != b)));
    out.insert("targetInViewObserved".into(), json!(after.map(|offscreen| !offscreen)));
    out.insert("scrollIntoViewVerified".into(), json!(acknowledged && after == Some(false)));
}

type RangeValueSample = Result<f64, &'static str>;
type ScrollPercentSample = (Option<f64>, Option<f64>);

fn validate_scroll_percent_input(horizontal: Option<f64>, vertical: Option<f64>) -> Result<(), crate::providers::ProviderError> {
    let invalid = if horizontal.is_none() && vertical.is_none() { Some("$.horizontalPercent") }
        else if horizontal.is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value)) { Some("$.horizontalPercent") }
        else if vertical.is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value)) { Some("$.verticalPercent") }
        else { None };
    if let Some(path) = invalid {
        let mut payload = crate::types::JsonObject::new();
        payload.insert("inputPath".into(), serde_json::json!(path));
        return Err(crate::providers::ProviderError::new("validation_failed",
            "Specify at least one finite scroll percentage within the inclusive axis bounds.", payload));
    }
    Ok(())
}

fn attach_scroll_percent_readback(
    out: &mut crate::types::JsonObject, requested: ScrollPercentSample,
    before: ScrollPercentSample, after: ScrollPercentSample, acknowledged: bool, already_matched: bool,
) {
    use serde_json::json;
    let valid = |value: Option<f64>| value.filter(|value| value.is_finite() && (0.0..=100.0).contains(value));
    let axes = [(requested.0, valid(before.0), valid(after.0)), (requested.1, valid(before.1), valid(after.1))];
    let matched = axes.map(|(expected, _, after)| expected.zip(after).map(|(expected, after)| expected == after));
    let changed = axes.map(|(expected, before, after)| expected.and_then(|_| before.zip(after)).map(|(before, after)| before != after));
    let active: Vec<usize> = (0..2).filter(|index| axes[*index].0.is_some()).collect();
    let all_matched = if active.iter().any(|index| matched[*index] == Some(false)) { Some(false) }
        else if !active.is_empty() && active.iter().all(|index| matched[*index] == Some(true)) { Some(true) } else { None };
    let any_changed = if active.iter().any(|index| changed[*index] == Some(true)) { Some(true) }
        else if !active.is_empty() && active.iter().all(|index| changed[*index] == Some(false)) { Some(false) } else { None };
    out.insert("scrollPercentSetAcknowledged".into(), json!(acknowledged));
    out.insert("scrollPercentAlreadyMatched".into(), json!(already_matched && all_matched == Some(true)));
    out.insert("scrollPercentChangeObserved".into(), json!(any_changed));
    out.insert("scrollPercentMatched".into(), json!(all_matched));
    out.insert("scrollPercentVerified".into(), json!(acknowledged && all_matched == Some(true)));
    out.insert("horizontalScrollPercentMatched".into(), json!(matched[0]));
    out.insert("verticalScrollPercentMatched".into(), json!(matched[1]));
}

fn attach_set_toggle_readback(
    out: &mut crate::types::JsonObject, before: Option<&str>, after: Option<&str>,
    on: bool, acknowledged: bool, already_satisfied: bool,
) {
    use serde_json::json;
    let expected = if on { "on" } else { "off" };
    out.insert("toggleStateBefore".into(), json!(before));
    out.insert("toggleStateAfter".into(), json!(after));
    out.insert("expectedToggleState".into(), json!(expected));
    out.insert("toggleChangeObserved".into(), json!(before.zip(after).map(|(a, b)| a != b)));
    out.insert("toggleSetAcknowledged".into(), json!(acknowledged));
    out.insert("toggleStateVerified".into(), json!(acknowledged && after == Some(expected)));
    out.insert("toggleAlreadySatisfied".into(), json!(already_satisfied && after == Some(expected)));
}

fn attach_range_value_readback(
    out: &mut crate::types::JsonObject, before: &RangeValueSample, after: &RangeValueSample,
    expected: f64, acknowledged: bool,
) {
    use serde_json::json;
    let before_value = before.as_ref().ok().filter(|value| value.is_finite());
    let after_value = after.as_ref().ok().filter(|value| value.is_finite());
    let status = |sample: &RangeValueSample| match sample {
        Ok(value) if value.is_finite() => "observed",
        Ok(_) => "read_failed",
        Err(reason) => *reason,
    };
    out.insert("rangeValueSetAcknowledged".into(), json!(acknowledged));
    out.insert("rangeValueReadBefore".into(), json!(status(before)));
    out.insert("rangeValueReadAfter".into(), json!(status(after)));
    out.insert("rangeValueChangeObserved".into(), json!(before_value.zip(after_value).map(|(a, b)| a != b)));
    let matched = after_value.map(|value| expected.is_finite() && *value == expected);
    out.insert("expectedRangeValueObserved".into(), json!(matched));
    out.insert("rangeValueVerified".into(), json!(acknowledged && matched == Some(true)));
}

#[cfg(windows)]
mod imp {
    use super::{ControlFilter, ControlListRoot, MAX_TRAVERSAL_NODES, StateProperty, RangeValueSample, ScrollPercentSample,
        validate_scroll_percent_input, attach_scroll_percent_readback,
        attach_range_value_readback, attach_scroll_item_readback, attach_set_toggle_readback};
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK, SysAllocStringLen};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, SAFEARRAY,
    };
    use windows::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
        SafeArrayUnaccessData,
    };
    use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_I4, VT_R8};
    use windows::Win32::UI::Accessibility::{
        CUIAutomation8, ExpandCollapseState, ExpandCollapseState_LeafNode,
        ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
        ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomation2, IUIAutomationElement,
        IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern, IUIAutomationRangeValuePattern,
        IUIAutomationScrollPattern, IUIAutomationScrollItemPattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
        IUIAutomationTreeWalker, IUIAutomationValuePattern, IUIAutomationTextPattern, UIA_TextPatternId, ScrollAmount_NoAmount,
        TextPatternRangeEndpoint_Start, TextPatternRangeEndpoint_End,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, ToggleState,
        ToggleState_Indeterminate, ToggleState_Off, ToggleState_On, UIA_ButtonControlTypeId,
        UIA_CONTROLTYPE_ID, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
        UIA_CustomControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
        UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_ClassNamePropertyId,
        UIA_GroupControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
        UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsOffscreenPropertyId, UIA_IsPasswordPropertyId,
        UIA_IsSelectionItemPatternAvailablePropertyId,
        UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
        UIA_PROPERTY_ID, UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
        UIA_ScrollPatternId, UIA_ScrollItemPatternId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId, UIA_SliderControlTypeId,
        UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
        UIA_TogglePatternId, UIA_ToggleToggleStatePropertyId, UIA_ToolBarControlTypeId, UIA_TreeControlTypeId,
        UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_ValueValuePropertyId, UIA_RangeValuePatternId, UIA_RangeValueValuePropertyId,
        UIA_RangeValueMinimumPropertyId, UIA_RangeValueMaximumPropertyId,
        UIA_RangeValueSmallChangePropertyId, UIA_RangeValueLargeChangePropertyId,
        UIA_RangeValueIsReadOnlyPropertyId, UIA_WindowControlTypeId,
        UIA_ScrollHorizontalScrollPercentPropertyId, UIA_ScrollVerticalScrollPercentPropertyId,
        UIA_ScrollHorizontalViewSizePropertyId, UIA_ScrollVerticalViewSizePropertyId,
        UIA_ScrollHorizontallyScrollablePropertyId, UIA_ScrollVerticallyScrollablePropertyId,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::{BSTR, Interface};

    use crate::providers::window::{
        TargetIdentity, VisualTarget, find_window_by_hash, hash_handle_from_hwnd, visual_target_by_hash,
    };
    use crate::providers::action_evidence::{DispatchProgress, attach_selection_readback, observe_action};
    use crate::providers::{ProviderError, bounds_object, hash_text_16};
    use crate::types::JsonObject;

    const MAX_TRAVERSAL_DEPTH: usize = 24;
    const MAX_TRAVERSAL_QUEUE: usize = 4_000;

    pub(crate) struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        pub(crate) fn init_mta() -> Result<Self, ProviderError> {
            let guard = Self::init()?;
            if !guard.should_uninit {
                return Err(ProviderError::unavailable(
                    "UIA event registration requires a dedicated MTA thread.",
                ));
            }
            Ok(guard)
        }

        fn init() -> Result<Self, ProviderError> {
            let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                })
            } else {
                Err(ProviderError::unavailable(format!(
                    "CoInitializeEx failed: {hr:?}"
                )))
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct SafeArrayGuard(*mut SAFEARRAY);

    impl Drop for SafeArrayGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                let _ = unsafe { SafeArrayDestroy(self.0) };
            }
        }
    }

    struct SafeArrayAccessGuard(*mut SAFEARRAY);

    impl Drop for SafeArrayAccessGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                let _ = unsafe { SafeArrayUnaccessData(self.0) };
            }
        }
    }

    pub(crate) fn create_automation() -> Result<IUIAutomation, ProviderError> {
        // The legacy client implicitly focuses controls before some pattern calls.
        // Disable that client behavior before exposing any element or pattern.
        let automation: IUIAutomation2 = unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| ProviderError::unavailable(format!("CoCreateInstance(CUIAutomation8) failed: {e}")))?;
        unsafe { automation.SetAutoSetFocus(false) }
            .map_err(|e| ProviderError::unavailable(format!("Disabling UIA automatic focus failed: {e}")))?;
        if unsafe { automation.AutoSetFocus() }
            .map_err(|e| ProviderError::unavailable(format!("Reading UIA automatic focus configuration failed: {e}")))?.as_bool()
        {
            return Err(ProviderError::unavailable("UIA automatic focus remains enabled; no UIA operation was started."));
        }
        automation.cast().map_err(|e| ProviderError::unavailable(format!("Querying configured IUIAutomation failed: {e}")))
    }

    #[allow(non_upper_case_globals)]
    fn control_type_name(id: UIA_CONTROLTYPE_ID) -> &'static str {
        match id {
            UIA_ButtonControlTypeId => "Button",
            UIA_CheckBoxControlTypeId => "CheckBox",
            UIA_ComboBoxControlTypeId => "ComboBox",
            UIA_EditControlTypeId => "Edit",
            UIA_HyperlinkControlTypeId => "Hyperlink",
            UIA_ImageControlTypeId => "Image",
            UIA_ListItemControlTypeId => "ListItem",
            UIA_ListControlTypeId => "List",
            UIA_MenuControlTypeId => "Menu",
            UIA_MenuBarControlTypeId => "MenuBar",
            UIA_MenuItemControlTypeId => "MenuItem",
            UIA_RadioButtonControlTypeId => "RadioButton",
            UIA_ScrollBarControlTypeId => "ScrollBar",
            UIA_SliderControlTypeId => "Slider",
            UIA_TabControlTypeId => "Tab",
            UIA_TabItemControlTypeId => "TabItem",
            UIA_TextControlTypeId => "Text",
            UIA_ToolBarControlTypeId => "ToolBar",
            UIA_TreeControlTypeId => "Tree",
            UIA_TreeItemControlTypeId => "TreeItem",
            UIA_CustomControlTypeId => "Custom",
            UIA_GroupControlTypeId => "Group",
            UIA_DocumentControlTypeId => "Document",
            UIA_PaneControlTypeId => "Pane",
            UIA_WindowControlTypeId => "Window",
            UIA_DataGridControlTypeId => "DataGrid",
            UIA_DataItemControlTypeId => "DataItem",
            _ => "Control",
        }
    }

    fn element_runtime_id_hash(el: &IUIAutomationElement) -> Result<String, ProviderError> {
        let raw_sa = unsafe { el.GetRuntimeId() }
            .map_err(|err| ProviderError::unavailable(format!("GetRuntimeId failed: {err}")))?;
        if raw_sa.is_null() {
            return Err(ProviderError::unavailable("GetRuntimeId returned no runtime ID."));
        }
        let guard = SafeArrayGuard(raw_sa);
        let lbound = unsafe { SafeArrayGetLBound(guard.0, 1) }
            .map_err(|err| ProviderError::unavailable(format!("Runtime ID lower bound failed: {err}")))?;
        let ubound = unsafe { SafeArrayGetUBound(guard.0, 1) }
            .map_err(|err| ProviderError::unavailable(format!("Runtime ID upper bound failed: {err}")))?;
        let span = i64::from(ubound) - i64::from(lbound) + 1;
        if span <= 0 || span > 1024 {
            return Err(ProviderError::unavailable("Runtime ID array dimensions are invalid."));
        }
        let count = span as usize;
        let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        unsafe { SafeArrayAccessData(guard.0, &mut data_ptr) }
            .map_err(|err| ProviderError::unavailable(format!("Runtime ID array access failed: {err}")))?;
        let _access_guard = SafeArrayAccessGuard(guard.0);
        if data_ptr.is_null() {
            return Err(ProviderError::unavailable("Runtime ID array returned a null data pointer."));
        }
        let slice = unsafe { std::slice::from_raw_parts(data_ptr.cast::<i32>(), count) };
        let mut joined = String::new();
        for (idx, part) in slice.iter().enumerate() {
            if idx > 0 {
                joined.push('.');
            }
            joined.push_str(&part.to_string());
        }
        Ok(hash_text_16(&format!("uia:{joined}")))
    }

    fn supported_patterns(el: &IUIAutomationElement) -> Vec<&'static str> {
        let mut patterns = Vec::new();
        if unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
            .is_ok()
        {
            patterns.push("Invoke");
        }
        if unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
            .is_ok()
        {
            patterns.push("Value");
        }
        if unsafe { el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId) }
            .is_ok()
        {
            patterns.push("RangeValue");
        }
        if unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        }
        .is_ok()
        {
            patterns.push("SelectionItem");
        }
        if unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
            .is_ok()
        {
            patterns.push("Scroll");
        }
        if unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
            .is_ok()
        {
            patterns.push("Toggle");
        }
        if unsafe {
            el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        }
        .is_ok()
        {
            patterns.push("ExpandCollapse");
        }
        patterns
    }

    // Unsupported properties can be reserved COM objects. Do not coerce them or
    // accept UIA defaults as observations of a disabled, on-screen or unselected control.
    fn strict_bool(value: VARIANT) -> Option<bool> {
        if value.vt() != VT_BOOL {
            return None;
        }
        bool::try_from(&value).ok()
    }

    const CONTROL_FLAGS: [(&str, UIA_PROPERTY_ID); 2] = [
        ("isEnabled", UIA_IsEnabledPropertyId),
        ("isOffscreen", UIA_IsOffscreenPropertyId),
    ];

    const LIST_CONTROL_FLAGS: [(&str, UIA_PROPERTY_ID); 3] = [
        CONTROL_FLAGS[0], CONTROL_FLAGS[1],
        ("isSelected", UIA_SelectionItemIsSelectedPropertyId),
    ];

    fn control_flag(el: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<bool> {
        unsafe { el.GetCurrentPropertyValueEx(property, true) }.ok().and_then(strict_bool)
    }

    fn strict_range_number(value: &VARIANT) -> Option<f64> {
        (value.vt() == VT_R8).then(|| f64::try_from(value).ok()).flatten()
            .filter(|value| value.is_finite())
    }

    fn range_number(el: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<f64> {
        // Typed RangeValue getters can substitute UIA defaults when the provider fails.
        unsafe { el.GetCurrentPropertyValueEx(property, true) }.ok().as_ref().and_then(strict_range_number)
    }

    fn strict_value_matches(value: &VARIANT, expected: &str) -> Option<bool> {
        if value.vt() != windows::Win32::System::Variant::VT_BSTR {
            return None;
        }
        // VT_BSTR identifies the active field. Borrow the original allocation: cloning
        // BSTR would collapse an allocated empty string into a missing null pointer.
        let text = unsafe { &*value.Anonymous.Anonymous.Anonymous.bstrVal };
        // into_raw suppresses destruction of this temporary bitwise copy. The VARIANT
        // remains the sole owner; neither the borrowed pointer nor the text escapes.
        let raw = unsafe { std::ptr::read(text) }.into_raw();
        if raw.is_null() { return None }
        Some(expected.encode_utf16().eq(text.iter().copied()))
    }

    fn element_to_target(
        el: &IUIAutomationElement,
        window_handle_hash: Option<&str>,
        root_scope: &str,
        query: &UiaQuery<'_>,
    ) -> Result<JsonObject, ProviderError> {
        let name = unsafe { el.CurrentName() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        let automation_id = unsafe { el.CurrentAutomationId() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        let class_name = unsafe { el.CurrentClassName() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        let ctrl_type = unsafe { el.CurrentControlType() }
            .map(control_type_name)
            .ok();
        query.check_properties(&automation_id, ctrl_type, &class_name)?;
        let rect = unsafe { el.CurrentBoundingRectangle() }.unwrap_or_default();
        let runtime_id_hash = element_runtime_id_hash(el)?;

        let mut target = JsonObject::new();
        query.bind_identity(&mut target, &runtime_id_hash, &name)?;
        let patterns = supported_patterns(el);
        target.insert("automationId".to_string(), json!(automation_id));
        target.insert("controlType".to_string(), json!(ctrl_type.unwrap_or("Control")));
        target.insert("className".to_string(), json!(class_name));
        target.insert(
            "windowHandleHash".to_string(),
            match window_handle_hash {
                Some(h) if !h.is_empty() => json!(h),
                _ => Value::Null,
            },
        );
        target.insert("targetScope".to_string(), json!(root_scope));
        target.insert("rootScope".to_string(), json!(root_scope));
        target.insert(
            "bounds".to_string(),
            Value::Object(bounds_object(rect.left, rect.top, rect.right, rect.bottom)),
        );
        for (key, property) in CONTROL_FLAGS {
            target.insert(key.into(), json!(control_flag(el, property)));
        }
        target.insert("supportedPatterns".to_string(), json!(patterns));
        Ok(target)
    }

    #[derive(Default)]
    struct UiaQuery<'a> {
        name: Option<&'a str>,
        exact_name: bool,
        automation_id: Option<&'a str>,
        control_type: Option<&'a str>,
        class_name: Option<&'a str>,
        runtime_id_hash: Option<&'a str>,
        window_handle_hash: Option<&'a str>,
        index: usize,
    }

    fn control_name_matches(actual: &str, expected: &str, exact: bool) -> bool {
        if exact {
            actual == expected
        } else {
            actual.to_ascii_lowercase().contains(&expected.to_ascii_lowercase())
        }
    }

    impl<'a> UiaQuery<'a> {
        fn selection_item(name: &'a str) -> Result<Self, ProviderError> {
            if name.trim().is_empty() {
                return Err(selection_child_error(
                    "validation_failed",
                    "Selecting by container requires a non-blank item name.",
                ));
            }
            Ok(Self { name: Some(name), exact_name: true, ..Self::default() })
        }

        fn from_object(query: &'a JsonObject) -> Result<Self, ProviderError> {
            let value_type_name = |value: &Value| match value {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            let selector_str = |key: &str, reject_blank: bool| -> Result<Option<&'a str>, ProviderError> {
                let Some(value) = query.get(key) else {
                    return Ok(None);
                };
                let Some(raw) = value.as_str() else {
                    let mut error = uia_error(
                        "validation_failed",
                        format!("UIA query.{key} must be a string when provided."),
                        "find",
                    );
                    error
                        .payload
                        .insert("inputPath".to_string(), json!(format!("$.query.{key}")));
                    error
                        .payload
                        .insert("requestedSelectorType".to_string(), json!(value_type_name(value)));
                    error
                        .payload
                        .insert("degradedReason".to_string(), json!("uia_query_selector_invalid"));
                    return Err(error);
                };
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    if reject_blank {
                        let mut error = uia_error(
                            "validation_failed",
                            format!("UIA query.{key} must be a non-empty string when provided."),
                            "find",
                        );
                        error
                            .payload
                            .insert("inputPath".to_string(), json!(format!("$.query.{key}")));
                        error
                            .payload
                            .insert("degradedReason".to_string(), json!("uia_query_selector_invalid"));
                        return Err(error);
                    }
                    return Ok(None);
                }
                Ok(Some(if key == "nameExact" { raw } else { trimmed }))
            };
            let window_handle_hash = selector_str("windowHandleHash", true)?;
            let exact_name = query.contains_key("nameExact");
            if exact_name && query.contains_key("name") {
                let mut error = uia_error(
                    "validation_failed", "UIA query.name and query.nameExact are mutually exclusive.", "find",
                );
                error.payload.insert("inputPath".into(), json!("$.query.nameExact"));
                error.payload.insert("degradedReason".into(), json!("uia_query_selector_invalid"));
                return Err(error);
            }
            let name = if exact_name {
                selector_str("nameExact", true)?
            } else {
                selector_str("name", false)?
            };
            let automation_id = selector_str("automationId", false)?;
            let control_type = selector_str("controlType", false)?;
            let class_name = selector_str("className", false)?;
            let runtime_id_hash = selector_str("runtimeIdHash", false)?;
            let index = match query.get("index") {
                None => 0,
                Some(value) => super::parse_index(value).map_err(|message| {
                    let mut error = uia_error("validation_failed", message, "find");
                    error.payload.insert("inputPath".into(), json!("$.query.index"));
                    error.payload.insert("requestedIndex".into(), value.clone());
                    error.payload.insert("requestedIndexType".into(), json!(value_type_name(value)));
                    error.payload.insert("degradedReason".into(), json!("uia_query_index_invalid"));
                    error
                })?,
            };
            Ok(Self {
                name,
                exact_name,
                automation_id,
                control_type,
                class_name,
                runtime_id_hash,
                window_handle_hash,
                index,
            })
        }

        fn has_filter(&self) -> bool {
            self.name.is_some()
                || self.automation_id.is_some()
                || self.control_type.is_some()
                || self.class_name.is_some()
                || self.runtime_id_hash.is_some()
        }

        // UIA reads after traversal can observe a different control. Recheck the
        // requested fields before binding the returned values to a cached target.
        fn check_properties(
            &self, automation_id: &str, control_type: Option<&str>, class_name: &str,
        ) -> Result<(), ProviderError> {
            for (field, requested, actual) in [
                ("automationId", self.automation_id, Some(automation_id)),
                ("controlType", self.control_type, control_type),
                ("className", self.class_name, Some(class_name)),
            ] {
                if let Some(expected) = requested
                    && actual.is_none_or(|value| !value.eq_ignore_ascii_case(expected))
                {
                    return Err(stale_selector(field));
                }
            }
            Ok(())
        }

        fn bind_identity(
            &self, target: &mut JsonObject, runtime_id_hash: &str, name: &str,
        ) -> Result<(), ProviderError> {
            if self.runtime_id_hash.is_some_and(|expected| !runtime_id_hash.eq_ignore_ascii_case(expected)) {
                return Err(stale_selector("runtimeIdHash"));
            }
            if !self.matches_name(name) {
                return Err(stale_selector(if self.exact_name { "nameExact" } else { "name" }));
            }
            let mut id = format!("uia:{runtime_id_hash}");
            if self.exact_name {
                // A later lookup on the same runtime ID must not replace this name constraint.
                id.push_str(":exact:");
                id.push_str(&hash_text_16(name));
                target.insert("nameMatch".into(), json!("exact"));
            }
            target.insert("targetId".into(), json!(id));
            target.insert("runtimeIdHash".into(), json!(runtime_id_hash));
            target.insert("name".into(), json!(name));
            Ok(())
        }

        fn matches_name(&self, actual: &str) -> bool {
            self.name.is_none_or(|expected| control_name_matches(actual, expected, self.exact_name))
        }

        fn matches(
            &self, el: &IUIAutomationElement, budget: &mut TraversalBudget<impl Fn() -> Instant>,
        ) -> Result<bool, ProviderError> {
            let name_matches = |budget: &mut TraversalBudget<_>| {
                budget.read("CurrentName", || unsafe { el.CurrentName() }
                    .map(|b| self.matches_name(&b.to_string()))
                    .map_err(|err| ProviderError::unavailable(format!("UIA Name read failed: {err}"))))
                    .map(|matched| matched == Some(true))
            };
            // Unrelated controls can lack a usable runtime ID. Exclude other names
            // before reading identity when revalidating an exact target.
            let check_name_first = self.exact_name && self.runtime_id_hash.is_some();
            if check_name_first && !name_matches(budget)? {
                return Ok(false);
            }
            if let Some(expected_rid) = self.runtime_id_hash
                && !budget.matches_runtime_id(expected_rid, self.index, || element_runtime_id_hash(el))?
            {
                return Ok(false);
            }
            if let Some(expected_aid) = self.automation_id {
                let actual = budget.read("CurrentAutomationId", || unsafe { el.CurrentAutomationId() }
                    .map(|b| b.to_string())
                    .map_err(|err| ProviderError::unavailable(format!("UIA AutomationId read failed: {err}"))))?;
                if actual.is_none_or(|value| !value.eq_ignore_ascii_case(expected_aid)) {
                    return Ok(false);
                }
            }
            if let Some(expected_ct) = self.control_type {
                let actual = budget.read("CurrentControlType", || unsafe { el.CurrentControlType() }
                    .map(control_type_name)
                    .map_err(|err| ProviderError::unavailable(format!("UIA ControlType read failed: {err}"))))?;
                if actual.is_none_or(|value| !value.eq_ignore_ascii_case(expected_ct)) {
                    return Ok(false);
                }
            }
            if let Some(expected_cls) = self.class_name {
                let actual = budget.read("CurrentClassName", || unsafe { el.CurrentClassName() }
                    .map(|b| b.to_string())
                    .map_err(|err| ProviderError::unavailable(format!("UIA ClassName read failed: {err}"))))?;
                if actual.is_none_or(|value| !value.eq_ignore_ascii_case(expected_cls)) {
                    return Ok(false);
                }
            }
            if !check_name_first && self.name.is_some() {
                return name_matches(budget);
            }
            Ok(true)
        }
    }

    fn stale_selector(field: &str) -> ProviderError {
        let mut error = uia_error(
            "stale_target", format!("UIA {field} changed or became unavailable during lookup."), "find",
        );
        error.payload.insert("targetResolved".into(), json!(false));
        error.payload.insert("mismatchedSelector".into(), json!(field));
        error
    }

    struct TraversalBudget<F> {
        deadline: Instant,
        node_limit: usize,
        now: F,
        crossed_by: Option<&'static str>,
        deferred_id_error: Option<ProviderError>,
    }

    impl<F: Fn() -> Instant> TraversalBudget<F> {
        fn new(deadline: Instant, now: F) -> Self {
            Self { deadline, node_limit: MAX_TRAVERSAL_NODES, now, crossed_by: None, deferred_id_error: None }
        }

        fn with_node_limit(mut self, limit: usize) -> Self {
            self.node_limit = limit.min(MAX_TRAVERSAL_NODES);
            self
        }

        fn matches_runtime_id(
            &mut self, expected: &str, index: usize, read: impl FnOnce() -> Result<String, ProviderError>,
        ) -> Result<bool, ProviderError> {
            match self.read("GetRuntimeId", read) {
                Ok(id) => Ok(id.is_some_and(|id| id.eq_ignore_ascii_case(expected))),
                // An unreadable peer cannot establish absence or an ordinal position.
                // Only a later positive identity match can settle a first-match lookup.
                Err(error) if index == 0 && self.crossed_by.is_none() => {
                    self.deferred_id_error.get_or_insert(error);
                    Ok(false)
                }
                Err(error) => Err(error),
            }
        }

        // Synchronous reads can cross the deadline. Preserve errors but discard late values.
        fn read<T>(
            &mut self, operation: &'static str, read: impl FnOnce() -> Result<T, ProviderError>,
        ) -> Result<Option<T>, ProviderError> {
            if (self.now)() >= self.deadline {
                return Ok(None);
            }
            let result = read();
            if (self.now)() >= self.deadline {
                self.crossed_by = Some(operation);
                return result.map(|_| None);
            }
            result.map(Some)
        }
    }

    fn resolve_root(
        automation: &IUIAutomation,
        window_handle_hash: Option<&str>,
        timing: &mut UiaSearchTiming,
        deadline: Instant,
    ) -> Result<(IUIAutomationElement, Option<String>, &'static str), ProviderError> {
        let lookup_started = Instant::now();
        if lookup_started >= deadline {
            return Err(uia_error("timeout", "UIA search budget expired before window lookup.", "find"));
        }
        let hwnd = match window_handle_hash {
            Some(hash) => find_window_by_hash(hash),
            None => {
                let fg = unsafe { GetForegroundWindow() };
                (!fg.0.is_null()).then_some(fg)
            }
        };
        timing.window_lookup_ms = Some(lookup_started.elapsed().as_millis() as u64);
        if let Some(hwnd) = hwnd {
            let element = timing.bind_window(deadline, Instant::now, || unsafe {
                automation.ElementFromHandle(hwnd)
            })?;
            if let Some(hash) = window_handle_hash {
                let el = element.map_err(|e| ProviderError::unavailable(format!("ElementFromHandle failed: {e}")))?;
                return Ok((el, Some(hash.to_string()), "window"));
            }
            if let Ok(el) = element {
                return Ok((el, Some(hash_handle_from_hwnd(hwnd)), "foreground"));
            }
        } else if window_handle_hash.is_some() {
            return Err(uia_error(
                "target_not_found",
                "windowHandleHash did not match a current top-level window.",
                "find",
            ));
        }
        if Instant::now() >= deadline {
            return Err(uia_error("timeout", "UIA search budget expired before desktop root lookup.", "find"));
        }
        let root = unsafe { automation.GetRootElement() }
            .map_err(|e| ProviderError::unavailable(format!("GetRootElement failed: {e}")))?;
        Ok((root, None, "desktop"))
    }

    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct UiaSearchTiming {
        budget_ms: u64,
        root_resolution_ms: u64,
        window_lookup_ms: Option<u64>,
        element_from_handle_ms: Option<u64>,
        walker_initialization_ms: u64,
        traversal_ms: u64,
        traversal_deadline_operation: Option<&'static str>,
        elapsed_ms: u64,
        budget_expired_before_traversal: bool,
        scope: &'static str,
    }

    impl UiaSearchTiming {
        fn new(budget_ms: u64) -> Self {
            Self {
                budget_ms, root_resolution_ms: 0, window_lookup_ms: None, element_from_handle_ms: None,
                walker_initialization_ms: 0, traversal_ms: 0, traversal_deadline_operation: None,
                elapsed_ms: 0, budget_expired_before_traversal: false,
                scope: "root_walker_and_traversal_excludes_com_initialization_and_target_readback",
            }
        }

        fn bind_window<T>(
            &mut self, deadline: Instant, mut now: impl FnMut() -> Instant, bind: impl FnOnce() -> T,
        ) -> Result<T, ProviderError> {
            let started = now();
            if started >= deadline {
                return Err(uia_error("timeout", "UIA search budget expired before ElementFromHandle.", "find"));
            }
            let result = bind();
            self.element_from_handle_ms = Some(now().duration_since(started).as_millis() as u64);
            Ok(result)
        }

        fn setup_failure(
            mut self, mut error: ProviderError, stage: &str, elapsed: Duration,
        ) -> ProviderError {
            self.elapsed_ms = elapsed.as_millis() as u64;
            self.budget_expired_before_traversal = self.elapsed_ms >= self.budget_ms;
            error.payload.insert("uiaSearchTiming".to_string(), json!(self));
            error.payload.insert("uiaFailureStage".to_string(), json!(stage));
            error.payload.insert("searchComplete".to_string(), json!(false));
            error.payload.insert("visitedNodes".to_string(), json!(0));
            if error.code == "timeout" {
                error.payload.insert("truncated".to_string(), json!(true));
                error.payload.insert("truncationReason".to_string(), json!("timeout"));
                error.payload.insert("observationStatus".to_string(), json!("incomplete"));
            }
            error
        }
    }

    struct WalkOutcome<T = IUIAutomationElement> {
        found: Option<T>,
        visited_nodes: usize,
        max_depth_reached: usize,
        truncated_by_nodes: bool,
        truncated_by_depth: bool,
        truncated_by_timeout: bool,
        deadline_operation: Option<&'static str>,
        read_error: Option<ProviderError>,
        deferred_id_error: Option<ProviderError>,
        search_timing: Option<UiaSearchTiming>,
    }

    impl<T> WalkOutcome<T> {
        fn finish_by(&mut self, deadline: Instant, finished: Instant) {
            // A final synchronous property or navigation call can cross the deadline.
            if finished >= deadline {
                self.truncated_by_timeout = true;
                self.found = None;
            }
        }

        fn is_truncated(&self) -> bool {
            self.truncated_by_nodes || self.truncated_by_depth || self.truncated_by_timeout
        }

        fn check_read_error(&self) -> Result<(), ProviderError> {
            if let Some(error) = self.read_error.as_ref().or_else(|| {
                if self.found.is_some() || self.truncated_by_timeout { None } else { self.deferred_id_error.as_ref() }
            }) {
                let mut error = error.clone();
                self.insert_evidence(&mut error.payload);
                error.payload.insert("uiaFailureStage".into(), json!("traversal"));
                error.payload.insert("observationCompleted".into(), json!(false));
                error.payload.insert("observationStatus".into(), json!("unavailable"));
                return Err(error);
            }
            Ok(())
        }

        fn truncation_reason(&self) -> Option<&'static str> {
            if self.truncated_by_timeout {
                Some("timeout")
            } else if self.truncated_by_nodes {
                Some("node_limit")
            } else if self.truncated_by_depth {
                Some("depth_limit")
            } else {
                None
            }
        }

        fn insert_evidence(&self, obj: &mut JsonObject) {
            if let Some(timing) = &self.search_timing {
                obj.insert("uiaSearchTiming".to_string(), json!(timing));
            }
            obj.insert("visitedNodes".to_string(), json!(self.visited_nodes));
            obj.insert("maxDepthReached".to_string(), json!(self.max_depth_reached));
            obj.insert("truncated".to_string(), json!(self.is_truncated()));
            let error = self.read_error.as_ref().or(self.deferred_id_error.as_ref());
            obj.insert("searchComplete".to_string(), json!(!self.is_truncated() && error.is_none()));
            if let Some(error) = error {
                obj.insert("providerReadError".to_string(), json!({
                    "code": error.code, "message": error.message,
                }));
            }
            if let Some(reason) = self.truncation_reason() {
                obj.insert("truncationReason".to_string(), json!(reason));
            }
        }
    }

    enum WalkStep {
        FirstChild,
        NextSibling,
    }

    // The COM contract returns S_OK + null at the end of a branch. Keep that distinct
    // from provider errors; the non-optional generated projection cannot do so.
    fn walk_element(
        walker: &IUIAutomationTreeWalker, node: &IUIAutomationElement, step: WalkStep,
    ) -> Result<Option<IUIAutomationElement>, ProviderError> {
        let mut raw = std::ptr::null_mut();
        let hr = unsafe {
            let vtable = Interface::vtable(walker);
            let method = match step {
                WalkStep::FirstChild => vtable.GetFirstChildElement,
                WalkStep::NextSibling => vtable.GetNextSiblingElement,
            };
            method(Interface::as_raw(walker), Interface::as_raw(node), &mut raw)
        };
        // SAFETY: successful UIA calls transfer an owned element reference or null.
        unsafe { element_from_walk_result(hr, raw) }
            .map_err(|err| ProviderError::unavailable(format!("UIA tree navigation failed: {err}")))
    }

    unsafe fn element_from_walk_result(
        hr: windows::core::HRESULT, raw: *mut std::ffi::c_void,
    ) -> windows::core::Result<Option<IUIAutomationElement>> {
        hr.ok()?;
        Ok(if raw.is_null() { None } else {
            Some(unsafe { IUIAutomationElement::from_raw(raw) })
        })
    }

    #[derive(Clone, Copy)]
    enum UiaSearchScope {
        Subtree,
        Descendants,
    }

    impl UiaSearchScope {
        fn as_str(self) -> &'static str {
            match self {
                Self::Subtree => "subtree",
                Self::Descendants => "descendants",
            }
        }
    }

    fn walk_breadth_first<T, F: Fn() -> Instant>(
        root: T, scope: UiaSearchScope, index: usize, mut budget: TraversalBudget<F>,
        mut matches_query: impl FnMut(&T, &mut TraversalBudget<F>) -> Result<bool, ProviderError>,
        mut navigate: impl FnMut(&T, WalkStep) -> Result<Option<T>, ProviderError>,
    ) -> WalkOutcome<T> {
        // Match each sibling as it arrives. Expand checked parents in FIFO order only
        // after their sibling group ends, so a deeper match cannot outrank a peer.
        let mut parents = VecDeque::new();
        let mut next = Some((root, 0usize));
        let mut visited = 0usize;
        let mut max_depth_reached = 0usize;
        let mut matches_seen = 0usize;
        let mut truncated_by_nodes = false;
        let mut truncated_by_depth = false;
        let mut truncated_by_timeout = false;
        let mut read_error = None;

        'walk: while let Some((node, depth)) = next.take() {
            if (budget.now)() >= budget.deadline {
                truncated_by_timeout = true;
                break;
            }
            if visited >= budget.node_limit {
                truncated_by_nodes = true;
                break;
            }
            visited += 1;
            max_depth_reached = max_depth_reached.max(depth);

            let matched = if depth == 0 && matches!(scope, UiaSearchScope::Descendants) {
                false
            } else {
                match matches_query(&node, &mut budget) {
                    Ok(matched) => matched,
                    Err(err) => {
                        read_error = Some(err);
                        break;
                    }
                }
            };
            if (budget.now)() >= budget.deadline {
                truncated_by_timeout = true;
                break;
            }
            if matched {
                if matches_seen == index {
                    return WalkOutcome {
                        found: Some(node),
                        visited_nodes: visited,
                        max_depth_reached,
                        truncated_by_nodes,
                        truncated_by_depth,
                        truncated_by_timeout,
                        deadline_operation: budget.crossed_by,
                        read_error,
                        deferred_id_error: budget.deferred_id_error,
                        search_timing: None,
                    };
                }
                matches_seen += 1;
            }

            if depth >= MAX_TRAVERSAL_DEPTH {
                truncated_by_depth = true;
            }
            // The root's siblings are outside both supported search scopes.
            if depth > 0 {
                match budget.read("GetNextSiblingElement", || navigate(&node, WalkStep::NextSibling)) {
                    Ok(Some(sibling)) => next = sibling.map(|sibling| (sibling, depth)),
                    Ok(None) => {
                        truncated_by_timeout = true;
                        break;
                    }
                    Err(err) => {
                        read_error = Some(err);
                        break;
                    }
                }
            }
            if depth < MAX_TRAVERSAL_DEPTH {
                if parents.len() >= MAX_TRAVERSAL_QUEUE {
                    truncated_by_nodes = true;
                    break;
                }
                parents.push_back((node, depth));
            }
            while next.is_none() {
                let Some((parent, parent_depth)) = parents.pop_front() else { break 'walk };
                match budget.read("GetFirstChildElement", || navigate(&parent, WalkStep::FirstChild)) {
                    Ok(Some(child)) => next = child.map(|child| (child, parent_depth + 1)),
                    Ok(None) => {
                        truncated_by_timeout = true;
                        break 'walk;
                    }
                    Err(err) => {
                        read_error = Some(err);
                        break 'walk;
                    }
                }
            }
        }
        WalkOutcome {
            found: None,
            visited_nodes: visited,
            max_depth_reached,
            truncated_by_nodes,
            truncated_by_depth,
            truncated_by_timeout,
            deadline_operation: budget.crossed_by,
            read_error,
            deferred_id_error: budget.deferred_id_error,
            search_timing: None,
        }
    }

    struct ResolvedElement {
        element: IUIAutomationElement,
        target: JsonObject,
        deadline: Instant,
    }

    struct WindowSearch {
        outcome: WalkOutcome,
        resolved_hash: Option<String>,
        root_scope: &'static str,
        deadline: Instant,
    }

    fn search_window(
        automation: &IUIAutomation,
        window_handle_hash: Option<&str>,
        timeout_ms: u64,
        scope: UiaSearchScope,
        index: usize,
        matches: impl FnMut(&IUIAutomationElement, &mut TraversalBudget<fn() -> Instant>) -> Result<bool, ProviderError>,
    ) -> Result<WindowSearch, ProviderError> {
        let started = Instant::now();
        let budget_ms = timeout_ms.clamp(50, 5000);
        let deadline = started + Duration::from_millis(budget_ms);
        search_window_until(automation, window_handle_hash, started, deadline, scope, index, matches)
    }

    fn search_window_until(
        automation: &IUIAutomation, window_handle_hash: Option<&str>,
        started: Instant, deadline: Instant, scope: UiaSearchScope, index: usize,
        matches: impl FnMut(&IUIAutomationElement, &mut TraversalBudget<fn() -> Instant>) -> Result<bool, ProviderError>,
    ) -> Result<WindowSearch, ProviderError> {
        let budget_ms = deadline.saturating_duration_since(started).as_millis() as u64;
        let root_started = Instant::now();
        let mut timing = UiaSearchTiming::new(budget_ms);
        let root_result = resolve_root(automation, window_handle_hash, &mut timing, deadline);
        timing.root_resolution_ms = root_started.elapsed().as_millis() as u64;
        let (root, resolved_hash, root_scope) = match root_result {
            Ok(root) => root,
            Err(err) => return Err(timing.setup_failure(err, "root_resolution", started.elapsed())),
        };
        let walker_started = Instant::now();
        if walker_started >= deadline {
            let err = uia_error("timeout", "UIA search budget expired resolving the root.", "find");
            return Err(timing.setup_failure(err, "root_resolution", started.elapsed()));
        }
        let walker = unsafe { automation.ControlViewWalker() };
        timing.walker_initialization_ms = walker_started.elapsed().as_millis() as u64;
        let walker = match walker {
            Ok(walker) => walker,
            Err(e) => {
                let err = ProviderError::unavailable(format!("ControlViewWalker failed: {e}"));
                return Err(timing.setup_failure(err, "walker_initialization", started.elapsed()));
            }
        };
        let traversal_started = Instant::now();
        if traversal_started >= deadline {
            let err = uia_error("timeout", "UIA search budget expired initializing the walker.", "find");
            return Err(timing.setup_failure(err, "walker_initialization", started.elapsed()));
        }
        let mut outcome = walk_breadth_first(
            root, scope, index,
            TraversalBudget::new(deadline, Instant::now as fn() -> Instant),
            matches, |node, step| walk_element(&walker, node, step),
        );
        let finished = Instant::now();
        outcome.finish_by(deadline, finished);
        timing.traversal_ms = finished.duration_since(traversal_started).as_millis() as u64;
        timing.traversal_deadline_operation = outcome.deadline_operation;
        timing.elapsed_ms = finished.duration_since(started).as_millis() as u64;
        outcome.search_timing = Some(timing);
        outcome.check_read_error()?;
        Ok(WindowSearch { outcome, resolved_hash, root_scope, deadline })
    }

    fn find_element(
        automation: &IUIAutomation,
        query: &UiaQuery<'_>,
        timeout_ms: u64,
    ) -> Result<(ResolvedElement, u64, WalkOutcome), ProviderError> {
        let started = Instant::now();
        if !query.has_filter() && query.window_handle_hash.is_none() {
            return Err(uia_error(
                "validation_failed",
                "UIA target.resolve requires at least one selector (name, nameExact, automationId, controlType, className, runtimeIdHash, or windowHandleHash).",
                "find",
            ));
        }
        let WindowSearch { mut outcome, resolved_hash, root_scope, deadline } = search_window(
            automation, query.window_handle_hash, timeout_ms, UiaSearchScope::Subtree, query.index,
            |node, budget| query.matches(node, budget),
        )?;
        let Some(found) = outcome.found.take() else {
            let mut err = if outcome.truncated_by_timeout {
                uia_error("timeout", "UIA search budget expired before completion.", "find")
            } else {
                uia_error("target_not_found", "No UI Automation element matched the requested query.", "find")
            };
            outcome.insert_evidence(&mut err.payload);
            if outcome.is_truncated() {
                err.payload.insert("uiaFailureStage".to_string(), json!("traversal"));
            }
            err.payload.insert("observationCompleted".to_string(), json!(!outcome.is_truncated()));
            err.payload.insert("observationStatus".to_string(), json!(
                if outcome.is_truncated() { "incomplete" } else { "not_found" }
            ));
            return Err(err);
        };
        let target = element_to_target(&found, resolved_hash.as_deref(), root_scope, query)
            .map_err(|mut err| {
                outcome.insert_evidence(&mut err.payload);
                err.payload.insert("uiaFailureStage".to_string(), json!("target_readback"));
                err
            })?;
        let latency_ms = started.elapsed().as_millis() as u64;
        let resolved = ResolvedElement {
            element: found,
            target,
            deadline,
        };
        Ok((resolved, latency_ms, outcome))
    }

    fn target_to_action_query(target: &JsonObject) -> JsonObject {
        let mut q = JsonObject::new();
        for key in [
            "windowHandleHash",
            "runtimeIdHash",
            "automationId",
            "controlType",
            "className",
        ] {
            if let Some(val) = target.get(key)
                && !val.is_null()
            {
                q.insert(key.to_string(), val.clone());
            }
        }
        if let Some(name) = target.get("name").filter(|value| !value.is_null()) {
            let key = if target.get("nameMatch").and_then(Value::as_str) == Some("exact") {
                "nameExact"
            } else {
                "name"
            };
            q.insert(key.into(), name.clone());
        }
        q
    }

    fn refind_or_stale(
        automation: &IUIAutomation,
        target: &JsonObject,
        action: &str,
        timeout_ms: u64,
    ) -> Result<ResolvedElement, ProviderError> {
        let query_obj = target_to_action_query(target);
        let query = UiaQuery::from_object(&query_obj)?;
        let (resolved, _, _) = match find_element(automation, &query, timeout_ms) {
            Ok(found) => found,
            Err(mut err) if err.code == "target_not_found" && err.payload.get("truncated") != Some(&Value::Bool(true)) => {
                let stale = uia_error("stale_target", format!("UIA target disappeared before {action}."), action);
                err.payload.extend(stale.payload);
                return Err(ProviderError::new(stale.code, stale.message, err.payload));
            }
            Err(err) => return Err(err),
        };
        if let Some(expected_rid) = target.get("runtimeIdHash").and_then(Value::as_str)
            && !expected_rid.is_empty()
        {
            let actual_rid = resolved
                .target
                .get("runtimeIdHash")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !actual_rid.eq_ignore_ascii_case(expected_rid) {
                return Err(uia_error(
                    "stale_target",
                    format!("UIA target runtime id changed before {action}."),
                    action,
                ));
            }
        }
        Ok(resolved)
    }

    fn uia_error(code: &str, message: impl Into<String>, action: &str) -> ProviderError {
        let msg = message.into();
        let mut payload = JsonObject::new();
        payload.insert("ok".to_string(), json!(false));
        payload.insert("provider".to_string(), json!("windows-rust"));
        payload.insert("mode".to_string(), json!("rust-uia"));
        payload.insert("route".to_string(), json!("uia"));
        payload.insert("action".to_string(), json!(action));
        payload.insert("code".to_string(), json!(code));
        payload.insert("message".to_string(), json!(msg));
        ProviderError::new(code, msg, payload)
    }

    pub fn uia_find(query: &JsonObject, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
        observe_search(|| uia_find_dispatch(query, timeout_ms, None))
    }

    fn observe_search(
        search: impl FnOnce() -> Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let before = crate::providers::window::SessionSnapshot::capture();
        let mut result = search();
        let observation = crate::providers::window::SessionSnapshot::capture().observation_since(before);
        let payload = match &mut result {
            Ok(payload) => payload,
            Err(err) => {
                err.payload.entry("route".to_string()).or_insert(json!("uia"));
                err.payload.entry("observationCompleted".to_string()).or_insert(json!(false));
                err.payload.entry("observationStatus".to_string()).or_insert(json!("unavailable"));
                &mut err.payload
            }
        };
        crate::providers::screenshot::mark_capture_not_attempted(payload);
        for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified"] {
            payload.insert(key.to_string(), json!(false));
        }
        payload.insert("visualChangeObserved".to_string(), Value::Null);
        let identity_lost = payload.get("uiaStateIdentityMatched") == Some(&Value::Bool(false));
        observation.attach(payload, !identity_lost);
        result
    }

    fn bounded_control_text(row: &mut JsonObject, key: &str, value: BSTR) {
        if value.is_empty() {
            return;
        }
        // Neither a shortened label nor a shortened automation ID is a selector.
        let mut chars = char::decode_utf16(value.iter().copied())
            .map(|ch| ch.unwrap_or(char::REPLACEMENT_CHARACTER));
        let text: String = chars.by_ref().take(128).collect();
        if chars.next().is_some() {
            row.insert(format!("{key}Preview"), json!(text));
        } else {
            row.insert(key.into(), json!(text));
        }
    }

    struct ControlPage<'a> {
        filter: ControlFilter<'a>,
        unknown_filter: Option<&'static str>,
        skip: usize,
        limit: usize,
        controls: Vec<Value>,
    }

    impl ControlPage<'_> {
        // Read only the requested filters before pagination. A known mismatch rules out
        // a row even if another state was unavailable; an undecidable row blocks paging.
        fn visit<F: Fn() -> Instant>(
            &mut self, kind: &str, budget: &mut TraversalBudget<F>,
            mut flag: impl FnMut(UIA_PROPERTY_ID) -> Option<bool>,
            read_name: impl FnOnce(&mut TraversalBudget<F>) -> Result<Option<ValueSample>, ProviderError>,
            read_automation_id: impl FnOnce(&mut TraversalBudget<F>) -> Result<Option<ValueSample>, ProviderError>,
            read_class_name: impl FnOnce(&mut TraversalBudget<F>) -> Result<Option<ValueSample>, ProviderError>,
            read: impl FnOnce(&mut TraversalBudget<F>, Option<BSTR>, Option<BSTR>) -> Result<Option<JsonObject>, ProviderError>,
        ) -> Result<bool, ProviderError> {
            if self.filter.control_type.is_some_and(|expected| !kind.eq_ignore_ascii_case(expected)) {
                return Ok(false);
            }
            let filters = [self.filter.is_enabled, self.filter.is_offscreen, self.filter.is_selected];
            let mut unknown = None;
            for ((key, property), expected) in LIST_CONTROL_FLAGS.into_iter().zip(filters) {
                let Some(expected) = expected else { continue };
                match budget.read(key, || Ok(flag(property)))? {
                    None => return Ok(false), // deadline
                    Some(None) => { unknown.get_or_insert(key); }
                    Some(Some(actual)) if actual != expected => return Ok(false),
                    Some(Some(_)) => {}
                }
            }
            let mut matched_name = None;
            if let Some(expected) = self.filter.name {
                match read_name(budget)? {
                    None => return Ok(false), // deadline
                    Some(Err("protected_control")) => return Ok(false),
                    Some(Err(_)) => { unknown.get_or_insert("name"); }
                    Some(Ok(name)) => {
                        if !control_name_matches(&name.to_string(), expected, self.filter.exact_name) {
                            return Ok(false);
                        }
                        matched_name = Some(name);
                    }
                }
            }
            let mut matched_automation_id = None;
            if let Some(expected) = self.filter.automation_id {
                match read_automation_id(budget)? {
                    None => return Ok(false), // deadline
                    Some(Err("protected_control")) => return Ok(false),
                    Some(Err(_)) => { unknown.get_or_insert("automationId"); }
                    Some(Ok(id)) => {
                        if !id.to_string().eq_ignore_ascii_case(expected) {
                            return Ok(false);
                        }
                        matched_automation_id = Some(id);
                    }
                }
            }
            if let Some(expected) = self.filter.class_name {
                match read_class_name(budget)? {
                    None => return Ok(false), // deadline
                    Some(Err(_)) => { unknown.get_or_insert("className"); }
                    Some(Ok(class)) if !class.to_string().eq_ignore_ascii_case(expected) => return Ok(false),
                    Some(Ok(_)) => {}
                }
            }
            if unknown.is_some() {
                self.unknown_filter = unknown;
                return Ok(true);
            }
            if self.skip > 0 {
                self.skip -= 1;
                return Ok(false);
            }
            if self.controls.len() == self.limit {
                return Ok(true);
            }
            if let Some(mut row) = read(budget, matched_name, matched_automation_id)? {
                // A matched state is already known; resampling could contradict the filter.
                for ((key, property), matched) in LIST_CONTROL_FLAGS.into_iter().zip(filters) {
                    let value = match matched {
                        Some(value) => Some(value),
                        None => {
                            let Some(value) = budget.read(key, || Ok(flag(property)))? else { return Ok(false) };
                            value
                        }
                    };
                    row.insert(key.into(), json!(value));
                }
                self.controls.push(Value::Object(row));
            }
            Ok(false)
        }

        fn visit_element(
            &mut self, node: &IUIAutomationElement, budget: &mut TraversalBudget<fn() -> Instant>,
        ) -> Result<bool, ProviderError> {
            let Some(kind) = budget.read("CurrentControlType", || unsafe { node.CurrentControlType() }
                .map(control_type_name)
                .map_err(|err| ProviderError::unavailable(format!("UIA ControlType read failed: {err}"))))?
            else { return Ok(false) };
            self.visit(kind, budget, |property| control_flag(node, property),
                |budget| read_control_name(node, budget),
                |budget| read_control_label(node, budget, "CurrentAutomationId", || unsafe { node.CurrentAutomationId() }),
                |budget| budget.read("ClassName", || Ok(class_name_sample(unsafe {
                    node.GetCurrentPropertyValueEx(UIA_ClassNamePropertyId, true)
                }))),
                |budget, name, id| read_control(node, kind, budget, name, id))
        }

        fn insert_evidence<T>(&self, outcome: &WalkOutcome<T>, out: &mut JsonObject) {
            outcome.insert_evidence(out);
            if outcome.found.is_some() {
                out.insert("searchComplete".into(), json!(false));
                out.insert("truncated".into(), json!(true));
                if self.unknown_filter == Some("name") {
                    out.insert("truncationReason".into(), json!("name_unavailable"));
                } else if self.unknown_filter == Some("automationId") {
                    out.insert("truncationReason".into(), json!("automation_id_unavailable"));
                } else if self.unknown_filter == Some("className") {
                    out.insert("truncationReason".into(), json!("class_name_unavailable"));
                } else if let Some(key) = self.unknown_filter {
                    out.insert("truncationReason".into(), json!("state_unknown"));
                    out.insert("unknownState".into(), json!(key));
                } else {
                    out.insert("truncationReason".into(), json!("result_limit"));
                }
            }
        }
    }

    fn read_control_name(
        el: &IUIAutomationElement, budget: &mut TraversalBudget<impl Fn() -> Instant>,
    ) -> Result<Option<ValueSample>, ProviderError> {
        read_control_label(el, budget, "CurrentName", || unsafe { el.CurrentName() })
    }

    fn class_name_sample(value: windows::core::Result<VARIANT>) -> ValueSample {
        let value = value.map_err(|_| "read_failed")?;
        if value.vt() != windows::Win32::System::Variant::VT_BSTR {
            return Err("read_failed");
        }
        // VT_BSTR above identifies the active union field. Clone its owned string
        // before the VARIANT is cleared; do not coerce another variant type.
        Ok(unsafe { (*value.Anonymous.Anonymous.Anonymous.bstrVal).clone() })
    }

    fn read_control_label(
        el: &IUIAutomationElement, budget: &mut TraversalBudget<impl Fn() -> Instant>, property: &'static str,
        read: impl FnOnce() -> windows::core::Result<BSTR>,
    ) -> Result<Option<ValueSample>, ProviderError> {
        let Some(protection) = budget.read("IsPassword", || Ok(unsafe {
            el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true)
        }.ok()))? else { return Ok(None) };
        if let Err(reason) = require_unprotected(protection) {
            return Ok(Some(Err(reason)));
        }
        budget.read(property, || Ok(read().map_err(|_| "read_failed")))
    }

    fn read_control(
        el: &IUIAutomationElement, kind: &str, budget: &mut TraversalBudget<impl Fn() -> Instant>,
        matched_name: Option<BSTR>, matched_automation_id: Option<BSTR>,
    ) -> Result<Option<JsonObject>, ProviderError> {
        let mut row = JsonObject::new();
        row.insert("controlType".into(), json!(kind));
        // Some system controls have no usable runtime ID. Report that locally;
        // never fabricate an identifier or make this a cached action target.
        let Some(identity) = budget.read("GetRuntimeId", || Ok(element_runtime_id_hash(el)))?
        else { return Ok(None) };
        match identity {
            Ok(id) => { row.insert("runtimeIdHash".into(), json!(id)); }
            Err(_) => { row.insert("runtimeIdUnavailable".into(), json!(true)); }
        }
        // Reuse the full sample that matched; only the returned preview is bounded.
        let name = match matched_name {
            Some(name) => Ok(name),
            None => match read_control_name(el, budget)? {
                Some(sample) => sample,
                None => return Ok(None),
            },
        };
        match name {
            Ok(value) => bounded_control_text(&mut row, "name", value),
            Err("read_failed") => { row.insert("nameUnavailable".into(), json!(true)); }
            Err(reason) => {
                row.insert("labelsOmitted".into(), json!(reason));
                return Ok(Some(row));
            }
        }
        let id = match matched_automation_id {
            Some(id) => Ok(id),
            None => {
                let Some(id) = budget.read("CurrentAutomationId", || Ok(unsafe { el.CurrentAutomationId() }))?
                else { return Ok(None) };
                id
            }
        };
        match id {
            Ok(value) => bounded_control_text(&mut row, "automationId", value),
            Err(_) => { row.insert("automationIdUnavailable".into(), json!(true)); }
        }
        Ok(Some(row))
    }

    fn uia_list_window(
        window: &str, filter: ControlFilter<'_>, offset: usize, limit: usize, timeout_ms: u64,
    ) -> Result<(Vec<Value>, JsonObject), ProviderError> {
        let mut page = ControlPage { filter, unknown_filter: None, skip: offset, limit, controls: Vec::new() };
        let mut search_attempted = false;
        let payload = observe_search(|| {
            let _com = ComGuard::init()?;
            let automation = create_automation()?;
            search_attempted = true;
            let search = search_window(
                &automation, Some(window), timeout_ms, UiaSearchScope::Descendants, 0,
                |node, budget| page.visit_element(node, budget),
            )?;
            let mut out = JsonObject::new();
            page.insert_evidence(&search.outcome, &mut out);
            let complete = out["searchComplete"] == true;
            out.insert("uiaInitializationAttempted".into(), json!(true));
            out.insert("uiaSearchAttempted".into(), json!(true));
            out.insert("observationCompleted".into(), json!(complete));
            out.insert("observationStatus".into(), json!(if complete { "observed" } else { "incomplete" }));
            out.insert("route".into(), json!("uia"));
            out.insert("mode".into(), json!("rust-uia"));
            Ok(out)
        }).map_err(|mut error| {
            error.payload.insert("uiaInitializationAttempted".into(), json!(true));
            error.payload.insert("uiaSearchAttempted".into(), json!(search_attempted));
            error
        })?;
        Ok((page.controls, payload))
    }

    pub(crate) fn uia_list(
        root: ControlListRoot<'_>, filter: ControlFilter<'_>, offset: usize, limit: usize, timeout_ms: u64,
    ) -> Result<(Vec<Value>, JsonObject), ProviderError> {
        match root {
            ControlListRoot::Window(window) => uia_list_window(window, filter, offset, limit, timeout_ms),
            ControlListRoot::Target(target) => uia_list_target(target, filter, offset, limit, timeout_ms),
        }
    }

    fn list_with_identity<T>(
        mut matches: impl FnMut() -> Result<bool, ProviderError>,
        scan: impl FnOnce() -> Result<T, ProviderError>,
    ) -> Result<T, ProviderError> {
        if !matches()? { return Err(stale_list_root()); }
        let result = scan();
        if !matches()? { return Err(stale_list_root()); }
        result
    }

    fn stale_list_root() -> ProviderError {
        let mut error = uia_error("stale_target", "The original UIA container identity is unavailable or changed.", "list");
        error.payload.insert("uiaStateIdentityMatched".into(), json!(false));
        error.payload.insert("searchComplete".into(), json!(false));
        error
    }

    fn list_scope_limit(reason: &str) -> ProviderError {
        let mut error = uia_error("target_not_found", "Container window membership could not be confirmed within the traversal limits.", "list");
        error.payload.insert("searchComplete".into(), json!(false));
        error.payload.insert("truncated".into(), json!(true));
        error.payload.insert("truncationReason".into(), json!(reason));
        error
    }

    fn list_root_in_window<T, F: Fn() -> Instant>(
        mut node: T, budget: &mut TraversalBudget<F>, visited: &std::cell::Cell<usize>,
        mut is_window: impl FnMut(&T) -> Result<bool, ProviderError>,
        mut parent: impl FnMut(&T) -> Result<Option<T>, ProviderError>,
    ) -> Result<bool, ProviderError> {
        let timeout = || uia_error("timeout", "Container membership confirmation exceeded the list budget.", "list");
        for depth in 0..=MAX_TRAVERSAL_DEPTH {
            if visited.get() >= MAX_TRAVERSAL_NODES { return Err(list_scope_limit("node_limit")); }
            visited.set(visited.get() + 1);
            if budget.read("CompareElements", || is_window(&node))?.ok_or_else(timeout)? { return Ok(true); }
            if depth == MAX_TRAVERSAL_DEPTH { return Err(list_scope_limit("depth_limit")); }
            let Some(next) = budget.read("GetParentElement", || parent(&node))?.ok_or_else(timeout)? else { return Ok(false) };
            node = next;
        }
        unreachable!()
    }

    fn uia_list_target(
        target: &JsonObject, filter: ControlFilter<'_>, offset: usize, limit: usize, timeout_ms: u64,
    ) -> Result<(Vec<Value>, JsonObject), ProviderError> {
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "Listing a UIA container requires windowHandleHash.", "list"))?;
        let expected_id = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "Listing a UIA container requires runtimeIdHash.", "list"))?;
        let query_object = target_to_action_query(target);
        let query = UiaQuery::from_object(&query_object)?;
        let mut page = ControlPage { filter, unknown_filter: None, skip: offset, limit, controls: Vec::new() };
        let mut search_attempted = false;
        let visited = std::cell::Cell::new(0usize);
        let root_lookup_visits = std::cell::Cell::new(0usize);
        let payload = observe_search(|| {
            let _com = ComGuard::init()?;
            let automation = create_automation()?;
            let started = Instant::now();
            let budget_ms = timeout_ms.clamp(50, 5000);
            let deadline = started + Duration::from_millis(budget_ms);
            let mut identity_budget = TraversalBudget::new(deadline, Instant::now as fn() -> Instant);
            let original = identity_budget.read("ContainerWindowIdentity", || Ok(visual_target_by_hash(hash)))?
                .ok_or_else(|| uia_error("timeout", "Container window lookup exceeded the list budget.", "list"))?
                .ok_or_else(stale_list_root)?;
            search_attempted = true;
            // Preserve cached selectors (including nameExact) without taking a new
            // target snapshot or redirecting to a same-name peer.
            let mut lookup = search_window_until(&automation, Some(hash), started, deadline,
                UiaSearchScope::Subtree, 0, |node, budget| query.matches(node, budget))?;
            visited.set(lookup.outcome.visited_nodes);
            root_lookup_visits.set(lookup.outcome.visited_nodes);
            let root_lookup_ms = started.elapsed().as_millis() as u64;
            let Some(root) = lookup.outcome.found.take() else {
                let mut error = if lookup.outcome.truncated_by_timeout {
                    uia_error("timeout", "Container lookup exceeded the list budget.", "list")
                } else if lookup.outcome.is_truncated() {
                    uia_error("target_not_found", "Container lookup is incomplete; its absence is not established.", "list")
                } else { stale_list_root() };
                lookup.outcome.insert_evidence(&mut error.payload);
                error.payload.insert("observationCompleted".into(), json!(false));
                return Err(error);
            };
            let root_visits = lookup.outcome.visited_nodes;
            let window_root = identity_budget.read("ElementFromHandle", || unsafe { automation.ElementFromHandle(original.0) }
                .map_err(|error| ProviderError::unavailable(format!("Container window binding failed: {error}"))))?
                .ok_or_else(|| uia_error("timeout", "Container window binding exceeded the list budget.", "list"))?;
            let walker = identity_budget.read("ControlViewWalker", || unsafe { automation.ControlViewWalker() }
                .map_err(|error| ProviderError::unavailable(format!("ControlViewWalker failed: {error}"))))?
                .ok_or_else(|| uia_error("timeout", "Container walker setup exceeded the list budget.", "list"))?;
            let outcome = list_with_identity(|| {
                let identity_matches = identity_budget.read("ContainerIdentity", || Ok(
                    TargetIdentity::capture(original.0) == Some(original.1)
                        && visual_target_by_hash(hash) == Some(original)
                        && element_runtime_id_hash(&root).ok().is_some_and(|id| id.eq_ignore_ascii_case(expected_id))
                ))?.ok_or_else(|| uia_error("timeout", "Container identity confirmation exceeded the list budget.", "list"))?;
                if !identity_matches { return Ok(false); }
                let selectors_match = query.matches(&root, &mut identity_budget)?;
                if Instant::now() >= deadline { return Err(uia_error("timeout", "Container selector confirmation exceeded the list budget.", "list")); }
                if !selectors_match { return Ok(false); }
                list_root_in_window(root.clone(), &mut identity_budget, &visited,
                    |node| unsafe { automation.CompareElements(node, &window_root) }.map(|same| same.as_bool())
                        .map_err(|error| ProviderError::unavailable(format!("Container window comparison failed: {error}"))),
                    |node| {
                        let mut raw = std::ptr::null_mut();
                        let hr = unsafe { (Interface::vtable(&walker).GetParentElement)(Interface::as_raw(&walker), Interface::as_raw(node), &mut raw) };
                        unsafe { element_from_walk_result(hr, raw) }
                            .map_err(|error| ProviderError::unavailable(format!("Container parent lookup failed: {error}")))
                    })
            }, || {
                let mut outcome = walk_breadth_first(root.clone(), UiaSearchScope::Descendants, 0,
                    TraversalBudget::new(deadline, Instant::now as fn() -> Instant)
                        .with_node_limit(MAX_TRAVERSAL_NODES.saturating_sub(visited.get())),
                    |node, budget| page.visit_element(node, budget),
                    |node, step| walk_element(&walker, node, step));
                visited.set(visited.get() + outcome.visited_nodes);
                outcome.finish_by(deadline, Instant::now());
                outcome.check_read_error()?;
                if outcome.truncated_by_timeout {
                    let mut error = uia_error("timeout", "Container descendant scan exceeded the list budget.", "list");
                    outcome.insert_evidence(&mut error.payload);
                    return Err(error);
                }
                Ok(outcome)
            })?;
            let mut out = JsonObject::new();
            page.insert_evidence(&outcome, &mut out);
            out.insert("visitedNodes".into(), json!(visited.get()));
            out.insert("rootLookupVisitedNodes".into(), json!(root_visits));
            out.insert("descendantVisitedNodes".into(), json!(outcome.visited_nodes));
            out.insert("identityVisitedNodes".into(), json!(visited.get() - root_visits - outcome.visited_nodes));
            out.insert("uiaSearchTiming".into(), json!({"budgetMs":budget_ms,
                "elapsedMs":started.elapsed().as_millis() as u64, "rootLookupMs":root_lookup_ms,
                "scope":"root_lookup_descendants_and_identity_excludes_com_initialization"}));
            let complete = out["searchComplete"] == true;
            out.insert("uiaInitializationAttempted".into(), json!(true));
            out.insert("uiaSearchAttempted".into(), json!(true));
            out.insert("uiaStateIdentityMatched".into(), json!(true));
            out.insert("observationCompleted".into(), json!(complete));
            out.insert("observationStatus".into(), json!(if complete { "observed" } else { "incomplete" }));
            out.insert("rootScope".into(), json!("target_descendants"));
            out.insert("route".into(), json!("uia"));
            out.insert("mode".into(), json!("rust-uia"));
            Ok(out)
        }).map_err(|mut error| {
            error.payload.insert("uiaInitializationAttempted".into(), json!(true));
            error.payload.insert("uiaSearchAttempted".into(), json!(search_attempted));
            if root_lookup_visits.get() > 0 {
                error.payload.insert("visitedNodes".into(), json!(visited.get()));
                error.payload.insert("rootLookupVisitedNodes".into(), json!(root_lookup_visits.get()));
            }
            error
        })?;
        Ok((page.controls, payload))
    }

    fn uia_find_dispatch(
        query: &JsonObject, timeout_ms: u64, wait: Option<&mut WaitReader>,
    ) -> Result<JsonObject, ProviderError> {
        let query = UiaQuery::from_object(query).map_err(|mut error| {
            for key in [
                "uiaInitializationAttempted", "uiaSearchAttempted", "targetResolved",
                "searchComplete", "observationCompleted",
            ] {
                error.payload.insert(key.to_string(), json!(false));
            }
            error.payload.insert("visitedNodes".to_string(), json!(0));
            error.payload.insert("observationStatus".to_string(), json!("unavailable"));
            error
        })?;
        let search = || {
            let _com = ComGuard::init()?;
            let automation = create_automation()?;
            let (resolved, latency_ms, outcome) = find_element(&automation, &query, timeout_ms)?;
            let mut out = JsonObject::new();
            out.insert("ok".to_string(), json!(true));
            out.insert("provider".to_string(), json!("windows-rust"));
            out.insert("mode".to_string(), json!("rust-uia"));
            out.insert("route".to_string(), json!("uia"));
            out.insert("target".to_string(), Value::Object(resolved.target));
            out.insert("latencyMs".to_string(), json!(latency_ms));
            out.insert("requestedIndex".to_string(), json!(query.index));
            out.insert("observationCompleted".to_string(), json!(true));
            out.insert("observationStatus".to_string(), json!("found"));
            outcome.insert_evidence(&mut out);
            Ok(out)
        };
        let result = match (wait, query.window_handle_hash) {
            (Some(reader), Some(hash)) => guard_presence(
                reader.binding.is_some(), || reader.bind_or_match(hash), search,
            ),
            _ => search(),
        };
        result.map_err(|mut error: ProviderError| {
            // The validated selection must survive initialization and search failures alike.
            error.payload.insert("requestedIndex".to_string(), json!(query.index));
            error
        })
    }

    fn stale_window_read(result: Result<JsonObject, ProviderError>, action: &str) -> ProviderError {
        let mut payload = match result {
            Ok(payload) => payload,
            Err(error) => {
                let mut payload = error.payload;
                payload.insert("uiaStateReadFailure".into(), json!({"code":error.code, "message":error.message}));
                payload
            }
        };
        let error = uia_error("stale_target", "The original UIA window identity is unavailable or changed.", action);
        payload.extend(error.payload);
        payload.remove("target");
        payload.insert("targetResolved".into(), json!(false));
        ProviderError::new(error.code, error.message, payload)
    }

    // Both a positive match and a completed negative search belong to the original window.
    fn guard_presence(
        bound: bool, mut matches: impl FnMut() -> bool,
        search: impl FnOnce() -> Result<JsonObject, ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let before = matches();
        let mut result = if before {
            search()
        } else {
            let code = if bound { "stale_target" } else { "target_not_found" };
            let mut error = uia_error(code, "The requested UIA window is unavailable or changed.", "find");
            error.payload.insert("uiaInitializationAttempted".into(), json!(false));
            error.payload.insert("uiaSearchAttempted".into(), json!(false));
            Err(error)
        };
        let matched = before && matches();
        if before && !matched {
            result = Err(stale_window_read(result, "find"));
        }
        let payload = match &mut result {
            Ok(payload) => payload,
            Err(error) => &mut error.payload,
        };
        payload.insert("uiaStateIdentityScope".into(), json!("top_level_handle_thread_process_snapshots"));
        payload.insert("uiaStateIdentityPhase".into(), json!(if before { "after_read" } else { "before_read" }));
        payload.insert("uiaStateIdentityMatched".into(), json!(matched));
        if !matched {
            payload.remove("target");
            for key in ["targetResolved", "searchComplete", "observationCompleted"] {
                payload.insert(key.into(), json!(false));
            }
            payload.insert("observationStatus".into(), json!("unavailable"));
        }
        result
    }

    #[derive(Default)]
    pub(crate) struct WaitReader {
        binding: Option<(String, VisualTarget)>,
        identity_lost: bool,
    }

    impl StateProperty {
        fn control_flag(self) -> Option<(UIA_PROPERTY_ID, &'static str)> {
            match self {
                Self::Enabled => Some((UIA_IsEnabledPropertyId, "IsEnabled")),
                Self::Offscreen => Some((UIA_IsOffscreenPropertyId, "IsOffscreen")),
                Self::Selected => Some((UIA_SelectionItemIsSelectedPropertyId, "SelectionItem.IsSelected")),
                Self::Toggle | Self::Expansion | Self::RangeValue | Self::ValueEquals => None,
            }
        }
    }

    #[derive(Default)]
    struct StateObservation {
        property: StateProperty,
        read_attempted: bool,
        read_completed: bool,
        raw_state: Option<i32>,
        flag: Option<bool>,
        range_value: Option<f64>,
        value_matches: Option<bool>,
        hresult: Option<i32>,
        error: Option<String>,
    }

    impl StateObservation {
        fn failed(&mut self, operation: &str, error: windows::core::Error) -> ProviderError {
            self.hresult = Some(error.code().0);
            // Value providers may include control text in COM error descriptions.
            let message = if matches!(self.property, StateProperty::ValueEquals) {
                format!("{operation} failed (HRESULT 0x{:08X}).", error.code().0 as u32)
            } else {
                format!("{operation} failed: {error}")
            };
            self.error = Some(message.clone());
            uia_error("provider_unavailable", message, self.property.action())
        }

        fn complete_flag(&mut self, name: &str, result: windows::core::Result<VARIANT>) -> Result<(), ProviderError> {
            self.read_attempted = true;
            let value = result.map_err(|error| self.failed(&format!("GetCurrentPropertyValueEx({name})"), error))?;
            self.flag = strict_bool(value);
            if self.flag.is_none() {
                let message = format!("UIA {name} is unsupported or did not return a boolean.");
                self.error = Some(message.clone());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            }
            self.read_completed = true;
            Ok(())
        }

        fn complete(&mut self, result: windows::core::Result<ToggleState>) -> Result<(), ProviderError> {
            self.read_attempted = true;
            let state = result.map_err(|error| self.failed("CurrentToggleState", error))?;
            self.read_completed = true;
            self.raw_state = Some(state.0);
            if toggle_state_name(state).is_none() {
                let message = format!("CurrentToggleState returned an unknown state: {}.", state.0);
                self.error = Some(message.clone());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            }
            Ok(())
        }

        fn complete_expansion(&mut self, result: windows::core::Result<VARIANT>) -> Result<(), ProviderError> {
            self.read_attempted = true;
            let value = result.map_err(|error| self.failed("GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)", error))?;
            let state = strict_i32(&value);
            let Some(state) = state.map(ExpandCollapseState) else {
                let message = "UIA ExpandCollapse.ExpandCollapseState is unsupported or did not return a VT_I4.";
                self.error = Some(message.into());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            };
            self.read_completed = true;
            self.raw_state = Some(state.0);
            if expansion_name(state).is_none() {
                let message = format!("ExpandCollapse.ExpandCollapseState returned an unknown state: {}.", state.0);
                self.error = Some(message.clone());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            }
            Ok(())
        }

        fn require_range_unprotected(&mut self, result: windows::core::Result<VARIANT>) -> Result<(), ProviderError> {
            let protection = result.map_err(|error| self.failed(
                "GetCurrentPropertyValueEx(IsPassword, true)", error,
            ))?;
            require_unprotected(Some(protection)).map_err(|reason| {
                let message = format!("The UIA control must be confirmed unprotected before reading its range value: {reason}.");
                self.error = Some(message.clone());
                uia_error(if reason == "protected_control" { "unsupported_target" } else { "provider_unavailable" },
                    message, self.property.action())
            })
        }

        fn complete_range_value(&mut self, result: windows::core::Result<VARIANT>) -> Result<(), ProviderError> {
            self.read_attempted = true;
            let value = result.map_err(|error| self.failed(
                "GetCurrentPropertyValueEx(RangeValue.Value, true)", error,
            ))?;
            let value = strict_range_number(&value);
            let Some(value) = value else {
                let message = "UIA RangeValue.Value is unsupported or did not return a finite VT_R8.";
                self.error = Some(message.into());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            };
            self.range_value = Some(value);
            self.read_completed = true;
            Ok(())
        }

        fn complete_value_equals(
            &mut self, result: windows::core::Result<VARIANT>, expected: &str,
        ) -> Result<(), ProviderError> {
            self.read_attempted = true;
            let value = result.map_err(|error| self.failed(
                "GetCurrentPropertyValueEx(Value.Value, true)", error,
            ))?;
            self.value_matches = strict_value_matches(&value, expected);
            if self.value_matches.is_none() {
                let message = "UIA Value.Value is unsupported or did not return an allocated VT_BSTR.";
                self.error = Some(message.into());
                return Err(uia_error("provider_unavailable", message, self.property.action()));
            }
            self.read_completed = true;
            Ok(())
        }
    }

    impl WaitReader {
        pub(crate) fn find(&mut self, query: &JsonObject, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
            observe_search(|| uia_find_dispatch(query, timeout_ms, Some(self)))
        }

        fn bind_or_match(&mut self, hash: &str) -> bool {
            if self.identity_lost {
                return false;
            }
            let mut current = visual_target_by_hash(hash);
            if let Some((_, original)) = &self.binding
                && TargetIdentity::capture(original.0) != Some(original.1)
            {
                current = None;
            }
            self.bind_or_match_target(hash, current)
        }

        fn bind_or_match_target(&mut self, hash: &str, current: Option<VisualTarget>) -> bool {
            if self.identity_lost {
                return false;
            }
            let matched = match &self.binding {
                Some((original_hash, original)) => original_hash.eq_ignore_ascii_case(hash)
                    && current == Some(*original),
                None => match current {
                    Some(target) => {
                        self.binding = Some((hash.to_string(), target));
                        true
                    }
                    None => false,
                },
            };
            self.identity_lost = !matched;
            matched
        }

        fn read_sample(
            &mut self, query: &JsonObject, timeout_ms: u64, payload: &mut JsonObject,
            observation: &mut StateObservation, expected_value: &str,
        ) -> Result<(), ProviderError> {
            let query = UiaQuery::from_object(query)?;
            payload.insert("requestedIndex".into(), json!(query.index));
            let Some(hash) = query.window_handle_hash else {
                let mut error = uia_error(
                    "validation_failed", "UIA state observation requires query.windowHandleHash.",
                    observation.property.action(),
                );
                error.payload.insert("inputPath".into(), json!("$.query.windowHandleHash"));
                return Err(error);
            };
            payload.insert("uiaStateIdentityPhase".into(), json!("before_read"));
            let matched = self.bind_or_match(hash);
            payload.insert("uiaStateIdentityMatched".into(), json!(matched));
            if !matched {
                return Err(uia_error(
                    "stale_target", "The original UIA window identity is unavailable or changed.",
                    observation.property.action(),
                ));
            }
            let result = (|| {
                payload.insert("uiaInitializationAttempted".into(), json!(true));
                let _com = ComGuard::init()?;
                let automation = create_automation()?;
                payload.insert("uiaSearchAttempted".into(), json!(true));
                let (resolved, latency_ms, outcome) =
                    find_element(&automation, &query, timeout_ms)?;
                payload.insert("target".into(), Value::Object(resolved.target));
                payload.insert("targetResolved".into(), json!(true));
                payload.insert("latencyMs".into(), json!(latency_ms));
                outcome.insert_evidence(payload);
                if let Some((id, name)) = observation.property.control_flag() {
                    return observation.complete_flag(name, unsafe {
                        resolved.element.GetCurrentPropertyValueEx(id, true)
                    });
                }
                if matches!(observation.property, StateProperty::Expansion) {
                    let _pattern = unsafe {
                        resolved.element.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    }.map_err(|error| observation.failed("GetCurrentPatternAs(IUIAutomationExpandCollapsePattern)", error))?;
                    // Ignore UIA's default LeafNode when the provider has no usable state.
                    return observation.complete_expansion(unsafe {
                        resolved.element.GetCurrentPropertyValueEx(UIA_ExpandCollapseExpandCollapseStatePropertyId, true)
                    });
                }
                if matches!(observation.property, StateProperty::RangeValue) {
                    observation.require_range_unprotected(unsafe {
                        resolved.element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true)
                    })?;
                    let _pattern = unsafe {
                        resolved.element.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                    }.map_err(|error| observation.failed("GetCurrentPatternAs(IUIAutomationRangeValuePattern)", error))?;
                    return observation.complete_range_value(unsafe {
                        resolved.element.GetCurrentPropertyValueEx(UIA_RangeValueValuePropertyId, true)
                    });
                }
                if matches!(observation.property, StateProperty::ValueEquals) {
                    let protection = unsafe {
                        resolved.element.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true)
                    }.map_err(|error| observation.failed("GetCurrentPropertyValueEx(IsPassword, true)", error))?;
                    require_unprotected(Some(protection)).map_err(|reason| {
                        let message = format!("Value comparison requires a confirmed unprotected UIA control: {reason}.");
                        observation.error = Some(message.clone());
                        uia_error(if reason == "protected_control" { "unsupported_target" } else { "provider_unavailable" },
                            message, observation.property.action())
                    })?;
                    let _pattern = unsafe {
                        resolved.element.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    }.map_err(|error| observation.failed("GetCurrentPatternAs(IUIAutomationValuePattern)", error))?;
                    return observation.complete_value_equals(unsafe {
                        resolved.element.GetCurrentPropertyValueEx(UIA_ValueValuePropertyId, true)
                    }, expected_value);
                }
                let pattern = unsafe {
                    resolved
                        .element
                        .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                }.map_err(|error| observation.failed("GetCurrentPatternAs(IUIAutomationTogglePattern)", error))?;
                observation.read_attempted = true;
                observation.complete(unsafe { pattern.CurrentToggleState() })
            })();
            // These snapshots do not make synchronous COM calls interruptible or detect transient reuse.
            let matched = self.bind_or_match(hash);
            payload.insert("uiaStateIdentityPhase".into(), json!("after_read"));
            payload.insert("uiaStateIdentityMatched".into(), json!(matched));
            result
        }

        pub(crate) fn read(
            &mut self, property: StateProperty, query: &JsonObject, timeout_ms: u64,
        ) -> Result<JsonObject, ProviderError> {
            self.read_state(property, query, timeout_ms, "")
        }

        pub(crate) fn value_equals(
            &mut self, query: &JsonObject, expected: &str, timeout_ms: u64,
        ) -> Result<JsonObject, ProviderError> {
            self.read_state(StateProperty::ValueEquals, query, timeout_ms, expected)
        }

        fn read_state(
            &mut self, property: StateProperty, query: &JsonObject, timeout_ms: u64, expected_value: &str,
        ) -> Result<JsonObject, ProviderError> {
            let started = Instant::now();
            let before = crate::providers::window::SessionSnapshot::capture();
            let mut payload = JsonObject::new();
            payload.insert("requestedIndex".into(), query.get("index").cloned().unwrap_or(json!(0)));
            payload.insert("uiaStateIdentityScope".into(), json!("top_level_handle_thread_process_snapshots"));
            payload.insert("uiaStateIdentityPhase".into(), json!("not_checked"));
            payload.insert("uiaStateIdentityMatched".into(), Value::Null);
            for key in ["uiaInitializationAttempted", "uiaSearchAttempted", "targetResolved", "searchComplete"] {
                payload.insert(key.into(), json!(false));
            }
            let mut observation = StateObservation { property, ..Default::default() };
            let result = self.read_sample(query, timeout_ms, &mut payload, &mut observation, expected_value);
            let result = match result {
                Ok(()) => Ok(payload),
                Err(mut error) => {
                    payload.extend(error.payload);
                    error.payload = payload;
                    Err(error)
                }
            };
            let mut result = finish_state_read(result, &observation, started.elapsed().as_millis() as u64);
            let payload = match &mut result {
                Ok(payload) => payload,
                Err(error) => &mut error.payload,
            };
            let identity_matched = payload.get("uiaStateIdentityMatched").and_then(Value::as_bool);
            crate::providers::window::SessionSnapshot::capture().observation_since(before)
                .attach(payload, identity_matched != Some(false));
            result
        }
    }

    fn finish_state_read(
        mut result: Result<JsonObject, ProviderError>, observation: &StateObservation, elapsed_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let identity_failed = match &result {
            Ok(payload) => payload,
            Err(error) => &error.payload,
        }.get("uiaStateIdentityMatched") == Some(&json!(false));
        if identity_failed {
            result = Err(stale_window_read(result, observation.property.action()));
        }
        let state_read = result.is_ok();
        let not_found = result.as_ref().is_err_and(|error| error.code == "target_not_found"
            && error.payload.get("uiaStateIdentityMatched") == Some(&json!(true))
            && error.payload.get("observationCompleted") == Some(&json!(true))
            && error.payload.get("observationStatus").and_then(Value::as_str) == Some("not_found"));
        let failure = result.as_ref().err().map(|error| error.message.as_str());
        let read_error = observation.error.as_deref().or(failure).map(str::to_string);
        let payload = match &mut result {
            Ok(payload) => payload,
            Err(error) => &mut error.payload,
        };
        let property = observation.property;
        let (state, raw_state) = match property {
            StateProperty::Toggle => (
                json!(observation.raw_state.and_then(|raw| toggle_state_name(ToggleState(raw)))),
                json!(observation.raw_state),
            ),
            StateProperty::Expansion => (
                json!(observation.raw_state.and_then(|raw| expansion_name(ExpandCollapseState(raw)))),
                json!(observation.raw_state),
            ),
            StateProperty::RangeValue => {
                // Numeric samples are content: discard even diagnostic readback after identity loss.
                let value = if identity_failed { Value::Null } else { json!(observation.range_value) };
                (value.clone(), value)
            }
            StateProperty::ValueEquals => {
                let matched = if identity_failed { Value::Null } else { json!(observation.value_matches) };
                (matched, Value::Null)
            }
            StateProperty::Enabled | StateProperty::Offscreen | StateProperty::Selected => {
                // Replace the best-effort target summary with this sample, including null on failure.
                let flag = json!(observation.flag);
                if let Some(target) = payload.get_mut("target").and_then(Value::as_object_mut) {
                    target.insert(property.field().into(), flag.clone());
                }
                (flag.clone(), flag)
            }
        };
        payload.insert("ok".into(), json!(state_read));
        payload.insert(property.field().into(), if state_read { state } else { Value::Null });
        payload.insert(property.observation().into(), json!({
            "method": property.method(),
            "readAttempted": observation.read_attempted,
            "readCompleted": observation.read_completed,
            "rawState": raw_state,
            "hresult": observation.hresult,
            "error": read_error,
            "elapsedMs": elapsed_ms,
        }));
        payload.insert("observationCompleted".into(), json!(state_read || not_found));
        payload.insert("observationStatus".into(), json!(
            if state_read { "state_read" } else if not_found { "not_found" } else { "unavailable" }
        ));
        super::mark_state_read_only(payload, property);
        result
    }

    pub fn uia_invoke(target: &JsonObject, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_api_ack_only", |dispatch| {
            uia_invoke_dispatch(target, timeout_ms, dispatch)
        })
    }

    fn toggle_state_name(state: ToggleState) -> Option<&'static str> {
        match state {
            s if s == ToggleState_Off => Some("off"),
            s if s == ToggleState_On => Some("on"),
            s if s == ToggleState_Indeterminate => Some("indeterminate"),
            _ => None,
        }
    }

    fn attach_toggle_readback(
        out: &mut JsonObject, before: Option<ToggleState>, after: Option<ToggleState>, acknowledged: bool,
    ) {
        let before = before.and_then(toggle_state_name);
        let after = after.and_then(toggle_state_name);
        let changed = before.zip(after).map(|(a, b)| a != b);
        out.insert("toggleStateBefore".to_string(), json!(before));
        out.insert("toggleStateAfter".to_string(), json!(after));
        out.insert("toggleChangeObserved".to_string(), json!(changed));
        out.insert("toggleChangeVerified".to_string(), json!(acknowledged && changed == Some(true)));
    }

    fn expansion_name(state: ExpandCollapseState) -> Option<&'static str> {
        match state {
            s if s == ExpandCollapseState_Collapsed => Some("collapsed"),
            s if s == ExpandCollapseState_Expanded => Some("expanded"),
            s if s == ExpandCollapseState_PartiallyExpanded => Some("partiallyExpanded"),
            s if s == ExpandCollapseState_LeafNode => Some("leafNode"),
            _ => None,
        }
    }

    fn strict_i32(value: &VARIANT) -> Option<i32> {
        (value.vt() == VT_I4).then(|| i32::try_from(value).ok()).flatten()
    }

    fn invoke_expansion(
        dispatch: &mut DispatchProgress,
        before: ExpandCollapseState,
        operation: impl FnOnce(bool) -> Result<(), ProviderError>,
        read_after: impl FnOnce() -> Option<ExpandCollapseState>,
    ) -> Result<JsonObject, ProviderError> {
        let (primitive, expected) = match before {
            s if s == ExpandCollapseState_Expanded => ("ExpandCollapsePattern.Collapse", ExpandCollapseState_Collapsed),
            s if s == ExpandCollapseState_Collapsed || s == ExpandCollapseState_PartiallyExpanded => {
                ("ExpandCollapsePattern.Expand", ExpandCollapseState_Expanded)
            }
            _ => {
                let mut error = if before == ExpandCollapseState_LeafNode {
                    uia_error("unsupported_target", "A leaf node cannot expand or collapse.", "invoke")
                } else {
                    uia_error("provider_unavailable", format!("Unknown ExpandCollapse state: {}", before.0), "invoke")
                };
                error.payload.insert("expansionStateBefore".into(), json!(expansion_name(before)));
                return Err(error);
            }
        };
        let mut result = dispatch.call(primitive, true, || operation(expected == ExpandCollapseState_Expanded))
            .map(|()| JsonObject::new());
        let after = read_after().and_then(expansion_name);
        let acknowledged = result.is_ok();
        let out = match &mut result {
            Ok(out) => out,
            Err(error) => &mut error.payload,
        };
        let before = expansion_name(before);
        let expected = expansion_name(expected);
        out.insert("expansionStateBefore".into(), json!(before));
        out.insert("expansionStateAfter".into(), json!(after));
        out.insert("expectedExpansionState".into(), json!(expected));
        out.insert("expansionChangeObserved".into(), json!(before.zip(after).map(|(a, b)| a != b)));
        out.insert("expansionVerified".into(), json!(acknowledged && after.is_some() && after == expected));
        result
    }

    fn strict_toggle_state(value: &VARIANT) -> Option<ToggleState> {
        strict_i32(value).map(ToggleState).filter(|state| toggle_state_name(*state).is_some())
    }

    const TOGGLE_READBACK_BUDGET_MS: u64 = 250;
    const TOGGLE_READBACK_MAX_SAMPLES: usize = 26;

    #[cfg(test)]
    fn set_toggle_with_identity(
        dispatch: &mut DispatchProgress, on: bool, matches: impl FnMut() -> bool,
        sample: impl FnMut() -> Option<ToggleState>,
        operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        set_toggle_with_identity_and_poll(dispatch, on, matches, sample, operation, |_| false)
    }

    fn set_toggle_with_identity_and_poll(
        dispatch: &mut DispatchProgress, on: bool, mut matches: impl FnMut() -> bool,
        mut sample: impl FnMut() -> Option<ToggleState>,
        operation: impl FnOnce() -> Result<(), ProviderError>,
        // true requests an interval wait; false only rechecks the budget after identity COM calls.
        mut wait_for_readback: impl FnMut(bool) -> bool,
    ) -> Result<JsonObject, ProviderError> {
        let matched = matches();
        let before = if matched { sample() } else { None };
        if !matched || !matches() {
            let mut error = stale_window_read(Ok(JsonObject::new()), "setToggleState");
            attach_set_toggle_readback(&mut error.payload, None, None, on, false, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            return Err(error);
        }
        if before != Some(ToggleState_Off) && before != Some(ToggleState_On) {
            let mut error = uia_error(
                if before == Some(ToggleState_Indeterminate) { "unsupported_target" } else { "provider_unavailable" },
                "Setting toggle state requires a known on/off state; indeterminate and unknown states are not cycled.",
                "setToggleState",
            );
            attach_set_toggle_readback(&mut error.payload, before.and_then(toggle_state_name), None, on, false, false);
            return Err(error);
        }
        let expected = if on { ToggleState_On } else { ToggleState_Off };
        let already_satisfied = before == Some(expected);
        let mut result = if already_satisfied {
            Ok(JsonObject::new())
        } else {
            dispatch.call("TogglePattern.Toggle", true, operation).map(|()| JsonObject::new())
        };
        let acknowledged = !already_satisfied && result.is_ok();
        let mut after = sample();
        let mut readback_samples = 1;
        let mut matched = matches();
        let opposite = if on { ToggleState_Off } else { ToggleState_On };
        // Only an acknowledged mutation with a known opposite state can converge.
        // Never mutate again, and never poll an unknown, mixed, failed or no-op result.
        while acknowledged && matched && after == Some(opposite)
            && readback_samples < TOGGLE_READBACK_MAX_SAMPLES && wait_for_readback(true)
        {
            // Waiting does not retain identity. Check again before entering the provider.
            matched = matches();
            if !matched || !wait_for_readback(false) { break; }
            after = sample();
            readback_samples += 1;
            matched = matches();
        }
        if !matched { result = Err(stale_window_read(result, "setToggleState")); }
        let out = match &mut result { Ok(out) => out, Err(error) => &mut error.payload };
        attach_set_toggle_readback(out, before.filter(|_| matched).and_then(toggle_state_name),
            after.filter(|_| matched).and_then(toggle_state_name), on, acknowledged, already_satisfied && matched);
        if already_satisfied {
            out.insert("noOp".into(), json!(true));
            out.insert("noOpReason".into(), json!("toggle_already_satisfied_at_precheck"));
        }
        out.insert("targetIdentityMatched".into(), json!(matched));
        out.insert("toggleReadbackSamples".into(), json!(readback_samples));
        out.insert("toggleReadbackMaxSamples".into(), json!(TOGGLE_READBACK_MAX_SAMPLES));
        out.insert("toggleReadbackBudgetMs".into(), json!(TOGGLE_READBACK_BUDGET_MS));
        out.insert("targetIdentityCheckPhase".into(), json!(if already_satisfied { "after_read" } else { "after_dispatch" }));
        result
    }

    fn toggle_search_failure(error: ProviderError) -> ProviderError {
        let mut error = target_read_search_failure(error);
        error.message = "The UIA target could not be revalidated for setting its toggle state.".into();
        error.payload.insert("message".into(), json!(error.message));
        error.payload.insert("action".into(), json!("setToggleState"));
        error
    }

    pub fn uia_set_toggle_state(
        target: &JsonObject, on: bool, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_toggle_readback", |dispatch| {
            let mut result: Result<JsonObject, ProviderError> = (|| {
                let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty());
                let hash = required("windowHandleHash").ok_or_else(|| uia_error(
                    "unsupported_target", "Setting toggle state requires a window-scoped UIA target.", "setToggleState"))?;
                let runtime_id = required("runtimeIdHash").ok_or_else(|| uia_error(
                    "unsupported_target", "Setting toggle state requires a resolved UIA runtime identity.", "setToggleState"))?;
                let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
                    "stale_target", "The original UIA window is unavailable.", "setToggleState"))?;
                let _com = ComGuard::init()?;
                let automation = create_automation()?;
                let ResolvedElement { element: el, .. } = refind_or_stale(&automation, target, "setToggleState", timeout_ms)
                    .map_err(toggle_search_failure)?;
                let pattern = unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
                    .map_err(|_| uia_error("unsupported_target", "The UIA target does not expose TogglePattern.", "setToggleState"))?;
                let sample_count = std::cell::Cell::new(0);
                let readback_deadline = std::cell::Cell::new(None::<Instant>);
                let mut out = set_toggle_with_identity_and_poll(dispatch, on, || {
                    TargetIdentity::capture(original.0) == Some(original.1)
                        && visual_target_by_hash(hash) == Some(original)
                        && element_runtime_id_hash(&el).ok().is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))
                }, || {
                    let state = unsafe { el.GetCurrentPropertyValueEx(UIA_ToggleToggleStatePropertyId, true) }.ok()
                        .as_ref().and_then(strict_toggle_state);
                    sample_count.set(sample_count.get() + 1);
                    if sample_count.get() == 2 {
                        // Begin the convergence budget only after the first after-sample.
                        // COM calls themselves remain synchronous and are not hard-cancelled.
                        readback_deadline.set(Some(Instant::now() + Duration::from_millis(TOGGLE_READBACK_BUDGET_MS)));
                    }
                    state
                }, || unsafe { pattern.Toggle() }
                    .map_err(|error| uia_error("provider_unavailable",
                        format!("TogglePattern.Toggle failed (HRESULT 0x{:08X}).", error.code().0 as u32), "setToggleState")), |wait| {
                    let Some(deadline) = readback_deadline.get() else { return false; };
                    if !wait { return Instant::now() <= deadline; }
                    let interval = Duration::from_millis(10);
                    if Instant::now() + interval > deadline { return false; }
                    std::thread::sleep(interval);
                    Instant::now() <= deadline
                })?;
                out.insert("ok".into(), json!(true));
                out.insert("provider".into(), json!("windows-rust"));
                out.insert("mode".into(), json!("rust-uia"));
                out.insert("action".into(), json!("setToggleState"));
                out.insert("pattern".into(), json!("TogglePattern"));
                Ok(out)
            })();
            let out = match &mut result { Ok(out) => out, Err(error) => &mut error.payload };
            if !out.contains_key("toggleStateAfter") {
                attach_set_toggle_readback(out, None, None, on, false, false);
            }
            result
        })
    }

    pub fn uia_set_expansion(
        target: &JsonObject, expand: bool, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_expansion_readback", |dispatch| {
            let mut result = uia_set_expansion_dispatch(target, expand, timeout_ms, dispatch);
            let out = match &mut result {
                Ok(out) => out,
                Err(error) => &mut error.payload,
            };
            if !out.contains_key("expansionStateAfter") {
                attach_expansion_readback(out, None, None, expand, false, false);
            }
            result
        })
    }

    fn attach_expansion_readback(
        out: &mut JsonObject, before: Option<ExpandCollapseState>, after: Option<ExpandCollapseState>,
        expand: bool, acknowledged: bool, already_satisfied: bool,
    ) {
        let before = before.and_then(expansion_name);
        let after = after.and_then(expansion_name);
        let expected = if expand { "expanded" } else { "collapsed" };
        out.insert("expansionStateBefore".into(), json!(before));
        out.insert("expansionStateAfter".into(), json!(after));
        out.insert("expectedExpansionState".into(), json!(expected));
        out.insert("expansionChangeObserved".into(), json!(before.zip(after).map(|(a, b)| a != b)));
        out.insert("expansionSetAcknowledged".into(), json!(acknowledged));
        out.insert("expansionVerified".into(), json!(acknowledged && after == Some(expected)));
        out.insert("expansionAlreadySatisfied".into(), json!(already_satisfied));
    }

    fn set_expansion_with_identity(
        dispatch: &mut DispatchProgress, expand: bool, mut matches: impl FnMut() -> bool,
        mut sample: impl FnMut() -> Option<ExpandCollapseState>,
        operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let action = if expand { "expand" } else { "collapse" };
        let matched = matches();
        let before = if matched { sample() } else { None };
        // Sampling enters the provider. Identity must still match before any mutation.
        if !matched || !matches() {
            let mut error = stale_window_read(Ok(JsonObject::new()), action);
            attach_expansion_readback(&mut error.payload, None, None, expand, false, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            return Err(error);
        }
        match before {
            Some(state) if state == ExpandCollapseState_LeafNode => {
                let mut error = uia_error("unsupported_target", "A leaf node cannot expand or collapse.", action);
                attach_expansion_readback(&mut error.payload, before, None, expand, false, false);
                return Err(error);
            }
            Some(state) if matches!(expansion_name(state), Some("collapsed" | "expanded" | "partiallyExpanded")) => {}
            _ => {
                let mut error = uia_error("provider_unavailable", "The current UIA expansion state is unavailable or unknown.", action);
                attach_expansion_readback(&mut error.payload, before, None, expand, false, false);
                return Err(error);
            }
        }
        let expected = if expand { ExpandCollapseState_Expanded } else { ExpandCollapseState_Collapsed };
        let already_satisfied = before == Some(expected);
        let primitive = if expand { "ExpandCollapsePattern.Expand" } else { "ExpandCollapsePattern.Collapse" };
        let mut result = if already_satisfied {
            Ok(JsonObject::new())
        } else {
            dispatch.call(primitive, true, operation).map(|()| JsonObject::new())
        };
        let acknowledged = !already_satisfied && result.is_ok();
        let after = sample();
        let matched = matches();
        if !matched {
            result = Err(stale_window_read(result, action));
        }
        let out = match &mut result {
            Ok(out) => out,
            Err(error) => &mut error.payload,
        };
        attach_expansion_readback(
            out, before.filter(|_| matched), after.filter(|_| matched), expand, acknowledged,
            already_satisfied && matched,
        );
        if already_satisfied {
            out.insert("noOp".into(), json!(true));
            out.insert("noOpReason".into(), json!("expansion_already_satisfied"));
        }
        out.insert("targetIdentityMatched".into(), json!(matched));
        out.insert("targetIdentityCheckPhase".into(), json!(if already_satisfied { "after_read" } else { "after_dispatch" }));
        result
    }

    fn uia_set_expansion_dispatch(
        target: &JsonObject, expand: bool, timeout_ms: u64, dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let action = if expand { "expand" } else { "collapse" };
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting expansion requires a window-scoped UIA target.", action,
        ))?;
        let runtime_id = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting expansion requires an already resolved UIA runtime identity.", action,
        ))?;
        let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
            "stale_target", "The original UIA window is unavailable.", action,
        ))?;
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement { element: el, .. } = refind_or_stale(&automation, target, action, timeout_ms)
            .map_err(|error| {
                let mut error = target_read_search_failure(error);
                error.message = "The UIA target could not be revalidated for expansion.".into();
                error.payload.insert("message".into(), json!(error.message));
                error.payload.insert("action".into(), json!(action));
                error
            })?;
        let pattern = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
        }.map_err(|_| uia_error(
            "unsupported_target", "The UIA target does not expose ExpandCollapsePattern.", action,
        ))?;
        let mut out = set_expansion_with_identity(dispatch, expand, || {
            TargetIdentity::capture(original.0) == Some(original.1)
                && visual_target_by_hash(hash) == Some(original)
                && element_runtime_id_hash(&el).ok().is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))
        }, || unsafe { pattern.CurrentExpandCollapseState() }.ok(), || {
            (if expand { unsafe { pattern.Expand() } } else { unsafe { pattern.Collapse() } })
                .map_err(|error| uia_error(
                    "provider_unavailable", format!("ExpandCollapsePattern.{action} failed: {:?}", error.code()), action,
                ))
        })?;
        out.insert("ok".into(), json!(true));
        out.insert("provider".into(), json!("windows-rust"));
        out.insert("mode".into(), json!("rust-uia"));
        out.insert("action".into(), json!(action));
        out.insert("pattern".into(), json!("ExpandCollapsePattern"));
        Ok(out)
    }

    fn uia_invoke_dispatch(
        target: &JsonObject,
        timeout_ms: u64,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement {
            element: el,
            target: fresh_target,
            ..
        } = refind_or_stale(&automation, target, "invoke", timeout_ms)?;

        let mut out = JsonObject::new();
        // Native checkboxes can expose both Invoke and Toggle. Prefer a readable
        // transition there, while keeping Invoke first for other control types.
        let checkbox = fresh_target.get("controlType").and_then(Value::as_str) == Some("CheckBox");
        let get_toggle = || unsafe {
            el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId).ok()
        };
        let preferred = if checkbox { get_toggle() } else { None };
        let pattern = if preferred.is_none() && let Ok(invoke) =
            unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
        {
            let call = || unsafe { invoke.Invoke() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("InvokePattern.Invoke failed: {e}"),
                    "invoke",
                )
            });
            // Invoke may run the default action without selecting a list item.
            if fresh_target.get("controlType").and_then(Value::as_str) == Some("ListItem")
                && let Ok(sel) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                }
            {
                out = with_selection_readback(dispatch, "InvokePattern.Invoke", "direct-target", "element",
                    || unsafe { sel.CurrentIsSelected() }.ok().map(|state| state.as_bool()), call)?;
            } else {
                dispatch.call("InvokePattern.Invoke", true, call)?;
            }
            "InvokePattern"
        } else if let Some(toggle) = if checkbox { preferred } else { get_toggle() }
        {
            let before = unsafe { toggle.CurrentToggleState() }.ok();
            let write = dispatch.call("TogglePattern.Toggle", true, || unsafe { toggle.Toggle() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("TogglePattern.Toggle failed: {e}"),
                    "invoke",
                )
            }));
            let after = unsafe { toggle.CurrentToggleState() }.ok();
            if let Err(mut error) = write {
                attach_toggle_readback(&mut error.payload, before, after, false);
                return Err(error);
            }
            attach_toggle_readback(&mut out, before, after, true);
            "TogglePattern"
        } else if let Ok(sel) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        } {
            out = select_item(&sel, dispatch, "invoke", "direct-target", "element")?;
            "SelectionItemPattern"
        } else if let Ok(ec) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        } {
            let state = unsafe { ec.CurrentExpandCollapseState() }.map_err(|e| {
                uia_error(
                    "provider_unavailable",
                    format!("CurrentExpandCollapseState failed before invoke: {e}"),
                    "invoke",
                )
            })?;
            out = invoke_expansion(dispatch, state, |expand| {
                let call = if expand { unsafe { ec.Expand() } } else { unsafe { ec.Collapse() } };
                call.map_err(|e| {
                    let method = if expand { "Expand" } else { "Collapse" };
                    uia_error("intrusive_fallback_required", format!("ExpandCollapsePattern.{method} failed: {e}"), "invoke")
                })
            }, || unsafe { ec.CurrentExpandCollapseState() }.ok())?;
            "ExpandCollapsePattern"
        } else {
            return Err(uia_error(
                "intrusive_fallback_required",
                "UIA target does not expose InvokePattern, TogglePattern, SelectionItemPattern, or ExpandCollapsePattern.",
                "invoke",
            ));
        };

        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("invoke"));
        out.insert("pattern".to_string(), json!(pattern));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_scroll(
        target: &JsonObject,
        direction: &str,
        amount: usize,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_scroll_percent_readback", |dispatch| {
            uia_scroll_dispatch(target, direction, amount, timeout_ms, dispatch)
        })
    }

    fn attach_scroll_readback(
        out: &mut JsonObject, direction: &str, before: Option<f64>, after: Option<f64>, completed: bool,
    ) {
        // NoScroll (-1), invalid percentages and failed reads cannot establish movement.
        let valid = |p: &f64| (0.0..=100.0).contains(p);
        let before = before.filter(valid);
        let after = after.filter(valid);
        let pair = before.zip(after);
        let expected = pair.map(|(a, b)| match direction {
            "up" | "left" => b < a,
            _ => b > a,
        });
        out.insert("scrollDirection".to_string(), json!(direction));
        out.insert("scrollPercentBefore".to_string(), json!(before));
        out.insert("scrollPercentAfter".to_string(), json!(after));
        out.insert("scrollChangeObserved".to_string(), json!(pair.map(|(a, b)| a != b)));
        out.insert("expectedScrollDirectionObserved".to_string(), json!(expected));
        out.insert("scrollDirectionVerified".to_string(), json!(completed && expected == Some(true)));
    }

    fn uia_scroll_dispatch(
        target: &JsonObject,
        direction: &str,
        amount: usize,
        timeout_ms: u64,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let (h_amt, v_amt) = match direction {
            "up" => (ScrollAmount_NoAmount, ScrollAmount_SmallDecrement),
            "down" => (ScrollAmount_NoAmount, ScrollAmount_SmallIncrement),
            "left" => (ScrollAmount_SmallDecrement, ScrollAmount_NoAmount),
            "right" => (ScrollAmount_SmallIncrement, ScrollAmount_NoAmount),
            _ => {
                return Err(uia_error(
                    "validation_failed",
                    format!("Unsupported scroll direction: {direction}"),
                    "scroll",
                ));
            }
        };
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement {
            element: el,
            target: fresh_target,
            ..
        } = refind_or_stale(&automation, target, "scroll", timeout_ms)?;
        let scroll = unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
            .map_err(|_| {
                uia_error(
                    "intrusive_fallback_required",
                    "UIA target does not expose ScrollPattern.",
                    "scroll",
                )
            })?;
        let steps = amount.clamp(1, 20);
        let sample = || unsafe {
            if matches!(direction, "left" | "right") {
                scroll.CurrentHorizontalScrollPercent()
            } else {
                scroll.CurrentVerticalScrollPercent()
            }
        }.ok();
        let before = sample();
        let result = (0..steps).try_for_each(|_| {
            dispatch.call("ScrollPattern.Scroll", true, || unsafe { scroll.Scroll(h_amt, v_amt) }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("ScrollPattern.Scroll failed: {e}"),
                    "scroll",
                )
            }))
        });
        let after = sample();
        if let Err(mut error) = result {
            attach_scroll_readback(&mut error.payload, direction, before, after, false);
            return Err(error);
        }
        let mut out = JsonObject::new();
        attach_scroll_readback(&mut out, direction, before, after, true);
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("scroll"));
        out.insert("pattern".to_string(), json!("ScrollPattern"));
        out.insert("direction".to_string(), json!(direction));
        out.insert("amount".to_string(), json!(steps));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_scroll_into_view(
        target: &JsonObject, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_scroll_item_readback", |dispatch| {
            let mut result = uia_scroll_into_view_dispatch(target, timeout_ms, dispatch);
            let out = match &mut result {
                Ok(out) => out,
                Err(error) => &mut error.payload,
            };
            if !out.contains_key("scrollIntoViewAcknowledged") {
                attach_scroll_item_readback(out, None, None, false);
            }
            result
        })
    }

    fn scroll_item_with_identity(
        dispatch: &mut DispatchProgress, mut matches: impl FnMut() -> bool,
        mut sample: impl FnMut() -> Option<bool>,
        operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let matched = matches();
        let before = if matched { sample() } else { None };
        // Sampling is a COM call too. Recheck identity before the only mutation.
        if !matched || !matches() {
            let mut error = stale_window_read(Ok(JsonObject::new()), "scrollIntoView");
            attach_scroll_item_readback(&mut error.payload, None, None, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            return Err(error);
        }
        let mut result = dispatch.call("ScrollItemPattern.ScrollIntoView", true, operation)
            .map(|()| JsonObject::new());
        let acknowledged = result.is_ok();
        let after = sample();
        let matched = matches();
        if !matched {
            result = Err(stale_window_read(result, "scrollIntoView"));
        }
        let out = match &mut result {
            Ok(out) => out,
            Err(error) => &mut error.payload,
        };
        // A recycled element/window cannot establish either visibility sample.
        attach_scroll_item_readback(out, before.filter(|_| matched), after.filter(|_| matched), acknowledged);
        out.insert("targetIdentityMatched".into(), json!(matched));
        out.insert("targetIdentityCheckPhase".into(), json!("after_dispatch"));
        result
    }

    fn uia_scroll_into_view_dispatch(
        target: &JsonObject, timeout_ms: u64, dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "ScrollIntoView requires a window-scoped UIA target.", "scrollIntoView",
        ))?;
        let runtime_id = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "ScrollIntoView requires an already resolved UIA runtime identity.", "scrollIntoView",
        ))?;
        let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
            "stale_target", "The original UIA window is unavailable.", "scrollIntoView",
        ))?;
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement { element: el, target: fresh_target, .. } =
            refind_or_stale(&automation, target, "scrollIntoView", timeout_ms)?;
        let pattern = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
        }.map_err(|_| uia_error(
            "intrusive_fallback_required", "UIA target does not expose ScrollItemPattern.", "scrollIntoView",
        ))?;
        let mut out = scroll_item_with_identity(dispatch, || {
            TargetIdentity::capture(original.0) == Some(original.1)
                && visual_target_by_hash(hash) == Some(original)
                && element_runtime_id_hash(&el).ok().is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))
        }, || control_flag(&el, UIA_IsOffscreenPropertyId), || {
            unsafe { pattern.ScrollIntoView() }.map_err(|error| uia_error(
                "intrusive_fallback_required",
                format!("ScrollItemPattern.ScrollIntoView failed: {:?}", error.code()), "scrollIntoView",
            ))
        })?;
        out.insert("ok".into(), json!(true));
        out.insert("provider".into(), json!("windows-rust"));
        out.insert("mode".into(), json!("rust-uia"));
        out.insert("route".into(), json!("uia"));
        out.insert("action".into(), json!("scrollIntoView"));
        out.insert("pattern".into(), json!("ScrollItemPattern"));
        out.insert("target".into(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_set_scroll_percent(
        target: &JsonObject, horizontal: Option<f64>, vertical: Option<f64>, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let requested = (horizontal, vertical);
        observe_action(target, "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
            let mut result = validate_scroll_percent_input(horizontal, vertical).and_then(|()|
                uia_set_scroll_percent_dispatch(target, requested, timeout_ms, dispatch));
            let out = match &mut result { Ok(out) => out, Err(error) => &mut error.payload };
            if !out.contains_key("scrollPercentSetAcknowledged") {
                attach_scroll_percent_readback(out, requested, (None, None), (None, None), false, false);
            }
            result
        })
    }

    fn prepare_scroll_percent_write(
        protection: Option<VARIANT>, requested: ScrollPercentSample,
        mut read: impl FnMut(UIA_PROPERTY_ID) -> Option<VARIANT>,
    ) -> Result<ScrollPercentSample, ProviderError> {
        require_unprotected(protection).map_err(|reason| uia_error(
            if reason == "protected_control" { "unsupported_target" } else { "provider_unavailable" },
            "The UIA control must be confirmed unprotected before setting scroll percentages.", "setScrollPercent",
        ))?;
        let mut axis = |expected: Option<f64>, scrollable, percent| -> Result<Option<f64>, ProviderError> {
            if expected.is_none() { return Ok(None); }
            match read(scrollable).and_then(strict_bool) {
                Some(true) => {}
                Some(false) => return Err(uia_error("unsupported_target", "The requested UIA axis is not scrollable.", "setScrollPercent")),
                None => return Err(uia_error("provider_unavailable", "The requested UIA axis scrollability is unavailable.", "setScrollPercent")),
            }
            scroll_percentage(read(percent)).map(Some).ok_or_else(|| uia_error(
                "provider_unavailable", "The requested UIA axis percentage is unavailable.", "setScrollPercent",
            ))
        };
        let horizontal = axis(requested.0, UIA_ScrollHorizontallyScrollablePropertyId, UIA_ScrollHorizontalScrollPercentPropertyId)?;
        let vertical = axis(requested.1, UIA_ScrollVerticallyScrollablePropertyId, UIA_ScrollVerticalScrollPercentPropertyId)?;
        Ok((horizontal, vertical))
    }

    fn set_scroll_percent_with_identity(
        dispatch: &mut DispatchProgress, requested: ScrollPercentSample, mut matches: impl FnMut() -> bool,
        prepare: impl FnOnce() -> Result<ScrollPercentSample, ProviderError>,
        sample_after: impl FnOnce() -> ScrollPercentSample, operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let stale = || {
            let mut error = stale_window_read(Ok(JsonObject::new()), "setScrollPercent");
            attach_scroll_percent_readback(&mut error.payload, requested, (None, None), (None, None), false, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            error
        };
        if !matches() { return Err(stale()); }
        let before = prepare()?;
        if !matches() { return Err(stale()); }
        let already_matched = requested.0.is_none_or(|value| before.0 == Some(value))
            && requested.1.is_none_or(|value| before.1 == Some(value));
        let mut result = if already_matched { Ok(JsonObject::new()) } else {
            dispatch.call("ScrollPattern.SetScrollPercent", true, operation).map(|()| JsonObject::new())
        };
        let acknowledged = !already_matched && result.is_ok();
        let after = sample_after();
        let matched = matches();
        if !matched { result = Err(stale_window_read(result, "setScrollPercent")); }
        let out = match &mut result { Ok(out) => out, Err(error) => &mut error.payload };
        attach_scroll_percent_readback(out, requested, if matched { before } else { (None, None) },
            if matched { after } else { (None, None) }, acknowledged, already_matched && matched);
        if already_matched {
            out.insert("noOp".into(), json!(true));
            out.insert("noOpReason".into(), json!("scroll_percent_already_matched_at_precheck"));
        }
        out.insert("targetIdentityMatched".into(), json!(matched));
        out.insert("targetIdentityCheckPhase".into(), json!(if already_matched { "after_read" } else { "after_dispatch" }));
        result
    }

    fn uia_set_scroll_percent_dispatch(
        target: &JsonObject, requested: ScrollPercentSample, timeout_ms: u64, dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting scroll percentages requires a window-scoped UIA target.", "setScrollPercent",
        ))?;
        let runtime_id = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting scroll percentages requires a resolved UIA runtime identity.", "setScrollPercent",
        ))?;
        let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
            "stale_target", "The original UIA window is unavailable.", "setScrollPercent",
        ))?;
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement { element: el, .. } = refind_or_stale(&automation, target, "setScrollPercent", timeout_ms)
            .map_err(|error| {
                let mut error = target_read_search_failure(error);
                error.message = "The UIA target could not be revalidated for scroll-percentage writing.".into();
                error.payload.insert("message".into(), json!(error.message));
                error.payload.insert("action".into(), json!("setScrollPercent"));
                error
            })?;
        let pattern = unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
            .map_err(|_| uia_error("unsupported_target", "The UIA target does not expose ScrollPattern.", "setScrollPercent"))?;
        let sample = || prepare_scroll_percent_write(
            unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(), requested,
            |property| unsafe { el.GetCurrentPropertyValueEx(property, true) }.ok(),
        );
        let mut out = set_scroll_percent_with_identity(dispatch, requested, || {
            TargetIdentity::capture(original.0) == Some(original.1)
                && visual_target_by_hash(hash) == Some(original)
                && element_runtime_id_hash(&el).ok().is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))
        }, sample, || sample().unwrap_or((None, None)), || {
            // UIA NoScroll is -1: the omitted axis is neither moved nor compared.
            unsafe { pattern.SetScrollPercent(requested.0.unwrap_or(-1.0), requested.1.unwrap_or(-1.0)) }
                .map_err(|error| uia_error("provider_unavailable",
                    format!("ScrollPattern.SetScrollPercent failed: {:?}", error.code()), "setScrollPercent"))
        })?;
        out.insert("ok".into(), json!(true));
        out.insert("provider".into(), json!("windows-rust"));
        out.insert("mode".into(), json!("rust-uia"));
        out.insert("action".into(), json!("setScrollPercent"));
        out.insert("pattern".into(), json!("ScrollPattern"));
        Ok(out)
    }

    pub fn uia_set_range_value(
        target: &JsonObject, value: f64, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_range_value_readback", |dispatch| {
            let mut result = if value.is_finite() {
                uia_set_range_value_dispatch(target, value, timeout_ms, dispatch)
            } else {
                Err(range_value_input_error("The requested range value must be finite."))
            };
            let out = match &mut result {
                Ok(out) => out,
                Err(error) => &mut error.payload,
            };
            if !out.contains_key("rangeValueSetAcknowledged") {
                attach_range_value_readback(out, &Err("not_attempted"), &Err("not_attempted"), value, false);
            }
            result
        })
    }

    fn range_value_input_error(message: &'static str) -> ProviderError {
        let mut error = uia_error("validation_failed", message, "setRangeValue");
        error.payload.insert("inputPath".into(), json!("$.rangeValue"));
        error
    }

    fn validate_range_value_write(
        value: f64, read_only: Option<bool>, minimum: Option<f64>, maximum: Option<f64>,
    ) -> Result<(), ProviderError> {
        if !value.is_finite() {
            return Err(range_value_input_error("The requested range value must be finite."));
        }
        match read_only {
            Some(false) => {}
            Some(true) => return Err(uia_error("unsupported_target", "The UIA range value is read-only.", "setRangeValue")),
            None => return Err(uia_error("provider_unavailable", "The UIA range read-only state could not be confirmed.", "setRangeValue")),
        }
        let Some((minimum, maximum)) = minimum.zip(maximum)
            .filter(|(minimum, maximum)| minimum.is_finite() && maximum.is_finite() && minimum <= maximum)
        else {
            return Err(uia_error("provider_unavailable", "The UIA range bounds are unavailable or invalid.", "setRangeValue"));
        };
        if value < minimum || value > maximum {
            return Err(range_value_input_error("The requested value is outside the current UIA range."));
        }
        Ok(())
    }

    fn prepare_range_value_write(
        protection: Option<VARIANT>, read: impl FnOnce() -> Result<RangeValueSample, ProviderError>,
    ) -> Result<RangeValueSample, ProviderError> {
        require_unprotected(protection).map_err(|reason| uia_error(
            if reason == "protected_control" { "unsupported_target" } else { "provider_unavailable" },
            "The UIA control must be confirmed unprotected before setting its range value.", "setRangeValue",
        ))?;
        read()
    }

    fn range_value_number(value: Option<f64>) -> RangeValueSample {
        value.filter(|value| value.is_finite()).ok_or("read_failed")
    }

    fn set_range_value_with_identity(
        dispatch: &mut DispatchProgress, value: f64, mut matches: impl FnMut() -> bool,
        prepare: impl FnOnce() -> Result<RangeValueSample, ProviderError>,
        sample_after: impl FnOnce() -> RangeValueSample,
        operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        if !matches() {
            let mut error = stale_window_read(Ok(JsonObject::new()), "setRangeValue");
            attach_range_value_readback(&mut error.payload, &Err("identity_unmatched"), &Err("identity_unmatched"), value, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            return Err(error);
        }
        let before = prepare()?;
        // All preflight getters can enter the provider. Recheck immediately before SetValue.
        if !matches() {
            let mut error = stale_window_read(Ok(JsonObject::new()), "setRangeValue");
            attach_range_value_readback(&mut error.payload, &Err("identity_unmatched"), &Err("identity_unmatched"), value, false);
            error.payload.insert("targetIdentityMatched".into(), json!(false));
            error.payload.insert("targetIdentityCheckPhase".into(), json!("before_dispatch"));
            return Err(error);
        }
        let mut result = dispatch.call("RangeValuePattern.SetValue", true, operation)
            .map(|()| JsonObject::new());
        let acknowledged = result.is_ok();
        let after = sample_after();
        let matched = matches();
        if !matched {
            result = Err(stale_window_read(result, "setRangeValue"));
        }
        let out = match &mut result {
            Ok(out) => out,
            Err(error) => &mut error.payload,
        };
        if matched {
            attach_range_value_readback(out, &before, &after, value, acknowledged);
        } else {
            attach_range_value_readback(out, &Err("identity_unmatched"), &Err("identity_unmatched"), value, acknowledged);
        }
        out.insert("targetIdentityMatched".into(), json!(matched));
        out.insert("targetIdentityCheckPhase".into(), json!("after_dispatch"));
        result
    }

    fn uia_set_range_value_dispatch(
        target: &JsonObject, value: f64, timeout_ms: u64, dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|value| !value.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting a range value requires a window-scoped UIA target.", "setRangeValue",
        ))?;
        let runtime_id = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "Setting a range value requires an already resolved UIA runtime identity.", "setRangeValue",
        ))?;
        let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
            "stale_target", "The original UIA window is unavailable.", "setRangeValue",
        ))?;
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement { element: el, .. } = refind_or_stale(&automation, target, "setRangeValue", timeout_ms)
            .map_err(|error| {
                let mut error = target_read_search_failure(error);
                error.message = "The UIA target could not be revalidated for range-value writing.".into();
                error.payload.insert("message".into(), json!(error.message));
                error.payload.insert("action".into(), json!("setRangeValue"));
                error
            })?;
        let pattern = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
        }.map_err(|_| uia_error(
            "unsupported_target", "The UIA target does not expose RangeValuePattern.", "setRangeValue",
        ))?;
        let mut out = set_range_value_with_identity(dispatch, value, || {
            TargetIdentity::capture(original.0) == Some(original.1)
                && visual_target_by_hash(hash) == Some(original)
                && element_runtime_id_hash(&el).ok().is_some_and(|id| id.eq_ignore_ascii_case(runtime_id))
        }, || {
            prepare_range_value_write(
                unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(), || {
                    let read_only = control_flag(&el, UIA_RangeValueIsReadOnlyPropertyId);
                    let minimum = range_number(&el, UIA_RangeValueMinimumPropertyId);
                    let maximum = range_number(&el, UIA_RangeValueMaximumPropertyId);
                    validate_range_value_write(value, read_only, minimum, maximum)?;
                    Ok(range_value_number(range_number(&el, UIA_RangeValueValuePropertyId)))
                },
            )
        }, || {
            require_unprotected(unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok())?;
            range_value_number(range_number(&el, UIA_RangeValueValuePropertyId))
        }, || {
            unsafe { pattern.SetValue(value) }.map_err(|error| uia_error(
                "provider_unavailable", format!("RangeValuePattern.SetValue failed: {:?}", error.code()), "setRangeValue",
            ))
        })?;
        out.insert("ok".into(), json!(true));
        out.insert("provider".into(), json!("windows-rust"));
        out.insert("mode".into(), json!("rust-uia"));
        out.insert("action".into(), json!("setRangeValue"));
        out.insert("pattern".into(), json!("RangeValuePattern"));
        Ok(out)
    }

    pub fn uia_set_value(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_value_readback", |dispatch| {
            uia_set_value_dispatch(target, value, timeout_ms, dispatch)
        })
    }

    type ValueSample = Result<BSTR, &'static str>;

    fn attach_read_value(
        out: &mut JsonObject, include_value: bool, max_chars: usize,
        sample: impl FnOnce() -> ValueSample,
    ) {
        let sampled = if include_value { sample() } else { Err("not_requested") };
        match sampled {
            Ok(value) => {
                // Bound the UTF-8 allocation as well as the returned text. The COM BSTR
                // already exists, but a large value need not be copied in full again.
                let mut length = 0;
                let mut text = String::new();
                for scalar in char::decode_utf16(value.iter().copied()) {
                    if length < max_chars { text.push(scalar.unwrap_or(char::REPLACEMENT_CHARACTER)); }
                    length += 1;
                }
                out.insert("valueObservation".into(), json!("observed"));
                out.insert("valueLength".into(), json!(length));
                out.insert("valueTruncated".into(), json!(length > max_chars));
                // Array entries are omitted by default summaries and workflow receipts.
                out.insert("values".into(), json!([{"text":text}]));
            }
            Err(reason) => {
                out.insert("valueObservation".into(), json!(reason));
                out.insert("valueLength".into(), Value::Null);
                out.insert("valueTruncated".into(), Value::Null);
            }
        }
    }

    fn document_text_limit(max_chars: usize) -> Result<i32, &'static str> {
        // Probe one extra scalar, allowing two UTF-16 code units per scalar.
        max_chars.checked_add(1).and_then(|n| n.checked_mul(2))
            .and_then(|n| i32::try_from(n).ok()).ok_or("read_failed")
    }

    const MAX_DOCUMENT_TEXT_OFFSET: usize = 65536;

    fn document_page_limit(text_offset: usize, max_chars: usize) -> Result<i32, &'static str> {
        if text_offset > MAX_DOCUMENT_TEXT_OFFSET { return Err("read_failed"); }
        document_text_limit(text_offset.checked_add(max_chars).ok_or("read_failed")?)
    }

    #[cfg(test)]
    fn attach_read_text(
        out: &mut JsonObject, include_text: bool, max_chars: usize,
        sample: impl FnOnce() -> ValueSample,
    ) {
        attach_read_document_page(out, include_text, 0, max_chars, sample);
    }

    fn attach_read_document_page(
        out: &mut JsonObject, include_text: bool, text_offset: usize, max_chars: usize,
        sample: impl FnOnce() -> ValueSample,
    ) {
        out.insert("textOffset".into(), json!(text_offset));
        out.insert("textOffsetUnit".into(), json!("unicode_scalar"));
        out.insert("textConsistency".into(), json!("live_sequential_not_snapshot"));
        out.insert("textNextOffset".into(), Value::Null);
        out.insert("textContinuationLimitReached".into(), Value::Null);
        out.remove("texts");
        match if include_text { sample() } else { Err("not_requested") } {
            Ok(value) => {
                let mut scalars = char::decode_utf16(value.iter().copied()).skip(text_offset);
                let text: String = scalars.by_ref().take(max_chars)
                    .map(|scalar| scalar.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
                let returned = text.chars().count();
                let more = scalars.next().is_some();
                let next = text_offset.checked_add(returned).filter(|next| more && *next <= MAX_DOCUMENT_TEXT_OFFSET);
                out.insert("textObservation".into(), json!("observed"));
                out.insert("textReturnedChars".into(), json!(returned));
                out.insert("textTruncated".into(), json!(more));
                out.insert("textNextOffset".into(), json!(next));
                out.insert("textContinuationLimitReached".into(), json!(more && next.is_none()));
                // This is a bounded sample, never a claim about full document length.
                out.insert("texts".into(), json!([{"text":text}]));
            }
            Err(reason) => {
                out.insert("textObservation".into(), json!(reason));
                out.insert("textReturnedChars".into(), Value::Null);
                out.insert("textTruncated".into(), Value::Null);
            }
        }
    }

    const MAX_SELECTION_TEXT_RANGES: usize = 16;

    fn selection_text_support(support: i32) -> Result<&'static str, &'static str> {
        match support {
            0 => Ok("none"),
            1 => Ok("single"),
            2 => Ok("multiple"),
            _ => Err("read_failed"),
        }
    }

    fn attach_read_selection_text(
        out: &mut JsonObject, include_text: bool,
        sample: impl FnOnce(&mut Option<&'static str>) -> Result<JsonObject, &'static str>,
    ) {
        let mut support = None;
        let result = if include_text { sample(&mut support) } else { Err("not_requested") };
        out.insert("textScope".into(), json!("selection"));
        out.insert("textSelectionSupport".into(), json!(support));
        for key in ["selectionRangeCount", "selectionRangesInspected", "selectionCollapsedRanges",
            "textReturnedChars", "textTruncated", "textTruncationReason"] {
            out.insert(key.into(), Value::Null);
        }
        // Publish no range contents until every attempted range has succeeded.
        out.remove("texts");
        match result {
            Ok(sample) => {
                out.extend(sample);
                out.insert("textObservation".into(), json!("observed"));
            }
            Err(reason) => { out.insert("textObservation".into(), json!(reason)); }
        }
    }

    fn sample_selection(
        protection: Option<VARIANT>, read: impl FnOnce() -> Result<JsonObject, &'static str>,
    ) -> Result<JsonObject, &'static str> {
        require_unprotected(protection)?;
        read()
    }

    fn sample_selection_ranges<T>(
        range_count: i32, max_chars: usize,
        mut get_range: impl FnMut(i32) -> Result<T, &'static str>,
        mut endpoints: impl FnMut(&T) -> Result<i32, &'static str>,
        mut read: impl FnMut(&T, i32) -> ValueSample,
    ) -> Result<JsonObject, &'static str> {
        let count = usize::try_from(range_count).map_err(|_| "read_failed")?;
        let mut texts = Vec::new();
        let mut returned = 0;
        let mut inspected = 0;
        let mut collapsed = 0;
        let mut character_limit = false;
        for index in 0..count.min(MAX_SELECTION_TEXT_RANGES) {
            let range = get_range(index as i32)?;
            let comparison = endpoints(&range)?;
            if comparison > 0 { return Err("read_failed"); }
            inspected += 1;
            if comparison == 0 {
                collapsed += 1;
                continue;
            }
            let remaining = max_chars - returned;
            // At zero remaining, probe at most one scalar rather than treating a
            // following empty/caret range as proof of omitted text.
            let value = read(&range, document_text_limit(remaining)?)?;
            let mut scalars = char::decode_utf16(value.iter().copied());
            let text: String = scalars.by_ref().take(remaining)
                .map(|scalar| scalar.unwrap_or(char::REPLACEMENT_CHARACTER)).collect();
            let truncated = scalars.next().is_some();
            returned += text.chars().count();
            if remaining > 0 || !truncated {
                texts.push(json!({"rangeIndex":index,"text":text}));
            }
            if truncated {
                character_limit = true;
                break;
            }
        }
        let range_limit = count > MAX_SELECTION_TEXT_RANGES;
        let reason = match (character_limit, range_limit) {
            (true, true) => Some("character_and_range_limit"),
            (true, false) => Some("character_limit"),
            (false, true) => Some("range_limit"),
            (false, false) => None,
        };
        Ok(JsonObject::from_iter([
            ("texts".into(), json!(texts)),
            ("selectionRangeCount".into(), json!(count)),
            ("selectionRangesInspected".into(), json!(inspected)),
            ("selectionCollapsedRanges".into(), json!(collapsed)),
            ("textReturnedChars".into(), json!(returned)),
            ("textTruncated".into(), json!(reason.is_some())),
            ("textTruncationReason".into(), json!(reason)),
        ]))
    }

    fn attach_read_range_value(
        out: &mut JsonObject, include: bool,
        sample: impl FnOnce() -> Result<JsonObject, &'static str>,
    ) {
        match if include { sample() } else { Err("not_requested") } {
            Ok(sample) => {
                out.insert("rangeValueObservation".into(), json!("observed"));
                // Keep every sampled property in an object array, outside summaries and receipts.
                out.insert("rangeValues".into(), json!([sample]));
            }
            Err(reason) => {
                out.insert("rangeValueObservation".into(), json!(reason));
            }
        }
    }

    fn attach_read_scroll(
        out: &mut JsonObject, include: bool,
        sample: impl FnOnce() -> Result<JsonObject, &'static str>,
    ) {
        match if include { sample() } else { Err("not_requested") } {
            Ok(sample) => {
                out.insert("scrollObservation".into(), json!("observed"));
                // Object arrays keep explicit numeric samples out of summaries and receipts.
                out.insert("scrollValues".into(), json!([sample]));
            }
            Err(reason) => { out.insert("scrollObservation".into(), json!(reason)); }
        }
    }

    fn scroll_percentage(value: Option<VARIANT>) -> Option<f64> {
        value.as_ref().and_then(strict_range_number).filter(|value| (0.0..=100.0).contains(value))
    }

    fn sample_scroll_properties(
        mut read: impl FnMut(UIA_PROPERTY_ID) -> Option<VARIANT>,
    ) -> Result<JsonObject, &'static str> {
        let horizontal_scrollable = read(UIA_ScrollHorizontallyScrollablePropertyId).and_then(strict_bool);
        let vertical_scrollable = read(UIA_ScrollVerticallyScrollablePropertyId).and_then(strict_bool);
        let horizontal_percent = scroll_percentage(read(UIA_ScrollHorizontalScrollPercentPropertyId));
        let vertical_percent = scroll_percentage(read(UIA_ScrollVerticalScrollPercentPropertyId));
        let horizontal_view_size = scroll_percentage(read(UIA_ScrollHorizontalViewSizePropertyId));
        let vertical_view_size = scroll_percentage(read(UIA_ScrollVerticalViewSizePropertyId));
        if horizontal_scrollable.is_none() && vertical_scrollable.is_none()
            && horizontal_percent.is_none() && vertical_percent.is_none()
            && horizontal_view_size.is_none() && vertical_view_size.is_none() {
            return Err("read_failed");
        }
        let boundary = |scrollable: Option<bool>, percent: Option<f64>, expected: f64| {
            if scrollable == Some(true) { percent.map(|percent| percent == expected) } else { None }
        };
        Ok(JsonObject::from_iter([
            ("horizontalScrollable".into(), json!(horizontal_scrollable)),
            ("verticalScrollable".into(), json!(vertical_scrollable)),
            ("horizontalPercent".into(), json!(horizontal_percent)),
            ("verticalPercent".into(), json!(vertical_percent)),
            ("horizontalViewSize".into(), json!(horizontal_view_size)),
            ("verticalViewSize".into(), json!(vertical_view_size)),
            ("horizontalAtStart".into(), json!(boundary(horizontal_scrollable, horizontal_percent, 0.0))),
            ("horizontalAtEnd".into(), json!(boundary(horizontal_scrollable, horizontal_percent, 100.0))),
            ("verticalAtStart".into(), json!(boundary(vertical_scrollable, vertical_percent, 0.0))),
            ("verticalAtEnd".into(), json!(boundary(vertical_scrollable, vertical_percent, 100.0))),
        ]))
    }

    fn sample_scroll(
        protection: Option<VARIANT>, read: impl FnOnce() -> Result<JsonObject, &'static str>,
    ) -> Result<JsonObject, &'static str> {
        require_unprotected(protection)?;
        read()
    }

    fn sample_range_value(
        protection: Option<VARIANT>, read: impl FnOnce() -> Result<JsonObject, &'static str>,
    ) -> Result<JsonObject, &'static str> {
        require_unprotected(protection)?;
        let sample = read()?;
        if sample.values().all(Value::is_null) { Err("read_failed") } else { Ok(sample) }
    }

    #[cfg(test)]
    fn sample_document(
        protection: Option<VARIANT>, max_chars: usize,
        read: impl FnOnce(i32) -> ValueSample,
    ) -> ValueSample {
        require_unprotected(protection)?;
        read(document_text_limit(max_chars)?)
    }

    fn sample_document_page(
        protection: Option<VARIANT>, text_offset: usize, max_chars: usize,
        read: impl FnOnce(i32) -> ValueSample, protection_after: impl FnOnce() -> Option<VARIANT>,
    ) -> ValueSample {
        require_unprotected(protection)?;
        let value = read(document_page_limit(text_offset, max_chars)?)?;
        // Protection and identity samples are sequential, not an atomic document snapshot.
        require_unprotected(protection_after())?;
        Ok(value)
    }

    fn read_with_identity(
        mut matches: impl FnMut() -> bool, read: impl FnOnce() -> JsonObject,
    ) -> Result<JsonObject, ProviderError> {
        let before = matches();
        let mut out = if before { read() } else { JsonObject::new() };
        if !before || !matches() {
            // Discard all sampled content, not only the value, on identity loss.
            let mut error = uia_error("stale_target", "The original UIA target identity is unavailable or changed.", "read");
            error.payload.insert("uiaReadIdentityMatched".into(), json!(false));
            error.payload.insert("valueReadAttempted".into(), out.get("valueReadAttempted").cloned().unwrap_or(json!(false)));
            error.payload.insert("textReadAttempted".into(), out.get("textReadAttempted").cloned().unwrap_or(json!(false)));
            error.payload.insert("rangeValueReadAttempted".into(), out.get("rangeValueReadAttempted").cloned().unwrap_or(json!(false)));
            error.payload.insert("scrollReadAttempted".into(), out.get("scrollReadAttempted").cloned().unwrap_or(json!(false)));
            error.payload.insert("observationCompleted".into(), json!(false));
            return Err(error);
        }
        out.insert("uiaReadIdentityMatched".into(), json!(true));
        out.insert("observationCompleted".into(), json!(true));
        Ok(out)
    }

    fn target_read_search_failure(error: ProviderError) -> ProviderError {
        let mut filtered = uia_error(&error.code, "The UIA target could not be revalidated for reading.", "read");
        let source = &error.payload;
        // Preserve bounded search diagnostics, never labels, sampled values or free-form errors.
        for key in ["visitedNodes", "maxDepthReached"] {
            if let Some(value) = source.get(key).filter(|value| value.as_u64().is_some()) {
                filtered.payload.insert(key.into(), value.clone());
            }
        }
        for key in ["truncated", "searchComplete"] {
            if let Some(value) = source.get(key).filter(|value| value.is_boolean()) {
                filtered.payload.insert(key.into(), value.clone());
            }
        }
        for (key, allowed) in [
            ("uiaFailureStage", &["root_resolution", "walker_initialization", "traversal", "target_readback"][..]),
            ("truncationReason", &["timeout", "node_limit", "depth_limit"][..]),
            ("mismatchedSelector", &["automationId", "controlType", "className", "runtimeIdHash", "name", "nameExact"][..]),
        ] {
            if let Some(value) = source.get(key).and_then(Value::as_str).filter(|value| allowed.contains(value)) {
                filtered.payload.insert(key.into(), json!(value));
            }
        }
        if source.get("targetResolved") == Some(&Value::Bool(false)) {
            filtered.payload.insert("targetResolved".into(), json!(false));
        }
        if let Some(source) = source.get("uiaSearchTiming").and_then(Value::as_object) {
            let mut timing = JsonObject::new();
            for key in ["budgetMs", "rootResolutionMs", "walkerInitializationMs", "traversalMs", "elapsedMs"] {
                if let Some(value) = source.get(key).filter(|value| value.as_u64().is_some()) {
                    timing.insert(key.into(), value.clone());
                }
            }
            for key in ["windowLookupMs", "elementFromHandleMs"] {
                if let Some(value) = source.get(key).filter(|value| value.is_null() || value.as_u64().is_some()) {
                    timing.insert(key.into(), value.clone());
                }
            }
            if let Some(value) = source.get("budgetExpiredBeforeTraversal").filter(|value| value.is_boolean()) {
                timing.insert("budgetExpiredBeforeTraversal".into(), value.clone());
            }
            if let Some(value) = source.get("traversalDeadlineOperation").filter(|value| value.is_null()
                || value.as_str().is_some_and(|value| ["CurrentName", "GetRuntimeId", "CurrentAutomationId",
                    "CurrentControlType", "CurrentClassName", "GetNextSiblingElement", "GetFirstChildElement"].contains(&value))) {
                timing.insert("traversalDeadlineOperation".into(), value.clone());
            }
            if let Some(value) = source.get("scope").and_then(Value::as_str)
                .filter(|value| *value == "root_walker_and_traversal_excludes_com_initialization_and_target_readback") {
                timing.insert("scope".into(), json!(value));
            }
            if !timing.is_empty() { filtered.payload.insert("uiaSearchTiming".into(), json!(timing)); }
        }
        // A complete unsuccessful search is not a completed control-state read.
        filtered.payload.insert("observationCompleted".into(), json!(false));
        filtered
    }

    pub fn uia_read(
        target: &JsonObject, include_value: bool, include_text: bool, include_range_value: bool, max_chars: usize, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        uia_read_with_text_scope(target, include_value, include_text, false, include_range_value, max_chars, timeout_ms)
    }

    pub fn uia_read_with_text_scope(
        target: &JsonObject, include_value: bool, include_text: bool, selection_text: bool,
        include_range_value: bool, max_chars: usize, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        uia_read_with_options(target, include_value, include_text, selection_text, include_range_value, false, max_chars, timeout_ms)
    }

    pub fn uia_read_with_options(
        target: &JsonObject, include_value: bool, include_text: bool, selection_text: bool,
        include_range_value: bool, include_scroll: bool, max_chars: usize, timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        uia_read_with_text_offset(target, include_value, include_text, selection_text, include_range_value,
            include_scroll, max_chars, timeout_ms, 0)
    }

    pub fn uia_read_with_text_offset(
        target: &JsonObject, include_value: bool, include_text: bool, selection_text: bool,
        include_range_value: bool, include_scroll: bool, max_chars: usize, timeout_ms: u64, text_offset: usize,
    ) -> Result<JsonObject, ProviderError> {
        if text_offset > MAX_DOCUMENT_TEXT_OFFSET || (text_offset > 0 && (!include_text || selection_text)) {
            let mut error = uia_error("validation_failed",
                "textOffset must be 0..65536 and nonzero offsets require includeText=true with document text scope.", "read");
            error.payload.insert("inputPath".into(), json!("$.textOffset"));
            error.payload.insert("textReadAttempted".into(), json!(false));
            error.payload.insert("observationCompleted".into(), json!(false));
            return Err(error);
        }
        let required = |key: &str| target.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty());
        let hash = required("windowHandleHash").ok_or_else(|| uia_error(
            "unsupported_target", "Reading a UIA target requires windowHandleHash.", "read",
        ))?;
        let expected_rid = required("runtimeIdHash").ok_or_else(|| uia_error(
            "unsupported_target", "Reading a UIA target requires runtimeIdHash.", "read",
        ))?;
        let original = visual_target_by_hash(hash).ok_or_else(|| uia_error(
            "stale_target", "The original UIA window is unavailable.", "read",
        ))?;
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let resolved = refind_or_stale(&automation, target, "read", timeout_ms)
            .map_err(target_read_search_failure)?;
        let el = &resolved.element;
        read_with_identity(|| {
            TargetIdentity::capture(original.0) == Some(original.1)
                && visual_target_by_hash(hash) == Some(original)
                && element_runtime_id_hash(el).ok().is_some_and(|id| id.eq_ignore_ascii_case(expected_rid))
        }, || {
            let value_pattern = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
            }.ok();
            let selected = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            }.ok().and_then(|pattern| unsafe { pattern.CurrentIsSelected() }.ok()).map(|flag| flag.as_bool());
            let toggle = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            }.ok().and_then(|pattern| unsafe { pattern.CurrentToggleState() }.ok()).and_then(toggle_state_name);
            let expansion = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
            }.ok().and_then(|_| unsafe {
                el.GetCurrentPropertyValueEx(UIA_ExpandCollapseExpandCollapseStatePropertyId, true)
            }.ok()).as_ref().and_then(strict_i32).map(ExpandCollapseState).and_then(expansion_name);
            let read_only = value_pattern.as_ref()
                .and_then(|pattern| unsafe { pattern.CurrentIsReadOnly() }.ok()).map(|flag| flag.as_bool());
            let mut out = JsonObject::new();
            out.insert("provider".into(), json!("windows-rust"));
            out.insert("route".into(), json!("uia"));
            out.insert("isEnabled".into(), json!(control_flag(el, UIA_IsEnabledPropertyId)));
            out.insert("isOffscreen".into(), json!(control_flag(el, UIA_IsOffscreenPropertyId)));
            out.insert("isReadOnly".into(), json!(read_only));
            out.insert("isSelected".into(), json!(selected));
            out.insert("toggleState".into(), json!(toggle));
            out.insert("expansionState".into(), json!(expansion));
            let mut value_read_attempted = false;
            attach_read_value(&mut out, include_value, max_chars, || {
                let protection = unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok();
                if let Some(pattern) = value_pattern.as_ref() {
                    sample_value(protection, || {
                        value_read_attempted = true;
                        unsafe { pattern.CurrentValue() }.ok()
                    })
                } else {
                    require_unprotected(protection)?;
                    Err("unsupported_pattern")
                }
            });
            out.insert("valueReadAttempted".into(), json!(value_read_attempted));
            let mut text_read_attempted = false;
            if selection_text {
                attach_read_selection_text(&mut out, include_text, |support| {
                    sample_selection(
                        unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(), || {
                            let pattern = unsafe {
                                el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                            }.map_err(|_| "unsupported_pattern")?;
                            let observed_support = selection_text_support(unsafe {
                                pattern.SupportedTextSelection()
                            }.map_err(|_| "read_failed")?.0)?;
                            *support = Some(observed_support);
                            if observed_support == "none" { return Err("unsupported_selection"); }
                            text_read_attempted = true;
                            let ranges = unsafe { pattern.GetSelection() }.map_err(|_| "read_failed")?;
                            let count = unsafe { ranges.Length() }.map_err(|_| "read_failed")?;
                            sample_selection_ranges(count, max_chars,
                                |index| unsafe { ranges.GetElement(index) }.map_err(|_| "read_failed"),
                                |range| unsafe {
                                    range.CompareEndpoints(TextPatternRangeEndpoint_Start, range, TextPatternRangeEndpoint_End)
                                }.map_err(|_| "read_failed"),
                                |range, limit| unsafe { range.GetText(limit) }.map_err(|_| "read_failed"))
                        },
                    )
                });
            } else {
                attach_read_document_page(&mut out, include_text, text_offset, max_chars, || {
                    sample_document_page(
                        unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(),
                        text_offset, max_chars, |limit| {
                            let pattern = unsafe {
                                el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId)
                            }.map_err(|_| "unsupported_pattern")?;
                            text_read_attempted = true;
                            let range = unsafe { pattern.DocumentRange() }.map_err(|_| "read_failed")?;
                            unsafe { range.GetText(limit) }.map_err(|_| "read_failed")
                        },
                        || unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(),
                    )
                });
            }
            out.insert("textReadAttempted".into(), json!(text_read_attempted));
            let mut range_value_read_attempted = false;
            attach_read_range_value(&mut out, include_range_value, || {
                sample_range_value(
                    unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(), || {
                        let _pattern = unsafe {
                            el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(UIA_RangeValuePatternId)
                        }.map_err(|_| "unsupported_pattern")?;
                        range_value_read_attempted = true;
                        Ok(JsonObject::from_iter([
                            ("value".into(), json!(range_number(el, UIA_RangeValueValuePropertyId))),
                            ("minimum".into(), json!(range_number(el, UIA_RangeValueMinimumPropertyId))),
                            ("maximum".into(), json!(range_number(el, UIA_RangeValueMaximumPropertyId))),
                            ("smallChange".into(), json!(range_number(el, UIA_RangeValueSmallChangePropertyId))),
                            ("largeChange".into(), json!(range_number(el, UIA_RangeValueLargeChangePropertyId))),
                            ("isReadOnly".into(), json!(control_flag(el, UIA_RangeValueIsReadOnlyPropertyId))),
                        ]))
                    },
                )
            });
            out.insert("rangeValueReadAttempted".into(), json!(range_value_read_attempted));
            let mut scroll_read_attempted = false;
            attach_read_scroll(&mut out, include_scroll, || {
                sample_scroll(
                    unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(), || {
                        let _pattern = unsafe {
                            el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
                        }.map_err(|_| "unsupported_pattern")?;
                        sample_scroll_properties(|property| {
                            scroll_read_attempted = true;
                            unsafe { el.GetCurrentPropertyValueEx(property, true) }.ok()
                        })
                    },
                )
            });
            out.insert("scrollReadAttempted".into(), json!(scroll_read_attempted));
            out
        })
    }

    fn require_unprotected(protection: Option<VARIANT>) -> Result<(), &'static str> {
        // Ignore UIA defaults. Unsupported properties may be a reserved COM object.
        match protection.filter(|v| v.vt() == VT_BOOL).and_then(|v| bool::try_from(&v).ok()) {
            Some(false) => Ok(()),
            Some(true) => Err("protected_control"),
            None => Err("protection_unknown"),
        }
    }

    fn sample_value(protection: Option<VARIANT>, read: impl FnOnce() -> Option<BSTR>) -> ValueSample {
        require_unprotected(protection)?;
        let value = read().ok_or("read_failed")?;
        if !value.is_empty() {
            return Ok(value);
        }
        // BSTR deref maps both a missing pointer and an allocated empty value to [].
        let raw = value.into_raw();
        if raw.is_null() {
            return Err("missing_value");
        }
        Ok(unsafe { BSTR::from_raw(raw) })
    }

    fn attach_value_readback(
        out: &mut JsonObject,
        before: &ValueSample,
        after: &ValueSample,
        expected: &BSTR,
        acknowledged: bool,
    ) {
        let changed = before.as_ref().ok().zip(after.as_ref().ok()).map(|(a, b)| a != b);
        let matched = after.as_ref().ok().map(|value| value == expected);
        out.insert("valueReadBefore".to_string(), json!(before.as_ref().err().copied().unwrap_or("observed")));
        out.insert("valueReadAfter".to_string(), json!(after.as_ref().err().copied().unwrap_or("observed")));
        out.insert("valueChangeObserved".to_string(), json!(changed));
        out.insert("expectedValueObserved".to_string(), json!(matched));
        out.insert("valueVerified".to_string(), json!(acknowledged && matched == Some(true)));
    }

    fn uia_set_value_dispatch(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement {
            element: el,
            target: fresh_target,
            ..
        } = refind_or_stale(&automation, target, "setValue", timeout_ms)?;
        let value_pat = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        }
        .map_err(|_| {
            uia_error(
                "intrusive_fallback_required",
                "UIA target does not expose ValuePattern.",
                "setValue",
            )
        })?;
        let read_only = unsafe { value_pat.CurrentIsReadOnly() }.map_err(|e| {
            uia_error(
                "provider_unavailable",
                format!("ValuePattern.CurrentIsReadOnly failed before setValue: {e}"),
                "setValue",
            )
        })?;
        if read_only.as_bool() {
            return Err(uia_error(
                "intrusive_fallback_required",
                "UIA target ValuePattern is read-only.",
                "setValue",
            ));
        }
        let bstr = allocate_set_value_bstr(value)?;
        let sample = || sample_value(
            unsafe { el.GetCurrentPropertyValueEx(UIA_IsPasswordPropertyId, true) }.ok(),
            || unsafe { value_pat.CurrentValue() }.ok(),
        );
        let before = sample();
        let write = dispatch.call("ValuePattern.SetValue", true, || {
            unsafe { value_pat.SetValue(&bstr) }.map_err(|e| uia_error(
                "intrusive_fallback_required",
                format!("ValuePattern.SetValue failed: {:?}", e.code()),
                "setValue",
            ))
        });
        let after = sample();
        if let Err(mut error) = write {
            attach_value_readback(&mut error.payload, &before, &after, &bstr, false);
            return Err(error);
        }
        let mut out = JsonObject::new();
        attach_value_readback(&mut out, &before, &after, &bstr, true);
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("setValue"));
        out.insert("pattern".to_string(), json!("ValuePattern"));
        out.insert("valueLength".to_string(), json!(value.len()));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    fn allocate_set_value_bstr(value: &str) -> Result<BSTR, ProviderError> {
        let text: Vec<u16> = value.encode_utf16().collect();
        // BSTR::from("") uses a null pointer. Keep an allocated zero-length
        // string so a clear request is not treated as a missing UIA value.
        let raw = unsafe { SysAllocStringLen(Some(&text)) }.into_raw();
        if raw.is_null() {
            return Err(uia_error(
                "provider_unavailable",
                "SetValue BSTR allocation failed before dispatch.",
                "setValue",
            ));
        }
        Ok(unsafe { BSTR::from_raw(raw) })
    }

    fn selection_child_error(code: &str, message: impl Into<String>) -> ProviderError {
        let mut error = uia_error(code, message, "select");
        error.payload.insert("selectionMatchMode".to_string(), json!("container-exact-name"));
        error.payload.insert("selectionSearchScope".to_string(), json!(UiaSearchScope::Descendants.as_str()));
        error
    }

    pub fn uia_select(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        observe_action(target, "uia-semantic", "uia_selection_readback", |dispatch| {
            uia_select_dispatch(target, value, timeout_ms, dispatch)
        })
    }

    fn select_item(
        sel: &IUIAutomationSelectionItemPattern,
        dispatch: &mut DispatchProgress,
        action: &str,
        match_mode: &str,
        search_scope: &str,
    ) -> Result<JsonObject, ProviderError> {
        with_selection_readback(dispatch, "SelectionItemPattern.Select", match_mode, search_scope,
            || unsafe { sel.CurrentIsSelected() }.ok().map(|state| state.as_bool()),
            || unsafe { sel.Select() }.map_err(|e| uia_error(
                "intrusive_fallback_required", format!("SelectionItemPattern.Select failed: {e}"), action,
            )),
        )
    }

    fn with_selection_readback(
        dispatch: &mut DispatchProgress,
        primitive: &'static str,
        match_mode: &str,
        search_scope: &str,
        mut sample: impl FnMut() -> Option<bool>,
        operation: impl FnOnce() -> Result<(), ProviderError>,
    ) -> Result<JsonObject, ProviderError> {
        let before = sample();
        let mut result = dispatch.call(primitive, true, operation)
            .map(|()| JsonObject::new());
        let after = sample();
        let acknowledged = result.is_ok();
        let payload = match &mut result {
            Ok(out) => out,
            Err(error) => &mut error.payload,
        };
        payload.insert("selectionMatchMode".to_string(), json!(match_mode));
        payload.insert("selectionSearchScope".to_string(), json!(search_scope));
        attach_selection_readback(payload, before, after, acknowledged && primitive == "SelectionItemPattern.Select");
        result
    }

    fn check_child_search_time(deadline: Instant, now: Instant) -> Result<(), ProviderError> {
        if now < deadline {
            return Ok(());
        }
        let mut error = selection_child_error(
            "timeout",
            "UIA search budget expired before child traversal.",
        );
        error.payload.insert("visitedNodes".into(), json!(0));
        error.payload.insert("searchComplete".into(), json!(false));
        error.payload.insert("truncated".into(), json!(true));
        error
            .payload
            .insert("truncationReason".into(), json!("timeout"));
        Err(error)
    }

    fn find_selection_child<T: Clone, F: Fn() -> Instant + Copy>(
        root: T,
        deadline: Instant,
        now: F,
        mut is_item: impl FnMut(&T, &mut TraversalBudget<F>) -> Result<bool, ProviderError>,
        navigate: impl FnMut(&T, WalkStep) -> Result<Option<T>, ProviderError>,
    ) -> Result<T, ProviderError> {
        check_child_search_time(deadline, now())?;
        // Keep the first candidate, but stop only at a second match (zero-based index 1).
        // A partial walk cannot establish uniqueness, even if it already found an item.
        let mut first = None;
        let mut outcome = walk_breadth_first(
            root, UiaSearchScope::Descendants, 1, TraversalBudget::new(deadline, now),
            |node, budget| {
                let matched = is_item(node, budget)?;
                if matched && first.is_none() {
                    first = Some(node.clone());
                }
                Ok(matched)
            },
            navigate,
        );
        outcome.finish_by(deadline, now());
        let (code, message) = if let Some(error) = &outcome.read_error {
            (error.code.as_str(), error.message.clone())
        } else if outcome.truncated_by_timeout {
            (
                "timeout",
                "UIA child item search exceeded its time budget.".to_string(),
            )
        } else if outcome.found.is_some() {
            (
                "ambiguous_target",
                "Multiple selectable items have that exact name. Resolve the intended item directly.".to_string(),
            )
        } else if outcome.is_truncated() {
            (
                "provider_unavailable",
                "UIA traversal limit reached before confirming a unique item. Resolve the item directly.".to_string(),
            )
        } else if let Some(item) = first {
            return Ok(item);
        } else {
            (
                "target_not_found",
                "No selectable child item exactly matched the requested name.".to_string(),
            )
        };
        let mut err = selection_child_error(code, message);
        outcome.insert_evidence(&mut err.payload);
        Err(err)
    }

    fn selection_item_available(node: &IUIAutomationElement) -> Result<bool, ProviderError> {
        // A list item's own text label can have the same Name. Unknown availability
        // cannot rule out a second selectable item, so do not use UIA defaults.
        let flag = unsafe { node.GetCurrentPropertyValueEx(UIA_IsSelectionItemPatternAvailablePropertyId, true) }
            .map_err(|e| ProviderError::unavailable(format!("UIA selection availability read failed: {e}")))?;
        if flag.vt() != VT_BOOL {
            return Err(ProviderError::unavailable("Unknown UIA selection availability."));
        }
        bool::try_from(&flag).map_err(|_| ProviderError::unavailable("Invalid UIA selection availability."))
    }

    fn uia_select_dispatch(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
        dispatch: &mut DispatchProgress,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let ResolvedElement {
            element: el,
            target: fresh_target,
            deadline,
        } = refind_or_stale(&automation, target, "select", timeout_ms)?;

        let (sel, selection_match_mode, selection_search_scope) = if let Ok(sel) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        } {
            (sel, "direct-target", "element")
        } else {
            // Re-finding the container and locating its item share one search budget.
            let query = UiaQuery::selection_item(value)?;
            check_child_search_time(deadline, Instant::now())?;
            // If container is collapsed (e.g., ComboBox/TreeItem), expand before searching children.
            if let Ok(ec) = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
            } {
                check_child_search_time(deadline, Instant::now())?;
                let state = unsafe { ec.CurrentExpandCollapseState() }.map_err(|e| {
                    uia_error(
                        "provider_unavailable",
                        format!("CurrentExpandCollapseState failed before select: {e}"),
                        "select",
                    )
                })?;
                if state == ExpandCollapseState_Collapsed
                    || state == ExpandCollapseState_PartiallyExpanded
                {
                    check_child_search_time(deadline, Instant::now())?;
                    dispatch.call("ExpandCollapsePattern.Expand", true, || unsafe { ec.Expand() }.map_err(|e| {
                        uia_error(
                            "intrusive_fallback_required",
                            format!("ExpandCollapsePattern.Expand failed before select: {e}"),
                            "select",
                        )
                    }))?;
                }
            }
            let search_scope = UiaSearchScope::Descendants;
            check_child_search_time(deadline, Instant::now())?;
            let walker = unsafe { automation.ControlViewWalker() }.map_err(|e| {
                ProviderError::unavailable(format!("ControlViewWalker failed: {e}"))
            })?;
            let item_el = find_selection_child(
                el, deadline, Instant::now,
                |node, budget| {
                    if !query.matches(node, budget)? {
                        return Ok(false);
                    }
                    let available = budget.read("IsSelectionItemPatternAvailable", || selection_item_available(node))?;
                    Ok(available == Some(true))
                },
                |node, step| walk_element(&walker, node, step),
            )?;
            let sel = unsafe {
                item_el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            }
            .map_err(|_| {
                selection_child_error(
                    "intrusive_fallback_required",
                    "Matched UIA child item does not expose SelectionItemPattern.",
                )
            })?;
            // The item may have changed while its remaining peers were being inspected.
            let mut budget = TraversalBudget::new(deadline, Instant::now);
            let still_matches = query.matches(&item_el, &mut budget)?;
            if Instant::now() >= deadline {
                return Err(selection_child_error("timeout", "UIA item confirmation exceeded the search budget."));
            }
            if !still_matches {
                return Err(selection_child_error("stale_target", "UIA item name changed during the search."));
            }
            (sel, "container-exact-name", search_scope.as_str())
        };

        let mut out = select_item(&sel, dispatch, "select", selection_match_mode, selection_search_scope)?;
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("select"));
        out.insert("pattern".to_string(), json!("SelectionItemPattern"));
        out.insert("valueLength".to_string(), json!(value.len()));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    #[cfg(test)]
    mod tests {
        use serde_json::json;

        use super::*;

        #[test]
        fn uia_list_identity_discards_rows_on_stale_or_late_confirmation() {
            use std::cell::Cell;
            for checks in [[false, true], [true, false], [true, true]] {
                let calls = Cell::new(0);
                let scanned = Cell::new(false);
                let result = list_with_identity(|| {
                    let index = calls.get(); calls.set(index + 1); Ok(checks[index])
                }, || { scanned.set(true); Ok(vec!["private row"]) });
                assert_eq!(scanned.get(), checks[0]);
                if checks == [true, true] { assert_eq!(result.unwrap(), vec!["private row"]); }
                else {
                    let error = result.unwrap_err();
                    assert_eq!(error.code, "stale_target");
                    assert!(!serde_json::to_string(&error.payload).unwrap().contains("private row"));
                }
            }
            let checks = Cell::new(0);
            let late = list_with_identity(|| {
                checks.set(checks.get() + 1);
                if checks.get() == 2 { Err(uia_error("timeout", "Late confirmation", "list")) } else { Ok(true) }
            }, || Ok(vec!["private row"])).unwrap_err();
            assert_eq!(late.code, "timeout");
            let scan_error = list_with_identity(|| Ok(true), || Err::<(), _>(ProviderError::unavailable("scan failed"))).unwrap_err();
            assert_eq!(scan_error.message, "scan failed");
        }

        #[test]
        fn uia_list_membership_requires_original_window_with_shared_limits() {
            use std::cell::Cell;
            let start = Instant::now();
            let deadline = start + Duration::from_millis(50);
            for parent_window in [1, 2] {
                let mut budget = TraversalBudget::new(deadline, || start);
                let visits = Cell::new(4);
                let matches = list_root_in_window(0, &mut budget, &visits, |node| Ok(*node == 1),
                    |node| Ok((*node == 0).then_some(parent_window))).unwrap();
                assert_eq!(matches, parent_window == 1);
                assert_eq!(visits.get(), 6);
            }
            let mut budget = TraversalBudget::new(deadline, || start);
            let visits = Cell::new(MAX_TRAVERSAL_NODES);
            let error = list_root_in_window(0, &mut budget, &visits, |_| panic!("exhausted comparison"),
                |_| panic!("exhausted navigation")).unwrap_err();
            assert_eq!(error.payload["truncationReason"], "node_limit");
            assert_eq!(visits.get(), MAX_TRAVERSAL_NODES);
            let now = Cell::new(start);
            let mut budget = TraversalBudget::new(deadline, || now.get());
            let error = list_root_in_window(0, &mut budget, &Cell::new(0), |_| { now.set(deadline); Ok(true) },
                |_| panic!("late navigation")).unwrap_err();
            assert_eq!(error.code, "timeout");
            let mut budget = TraversalBudget::new(deadline, || start);
            let error = list_root_in_window(0, &mut budget, &Cell::new(0), |_| Ok(false),
                |node| Ok(Some(*node + 1))).unwrap_err();
            assert_eq!(error.payload["truncationReason"], "depth_limit");
        }

        #[test]
        fn uia_list_descendant_walk_honors_remaining_node_budget() {
            let now = Instant::now();
            for remaining in [0, 1, 3] {
                let mut checked = Vec::new();
                let outcome = walk_breadth_first(0, UiaSearchScope::Descendants, 0,
                    TraversalBudget::new(now + Duration::from_secs(1), || now).with_node_limit(remaining),
                    |node, _| { checked.push(*node); Ok(false) },
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (n, WalkStep::NextSibling) => Some(n + 1),
                        _ => None,
                    }));
                assert_eq!(outcome.visited_nodes, remaining);
                assert_eq!(outcome.truncation_reason(), Some("node_limit"));
                assert_eq!(checked, (1..remaining).collect::<Vec<_>>());
            }
        }

        #[test]
        fn com_guard_supports_nested_initialization_safely() {
            let g1 = ComGuard::init().unwrap();
            let g2 = ComGuard::init().unwrap();
            drop(g2);
            drop(g1);
        }

        #[test]
        fn uia_control_flags_preserve_false_and_report_unknown_without_coercion() {
            for enabled in [true, false] {
                assert_eq!(strict_bool(VARIANT::from(enabled)), Some(enabled));
            }
            for value in [VARIANT::default(), VARIANT::from(0i32), VARIANT::from(1i32), VARIANT::from("false")] {
                assert_eq!(strict_bool(value), None);
            }
        }

        #[test]
        fn uia_list_preserves_complete_unicode_selectors_and_marks_only_longer_previews() {
            let mut row = JsonObject::new();
            let exact = "选择🦀 ".repeat(32);
            bounded_control_text(&mut row, "name", BSTR::from(exact.as_str()));
            bounded_control_text(&mut row, "automationId", BSTR::from(format!("{exact}x").as_str()));
            assert_eq!(row["name"], exact);
            assert_eq!(row["automationIdPreview"], exact);
            assert!(!row.contains_key("namePreview"));
            assert!(!row.contains_key("automationId"));
        }

        #[test]
        fn uia_read_search_failures_keep_only_typed_bounded_diagnostics() {
            let timing = json!({
                "budgetMs":50, "rootResolutionMs":2, "windowLookupMs":1,
                "elementFromHandleMs":null, "walkerInitializationMs":3, "traversalMs":45,
                "traversalDeadlineOperation":"GetRuntimeId", "elapsedMs":50,
                "budgetExpiredBeforeTraversal":false,
                "scope":"root_walker_and_traversal_excludes_com_initialization_and_target_readback"
            });
            let mut payload = json!({
                "visitedNodes":12, "maxDepthReached":3, "truncated":true, "searchComplete":false,
                "truncationReason":"timeout", "uiaFailureStage":"traversal",
                "targetResolved":false, "mismatchedSelector":"runtimeIdHash",
                "uiaSearchTiming":timing, "observationCompleted":true, "observationStatus":"not_found",
                "target":{"name":"synthetic-private-label"},
                "values":[{"text":"synthetic-private-value"}],
                "providerReadError":{"message":"synthetic-private-error"},
                "extra":"synthetic-private-extra"
            }).as_object().unwrap().clone();
            payload["uiaSearchTiming"]["extra"] = json!("synthetic-private-timing");
            let error = target_read_search_failure(ProviderError::new("timeout", "synthetic-private-message", payload));
            assert_eq!(error.code, "timeout");
            for (key, expected) in [
                ("visitedNodes",json!(12)), ("maxDepthReached",json!(3)), ("truncated",json!(true)),
                ("searchComplete",json!(false)), ("truncationReason",json!("timeout")),
                ("uiaFailureStage",json!("traversal")), ("targetResolved",json!(false)),
                ("mismatchedSelector",json!("runtimeIdHash")), ("observationCompleted",json!(false)),
            ] { assert_eq!(error.payload[key], expected, "{key}"); }
            assert_eq!(error.payload["uiaSearchTiming"], timing);
            assert!(!Value::Object(error.payload).to_string().contains("synthetic-private"));
            assert!(!error.message.contains("synthetic-private"));

            let malformed = json!({"visitedNodes":{"text":"synthetic-private"}, "truncated":"synthetic-private",
                "uiaFailureStage":"synthetic-private", "uiaSearchTiming":{"budgetMs":"synthetic-private",
                    "scope":"synthetic-private", "traversalDeadlineOperation":"synthetic-private"}});
            let error = target_read_search_failure(ProviderError::new("provider_unavailable", "Failure", malformed.as_object().unwrap().clone()));
            assert!(!error.payload.contains_key("uiaSearchTiming"));
            assert!(!Value::Object(error.payload).to_string().contains("synthetic-private"));
        }

        #[test]
        fn uia_read_values_are_opt_in_bounded_unicode_and_summary_safe() {
            let mut omitted = JsonObject::new();
            attach_read_value(&mut omitted, false, 10, || panic!("unrequested value sampled"));
            assert_eq!(omitted["valueObservation"], "not_requested");
            assert!(!omitted.contains_key("values"));
            for (value, max, expected, length, truncated) in [
                ("", 10, "", 0, false),
                ("A😀中文", 3, "A😀中", 4, true),
                ("A😀中文", 4, "A😀中文", 4, false),
                ("A😀中文", 0, "", 4, true),
            ] {
                let mut out = JsonObject::new();
                attach_read_value(&mut out, true, max, || Ok(allocate_set_value_bstr(value).unwrap()));
                assert_eq!(out["valueObservation"], "observed");
                assert_eq!(out["values"], json!([{"text":expected}]));
                assert_eq!(out["valueLength"], length);
                assert_eq!(out["valueTruncated"], truncated);
                let summary = crate::result::summarize_data(Some(&Value::Object(out)));
                assert_eq!(summary["valuesCount"], 1);
                assert!(!summary.contains_key("values"));
            }
        }

        #[test]
        fn uia_read_protected_unknown_and_unsupported_values_omit_body() {
            for (protection, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                let mut out = JsonObject::new();
                attach_read_value(&mut out, true, 10, || sample_value(protection, || panic!("protected getter called")));
                assert_eq!(out["valueObservation"], reason);
                assert!(!out.contains_key("values"));
            }
            let mut out = JsonObject::new();
            attach_read_value(&mut out, true, 10, || Err("unsupported_pattern"));
            assert_eq!(out["valueObservation"], "unsupported_pattern");
            assert!(!out.contains_key("values"));
        }

        #[test]
        fn uia_read_document_is_opt_in_bounded_and_summary_safe() {
            let mut out = JsonObject::new();
            attach_read_text(&mut out, false, 4, || panic!("unrequested document sampled"));
            assert_eq!(out["textObservation"], "not_requested");
            assert!(!out.contains_key("texts"));
            assert_eq!(out["textReturnedChars"], Value::Null);
            for (value, max, expected, truncated) in [
                ("", 4, "", false),
                ("A😀中文", 3, "A😀中", true),
                ("A😀中文", 4, "A😀中文", false),
                ("A😀中文", 5, "A😀中文", false),
                ("😀😀中\r\n文", 2, "😀😀", true),
            ] {
                let mut out = JsonObject::new();
                attach_read_text(&mut out, true, max, || sample_document(
                    Some(VARIANT::from(false)), max, |limit| {
                        assert_eq!(limit, ((max + 1) * 2) as i32);
                        // Simulate a provider honoring the finite UTF-16 request.
                        let units: Vec<u16> = value.encode_utf16().take(limit as usize).collect();
                        Ok(BSTR::from_wide(&units))
                    },
                ));
                assert_eq!(out["textObservation"], "observed");
                assert_eq!(out["texts"], json!([{"text":expected}]));
                assert_eq!(out["textReturnedChars"], expected.chars().count());
                assert_eq!(out["textTruncated"], truncated);
                assert!(!out.contains_key("textLength"));
                let summary = crate::result::summarize_data(Some(&Value::Object(out)));
                assert_eq!(summary["textsCount"], 1);
                assert!(!summary.contains_key("texts"));
            }
            assert_eq!(document_text_limit(16384), Ok(32770));
            assert_eq!(document_text_limit(usize::MAX), Err("read_failed"));
        }

        #[test]
        fn uia_read_document_requires_explicit_unprotected_state_and_omits_failures() {
            for (property, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                let mut out = JsonObject::new();
                attach_read_text(&mut out, true, 4, || sample_document(property, 4, |_| panic!("protected document getter")));
                assert_eq!(out["textObservation"], reason);
                assert!(!out.contains_key("texts"));
                assert_eq!(out["textTruncated"], Value::Null);
            }
            for reason in ["unsupported_pattern", "read_failed"] {
                let mut out = JsonObject::new();
                attach_read_text(&mut out, true, 4, || sample_document(
                    Some(VARIANT::from(false)), 4, |_| Err(reason)));
                assert_eq!(out["textObservation"], reason);
                assert!(!out.contains_key("texts"));
                assert_eq!(out["textReturnedChars"], Value::Null);
            }
        }

        fn document_page_fixture(value: &[u16], text_offset: usize, max_chars: usize) -> JsonObject {
            let mut out = JsonObject::new();
            attach_read_document_page(&mut out, true, text_offset, max_chars, || sample_document_page(
                Some(VARIANT::from(false)), text_offset, max_chars, |limit| {
                    assert_eq!(limit as usize, 2 * (text_offset + max_chars + 1));
                    Ok(BSTR::from_wide(&value[..value.len().min(limit as usize)]))
                }, || Some(VARIANT::from(false)),
            ));
            out
        }

        #[test]
        fn uia_document_pages_use_scalars_across_surrogates_combining_marks_and_eof() {
            let source = "A😀中e\u{301}👩\u{200d}💻文";
            let units: Vec<u16> = source.encode_utf16().collect();
            for offset in 0..=source.chars().count() + 2 {
                for max in [1, 2, 4, 16384] {
                    let expected: String = source.chars().skip(offset).take(max).collect();
                    let more = source.chars().skip(offset + max).next().is_some();
                    let out = document_page_fixture(&units, offset, max);
                    assert_eq!(out["textObservation"], "observed");
                    assert_eq!(out["texts"], json!([{"text":expected}]));
                    assert_eq!(out["textReturnedChars"], expected.chars().count());
                    assert_eq!(out["textOffset"], offset);
                    assert_eq!(out["textOffsetUnit"], "unicode_scalar");
                    assert_eq!(out["textConsistency"], "live_sequential_not_snapshot");
                    assert_eq!(out["textTruncated"], more);
                    assert_eq!(out["textNextOffset"], json!(more.then_some(offset + expected.chars().count())));
                    assert_eq!(out["textContinuationLimitReached"], false);
                    let summary = crate::result::summarize_data(Some(&Value::Object(out)));
                    assert!(!summary.contains_key("texts"));
                }
            }
            let invalid = [0xD800, b'A' as u16, 0xDC00, 0xD83D, 0xDE00];
            let out = document_page_fixture(&invalid, 1, 2);
            assert_eq!(out["texts"], json!([{"text":"A�"}]));
            assert_eq!(out["textNextOffset"], 3);
            let final_page = document_page_fixture(&invalid, 3, 1);
            assert_eq!(final_page["texts"], json!([{"text":"😀"}]));
            assert_eq!(final_page["textTruncated"], false);
            let empty = document_page_fixture(&[], 0, 1);
            assert_eq!(empty["texts"], json!([{"text":""}]));
            assert!(empty["textNextOffset"].is_null());
        }

        #[test]
        fn uia_document_pages_cap_continuation_without_claiming_end_of_document() {
            let units: Vec<u16> = "😀".repeat(MAX_DOCUMENT_TEXT_OFFSET + 3).encode_utf16().collect();
            let before_cap = document_page_fixture(&units, MAX_DOCUMENT_TEXT_OFFSET - 1, 1);
            assert_eq!(before_cap["textNextOffset"], MAX_DOCUMENT_TEXT_OFFSET);
            assert_eq!(before_cap["textContinuationLimitReached"], false);
            let at_cap = document_page_fixture(&units, MAX_DOCUMENT_TEXT_OFFSET, 1);
            assert_eq!(at_cap["texts"], json!([{"text":"😀"}]));
            assert_eq!(at_cap["textTruncated"], true);
            assert!(at_cap["textNextOffset"].is_null());
            assert_eq!(at_cap["textContinuationLimitReached"], true);
            let final_units = vec![b'A' as u16; MAX_DOCUMENT_TEXT_OFFSET + 1];
            let final_page = document_page_fixture(&final_units, MAX_DOCUMENT_TEXT_OFFSET, 1);
            assert_eq!(final_page["textTruncated"], false);
            assert_eq!(final_page["textContinuationLimitReached"], false);
            assert_eq!(document_page_limit(MAX_DOCUMENT_TEXT_OFFSET, 16384), Ok(163842));
            assert_eq!(document_page_limit(MAX_DOCUMENT_TEXT_OFFSET + 1, 1), Err("read_failed"));
            assert_eq!(document_page_limit(0, usize::MAX), Err("read_failed"));
            assert_eq!(document_page_limit(usize::MAX, 1), Err("read_failed"));
        }

        #[test]
        fn uia_document_pages_discard_contents_and_cursor_when_protection_or_read_fails() {
            for (after, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                let mut out = json!({"texts":[{"text":"old-content"}],"textNextOffset":10}).as_object().unwrap().clone();
                attach_read_document_page(&mut out, true, 1, 2, || sample_document_page(
                    Some(VARIANT::from(false)), 1, 2, |_| Ok(BSTR::from("A😀中文")), || after,
                ));
                assert_eq!(out["textObservation"], reason);
                assert!(!out.contains_key("texts"));
                for key in ["textNextOffset","textContinuationLimitReached","textReturnedChars","textTruncated"] {
                    assert!(out[key].is_null(), "{key}: {out:?}");
                }
            }
            for reason in ["read_failed", "unsupported_pattern"] {
                let mut out = JsonObject::new();
                attach_read_document_page(&mut out, true, 1, 2, || sample_document_page(
                    Some(VARIANT::from(false)), 1, 2, |_| Err(reason), || panic!("failed sample must not be published"),
                ));
                assert_eq!(out["textObservation"], reason);
                assert!(!out.contains_key("texts"));
                assert!(out["textNextOffset"].is_null());
            }
            assert!(sample_document_page(None, 1, 2, |_| panic!("protection gate bypassed"),
                || panic!("protection gate bypassed")).is_err());
            let mut out = JsonObject::new();
            attach_read_document_page(&mut out, false, 0, 2, || panic!("unrequested document sampled"));
            assert_eq!(out["textObservation"], "not_requested");
            assert!(out["textNextOffset"].is_null());
        }

        #[test]
        fn uia_document_pages_revalidate_identity_without_retaining_text_or_cursor() {
            for initial_match in [false, true] {
                let mut identities = [initial_match, false].into_iter();
                let error = read_with_identity(|| identities.next().unwrap(), || {
                    assert!(initial_match);
                    document_page_fixture(&"A😀中文".encode_utf16().collect::<Vec<_>>(), 1, 1)
                }).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(error.payload["uiaReadIdentityMatched"], false);
                for key in ["texts","textNextOffset","textContinuationLimitReached"] {
                    assert!(!error.payload.contains_key(key));
                }
            }
            let first = document_page_fixture(&"ABCDE".encode_utf16().collect::<Vec<_>>(), 0, 2);
            let later = document_page_fixture(&"XABCDE".encode_utf16().collect::<Vec<_>>(), 2, 2);
            assert_eq!(first["texts"], json!([{"text":"AB"}]));
            assert_eq!(later["texts"], json!([{"text":"BC"}]));
            assert_eq!(later["textConsistency"], "live_sequential_not_snapshot");
        }

        #[test]
        fn uia_document_pages_reject_invalid_offset_combinations_before_native_access() {
            for (include_text, selection, offset) in [(true, false, 65537), (true, false, usize::MAX),
                (false, false, 1), (true, true, 1)] {
                let error = uia_read_with_text_offset(&JsonObject::new(), false, include_text, selection, false, false, 4, 50, offset).unwrap_err();
                assert_eq!(error.code, "validation_failed");
                assert_eq!(error.payload["inputPath"], "$.textOffset");
                assert_eq!(error.payload["textReadAttempted"], false);
            }
        }

        fn selection_ranges_fixture(ranges: &[(i32, &str)], max_chars: usize) -> JsonObject {
            sample_selection_ranges(ranges.len() as i32, max_chars,
                |index| Ok(index as usize), |index| Ok(ranges[*index].0),
                |index, limit| {
                    let units: Vec<u16> = ranges[*index].1.encode_utf16().take(limit as usize).collect();
                    Ok(BSTR::from_wide(&units))
                }).unwrap()
        }

        #[test]
        fn uia_read_selection_is_opt_in_and_requires_explicit_unprotected_state() {
            let mut out = JsonObject::new();
            attach_read_selection_text(&mut out, false, |_| panic!("unrequested selection read"));
            assert_eq!(out["textScope"], "selection");
            assert_eq!(out["textObservation"], "not_requested");
            assert_eq!(out["textSelectionSupport"], Value::Null);
            assert!(!out.contains_key("texts"));
            for (protection, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                attach_read_selection_text(&mut out, true, |_| sample_selection(protection,
                    || panic!("protected selection provider entered")));
                assert_eq!(out["textObservation"], reason);
                assert!(!out.contains_key("texts"));
                assert_eq!(out["textReturnedChars"], Value::Null);
                assert_eq!(out["selectionRangeCount"], Value::Null);
            }
            assert!(sample_selection(Some(VARIANT::from(false)), || Ok(JsonObject::new())).is_ok());
        }

        #[test]
        fn uia_read_selection_support_is_strict_and_failures_keep_no_text() {
            for (support, name) in [(0, "none"), (1, "single"), (2, "multiple")] {
                assert_eq!(selection_text_support(support), Ok(name));
            }
            for invalid in [-1, 3, i32::MAX] {
                assert_eq!(selection_text_support(invalid), Err("read_failed"));
            }
            let mut out = json!({"texts":[{"text":"synthetic-old-selection"}]}).as_object().unwrap().clone();
            for reason in ["unsupported_pattern", "unsupported_selection", "read_failed"] {
                attach_read_selection_text(&mut out, true, |support| {
                    *support = Some("none");
                    Err(reason)
                });
                assert_eq!(out["textSelectionSupport"], "none");
                assert_eq!(out["textObservation"], reason);
                assert_eq!(out["textTruncated"], Value::Null);
                assert_eq!(out["textTruncationReason"], Value::Null);
                assert!(!Value::Object(out.clone()).to_string().contains("synthetic-old-selection"));
            }
        }

        #[test]
        fn uia_read_selection_distinguishes_no_ranges_caret_and_empty_text_range() {
            let empty = sample_selection_ranges::<()>(0, 4,
                |_| panic!("empty array accessed"), |_| panic!("empty array compared"),
                |_, _| panic!("empty array read")).unwrap();
            assert_eq!(empty["texts"], json!([]));
            assert_eq!(empty["selectionRangeCount"], 0);
            assert_eq!(empty["selectionRangesInspected"], 0);
            assert_eq!(empty["textReturnedChars"], 0);
            assert_eq!(empty["textTruncated"], false);
            let caret = sample_selection_ranges(1, 4, |_| Ok(()), |_| Ok(0),
                |_, _| panic!("caret text read")).unwrap();
            assert_eq!(caret["texts"], json!([]));
            assert_eq!(caret["selectionRangeCount"], 1);
            assert_eq!(caret["selectionCollapsedRanges"], 1);
            let empty_text = selection_ranges_fixture(&[(-1, "")], 4);
            assert_eq!(empty_text["texts"], json!([{"rangeIndex":0,"text":""}]));
            assert_eq!(empty_text["selectionCollapsedRanges"], 0);
            assert_eq!(empty_text["textReturnedChars"], 0);
        }

        #[test]
        fn uia_read_selection_shares_unicode_scalar_budget_across_ranges() {
            let out = selection_ranges_fixture(&[(-1, "A😀"), (0, "not-read"), (-1, "中文")], 3);
            assert_eq!(out["texts"], json!([
                {"rangeIndex":0,"text":"A😀"}, {"rangeIndex":2,"text":"中"}]));
            assert_eq!(out["textReturnedChars"], 3);
            assert_eq!(out["selectionRangesInspected"], 3);
            assert_eq!(out["selectionCollapsedRanges"], 1);
            assert_eq!(out["textTruncated"], true);
            assert_eq!(out["textTruncationReason"], "character_limit");
            let single = selection_ranges_fixture(&[(-1, "😀中文")], 1);
            assert_eq!(single["texts"], json!([{"rangeIndex":0,"text":"😀"}]));
            assert_eq!(single["textReturnedChars"], 1);
        }

        #[test]
        fn uia_read_selection_exact_budget_probes_remaining_empty_and_caret_ranges() {
            let limits = std::cell::RefCell::new(Vec::new());
            let values = ["A😀", "", "unused"];
            let out = sample_selection_ranges(3, 2, |index| Ok(index as usize),
                |index| Ok(if *index == 2 { 0 } else { -1 }), |index, limit| {
                    limits.borrow_mut().push((*index, limit));
                    Ok(BSTR::from(values[*index]))
                }).unwrap();
            assert_eq!(*limits.borrow(), vec![(0, 6), (1, 2)]);
            assert_eq!(out["textTruncated"], false);
            assert_eq!(out["textReturnedChars"], 2);
            assert_eq!(out["selectionRangesInspected"], 3);
            assert_eq!(out["selectionCollapsedRanges"], 1);
            let more = selection_ranges_fixture(&[(-1, "A😀"), (-1, "中")], 2);
            assert_eq!(more["texts"], json!([{"rangeIndex":0,"text":"A😀"}]));
            assert_eq!(more["textTruncated"], true);
            assert_eq!(more["textTruncationReason"], "character_limit");
        }

        #[test]
        fn uia_read_selection_inspects_at_most_sixteen_ranges_and_reports_coverage() {
            for count in [16, 17] {
                let out = sample_selection_ranges(count, 4, |index| {
                    assert!(index < 16);
                    Ok(())
                }, |_| Ok(0), |_, _| panic!("caret text read")).unwrap();
                assert_eq!(out["selectionRangesInspected"], 16);
                assert_eq!(out["selectionCollapsedRanges"], 16);
                assert_eq!(out["selectionRangeCount"], count);
                assert_eq!(out["textTruncated"], count > 16);
                assert_eq!(out["textTruncationReason"], if count > 16 { json!("range_limit") } else { Value::Null });
                assert_eq!(out["texts"], json!([]));
            }
            let ranges = vec![(-1, "too-long"); 17];
            let out = selection_ranges_fixture(&ranges, 1);
            assert_eq!(out["textTruncationReason"], "character_and_range_limit");
            assert_eq!(out["selectionRangesInspected"], 1);
            assert_eq!(out["textReturnedChars"], 1);
        }

        #[test]
        fn uia_read_selection_partial_failures_discard_all_prior_ranges() {
            for phase in ["element", "endpoints", "text", "reversed"] {
                let mut out = JsonObject::new();
                attach_read_selection_text(&mut out, true, |support| {
                    *support = Some("multiple");
                    sample_selection_ranges(2, 40,
                        |index| if index == 1 && phase == "element" { Err("read_failed") } else { Ok(index) },
                        |index| {
                            if *index == 1 && phase == "endpoints" { Err("read_failed") }
                            else { Ok(if *index == 1 && phase == "reversed" { 1 } else { -1 }) }
                        },
                        |index, _| if *index == 1 && phase == "text" { Err("read_failed") }
                            else { Ok(BSTR::from("synthetic-private-selection")) })
                });
                assert_eq!(out["textObservation"], "read_failed", "{phase}");
                assert_eq!(out["textReturnedChars"], Value::Null);
                assert_eq!(out["selectionRangesInspected"], Value::Null);
                assert!(!out.contains_key("texts"));
                assert!(!Value::Object(out).to_string().contains("synthetic-private-selection"));
            }
            assert!(sample_selection_ranges::<()>(-1, 4,
                |_| panic!("negative length accessed"), |_| panic!("negative length compared"),
                |_, _| panic!("negative length read")).is_err());
        }

        #[test]
        fn uia_read_selection_identity_loss_discards_text_and_range_metadata() {
            let mut matches = [true, false].into_iter();
            let error = read_with_identity(|| matches.next().unwrap(), || {
                let mut out = JsonObject::new();
                attach_read_selection_text(&mut out, true, |support| {
                    *support = Some("single");
                    Ok(selection_ranges_fixture(&[(-1, "synthetic-private-selection")], 40))
                });
                out.insert("textReadAttempted".into(), json!(true));
                out
            }).unwrap_err();
            assert_eq!(error.payload["textReadAttempted"], true);
            assert_eq!(error.payload["uiaReadIdentityMatched"], false);
            for field in ["texts", "selectionRangeCount", "selectionRangesInspected", "textSelectionSupport"] {
                assert!(!error.payload.contains_key(field));
            }
            assert!(!Value::Object(error.payload).to_string().contains("synthetic-private-selection"));
        }

        #[test]
        fn uia_read_selection_text_remains_an_object_array_outside_summaries() {
            let mut out = JsonObject::new();
            attach_read_selection_text(&mut out, true, |support| {
                *support = Some("multiple");
                Ok(selection_ranges_fixture(&[(-1, "synthetic-first-selection"), (-1, "synthetic-second-selection")], 80))
            });
            assert_eq!(out["textObservation"], "observed");
            let summary = crate::result::summarize_data(Some(&Value::Object(out)));
            assert_eq!(summary["textsCount"], 2);
            assert!(!summary.contains_key("texts"));
            let serialized = Value::Object(summary).to_string();
            assert!(!serialized.contains("synthetic-first-selection"));
            assert!(!serialized.contains("synthetic-second-selection"));
        }

        #[test]
        fn uia_read_range_value_is_opt_in_finite_partial_and_summary_safe() {
            let mut out = JsonObject::new();
            attach_read_range_value(&mut out, false, || panic!("unrequested numeric getter"));
            assert_eq!(out["rangeValueObservation"], "not_requested");
            assert!(!out.contains_key("rangeValues"));
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(0_i32),
                VARIANT::from(0_f32), VARIANT::from("0"), VARIANT::from(f64::NAN),
                VARIANT::from(f64::INFINITY), VARIANT::from(f64::NEG_INFINITY)] {
                assert_eq!(strict_range_number(&value), None);
            }
            for value in [0.0, -23.75, f64::MIN_POSITIVE, f64::MAX] {
                assert_eq!(strict_range_number(&VARIANT::from(value)), Some(value));
            }
            let sample = json!({"value":-23.75,"minimum":-40.0,"maximum":100.0,
                "smallChange":null,"largeChange":10.0,"isReadOnly":false}).as_object().unwrap().clone();
            attach_read_range_value(&mut out, true, || sample_range_value(Some(VARIANT::from(false)), || Ok(sample.clone())));
            assert_eq!(out["rangeValueObservation"], "observed");
            assert_eq!(out["rangeValues"], json!([sample]));
            let summary = crate::result::summarize_data(Some(&Value::Object(out)));
            assert_eq!(summary["rangeValuesCount"], 1);
            for field in ["rangeValues", "rangeValuesPreview", "value", "minimum", "maximum"] {
                assert!(!summary.contains_key(field));
            }
        }

        #[test]
        fn uia_read_range_value_protection_and_read_failures_never_expose_samples() {
            for (property, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                let mut out = JsonObject::new();
                attach_read_range_value(&mut out, true, || sample_range_value(property, || panic!("protected numeric getter")));
                assert_eq!(out["rangeValueObservation"], reason);
                assert!(!out.contains_key("rangeValues"));
            }
            for reason in ["unsupported_pattern", "read_failed"] {
                let mut out = JsonObject::new();
                attach_read_range_value(&mut out, true, || sample_range_value(Some(VARIANT::from(false)), || Err(reason)));
                assert_eq!(out["rangeValueObservation"], reason);
                assert!(!out.contains_key("rangeValues"));
            }
            assert_eq!(sample_range_value(Some(VARIANT::from(false)), || Ok(json!({"value":null,"isReadOnly":null}).as_object().unwrap().clone())), Err("read_failed"));
        }

        #[test]
        fn uia_read_scroll_is_opt_in_and_requires_explicit_unprotected_state() {
            let mut out = JsonObject::new();
            attach_read_scroll(&mut out, false, || panic!("unrequested scroll getter"));
            assert_eq!(out["scrollObservation"], "not_requested");
            assert!(!out.contains_key("scrollValues"));
            for (protection, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                attach_read_scroll(&mut out, true, || sample_scroll(protection,
                    || panic!("protected scroll provider entered")));
                assert_eq!(out["scrollObservation"], reason);
                assert!(!out.contains_key("scrollValues"));
            }
            attach_read_scroll(&mut out, true, || sample_scroll(Some(VARIANT::from(false)),
                || Err("unsupported_pattern")));
            assert_eq!(out["scrollObservation"], "unsupported_pattern");
            assert!(!out.contains_key("scrollValues"));
        }

        #[test]
        fn uia_read_scroll_requires_strict_finite_percentage_variants() {
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(0_i32),
                VARIANT::from(0_f32), VARIANT::from("0"), VARIANT::from(-1_f64),
                VARIANT::from(100.01_f64), VARIANT::from(f64::NAN),
                VARIANT::from(f64::INFINITY), VARIANT::from(f64::NEG_INFINITY)] {
                assert_eq!(scroll_percentage(Some(value)), None);
            }
            assert_eq!(scroll_percentage(None), None);
            for value in [0.0, 0.5, 72.25, 100.0] {
                assert_eq!(scroll_percentage(Some(VARIANT::from(value))), Some(value));
            }
            for value in [VARIANT::from(1_i32), VARIANT::from(1_f64), VARIANT::from("true")] {
                let mut value = Some(value);
                let result = sample_scroll_properties(|property| {
                    if property == UIA_ScrollHorizontallyScrollablePropertyId { value.take() } else { None }
                });
                assert_eq!(result, Err("read_failed"));
            }
        }

        #[test]
        fn uia_read_scroll_samples_both_axes_and_derives_only_known_scrollable_boundaries() {
            let mut reads = Vec::new();
            let sample = sample_scroll_properties(|property| {
                reads.push(property.0);
                Some(if property == UIA_ScrollHorizontallyScrollablePropertyId
                    || property == UIA_ScrollVerticallyScrollablePropertyId { VARIANT::from(true) }
                else if property == UIA_ScrollHorizontalScrollPercentPropertyId { VARIANT::from(0_f64) }
                else if property == UIA_ScrollVerticalScrollPercentPropertyId { VARIANT::from(100_f64) }
                else if property == UIA_ScrollHorizontalViewSizePropertyId { VARIANT::from(25.5_f64) }
                else { VARIANT::from(60_f64) })
            }).unwrap();
            assert_eq!(reads.len(), 6);
            reads.sort_unstable();
            reads.dedup();
            assert_eq!(reads.len(), 6);
            assert_eq!(sample["horizontalPercent"], 0.0);
            assert_eq!(sample["verticalPercent"], 100.0);
            assert_eq!(sample["horizontalViewSize"], 25.5);
            assert_eq!(sample["verticalViewSize"], 60.0);
            assert_eq!(sample["horizontalAtStart"], true);
            assert_eq!(sample["horizontalAtEnd"], false);
            assert_eq!(sample["verticalAtStart"], false);
            assert_eq!(sample["verticalAtEnd"], true);
            let middle = sample_scroll_properties(|property| {
                Some(if property == UIA_ScrollHorizontallyScrollablePropertyId
                    || property == UIA_ScrollVerticallyScrollablePropertyId { VARIANT::from(true) }
                    else { VARIANT::from(23.75_f64) })
            }).unwrap();
            for field in ["horizontalAtStart", "horizontalAtEnd", "verticalAtStart", "verticalAtEnd"] {
                assert_eq!(middle[field], false);
            }
            for scrollable in [None, Some(false)] {
                let sample = sample_scroll_properties(|property| {
                    if property == UIA_ScrollHorizontallyScrollablePropertyId
                        || property == UIA_ScrollVerticallyScrollablePropertyId { scrollable.map(VARIANT::from) }
                    else { Some(VARIANT::from(0_f64)) }
                }).unwrap();
                for field in ["horizontalAtStart", "horizontalAtEnd", "verticalAtStart", "verticalAtEnd"] {
                    assert_eq!(sample[field], Value::Null);
                }
            }
        }

        #[test]
        fn uia_read_scroll_partial_failures_remain_null_and_no_scroll_is_not_an_endpoint() {
            let sample = sample_scroll_properties(|property| {
                if property == UIA_ScrollHorizontallyScrollablePropertyId { Some(VARIANT::from(false)) }
                else if property == UIA_ScrollVerticallyScrollablePropertyId { Some(VARIANT::from(true)) }
                else if property == UIA_ScrollHorizontalScrollPercentPropertyId { Some(VARIANT::from(-1_f64)) }
                else if property == UIA_ScrollVerticalViewSizePropertyId { Some(VARIANT::from(32.5_f64)) }
                else { None }
            }).unwrap();
            assert_eq!(sample["horizontalScrollable"], false);
            assert_eq!(sample["verticalScrollable"], true);
            assert_eq!(sample["horizontalPercent"], Value::Null);
            assert_eq!(sample["verticalPercent"], Value::Null);
            assert_eq!(sample["horizontalViewSize"], Value::Null);
            assert_eq!(sample["verticalViewSize"], 32.5);
            for field in ["horizontalAtStart", "horizontalAtEnd", "verticalAtStart", "verticalAtEnd"] {
                assert_eq!(sample[field], Value::Null);
            }
            assert_eq!(sample_scroll_properties(|_| None), Err("read_failed"));
            assert_eq!(sample_scroll_properties(|_| Some(VARIANT::from(-1_f64))), Err("read_failed"));
            let known_false = sample_scroll_properties(|property| {
                if property == UIA_ScrollHorizontallyScrollablePropertyId { Some(VARIANT::from(false)) } else { None }
            }).unwrap();
            assert_eq!(known_false["horizontalScrollable"], false);
            assert_eq!(known_false["horizontalAtStart"], Value::Null);
        }

        #[test]
        fn uia_read_scroll_samples_stay_in_object_arrays_outside_summaries() {
            let mut out = JsonObject::new();
            attach_read_scroll(&mut out, true, || sample_scroll(Some(VARIANT::from(false)), || {
                sample_scroll_properties(|property| {
                    if property == UIA_ScrollVerticalScrollPercentPropertyId { Some(VARIANT::from(37.625_f64)) }
                    else { None }
                })
            }));
            assert_eq!(out["scrollObservation"], "observed");
            assert_eq!(out["scrollValues"][0]["verticalPercent"], 37.625);
            let summary = crate::result::summarize_data(Some(&Value::Object(out)));
            assert_eq!(summary["scrollValuesCount"], 1);
            assert!(!summary.contains_key("scrollValues"));
            assert!(!Value::Object(summary).to_string().contains("37.625"));
        }

        #[test]
        fn uia_read_scroll_identity_loss_discards_samples_and_retains_attempt_flag() {
            let error = read_with_identity(|| false, || panic!("unbound scroll read")).unwrap_err();
            assert_eq!(error.payload["scrollReadAttempted"], false);
            let mut matches = [true, false].into_iter();
            let error = read_with_identity(|| matches.next().unwrap(), || {
                let mut out = JsonObject::new();
                attach_read_scroll(&mut out, true, || sample_scroll_properties(|property| {
                    if property == UIA_ScrollVerticalScrollPercentPropertyId { Some(VARIANT::from(37.625_f64)) }
                    else { None }
                }));
                out.insert("scrollReadAttempted".into(), json!(true));
                out
            }).unwrap_err();
            assert_eq!(error.payload["uiaReadIdentityMatched"], false);
            assert_eq!(error.payload["scrollReadAttempted"], true);
            for field in ["scrollValues", "scrollObservation", "verticalPercent", "verticalAtEnd"] {
                assert!(!error.payload.contains_key(field));
            }
            assert!(!Value::Object(error.payload).to_string().contains("37.625"));
        }

        #[test]
        fn uia_read_identity_loss_discards_samples_and_skips_unbound_reads() {
            let error = read_with_identity(|| false, || panic!("unbound target read")).unwrap_err();
            assert_eq!(error.code, "stale_target");
            let mut matches = [true, false].into_iter();
            let error = read_with_identity(|| matches.next().unwrap(), || {
                json!({"values":[{"text":"synthetic-secret-value"}], "texts":[{"text":"synthetic-document"}],
                    "textReadAttempted":true, "rangeValueReadAttempted":true,
                    "rangeValues":[{"value":-23.75}], "isSelected":true, "expansionState":"expanded"}).as_object().unwrap().clone()
            }).unwrap_err();
            assert_eq!(error.code, "stale_target");
            assert_eq!(error.payload["uiaReadIdentityMatched"], false);
            assert_eq!(error.payload["textReadAttempted"], true);
            assert_eq!(error.payload["rangeValueReadAttempted"], true);
            assert!(!error.payload.contains_key("rangeValues"));
            assert!(!error.payload.contains_key("expansionState"));
            assert!(!Value::Object(error.payload.clone()).to_string().contains("-23.75"));
            assert!(!Value::Object(error.payload.clone()).to_string().contains("synthetic-document"));
            assert!(!Value::Object(error.payload).to_string().contains("synthetic-secret-value"));
            let read = read_with_identity(|| true, || json!({"isSelected":null}).as_object().unwrap().clone()).unwrap();
            assert_eq!(read["isSelected"], Value::Null);
            assert_eq!(read["uiaReadIdentityMatched"], true);
        }

        #[test]
        fn value_sampling_requires_explicit_unprotected_state_and_non_null_value() {
            for (property, reason) in [
                (None, "protection_unknown"),
                (Some(VARIANT::from(0_i32)), "protection_unknown"),
                (Some(VARIANT::from(true)), "protected_control"),
            ] {
                let sample = sample_value(property, || panic!("protected value read"));
                assert_eq!(sample.unwrap_err(), reason);
            }
            let read = |value| sample_value(Some(VARIANT::from(false)), || value);
            assert_eq!(read(None).unwrap_err(), "read_failed");
            assert_eq!(read(Some(BSTR::new())).unwrap_err(), "missing_value");
            assert!(read(Some(allocate_set_value_bstr("").unwrap())).unwrap().is_empty());
        }

        #[test]
        fn value_readback_separates_ack_change_and_exact_match_without_text() {
            let sample = |s| Ok(allocate_set_value_bstr(s).unwrap());
            for (before, after, expected, ack, change, matched, verified) in [
                (sample("initial"), sample("🦀中文"), "🦀中文", true, json!(true), json!(true), true),
                (sample("initial"), sample("initial"), "initial", true, json!(false), json!(true), true),
                (sample("initial"), sample(""), "", true, json!(true), json!(true), true),
                (sample("initial"), sample("e\u{301}"), "é", true, json!(true), json!(false), false),
                (sample("initial"), Err("missing_value"), "", true, Value::Null, Value::Null, false),
                (Err("read_failed"), sample("initial"), "initial", true, Value::Null, json!(true), true),
                (sample("initial"), sample(""), "", false, json!(true), json!(true), false),
            ] {
                let mut out = JsonObject::new();
                attach_value_readback(&mut out, &before, &after, &allocate_set_value_bstr(expected).unwrap(), ack);
                assert_eq!(out["valueChangeObserved"], change);
                assert_eq!(out["expectedValueObserved"], matched);
                assert_eq!(out["valueVerified"], json!(verified));
                let receipt = Value::Object(out).to_string();
                assert!(!receipt.contains("initial") && !receipt.contains("🦀中文"));
            }
        }

        #[test]
        fn set_value_allocates_non_null_empty_bstr_and_preserves_unicode() {
            let empty = allocate_set_value_bstr("").unwrap();
            let raw = empty.into_raw();
            assert!(!raw.is_null());
            let empty = unsafe { BSTR::from_raw(raw) };
            assert!(empty.is_empty());
            assert_eq!(empty.to_string(), "");
            let unicode = allocate_set_value_bstr("Owned value 中文").unwrap();
            assert_eq!(unicode.to_string(), "Owned value 中文");
        }

        #[test]
        fn uia_query_index_preserves_integral_json_numbers_and_defaults_only_when_absent() {
            let absent = json!({"name":"Index fixture"});
            assert_eq!(UiaQuery::from_object(absent.as_object().unwrap()).unwrap().index, 0);
            for (value, expected) in [
                (json!(0), 0), (json!(0.0), 0),
                (json!(1), 1), (json!(1.0), 1),
                (json!(1999), 1999), (json!(1999.0), 1999),
                (json!(usize::MAX), usize::MAX),
            ] {
                let source = json!({"name":"Index fixture","index":value});
                assert_eq!(
                    UiaQuery::from_object(source.as_object().unwrap()).unwrap().index,
                    expected, "{value}",
                );
            }
        }

        #[test]
        fn uia_query_index_rejects_invalid_explicit_values_before_native_search() {
            for (value, value_type) in [
                (Value::Null, "null"), (json!(true), "boolean"), (json!("1"), "string"),
                (json!([]), "array"), (json!([1]), "array"), (json!({}), "object"),
                (json!(-1), "number"), (json!(-1.0), "number"), (json!(0.5), "number"),
                (json!(2.0_f64.powi(usize::BITS as i32)), "number"),
            ] {
                let query = json!({
                    "name":"Index fixture","windowHandleHash":"unresolved-index-fixture",
                    "index":value,
                });
                let error = uia_find(query.as_object().unwrap(), 50).unwrap_err();
                assert_eq!(error.code, "validation_failed", "{value}: {error:?}");
                assert_eq!(error.payload["inputPath"], json!("$.query.index"));
                assert_eq!(error.payload["requestedIndex"], value);
                assert_eq!(error.payload["requestedIndexType"], json!(value_type));
                for key in [
                    "uiaInitializationAttempted", "uiaSearchAttempted", "targetResolved",
                    "searchComplete", "observationCompleted", "captureAttempted",
                    "captureProduced", "dispatched", "verified",
                    "minimizedWakeAttempted", "minimizedWakeApplied",
                ] {
                    assert_eq!(error.payload[key], json!(false), "{value}/{key}");
                }
                assert_eq!(error.payload["visitedNodes"], json!(0));
                assert_eq!(error.payload["observationStatus"], json!("unavailable"));
                assert_eq!(error.payload.get("visualChangeObserved"), Some(&Value::Null));
                assert!(error.payload.contains_key("foregroundPreserved"));
                assert!(error.payload.contains_key("cursorPreserved"));
            }
        }

        #[test]
        fn scroll_readback_distinguishes_direction_boundaries_partial_dispatch_and_missing_data() {
            for (dir, a, b, completed, changed, expected, verified) in [
                ("up", 50., 0., true, true, true, true),
                ("down", 0., 100., true, true, true, true),
                ("right", 0., 50., false, true, true, false),
                ("left", 0., 20., true, true, false, false),
                ("down", 100., 100., true, false, false, false),
            ] {
                let mut out = JsonObject::new();
                attach_scroll_readback(&mut out, dir, Some(a), Some(b), completed);
                assert_eq!(out["scrollChangeObserved"], json!(changed));
                assert_eq!(out["expectedScrollDirectionObserved"], json!(expected));
                assert_eq!(out["scrollDirectionVerified"], json!(verified));
            }
            for invalid in [None, Some(-1.), Some(100.01), Some(f64::NAN), Some(f64::INFINITY)] {
                let mut out = JsonObject::new();
                attach_scroll_readback(&mut out, "up", Some(30.), invalid, true);
                assert_eq!(out["scrollPercentAfter"], Value::Null);
                assert_eq!(out["scrollChangeObserved"], Value::Null);
                assert_eq!(out["expectedScrollDirectionObserved"], Value::Null);
                assert_eq!(out["scrollDirectionVerified"], json!(false));
            }
        }

        #[test]
        fn scroll_item_readback_distinguishes_visible_offscreen_unknown_and_unacknowledged() {
            for (before, after, acknowledged, changed, in_view, verified) in [
                (Some(true), Some(false), true, Some(true), Some(true), true),
                (Some(false), Some(false), true, Some(false), Some(true), true),
                (Some(false), Some(true), true, Some(true), Some(false), false),
                (Some(true), Some(true), true, Some(false), Some(false), false),
                (None, Some(false), true, None, Some(true), true),
                (Some(true), None, true, None, None, false),
                (None, None, true, None, None, false),
                (Some(true), Some(false), false, Some(true), Some(true), false),
            ] {
                let mut out = JsonObject::new();
                attach_scroll_item_readback(&mut out, before, after, acknowledged);
                assert_eq!(out["scrollIntoViewAcknowledged"], json!(acknowledged));
                assert_eq!(out["offscreenBefore"], json!(before));
                assert_eq!(out["offscreenAfter"], json!(after));
                assert_eq!(out["visibilityChangeObserved"], json!(changed));
                assert_eq!(out["targetInViewObserved"], json!(in_view));
                assert_eq!(out["scrollIntoViewVerified"], json!(verified));
            }
        }

        #[test]
        fn scroll_item_failed_dispatch_keeps_readback_without_claiming_verification() {
            let mut samples = [Some(true), Some(false)].into_iter();
            let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_scroll_item_readback", |dispatch| {
                scroll_item_with_identity(dispatch, || true, || samples.next().unwrap(), || {
                    Err(uia_error("intrusive_fallback_required", "Synthetic unconfirmed dispatch.", "scrollIntoView"))
                })
            }).unwrap_err();
            assert_eq!(error.code, "intrusive_fallback_required");
            let out = error.payload;
            assert_eq!(out["dispatched"], Value::Null);
            assert_eq!(out["dispatchPrimitiveAttempts"], 1);
            assert_eq!(out["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(out["lastDispatchPrimitive"], "ScrollItemPattern.ScrollIntoView");
            assert_eq!(out["scrollIntoViewAcknowledged"], false);
            assert_eq!(out["offscreenBefore"], true);
            assert_eq!(out["offscreenAfter"], false);
            assert_eq!(out["targetInViewObserved"], true);
            assert_eq!(out["scrollIntoViewVerified"], false);
            assert_eq!(out["verified"], false);
            assert_eq!(out["verificationMethod"], "uia_scroll_item_readback");
        }

        #[test]
        fn scroll_item_identity_loss_blocks_dispatch_or_revokes_visibility_readback() {
            for states in [[false, false, false], [true, false, false], [true, true, false]] {
                let mut checks = states.into_iter();
                let dispatched = std::cell::Cell::new(false);
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_scroll_item_readback", |dispatch| {
                    scroll_item_with_identity(dispatch, || checks.next().unwrap(), || Some(false), || {
                        dispatched.set(true);
                        Ok(())
                    })
                }).unwrap_err();
                assert_eq!(error.code, "stale_target");
                let out = error.payload;
                assert_eq!(dispatched.get(), states[0] && states[1]);
                assert_eq!(out["scrollIntoViewAcknowledged"], dispatched.get());
                assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(dispatched.get()));
                assert_eq!(out["dispatchPrimitiveAcknowledgements"], usize::from(dispatched.get()));
                for field in ["offscreenBefore", "offscreenAfter", "visibilityChangeObserved", "targetInViewObserved"] {
                    assert_eq!(out[field], Value::Null, "{field}");
                }
                assert_eq!(out["targetIdentityMatched"], false);
                assert_eq!(out["targetResolved"], false);
                assert_eq!(out["scrollIntoViewVerified"], false);
                assert_eq!(out["verified"], false);
            }
        }

        #[test]
        fn range_value_write_validation_requires_finite_writable_ordered_bounds() {
            for value in [-40.0, -23.75, 0.0, 100.0] {
                assert!(validate_range_value_write(value, Some(false), Some(-40.0), Some(100.0)).is_ok());
            }
            for (value, read_only, minimum, maximum, code) in [
                (f64::NAN, Some(false), Some(-40.0), Some(100.0), "validation_failed"),
                (f64::INFINITY, Some(false), Some(-40.0), Some(100.0), "validation_failed"),
                (f64::NEG_INFINITY, Some(false), Some(-40.0), Some(100.0), "validation_failed"),
                (-40.5, Some(false), Some(-40.0), Some(100.0), "validation_failed"),
                (100.5, Some(false), Some(-40.0), Some(100.0), "validation_failed"),
                (-23.75, Some(true), Some(-40.0), Some(100.0), "unsupported_target"),
                (-23.75, None, Some(-40.0), Some(100.0), "provider_unavailable"),
                (-23.75, Some(false), None, Some(100.0), "provider_unavailable"),
                (-23.75, Some(false), Some(-40.0), None, "provider_unavailable"),
                (-23.75, Some(false), Some(f64::NAN), Some(100.0), "provider_unavailable"),
                (-23.75, Some(false), Some(-40.0), Some(f64::INFINITY), "provider_unavailable"),
                (-23.75, Some(false), Some(100.0), Some(-40.0), "provider_unavailable"),
            ] {
                let error = validate_range_value_write(value, read_only, minimum, maximum).unwrap_err();
                assert_eq!(error.code, code);
                for text in [error.message, Value::Object(error.payload).to_string()] {
                    assert!(!text.contains("-23.75"));
                    assert!(!text.contains("-40"));
                    assert!(!text.contains("100"));
                }
            }
            assert!(validate_range_value_write(0.0, Some(false), Some(0.0), Some(0.0)).is_ok());
        }

        #[test]
        fn automation_client_disables_implicit_focus_before_use() {
            let _com = ComGuard::init().unwrap();
            let automation = create_automation().unwrap();
            let configured: IUIAutomation2 = automation.cast().unwrap();
            assert!(!unsafe { configured.AutoSetFocus() }.unwrap().as_bool());
        }

        #[test]
        fn scroll_percent_write_rejects_invalid_axes_and_requires_scoped_identity() {
            for requested in [(None, None), (Some(-0.01), None), (None, Some(100.01)),
                (Some(f64::NAN), None), (None, Some(f64::INFINITY)), (Some(f64::NEG_INFINITY), None)] {
                let error = uia_set_scroll_percent(&JsonObject::new(), requested.0, requested.1, 50).unwrap_err();
                assert_eq!(error.code, "validation_failed");
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["scrollPercentSetAcknowledged"], false);
                assert_eq!(error.payload["scrollPercentMatched"], Value::Null);
            }
            for requested in [(Some(0.0), None), (None, Some(100.0)), (Some(23.75), Some(52.5))] {
                assert!(validate_scroll_percent_input(requested.0, requested.1).is_ok());
                for target in [json!({}), json!({"windowHandleHash":"fixture"})] {
                    let error = uia_set_scroll_percent(target.as_object().unwrap(), requested.0, requested.1, 50).unwrap_err();
                    assert_eq!(error.code, "unsupported_target");
                    assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(error.payload["scrollPercentVerified"], false);
                }
            }
        }

        #[test]
        fn scroll_percent_write_preflight_requires_strict_unprotected_scrollable_axes() {
            for protection in [None, Some(VARIANT::from(true)), Some(VARIANT::from(0i32))] {
                let error = prepare_scroll_percent_write(protection, (Some(23.75), None), |_| panic!("protected axis getter")).unwrap_err();
                assert!(matches!(error.code.as_str(), "unsupported_target" | "provider_unavailable"));
            }
            for (scrollable, percent, code) in [
                (None, Some(VARIANT::from(52.5f64)), "provider_unavailable"),
                (Some(VARIANT::from(false)), Some(VARIANT::from(52.5f64)), "unsupported_target"),
                (Some(VARIANT::from(1i32)), Some(VARIANT::from(52.5f64)), "provider_unavailable"),
                (Some(VARIANT::from(true)), None, "provider_unavailable"),
                (Some(VARIANT::from(true)), Some(VARIANT::from(-1.0f64)), "provider_unavailable"),
                (Some(VARIANT::from(true)), Some(VARIANT::from(101.0f64)), "provider_unavailable"),
                (Some(VARIANT::from(true)), Some(VARIANT::from(f64::NAN)), "provider_unavailable"),
                (Some(VARIANT::from(true)), Some(VARIANT::from(52i32)), "provider_unavailable"),
            ] {
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
                    set_scroll_percent_with_identity(dispatch, (None, Some(23.75)), || true, || {
                        prepare_scroll_percent_write(Some(VARIANT::from(false)), (None, Some(23.75)), |property| {
                            if property == UIA_ScrollVerticallyScrollablePropertyId { scrollable.clone() }
                            else { assert_eq!(property, UIA_ScrollVerticalScrollPercentPropertyId); percent.clone() }
                        })
                    }, || panic!("blocked readback"), || panic!("blocked setter"))
                }).unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert!(!Value::Object(error.payload).to_string().contains("52.5"));
            }
            let sample = prepare_scroll_percent_write(Some(VARIANT::from(false)), (Some(23.75), None), |property| {
                if property == UIA_ScrollHorizontallyScrollablePropertyId { Some(VARIANT::from(true)) }
                else { assert_eq!(property, UIA_ScrollHorizontalScrollPercentPropertyId); Some(VARIANT::from(0.0f64)) }
            }).unwrap();
            assert_eq!(sample, (Some(0.0), None));
        }

        #[test]
        fn scroll_percent_write_single_dual_axis_exact_readback_and_no_op_are_sample_free() {
            for (requested, before, after, no_op, matched) in [
                ((Some(23.75), None), (Some(0.0), None), (Some(23.75), Some(99.0)), false, Some(true)),
                ((None, Some(100.0)), (None, Some(0.0)), (Some(99.0), Some(100.0)), false, Some(true)),
                ((Some(23.75), Some(52.5)), (Some(0.0), Some(100.0)), (Some(23.75), Some(52.5)), false, Some(true)),
                ((Some(23.75), Some(52.5)), (Some(0.0), Some(100.0)), (Some(23.75), Some(52.0)), false, Some(false)),
                ((Some(23.75), None), (Some(23.75), None), (Some(23.75), None), true, Some(true)),
                ((Some(23.75), None), (Some(23.75), None), (Some(52.5), None), true, Some(false)),
                ((Some(23.75), None), (Some(0.0), None), (None, None), false, None),
            ] {
                let calls = std::cell::Cell::new(0);
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
                    set_scroll_percent_with_identity(dispatch, requested, || true, || Ok(before), || after, || {
                        calls.set(calls.get()+1); Ok(())
                    })
                }).unwrap();
                assert_eq!(calls.get(), usize::from(!no_op));
                assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(!no_op));
                assert_eq!(out["scrollPercentSetAcknowledged"], !no_op);
                assert_eq!(out["scrollPercentMatched"], json!(matched));
                assert_eq!(out["scrollPercentVerified"], !no_op && matched == Some(true));
                assert_eq!(out["scrollPercentAlreadyMatched"], no_op && matched == Some(true));
                assert_eq!(out["verified"], false);
                assert_eq!(out["fallbackAttempted"], false);
                if requested.0.is_none() { assert_eq!(out["horizontalScrollPercentMatched"], Value::Null); }
                if requested.1.is_none() { assert_eq!(out["verticalScrollPercentMatched"], Value::Null); }
                let serialized = Value::Object(out).to_string();
                assert!(!serialized.contains("23.75"));
                assert!(!serialized.contains("52.5"));
            }
        }

        #[test]
        fn scroll_percent_write_identity_loss_revokes_samples_and_failed_setter_never_verifies() {
            for states in [[false, false, false], [true, false, false], [true, true, false]] {
                let mut checks = states.into_iter();
                let calls = std::cell::Cell::new(0);
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
                    set_scroll_percent_with_identity(dispatch, (Some(23.75), None), || checks.next().unwrap(),
                        || Ok((Some(0.0), None)), || (Some(23.75), None), || { calls.set(calls.get()+1); Ok(()) })
                }).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(calls.get(), usize::from(states[0] && states[1]));
                assert_eq!(error.payload["scrollPercentMatched"], Value::Null);
                assert_eq!(error.payload["scrollPercentChangeObserved"], Value::Null);
                assert_eq!(error.payload["scrollPercentAlreadyMatched"], false);
                assert_eq!(error.payload["scrollPercentVerified"], false);
                assert_eq!(error.payload["targetIdentityMatched"], false);
            }
            let mut checks = [true, true, false].into_iter();
            let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
                set_scroll_percent_with_identity(dispatch, (Some(23.75), None), || checks.next().unwrap(),
                    || Ok((Some(23.75), None)), || (Some(23.75), None), || panic!("matched precheck must not write"))
            }).unwrap_err();
            assert_eq!(error.code, "stale_target");
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            assert_eq!(error.payload["scrollPercentAlreadyMatched"], false);
            assert_eq!(error.payload["scrollPercentMatched"], Value::Null);
            assert_eq!(error.payload["scrollPercentChangeObserved"], Value::Null);
            let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_set_scroll_percent_readback", |dispatch| {
                set_scroll_percent_with_identity(dispatch, (Some(23.75), None), || true, || Ok((Some(0.0), None)),
                    || (Some(23.75), None), || Err(uia_error("provider_unavailable", "Setter acknowledgement unavailable.", "setScrollPercent")))
            }).unwrap_err();
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 1);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(error.payload["dispatched"], Value::Null);
            assert_eq!(error.payload["scrollPercentSetAcknowledged"], false);
            assert_eq!(error.payload["scrollPercentMatched"], true);
            assert_eq!(error.payload["scrollPercentVerified"], false);
            assert_eq!(error.payload["verified"], false);
        }

        #[test]
        fn range_value_write_protection_blocks_getters_and_preflight_blocks_setter() {
            for property in [None, Some(VARIANT::from(true)), Some(VARIANT::from(0i32))] {
                let error = prepare_range_value_write(property, || panic!("protected range getter")).unwrap_err();
                assert!(matches!(error.code.as_str(), "unsupported_target" | "provider_unavailable"));
            }
            for read_only in [None, Some(true)] {
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_range_value_readback", |dispatch| {
                    set_range_value_with_identity(dispatch, -23.75, || true, || {
                        prepare_range_value_write(Some(VARIANT::from(false)), || {
                            validate_range_value_write(-23.75, read_only, Some(-40.0), Some(100.0))?;
                            panic!("blocked range getter")
                        })
                    }, || panic!("blocked range readback"), || panic!("blocked range setter"))
                }).unwrap_err();
                assert_eq!(error.payload["dispatched"], false);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            }
        }

        #[test]
        fn range_value_write_readback_is_exact_acknowledged_and_numeric_sample_free() {
            for (before, after, acknowledged, changed, matched, verified) in [
                (Ok(-23.75), Ok(42.5), true, Some(true), Some(true), true),
                (Ok(42.5), Ok(42.5), true, Some(false), Some(true), true),
                (Ok(-23.75), Ok(42.0), true, Some(true), Some(false), false),
                (Ok(-23.75), Ok(42.5), false, Some(true), Some(true), false),
                (Err("read_failed"), Ok(42.5), true, None, Some(true), true),
                (Ok(-23.75), Err("read_failed"), true, None, None, false),
                (Ok(-23.75), Err("protection_unknown"), true, None, None, false),
                (Ok(-23.75), Ok(f64::NAN), true, None, None, false),
            ] {
                let mut out = JsonObject::new();
                attach_range_value_readback(&mut out, &before, &after, 42.5, acknowledged);
                assert_eq!(out["rangeValueSetAcknowledged"], acknowledged);
                assert_eq!(out["rangeValueChangeObserved"], json!(changed));
                assert_eq!(out["expectedRangeValueObserved"], json!(matched));
                assert_eq!(out["rangeValueVerified"], verified);
                assert!(!Value::Object(out.clone()).to_string().contains("-23.75"));
                assert!(!Value::Object(out).to_string().contains("42.5"));
            }
            for value in [None, Some(f64::NAN), Some(f64::INFINITY), Some(f64::NEG_INFINITY)] {
                assert_eq!(range_value_number(value), Err("read_failed"));
            }
            assert_eq!(range_value_number(Some(-23.75)), Ok(-23.75));
        }

        #[test]
        fn range_value_write_identity_loss_blocks_dispatch_or_revokes_comparison() {
            for states in [[false, false, false], [true, false, false], [true, true, false]] {
                let mut checks = states.into_iter();
                let dispatched = std::cell::Cell::new(false);
                let prepared = std::cell::Cell::new(false);
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_range_value_readback", |dispatch| {
                    set_range_value_with_identity(dispatch, 42.5, || checks.next().unwrap(), || {
                        prepared.set(true);
                        Ok(Ok(-23.75))
                    }, || Ok(42.5), || {
                        dispatched.set(true);
                        Ok(())
                    })
                }).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(prepared.get(), states[0]);
                assert_eq!(dispatched.get(), states[0] && states[1]);
                let out = error.payload;
                assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(dispatched.get()));
                assert_eq!(out["dispatchPrimitiveAcknowledgements"], usize::from(dispatched.get()));
                assert_eq!(out["rangeValueSetAcknowledged"], dispatched.get());
                assert_eq!(out["rangeValueReadBefore"], "identity_unmatched");
                assert_eq!(out["rangeValueReadAfter"], "identity_unmatched");
                assert_eq!(out["rangeValueChangeObserved"], Value::Null);
                assert_eq!(out["expectedRangeValueObserved"], Value::Null);
                assert_eq!(out["targetIdentityMatched"], false);
                assert_eq!(out["targetResolved"], false);
                assert_eq!(out["rangeValueVerified"], false);
                assert_eq!(out["verified"], false);
                assert!(!Value::Object(out).to_string().contains("42.5"));
            }
        }

        #[test]
        fn range_value_write_failed_setter_stays_failed_after_matching_readback() {
            for matched in [true, false] {
                let mut checks = [true, true, matched].into_iter();
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_range_value_readback", |dispatch| {
                    set_range_value_with_identity(dispatch, 42.5, || checks.next().unwrap(), || Ok(Ok(-23.75)), || Ok(42.5), || {
                        Err(uia_error("provider_unavailable", "Range setter acknowledgement was unavailable.", "setRangeValue"))
                    })
                }).unwrap_err();
                let out = error.payload;
                assert_eq!(out["dispatched"], Value::Null);
                assert_eq!(out["partialDispatchPossible"], true);
                assert_eq!(out["dispatchPrimitiveAttempts"], 1);
                assert_eq!(out["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(out["rangeValueSetAcknowledged"], false);
                assert_eq!(out["expectedRangeValueObserved"], if matched { json!(true) } else { Value::Null });
                assert_eq!(out["rangeValueVerified"], false);
                assert_eq!(out["verified"], false);
                assert_eq!(out["verificationMethod"], "uia_range_value_readback");
                assert_eq!(out["fallbackAttempted"], false);
            }
        }

        #[test]
        fn range_value_write_acknowledged_setter_retains_unavailable_readback() {
            let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_range_value_readback", |dispatch| {
                set_range_value_with_identity(dispatch, 42.5, || true, || Ok(Ok(-23.75)), || Err("read_failed"), || Ok(()))
            }).unwrap();
            assert_eq!(out["dispatched"], true);
            assert_eq!(out["dispatchPrimitiveAttempts"], 1);
            assert_eq!(out["dispatchPrimitiveAcknowledgements"], 1);
            assert_eq!(out["lastDispatchPrimitive"], "RangeValuePattern.SetValue");
            assert_eq!(out["rangeValueSetAcknowledged"], true);
            assert_eq!(out["rangeValueReadBefore"], "observed");
            assert_eq!(out["rangeValueReadAfter"], "read_failed");
            assert_eq!(out["expectedRangeValueObserved"], Value::Null);
            assert_eq!(out["rangeValueVerified"], false);
            assert_eq!(out["verified"], false);
        }

        #[test]
        fn range_value_write_rejects_nonfinite_input_or_missing_identity_before_native_calls() {
            for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let error = uia_set_range_value(&JsonObject::new(), value, 50).unwrap_err();
                assert_eq!(error.code, "validation_failed");
                assert_eq!(error.payload["inputPath"], "$.rangeValue");
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["rangeValueSetAcknowledged"], false);
                assert_eq!(error.payload["rangeValueReadBefore"], "not_attempted");
            }
            for target in [json!({}), json!({"windowHandleHash":"fixture"})] {
                let error = uia_set_range_value(target.as_object().unwrap(), 42.5, 50).unwrap_err();
                assert_eq!(error.code, "unsupported_target");
                assert_eq!(error.payload["dispatched"], false);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["rangeValueSetAcknowledged"], false);
                assert_eq!(error.payload["expectedRangeValueObserved"], Value::Null);
                assert!(!Value::Object(error.payload).to_string().contains("42.5"));
            }
        }

        #[test]
        fn scroll_item_requires_an_already_resolved_window_and_runtime_identity() {
            for target in [json!({}), json!({"windowHandleHash":"fixture"})] {
                let error = uia_scroll_into_view(target.as_object().unwrap(), 50).unwrap_err();
                assert_eq!(error.code, "unsupported_target");
                assert_eq!(error.payload["dispatched"], false);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["scrollIntoViewAcknowledged"], false);
                assert_eq!(error.payload["offscreenAfter"], Value::Null);
                assert_eq!(error.payload["verified"], false);
            }
        }

        #[test]
        fn set_toggle_state_requires_strict_known_integer_states() {
            for state in [ToggleState_Off, ToggleState_On, ToggleState_Indeterminate] {
                assert_eq!(strict_toggle_state(&VARIANT::from(state.0)), Some(state));
            }
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(1_f64),
                VARIANT::from(1_i64), VARIANT::from(99_i32), VARIANT::from("1")] {
                assert_eq!(strict_toggle_state(&value), None);
            }
        }

        #[test]
        fn set_toggle_state_skips_matches_and_dispatches_one_change() {
            for on in [false, true] {
                let expected = if on { ToggleState_On } else { ToggleState_Off };
                let opposite = if on { ToggleState_Off } else { ToggleState_On };
                for no_op in [false, true] {
                    let mut samples = [Some(if no_op { expected } else { opposite }), Some(expected)].into_iter();
                    let calls = std::cell::Cell::new(0);
                    let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                        set_toggle_with_identity(dispatch, on, || true, || samples.next().unwrap(), || {
                            calls.set(calls.get() + 1); Ok(())
                        })
                    }).unwrap();
                    assert_eq!(calls.get(), usize::from(!no_op));
                    assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(!no_op));
                    assert_eq!(out["dispatched"], !no_op);
                    assert_eq!(out["toggleAlreadySatisfied"], no_op);
                    assert_eq!(out["toggleSetAcknowledged"], !no_op);
                    assert_eq!(out["toggleStateVerified"], !no_op);
                    assert_eq!(out["toggleStateAfter"], json!(toggle_state_name(expected)));
                    assert_eq!(out["verified"], false);
                }
            }
        }

        #[test]
        fn set_toggle_state_rejects_unknown_initial_states_without_dispatch() {
            for state in [None, Some(ToggleState_Indeterminate), Some(ToggleState(99))] {
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity(dispatch, true, || true, || state, || panic!("unknown state dispatched"))
                }).unwrap_err();
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                assert_eq!(error.payload["toggleStateVerified"], false);
            }
        }

        #[test]
        fn set_toggle_state_does_not_cycle_or_promote_changed_no_op_samples() {
            for initial in [ToggleState_Off, ToggleState_On] {
                for after in [None, Some(ToggleState_Off), Some(ToggleState_Indeterminate)] {
                    let mut samples = [Some(initial), after].into_iter();
                    let calls = std::cell::Cell::new(0);
                    let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                        set_toggle_with_identity(dispatch, true, || true, || samples.next().unwrap(), || { calls.set(calls.get()+1); Ok(()) })
                    }).unwrap();
                    assert_eq!(calls.get(), usize::from(initial == ToggleState_Off));
                    assert_eq!(out["toggleAlreadySatisfied"], false);
                    assert_eq!(out["toggleStateVerified"], false);
                    assert_eq!(out["toggleStateAfter"], json!(after.and_then(toggle_state_name)));
                }
            }
        }

        #[test]
        fn set_toggle_state_identity_loss_revokes_samples_but_keeps_dispatch() {
            for states in [[false, false, false], [true, false, false], [true, true, false]] {
                let mut checks = states.into_iter();
                let mut samples = [Some(ToggleState_Off), Some(ToggleState_On)].into_iter();
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity(dispatch, true, || checks.next().unwrap(), || samples.next().unwrap(), || Ok(()))
                }).unwrap_err();
                let out = error.payload;
                assert_eq!(error.code, "stale_target");
                assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(states[0] && states[1]));
                assert_eq!(out["toggleSetAcknowledged"], states[0] && states[1]);
                assert_eq!(out["toggleStateBefore"], Value::Null);
                assert_eq!(out["toggleStateAfter"], Value::Null);
                assert_eq!(out["toggleStateVerified"], false);
            }
        }

        #[test]
        fn set_toggle_state_failed_dispatch_is_not_verified_by_matching_readback() {
            let mut samples = [Some(ToggleState_Off), Some(ToggleState_On)].into_iter();
            let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                set_toggle_with_identity(dispatch, true, || true, || samples.next().unwrap(), ||
                    Err(uia_error("provider_unavailable", "ack unavailable", "setToggleState")))
            }).unwrap_err();
            assert_eq!(error.payload["dispatchPrimitiveAttempts"], 1);
            assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 0);
            assert_eq!(error.payload["partialDispatchPossible"], true);
            assert_eq!(error.payload["toggleStateAfter"], "on");
            assert_eq!(error.payload["toggleStateVerified"], false);
        }

        #[test]
        fn set_toggle_state_read_only_convergence_observes_delayed_success_without_retoggling() {
            for on in [false, true] {
                let expected = if on { ToggleState_On } else { ToggleState_Off };
                let opposite = if on { ToggleState_Off } else { ToggleState_On };
                let mut states = [Some(opposite), Some(opposite), Some(opposite), Some(expected)].into_iter();
                let toggles = std::cell::Cell::new(0);
                let waits = std::cell::Cell::new(0);
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity_and_poll(dispatch, on, || true, || states.next().unwrap(), || {
                        toggles.set(toggles.get() + 1); Ok(())
                    }, |wait| { if wait { waits.set(waits.get() + 1); } true })
                }).unwrap();
                assert_eq!(toggles.get(), 1);
                assert_eq!(waits.get(), 2);
                assert_eq!(out["toggleReadbackSamples"], 3);
                assert_eq!(out["toggleStateAfter"], json!(toggle_state_name(expected)));
                assert_eq!(out["toggleStateVerified"], true);
                assert_eq!(out["toggleSetAcknowledged"], true);
                assert_eq!(out["toggleAlreadySatisfied"], false);
                assert_eq!(out["dispatchPrimitiveAttempts"], 1);
            }
        }

        #[test]
        fn set_toggle_state_read_only_convergence_exhaustion_keeps_last_opposite_sample() {
            for wait_limit in [0, 2, 100] {
                let waits = std::cell::Cell::new(0);
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity_and_poll(dispatch, true, || true, || Some(ToggleState_Off), || Ok(()), |wait| {
                        if !wait { return true; }
                        let allowed = waits.get() < wait_limit;
                        waits.set(waits.get() + usize::from(allowed));
                        allowed
                    })
                }).unwrap();
                assert_eq!(out["toggleReadbackSamples"], 1 + wait_limit.min(25));
                assert_eq!(out["toggleStateAfter"], "off");
                assert_eq!(out["toggleStateVerified"], false);
                assert_eq!(out["toggleSetAcknowledged"], true);
                assert_eq!(out["dispatchPrimitiveAttempts"], 1);
            }
        }

        #[test]
        fn set_toggle_state_convergence_rechecks_budget_after_identity_before_another_sample() {
            let mut states = [Some(ToggleState_Off), Some(ToggleState_Off)].into_iter();
            let decisions = std::cell::Cell::new(0);
            let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                set_toggle_with_identity_and_poll(dispatch, true, || true, || states.next().unwrap(), || Ok(()), |wait| {
                    decisions.set(decisions.get() + 1);
                    wait // Permit the interval, then model identity COM calls consuming the remaining budget.
                })
            }).unwrap();
            assert_eq!(decisions.get(), 2);
            assert_eq!(out["toggleReadbackSamples"], 1);
            assert_eq!(out["toggleStateAfter"], "off");
            assert_eq!(out["toggleSetAcknowledged"], true);
            assert_eq!(out["toggleStateVerified"], false);
        }

        #[test]
        fn set_toggle_state_convergence_stops_on_unknown_failed_ack_and_noop() {
            for after in [None, Some(ToggleState_Indeterminate), Some(ToggleState(99))] {
                let mut states = [Some(ToggleState_Off), Some(ToggleState_Off), after].into_iter();
                let waits = std::cell::Cell::new(0);
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity_and_poll(dispatch, true, || true, || states.next().unwrap(), || Ok(()), |wait| {
                        if wait { waits.set(waits.get() + 1); } true
                    })
                }).unwrap();
                assert_eq!(waits.get(), 1);
                assert_eq!(out["toggleReadbackSamples"], 2);
                assert_eq!(out["toggleStateVerified"], false);
            }
            for (initial, acknowledged) in [(ToggleState_Off, false), (ToggleState_On, true)] {
                let mut states = [Some(initial), Some(ToggleState_Off)].into_iter();
                let result = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity_and_poll(dispatch, true, || true, || states.next().unwrap(), || {
                        assert!(!acknowledged, "no-op must not call Toggle");
                        Err(uia_error("provider_unavailable", "controlled failure", "setToggleState"))
                    }, |_| panic!("failed acknowledgement and no-op must not poll"))
                });
                let out = match result { Ok(out) => out, Err(error) => error.payload };
                assert_eq!(out["toggleReadbackSamples"], 1);
                assert_eq!(out["toggleStateVerified"], false);
                assert_eq!(out["toggleSetAcknowledged"], false);
            }
        }

        #[test]
        fn set_toggle_state_convergence_identity_loss_revokes_content_and_retains_ack() {
            for lost_at in [4, 5] {
                let checks = std::cell::Cell::new(0);
                let reads = std::cell::Cell::new(0);
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_toggle_readback", |dispatch| {
                    set_toggle_with_identity_and_poll(dispatch, true, || {
                        checks.set(checks.get() + 1); checks.get() < lost_at
                    }, || {
                        reads.set(reads.get() + 1);
                        Some(if reads.get() < 3 { ToggleState_Off } else { ToggleState_On })
                    }, || Ok(()), |_| true)
                }).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(reads.get(), if lost_at == 4 { 2 } else { 3 });
                assert_eq!(error.payload["toggleStateBefore"], Value::Null);
                assert_eq!(error.payload["toggleStateAfter"], Value::Null);
                assert_eq!(error.payload["toggleStateVerified"], false);
                assert_eq!(error.payload["toggleSetAcknowledged"], true);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 1);
                assert_eq!(error.payload["dispatchPrimitiveAcknowledgements"], 1);
                assert_eq!(error.payload["dispatched"], Value::Null);
                assert_eq!(error.payload["partialDispatchPossible"], true);
            }
        }

        #[test]
        fn set_toggle_state_requires_scoped_runtime_identity_before_native_calls() {
            for target in [json!({}), json!({"windowHandleHash":"fixture"})] {
                let error = uia_set_toggle_state(target.as_object().unwrap(), true, 50).unwrap_err();
                assert_eq!(error.code, "unsupported_target");
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
            }
        }

        #[test]
        fn explicit_expansion_skips_an_already_satisfied_state_without_claiming_dispatch() {
            for expand in [false, true] {
                let expected = if expand { ExpandCollapseState_Expanded } else { ExpandCollapseState_Collapsed };
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                    set_expansion_with_identity(dispatch, expand, || true, || Some(expected), || panic!("no-op dispatched"))
                }).unwrap();
                assert_eq!(out["dispatched"], false);
                assert_eq!(out["dispatchPrimitiveAttempts"], 0);
                assert_eq!(out["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(out["lastDispatchPrimitive"], Value::Null);
                assert_eq!(out["expansionAlreadySatisfied"], true);
                assert_eq!(out["noOp"], true);
                assert_eq!(out["noOpReason"], "expansion_already_satisfied");
                assert_eq!(out["expansionStateBefore"], json!(expansion_name(expected)));
                assert_eq!(out["expansionStateAfter"], json!(expansion_name(expected)));
                assert_eq!(out["expansionChangeObserved"], false);
                assert_eq!(out["expansionSetAcknowledged"], false);
                assert_eq!(out["expansionVerified"], false);
                assert_eq!(out["verified"], false);
            }
        }

        #[test]
        fn explicit_expansion_no_op_reports_concurrent_state_change_without_retry() {
            for expand in [false, true] {
                let expected = if expand { ExpandCollapseState_Expanded } else { ExpandCollapseState_Collapsed };
                let changed = if expand { ExpandCollapseState_Collapsed } else { ExpandCollapseState_Expanded };
                let mut samples = [Some(expected), Some(changed)].into_iter();
                let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                    set_expansion_with_identity(dispatch, expand, || true, || samples.next().unwrap(), || panic!("no-op retried"))
                }).unwrap();
                assert_eq!(out["noOp"], true);
                assert_eq!(out["expansionAlreadySatisfied"], true);
                assert_eq!(out["expansionSetAcknowledged"], false);
                assert_eq!(out["expansionStateBefore"], json!(expansion_name(expected)));
                assert_eq!(out["expansionStateAfter"], json!(expansion_name(changed)));
                assert_eq!(out["expansionChangeObserved"], true);
                assert_eq!(out["expansionVerified"], false);
                assert_eq!(out["dispatched"], false);
                assert_eq!(out["dispatchPrimitiveAttempts"], 0);
            }
        }

        #[test]
        fn explicit_expansion_rejects_leaf_unknown_and_unreadable_state_before_dispatch() {
            for expand in [false, true] {
                for (state, code) in [
                    (Some(ExpandCollapseState_LeafNode), "unsupported_target"),
                    (Some(ExpandCollapseState(99)), "provider_unavailable"),
                    (None, "provider_unavailable"),
                ] {
                    let samples = std::cell::Cell::new(0);
                    let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                        set_expansion_with_identity(dispatch, expand, || true, || {
                            samples.set(samples.get() + 1);
                            state
                        }, || panic!("invalid state dispatched"))
                    }).unwrap_err();
                    assert_eq!(error.code, code);
                    assert_eq!(samples.get(), 1);
                    assert_eq!(error.payload["dispatched"], false);
                    assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(error.payload["expansionStateAfter"], Value::Null);
                    assert_eq!(error.payload["expansionSetAcknowledged"], false);
                    assert_eq!(error.payload["expansionVerified"], false);
                }
            }
        }

        #[test]
        fn explicit_expansion_dispatches_the_requested_direction_once_and_checks_readback() {
            for expand in [false, true] {
                let expected = if expand { ExpandCollapseState_Expanded } else { ExpandCollapseState_Collapsed };
                let primitive = if expand { "ExpandCollapsePattern.Expand" } else { "ExpandCollapsePattern.Collapse" };
                for before in [ExpandCollapseState_PartiallyExpanded, if expand { ExpandCollapseState_Collapsed } else { ExpandCollapseState_Expanded }] {
                    for (after, verified) in [(Some(expected), true), (Some(before), false), (None, false), (Some(ExpandCollapseState(99)), false)] {
                        let mut samples = [Some(before), after].into_iter();
                        let calls = std::cell::Cell::new(0);
                        let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                            set_expansion_with_identity(dispatch, expand, || true, || samples.next().unwrap(), || {
                                calls.set(calls.get() + 1);
                                Ok(())
                            })
                        }).unwrap();
                        assert_eq!(calls.get(), 1);
                        assert_eq!(out["dispatched"], true);
                        assert_eq!(out["dispatchPrimitiveAttempts"], 1);
                        assert_eq!(out["dispatchPrimitiveAcknowledgements"], 1);
                        assert_eq!(out["lastDispatchPrimitive"], primitive);
                        assert_eq!(out["expansionAlreadySatisfied"], false);
                        assert_eq!(out["expansionSetAcknowledged"], true);
                        assert_eq!(out["expansionVerified"], verified);
                        assert_eq!(out["expansionStateAfter"], json!(after.and_then(expansion_name)));
                        assert_eq!(out["verified"], false);
                        assert_eq!(out["fallbackAttempted"], false);
                    }
                }
            }
        }

        #[test]
        fn explicit_expansion_failure_is_not_promoted_by_matching_readback() {
            for identity_matched in [false, true] {
                let mut checks = [true, true, identity_matched].into_iter();
                let mut samples = [Some(ExpandCollapseState_Collapsed), Some(ExpandCollapseState_Expanded)].into_iter();
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                    set_expansion_with_identity(dispatch, true, || checks.next().unwrap(), || samples.next().unwrap(), || {
                        Err(uia_error("provider_unavailable", "Expansion acknowledgement was unavailable.", "expand"))
                    })
                }).unwrap_err();
                assert_eq!(error.code, if identity_matched { "provider_unavailable" } else { "stale_target" });
                let out = error.payload;
                assert_eq!(out["dispatched"], Value::Null);
                assert_eq!(out["partialDispatchPossible"], true);
                assert_eq!(out["dispatchPrimitiveAttempts"], 1);
                assert_eq!(out["dispatchPrimitiveAcknowledgements"], 0);
                assert_eq!(out["expansionStateAfter"], if identity_matched { json!("expanded") } else { Value::Null });
                assert_eq!(out["expansionSetAcknowledged"], false);
                assert_eq!(out["expansionVerified"], false);
                assert_eq!(out["verified"], false);
            }
        }

        #[test]
        fn explicit_expansion_identity_loss_prevents_dispatch_or_revokes_samples() {
            for already_satisfied in [false, true] {
                for states in [[false, false, false], [true, false, false], [true, true, false]] {
                    let mut checks = states.into_iter();
                    let dispatched = std::cell::Cell::new(false);
                    let sampled = std::cell::Cell::new(false);
                    let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_expansion_readback", |dispatch| {
                        set_expansion_with_identity(dispatch, true, || checks.next().unwrap(), || {
                            sampled.set(true);
                            Some(if already_satisfied { ExpandCollapseState_Expanded } else { ExpandCollapseState_Collapsed })
                        }, || {
                            dispatched.set(true);
                            Ok(())
                        })
                    }).unwrap_err();
                    assert_eq!(error.code, "stale_target");
                    assert_eq!(sampled.get(), states[0]);
                    assert_eq!(dispatched.get(), !already_satisfied && states[0] && states[1]);
                    let out = error.payload;
                    assert_eq!(out["dispatchPrimitiveAttempts"], usize::from(dispatched.get()));
                    assert_eq!(out["dispatchPrimitiveAcknowledgements"], usize::from(dispatched.get()));
                    assert_eq!(out["expansionSetAcknowledged"], dispatched.get());
                    assert_eq!(out["targetIdentityMatched"], false);
                    assert_eq!(out["targetResolved"], false);
                    assert_eq!(out["expansionAlreadySatisfied"], false);
                    for key in ["expansionStateBefore", "expansionStateAfter", "expansionChangeObserved"] {
                        assert_eq!(out[key], Value::Null, "{key}");
                    }
                    assert_eq!(out["expansionVerified"], false);
                    assert_eq!(out["verified"], false);
                }
            }
        }

        #[test]
        fn explicit_expansion_requires_resolved_window_identity_before_com_access() {
            for expand in [false, true] {
                for target in [json!({}), json!({"windowHandleHash":"fixture"}), json!({"runtimeIdHash":"fixture"})] {
                    let error = uia_set_expansion(target.as_object().unwrap(), expand, 50).unwrap_err();
                    assert_eq!(error.code, "unsupported_target");
                    assert_eq!(error.payload["dispatched"], false);
                    assert_eq!(error.payload["dispatchPrimitiveAttempts"], 0);
                    assert_eq!(error.payload["expansionStateBefore"], Value::Null);
                    assert_eq!(error.payload["expansionStateAfter"], Value::Null);
                    assert_eq!(error.payload["expansionVerified"], false);
                }
            }
        }

        #[test]
        fn invoke_expansion_blocks_leaf_and_unknown_states_before_dispatch() {
            for (state, code, name) in [
                (ExpandCollapseState_LeafNode, "unsupported_target", Some("leafNode")),
                (ExpandCollapseState(99), "provider_unavailable", None),
            ] {
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_api_ack_only", |dispatch| {
                    invoke_expansion(dispatch, state, |_| panic!("unexpected call"), || panic!("unexpected readback"))
                }).unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(error.payload["expansionStateBefore"], json!(name));
                assert_eq!(error.payload["dispatched"], json!(false));
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(error.payload["verified"], json!(false));
            }
        }

        #[test]
        fn invoke_expansion_verifies_only_acknowledged_expected_state() {
            let collapsed = ExpandCollapseState_Collapsed;
            let expanded = ExpandCollapseState_Expanded;
            let partial = ExpandCollapseState_PartiallyExpanded;
            for (before, after, ack, changed, verified) in [
                (collapsed, Some(expanded), true, Some(true), true),
                (partial, Some(expanded), true, Some(true), true),
                (expanded, Some(collapsed), true, Some(true), true),
                (collapsed, Some(partial), true, Some(true), false),
                (expanded, Some(expanded), true, Some(false), false),
                (expanded, Some(collapsed), false, Some(true), false),
                (collapsed, None, true, None, false),
                (expanded, Some(ExpandCollapseState(99)), true, None, false),
            ] {
                let expand = before != expanded;
                let result = observe_action(&JsonObject::new(), "uia-semantic", "uia_api_ack_only", |dispatch| {
                    invoke_expansion(dispatch, before, |requested| {
                        assert_eq!(requested, expand);
                        if ack { Ok(()) } else { Err(uia_error("provider_unavailable", "unconfirmed", "invoke")) }
                    }, || after)
                });
                assert_eq!(result.is_ok(), ack);
                let out = result.unwrap_or_else(|error| error.payload);
                assert_eq!(out["lastDispatchPrimitive"], json!(if expand { "ExpandCollapsePattern.Expand" } else { "ExpandCollapsePattern.Collapse" }));
                assert_eq!(out["dispatched"], json!(ack.then_some(true)));
                assert_eq!(out["expectedExpansionState"], json!(if expand { "expanded" } else { "collapsed" }));
                assert_eq!(out["expansionChangeObserved"], json!(changed));
                assert_eq!(out["expansionVerified"], json!(verified));
                assert_eq!(out["verified"], json!(false));
                assert_eq!(out["verificationMethod"], json!("uia_expansion_readback"));
            }
        }

        #[test]
        fn toggle_readback_distinguishes_three_states_missing_samples_and_rejection() {
            let off = Some(ToggleState_Off);
            let on = Some(ToggleState_On);
            let mixed = Some(ToggleState_Indeterminate);
            for (before, after, ack, changed, verified) in [
                (off, on, true, Some(true), true), (on, mixed, true, Some(true), true),
                (mixed, off, true, Some(true), true), (off, off, true, Some(false), false),
                (on, off, false, Some(true), false), (None, on, true, None, false),
                (off, None, true, None, false), (on, Some(ToggleState(99)), true, None, false),
            ] {
                let mut out = JsonObject::new();
                attach_toggle_readback(&mut out, before, after, ack);
                assert_eq!(out["toggleChangeObserved"], json!(changed));
                assert_eq!(out["toggleChangeVerified"], json!(verified));
            }
            assert_eq!(toggle_state_name(ToggleState_Indeterminate), Some("indeterminate"));
        }

        fn state_payload(identity_matched: bool) -> JsonObject {
            let mut payload = JsonObject::new();
            payload.insert("uiaStateIdentityScope".into(), json!("top_level_handle_thread_process_snapshots"));
            payload.insert("uiaStateIdentityPhase".into(), json!("after_read"));
            payload.insert("uiaStateIdentityMatched".into(), json!(identity_matched));
            payload.insert("target".into(), json!({ "windowHandleHash": "toggle-fixture" }));
            payload.insert("targetResolved".into(), json!(true));
            payload.insert("requestedIndex".into(), json!(2));
            payload.insert("uiaSearchTiming".into(), json!({ "elapsedMs": 7 }));
            payload
        }

        fn assert_state_read_only(payload: &JsonObject) {
            for key in [
                "dispatched", "verified", "captureAttempted", "captureProduced", "captureReliable",
                "captureFrameReadbackCompleted", "captureOutputDelivered", "printWindowFallbackAttempted",
                "minimizedWakeAttempted", "minimizedWakeApplied",
            ] {
                assert_eq!(payload[key], json!(false), "{key}");
            }
            assert_eq!(payload["captureRoute"], json!("none"));
            assert_eq!(payload["visualChangeObserved"], Value::Null);
        }

        #[test]
        fn value_equals_reader_compares_exact_utf16_without_retaining_text() {
            for (text, expected, matched) in [
                ("A😀中", "A😀中", true), ("", "", true), (" ", " ", true),
                ("Value", "value", false), (" Value ", "Value", false),
                ("e\u{301}", "é", false), ("A\0B", "A\0B", true),
            ] {
                let mut observation = StateObservation { property: StateProperty::ValueEquals, ..Default::default() };
                observation.complete_value_equals(Ok(VARIANT::from(allocate_set_value_bstr(text).unwrap())), expected).unwrap();
                let payload = finish_state_read(Ok(state_payload(true)), &observation, 11).unwrap();
                assert_eq!(payload["valueMatches"], matched);
                assert_eq!(payload["valueObservation"], json!({
                    "method":"IUIAutomationElement.GetCurrentPropertyValueEx(Value.Value, true)",
                    "readAttempted":true, "readCompleted":true, "rawState":null,
                    "hresult":null, "error":null, "elapsedMs":11,
                }));
                assert_state_read_only(&payload);
                for key in ["expectedValue", "value", "values", "text"] {
                    assert!(!payload.contains_key(key));
                }
                assert!(!serde_json::to_string(&payload).unwrap().contains("A😀中"));
            }
            let invalid_utf16 = VARIANT::from(BSTR::from_wide(&[0xd800]));
            assert_eq!(strict_value_matches(&invalid_utf16, "�"), Some(false));
        }

        #[test]
        fn value_equals_reader_rejects_missing_strings_and_default_coercions() {
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(0_i32),
                VARIANT::from(0_f64), VARIANT::from(BSTR::new())] {
                let mut observation = StateObservation { property: StateProperty::ValueEquals, ..Default::default() };
                let mut error = observation.complete_value_equals(Ok(value), "").unwrap_err();
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                assert_eq!(error.payload["valueMatches"], Value::Null);
                assert_eq!(error.payload["valueObservation"]["readAttempted"], true);
                assert_eq!(error.payload["valueObservation"]["readCompleted"], false);
                assert_eq!(error.payload["valueObservation"]["rawState"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], false);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn value_equals_reader_preserves_failure_and_revokes_a_stale_match() {
            let mut observation = StateObservation { property: StateProperty::ValueEquals, ..Default::default() };
            let hresult = windows::Win32::Foundation::E_FAIL;
            let mut error = observation.complete_value_equals(Err(windows::core::Error::new(hresult, "private-text")), "private-text").unwrap_err();
            assert!(!error.message.contains("private-text"));
            error.payload.extend(state_payload(true));
            let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
            assert_eq!(error.payload["valueObservation"]["hresult"], hresult.0);
            assert_eq!(error.payload["valueMatches"], Value::Null);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("private-text"));

            observation.complete_value_equals(Ok(VARIANT::from("private-text")), "private-text").unwrap();
            let error = finish_state_read(Ok(state_payload(false)), &observation, 11).unwrap_err();
            assert_eq!(error.code, "stale_target");
            assert_eq!(error.payload["valueMatches"], Value::Null);
            assert_eq!(error.payload["valueObservation"]["rawState"], Value::Null);
            assert!(!serde_json::to_string(&error.payload).unwrap().contains("private-text"));
            assert_state_read_only(&error.payload);
        }

        #[test]
        fn range_value_reader_preserves_finite_values_without_input_or_capture() {
            assert_eq!(StateProperty::RangeValue.control_flag(), None);
            for value in [0.0, -25.5, 100.0, f64::MIN, f64::MAX] {
                let mut observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
                observation.require_range_unprotected(Ok(VARIANT::from(false))).unwrap();
                observation.complete_range_value(Ok(VARIANT::from(value))).unwrap();
                let payload = finish_state_read(Ok(state_payload(true)), &observation, 11).unwrap();
                assert_eq!(payload["rangeValue"], json!(value));
                assert_eq!(payload["action"], "read_range_value");
                assert_eq!(payload["observationStatus"], "state_read");
                assert_eq!(payload["observationCompleted"], true);
                assert_eq!(payload["rangeValueObservation"], json!({
                    "method": "IUIAutomationElement.GetCurrentPropertyValueEx(RangeValue.Value, true)",
                    "readAttempted": true, "readCompleted": true, "rawState": value,
                    "hresult": null, "error": null, "elapsedMs": 11,
                }));
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn range_value_reader_rejects_defaults_non_numeric_variants_and_non_finite_values() {
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(0_i32),
                          VARIANT::from("0"), VARIANT::from(f64::NAN),
                          VARIANT::from(f64::INFINITY), VARIANT::from(f64::NEG_INFINITY)] {
                let mut observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
                let mut error = observation.complete_range_value(Ok(value)).unwrap_err();
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                assert_eq!(error.payload["rangeValue"], Value::Null);
                assert_eq!(error.payload["rangeValueObservation"]["readAttempted"], true);
                assert_eq!(error.payload["rangeValueObservation"]["readCompleted"], false);
                assert_eq!(error.payload["rangeValueObservation"]["rawState"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], false);
                assert_eq!(error.payload["observationStatus"], "unavailable");
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn range_value_reader_requires_confirmed_unprotected_state_before_value_read() {
            for (value, code) in [(VARIANT::from(true), "unsupported_target"),
                            (VARIANT::default(), "provider_unavailable"),
                                  (VARIANT::from(0_i32), "provider_unavailable")] {
                let mut observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
                let mut error = observation.require_range_unprotected(Ok(value))
                    .and_then(|_| -> Result<(), ProviderError> {
                        panic!("protected or unknown range getter must not run")
                    }).unwrap_err();
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(error.payload["rangeValue"], Value::Null);
                assert_eq!(error.payload["rangeValueObservation"]["readAttempted"], false);
                assert_eq!(error.payload["rangeValueObservation"]["readCompleted"], false);
                assert_eq!(error.payload["rangeValueObservation"]["rawState"], Value::Null);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn range_value_reader_retains_protection_pattern_and_value_hresult_failures() {
            let hresult = windows::core::HRESULT(-2_147_467_259);
            for stage in ["protection", "pattern", "value"] {
                let mut observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
                let failure = windows::core::Error::from_hresult(hresult);
                let mut error = match stage {
                    "protection" => observation.require_range_unprotected(Err(failure)).unwrap_err(),
                    "pattern" => observation.failed("GetCurrentPatternAs(IUIAutomationRangeValuePattern)", failure),
                    _ => observation.complete_range_value(Err(failure)).unwrap_err(),
                };
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.payload["rangeValue"], Value::Null);
                assert_eq!(error.payload["rangeValueObservation"]["hresult"], hresult.0);
                assert_eq!(error.payload["rangeValueObservation"]["readAttempted"], stage == "value");
                assert_eq!(error.payload["rangeValueObservation"]["readCompleted"], false);
                assert_eq!(error.payload["rangeValueObservation"]["rawState"], Value::Null);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn range_value_reader_identity_loss_discards_numeric_samples_and_target() {
            let mut observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
            observation.complete_range_value(Ok(VARIANT::from(42.5_f64))).unwrap();
            let error = finish_state_read(Ok(state_payload(false)), &observation, 11).unwrap_err();
            assert_eq!(error.code, "stale_target");
            assert_eq!(error.payload["rangeValue"], Value::Null);
            assert_eq!(error.payload["rangeValueObservation"]["rawState"], Value::Null);
            assert_eq!(error.payload["rangeValueObservation"]["readAttempted"], true);
            assert_eq!(error.payload["rangeValueObservation"]["readCompleted"], true);
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(error.payload["targetResolved"], false);
            assert!(!error.payload.contains_key("target"));
            assert_state_read_only(&error.payload);
        }

        #[test]
        fn range_value_reader_preserves_only_completed_negative_searches() {
            for complete in [false, true] {
                let observation = StateObservation { property: StateProperty::RangeValue, ..Default::default() };
                let mut error = uia_error("target_not_found", "No matching element.", "find");
                error.payload.extend(state_payload(true));
                error.payload.remove("target");
                error.payload.insert("targetResolved".into(), json!(false));
                error.payload.insert("observationCompleted".into(), json!(complete));
                error.payload.insert("observationStatus".into(), json!(if complete { "not_found" } else { "incomplete" }));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.payload["rangeValue"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], complete);
                assert_eq!(error.payload["observationStatus"], if complete { "not_found" } else { "unavailable" });
                assert_eq!(error.payload["rangeValueObservation"]["readAttempted"], false);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn enabled_reader_requires_a_real_boolean_and_never_uses_the_target_default() {
            assert_flag_reader(StateProperty::Enabled, "isEnabled", "enabledObservation", "read_enabled");
        }

        #[test]
        fn offscreen_reader_requires_a_real_boolean_and_revokes_stale_samples() {
            assert_eq!(StateProperty::Offscreen.control_flag(), Some((UIA_IsOffscreenPropertyId, "IsOffscreen")));
            assert_flag_reader(StateProperty::Offscreen, "isOffscreen", "offscreenObservation", "read_offscreen");
        }

        #[test]
        fn selected_reader_requires_a_real_boolean_and_revokes_stale_samples() {
            assert_eq!(StateProperty::Selected.control_flag(), Some((UIA_SelectionItemIsSelectedPropertyId, "SelectionItem.IsSelected")));
            assert_flag_reader(StateProperty::Selected, "isSelected", "selectedObservation", "read_selected");
        }

        fn assert_flag_reader(property: StateProperty, field: &str, key: &str, action: &str) {
            let (_, name) = property.control_flag().unwrap();
            for flag in [false, true] {
                let mut observation = StateObservation { property, ..Default::default() };
                observation.complete_flag(name, Ok(VARIANT::from(flag))).unwrap();
                let mut sample = state_payload(true);
                sample.get_mut("target").unwrap()[field] = json!(!flag);
                let payload = finish_state_read(Ok(sample), &observation, 11).unwrap();
                assert_eq!(payload["action"], action);
                assert_eq!(payload[field], flag);
                assert_eq!(payload["target"][field], flag);
                assert_eq!(payload[key]["method"], format!("IUIAutomationElement.GetCurrentPropertyValueEx({name}, true)"));
                assert_eq!(payload[key]["rawState"], flag);
                assert_eq!(payload[key]["readCompleted"], true);
                assert!(!payload.contains_key("toggleState"));
                assert_state_read_only(&payload);

                let lost = finish_state_read(Ok(state_payload(false)), &observation, 12).unwrap_err();
                assert_eq!(lost.code, "stale_target");
                assert!(!lost.payload.contains_key("target"));
                assert_eq!(lost.payload[field], Value::Null);
                assert_eq!(lost.payload[key]["rawState"], flag);
                assert_eq!(lost.payload["observationCompleted"], false);
            }
        }

        #[test]
        fn enabled_reader_rejects_missing_non_boolean_and_failed_readbacks() {
            assert_flag_read_failures(StateProperty::Enabled, "isEnabled", "enabledObservation");
        }

        #[test]
        fn offscreen_reader_rejects_missing_non_boolean_and_failed_readbacks() {
            assert_flag_read_failures(StateProperty::Offscreen, "isOffscreen", "offscreenObservation");
        }

        #[test]
        fn selected_reader_rejects_missing_non_boolean_and_failed_readbacks() {
            assert_flag_read_failures(StateProperty::Selected, "isSelected", "selectedObservation");
        }

        fn assert_flag_read_failures(property: StateProperty, field: &str, key: &str) {
            let (_, name) = property.control_flag().unwrap();
            let hresult = windows::core::HRESULT(-2_147_467_259);
            for result in [Ok(VARIANT::default()), Ok(VARIANT::from(0i32)), Ok(VARIANT::from(1i32)),
                           Err(windows::core::Error::from_hresult(hresult))] {
                let failed = result.is_err();
                let mut observation = StateObservation { property, ..Default::default() };
                let mut err = observation.complete_flag(name, result).unwrap_err();
                err.payload.extend(state_payload(true));
                err.payload.get_mut("target").unwrap()[field] = json!(false);
                let err = finish_state_read(Err(err), &observation, 9).unwrap_err();
                assert_eq!(err.code, "provider_unavailable");
                let payload = err.payload;
                assert_eq!(payload[field], Value::Null);
                assert_eq!(payload["target"][field], Value::Null);
                assert_eq!(payload["observationCompleted"], false);
                assert_eq!(payload[key]["readAttempted"], true);
                assert_eq!(payload[key]["readCompleted"], false);
                assert_eq!(payload[key]["rawState"], Value::Null);
                assert_eq!(payload[key]["hresult"], json!(failed.then_some(hresult.0)));
                assert!(payload[key]["error"].as_str().unwrap().contains(name));
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn expansion_state_reader_preserves_four_valid_states_and_read_only_boundary() {
            assert_eq!(StateProperty::Expansion.control_flag(), None);
            for (state, expected) in [
                (ExpandCollapseState_Collapsed, "collapsed"),
                (ExpandCollapseState_Expanded, "expanded"),
                (ExpandCollapseState_PartiallyExpanded, "partiallyExpanded"),
                (ExpandCollapseState_LeafNode, "leafNode"),
            ] {
                let mut observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
                observation.complete_expansion(Ok(VARIANT::from(state.0))).unwrap();
                let payload = finish_state_read(Ok(state_payload(true)), &observation, 11).unwrap();
                assert_eq!(payload["action"], "read_expansion_state");
                assert_eq!(payload["expansionState"], expected);
                assert_eq!(payload["observationCompleted"], true);
                assert_eq!(payload["observationStatus"], "state_read");
                assert_eq!(payload["expansionStateObservation"], json!({
                    "method":"IUIAutomationElement.GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)",
                    "readAttempted":true, "readCompleted":true, "rawState":state.0,
                    "hresult":null, "error":null, "elapsedMs":11,
                }));
                assert_eq!(payload["requestedIndex"], 2);
                assert_eq!(payload["uiaSearchTiming"]["elapsedMs"], 7);
                assert!(!payload.contains_key("toggleState"));
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn expansion_state_reader_rejects_unknown_state_without_confirming_an_observation() {
            let mut observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
            let mut error = observation.complete_expansion(Ok(VARIANT::from(99i32))).unwrap_err();
            error.payload.extend(state_payload(true));
            let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["expansionState"], Value::Null);
            assert_eq!(error.payload["expansionStateObservation"]["rawState"], 99);
            assert_eq!(error.payload["expansionStateObservation"]["readAttempted"], true);
            assert_eq!(error.payload["expansionStateObservation"]["readCompleted"], true);
            assert_eq!(error.payload["expansionStateObservation"]["hresult"], Value::Null);
            assert!(error.payload["expansionStateObservation"]["error"].as_str().unwrap().contains("unknown state"));
            assert_eq!(error.payload["observationCompleted"], false);
            assert_eq!(error.payload["observationStatus"], "unavailable");
            assert_state_read_only(&error.payload);
        }

        #[test]
        fn expansion_state_reader_rejects_unavailable_and_coercible_non_integer_properties() {
            for value in [VARIANT::default(), VARIANT::from(false), VARIANT::from(3i64),
                VARIANT::from(3.0f64), VARIANT::from("3")] {
                let mut observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
                let mut error = observation.complete_expansion(Ok(value)).unwrap_err();
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                assert_eq!(error.payload["expansionState"], Value::Null);
                assert_eq!(error.payload["expansionStateObservation"]["readAttempted"], true);
                assert_eq!(error.payload["expansionStateObservation"]["readCompleted"], false);
                assert_eq!(error.payload["expansionStateObservation"]["rawState"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], false);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn expansion_state_reader_retains_pattern_and_getter_failures_without_fallback() {
            let hresult = windows::core::HRESULT(-2_147_467_259);
            for getter_read in [false, true] {
                let mut observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
                let failure = windows::core::Error::from_hresult(hresult);
                let mut error = if getter_read {
                    observation.complete_expansion(Err(failure)).unwrap_err()
                } else {
                    observation.failed("GetCurrentPatternAs(IUIAutomationExpandCollapsePattern)", failure)
                };
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, "provider_unavailable");
                let payload = error.payload;
                assert_eq!(payload["expansionState"], Value::Null);
                assert_eq!(payload["expansionStateObservation"]["hresult"], hresult.0);
                assert_eq!(payload["expansionStateObservation"]["readAttempted"], getter_read);
                assert_eq!(payload["expansionStateObservation"]["readCompleted"], false);
                assert_eq!(payload["expansionStateObservation"]["rawState"], Value::Null);
                assert!(payload["expansionStateObservation"]["error"].as_str().unwrap().contains(
                    if getter_read { "GetCurrentPropertyValueEx" } else { "GetCurrentPatternAs" }
                ));
                assert_eq!(payload["observationCompleted"], false);
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn expansion_state_reader_identity_loss_revokes_target_and_state_but_keeps_diagnostics() {
            let mut observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
            observation.complete_expansion(Ok(VARIANT::from(ExpandCollapseState_Expanded.0))).unwrap();
            for operation_failed in [false, true] {
                let payload = state_payload(false);
                let result = if operation_failed {
                    let mut error = uia_error("timeout", "Synthetic search timeout.", "find");
                    error.payload.extend(payload);
                    Err(error)
                } else {
                    Ok(payload)
                };
                let error = finish_state_read(result, &observation, 11).unwrap_err();
                assert_eq!(error.code, "stale_target");
                let payload = error.payload;
                assert_eq!(payload["expansionState"], Value::Null);
                assert!(!payload.contains_key("target"));
                assert_eq!(payload["targetResolved"], false);
                assert_eq!(payload["uiaStateIdentityMatched"], false);
                assert_eq!(payload["expansionStateObservation"]["rawState"], ExpandCollapseState_Expanded.0);
                assert_eq!(payload["observationCompleted"], false);
                assert_eq!(payload["observationStatus"], "unavailable");
                if operation_failed {
                    assert_eq!(payload["uiaStateReadFailure"]["code"], "timeout");
                }
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn expansion_state_reader_preserves_only_completed_negative_searches_as_observations() {
            let observation = StateObservation { property: StateProperty::Expansion, ..Default::default() };
            for complete in [false, true] {
                let mut error = uia_error("target_not_found", "No matching element.", "find");
                error.payload.extend(state_payload(true));
                error.payload.remove("target");
                error.payload.insert("targetResolved".into(), json!(false));
                error.payload.insert("observationCompleted".into(), json!(complete));
                error.payload.insert("observationStatus".into(), json!(if complete { "not_found" } else { "incomplete" }));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.code, "target_not_found");
                assert_eq!(error.payload["expansionState"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], complete);
                assert_eq!(error.payload["observationStatus"], if complete { "not_found" } else { "unavailable" });
                assert_eq!(error.payload["expansionStateObservation"]["readAttempted"], false);
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn toggle_state_reader_preserves_three_valid_states_and_read_only_boundary() {
            for (state, expected) in [
                (ToggleState_Off, "off"), (ToggleState_On, "on"),
                (ToggleState_Indeterminate, "indeterminate"),
            ] {
                let mut observation = StateObservation::default();
                observation.complete(Ok(state)).unwrap();
                let payload = finish_state_read(Ok(state_payload(true)), &observation, 11).unwrap();
                assert_eq!(payload["toggleState"], json!(expected));
                assert_eq!(payload["observationCompleted"], json!(true));
                assert_eq!(payload["observationStatus"], json!("state_read"));
                assert_eq!(payload["toggleStateObservation"], json!({
                    "method": "IUIAutomationTogglePattern.CurrentToggleState",
                    "readAttempted": true, "readCompleted": true, "rawState": state.0,
                    "hresult": null, "error": null, "elapsedMs": 11,
                }));
                assert_eq!(payload["requestedIndex"], json!(2));
                assert_eq!(payload["uiaSearchTiming"]["elapsedMs"], json!(7));
                assert_state_read_only(&payload);
            }
        }

        #[test]
        fn toggle_state_reader_rejects_unknown_state_and_retains_raw_readback() {
            let mut observation = StateObservation::default();
            let mut error = observation.complete(Ok(ToggleState(99))).unwrap_err();
            error.payload.extend(state_payload(true));
            let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
            assert_eq!(error.code, "provider_unavailable");
            assert_eq!(error.payload["toggleState"], Value::Null);
            assert_eq!(error.payload["toggleStateObservation"]["rawState"], json!(99));
            assert_eq!(error.payload["toggleStateObservation"]["readAttempted"], json!(true));
            assert_eq!(error.payload["toggleStateObservation"]["readCompleted"], json!(true));
            assert_eq!(error.payload["toggleStateObservation"]["hresult"], Value::Null);
            assert!(error.payload["toggleStateObservation"]["error"].as_str().unwrap().contains("unknown state"));
            assert_eq!(error.payload["observationCompleted"], json!(false));
            assert_eq!(error.payload["observationStatus"], json!("unavailable"));
            assert_state_read_only(&error.payload);
        }

        #[test]
        fn toggle_state_reader_retains_pattern_and_property_hresult_failures() {
            let hresult = windows::core::HRESULT(-2_147_467_259);
            for property_read in [false, true] {
                let mut observation = StateObservation::default();
                let failure = windows::core::Error::from_hresult(hresult);
                let mut error = if property_read {
                    observation.complete(Err(failure)).unwrap_err()
                } else {
                    observation.failed("GetCurrentPatternAs(IUIAutomationTogglePattern)", failure)
                };
                error.payload.extend(state_payload(true));
                let error = finish_state_read(Err(error), &observation, 11).unwrap_err();
                assert_eq!(error.payload["toggleState"], Value::Null);
                assert_eq!(error.payload["toggleStateObservation"]["hresult"], json!(hresult.0));
                assert_eq!(error.payload["toggleStateObservation"]["readAttempted"], json!(property_read));
                assert_eq!(error.payload["toggleStateObservation"]["readCompleted"], json!(false));
                assert_eq!(error.payload["toggleStateObservation"]["rawState"], Value::Null);
                assert!(error.payload["toggleStateObservation"]["error"].as_str().unwrap().contains(
                    if property_read { "CurrentToggleState" } else { "GetCurrentPatternAs" }
                ));
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn toggle_state_reader_identity_loss_revokes_target_and_success_without_erasing_readback() {
            let mut observation = StateObservation::default();
            observation.complete(Ok(ToggleState_On)).unwrap();
            for operation_failed in [false, true] {
                let payload = state_payload(false);
                let result = if operation_failed {
                    let mut error = uia_error("timeout", "Synthetic search timeout.", "find");
                    error.payload.extend(payload);
                    Err(error)
                } else {
                    Ok(payload)
                };
                let error = finish_state_read(result, &observation, 11).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(error.payload["ok"], json!(false));
                assert_eq!(error.payload["toggleState"], Value::Null);
                assert!(!error.payload.contains_key("target"));
                assert_eq!(error.payload["targetResolved"], json!(false));
                assert_eq!(error.payload["uiaStateIdentityMatched"], json!(false));
                assert_eq!(error.payload["toggleStateObservation"]["rawState"], json!(ToggleState_On.0));
                assert_eq!(error.payload["observationCompleted"], json!(false));
                assert_eq!(error.payload["requestedIndex"], json!(2));
                assert_eq!(error.payload["uiaSearchTiming"]["elapsedMs"], json!(7));
                if operation_failed {
                    assert_eq!(error.payload["uiaStateReadFailure"]["code"], json!("timeout"));
                }
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn presence_wait_missing_or_replaced_window_skips_search() {
            for (bound, code) in [(false, "target_not_found"), (true, "stale_target")] {
                let error = guard_presence(bound, || false, || panic!("search must not start")).unwrap_err();
                assert_eq!(error.code, code);
                assert_eq!(error.payload["uiaStateIdentityPhase"], "before_read");
                for key in ["uiaStateIdentityMatched", "uiaSearchAttempted", "uiaInitializationAttempted",
                            "observationCompleted", "searchComplete", "targetResolved"] {
                    assert_eq!(error.payload[key], false, "{key}");
                }
            }
        }

        #[test]
        fn presence_wait_identity_loss_revokes_both_positive_and_negative_reads() {
            for found in [true, false] {
                let search = || {
                    let mut payload = json!({"observationCompleted":true, "searchComplete":true, "visitedNodes":4})
                        .as_object().unwrap().clone();
                    if found {
                        payload.insert("target".into(), json!({"targetId":"unconfirmed"}));
                        Ok(payload)
                    } else {
                        payload.insert("observationStatus".into(), json!("not_found"));
                        Err(ProviderError::new("target_not_found", "Missing", payload))
                    }
                };
                let mut checks = [true, false].into_iter();
                let error = guard_presence(false, || checks.next().unwrap(), search).unwrap_err();
                assert_eq!(error.code, "stale_target");
                assert_eq!(error.payload["uiaStateIdentityPhase"], "after_read");
                assert_eq!(error.payload["uiaStateIdentityMatched"], false);
                assert_eq!(error.payload["observationCompleted"], false);
                assert_eq!(error.payload["observationStatus"], "unavailable");
                assert_eq!(error.payload["visitedNodes"], 4);
                assert!(!error.payload.contains_key("target"));
                if !found {
                    assert_eq!(error.payload["uiaStateReadFailure"]["code"], "target_not_found");
                    let stable = guard_presence(true, || true, search).unwrap_err();
                    assert_eq!(stable.code, "target_not_found");
                    assert_eq!(stable.payload["observationCompleted"], true);
                    assert_eq!(stable.payload["uiaStateIdentityMatched"], true);
                }
            }
        }

        #[test]
        fn toggle_state_reader_never_rebinds_after_handle_owner_hash_or_availability_change() {
            use windows::Win32::Foundation::HWND;
            let original = (HWND::default(), TargetIdentity { thread: 7, process: 11 });
            for (hash, current) in [
                ("fixture", None),
                ("other", Some(original)),
                ("fixture", Some((HWND(std::ptr::dangling_mut::<u8>().cast()), original.1))),
                ("fixture", Some((original.0, TargetIdentity { thread: 8, process: 11 }))),
                ("fixture", Some((original.0, TargetIdentity { thread: 7, process: 12 }))),
            ] {
                let mut reader = WaitReader::default();
                assert!(reader.bind_or_match_target("fixture", Some(original)));
                assert!(reader.bind_or_match_target("FIXTURE", Some(original)));
                assert!(!reader.bind_or_match_target(hash, current));
                assert!(!reader.bind_or_match_target("fixture", Some(original)));
            }
        }

        #[test]
        fn toggle_state_reader_retains_complete_negative_search_but_rejects_incomplete_search() {
            for complete in [false, true] {
                let mut error = uia_error("target_not_found", "No matching element.", "find");
                error.payload.extend(state_payload(true));
                error.payload.remove("target");
                error.payload.insert("targetResolved".into(), json!(false));
                error.payload.insert("observationCompleted".into(), json!(complete));
                error.payload.insert("observationStatus".into(), json!(if complete { "not_found" } else { "incomplete" }));
                let error = finish_state_read(Err(error), &StateObservation::default(), 11).unwrap_err();
                assert_eq!(error.code, "target_not_found");
                assert_eq!(error.payload["toggleState"], Value::Null);
                assert_eq!(error.payload["observationCompleted"], json!(complete));
                assert_eq!(error.payload["observationStatus"], json!(if complete { "not_found" } else { "unavailable" }));
                assert_eq!(error.payload["toggleStateObservation"]["readAttempted"], json!(false));
                assert_state_read_only(&error.payload);
            }
        }

        #[test]
        fn invoke_selection_keeps_readback_on_unconfirmed_dispatch_and_missing_samples() {
            for (ack, after) in [(true, Some(true)), (true, None), (false, Some(true))] {
                let selected = std::cell::Cell::new(Some(false));
                let result = observe_action(&JsonObject::new(), "uia-semantic", "uia_api_ack_only", |dispatch| {
                    with_selection_readback(dispatch, "SelectionItemPattern.Select", "direct-target", "element", || selected.get(), || {
                        selected.set(after);
                        if ack { Ok(()) } else { Err(uia_error("intrusive_fallback_required", "unconfirmed", "invoke")) }
                    })
                });
                assert_eq!(result.is_ok(), ack);
                let out = result.unwrap_or_else(|error| {
                    assert_eq!(error.payload["action"], json!("invoke"));
                    error.payload
                });
                assert_eq!(out["verificationMethod"], json!("uia_selection_readback"));
                assert_eq!(out["dispatched"], json!(ack.then_some(true)));
                assert_eq!(out["dispatchPrimitiveAttempts"], json!(1));
                assert_eq!(out["selectionMatchMode"], json!("direct-target"));
                assert_eq!(out["selectionSearchScope"], json!("element"));
                assert_eq!(out["itemSelectedBefore"], json!(false));
                assert_eq!(out["itemSelectedAfter"], json!(after));
                assert_eq!(out["selectionChangeObserved"], json!(after));
                assert_eq!(out["selectionVerified"], json!(ack && after == Some(true)));
                assert_eq!(out["verified"], json!(false));
                assert_eq!(out.get("visualChangeObserved"), Some(&Value::Null));
            }
        }

        #[test]
        fn list_item_invoke_observes_selection_without_claiming_select() {
            let mut samples = [Some(false), Some(true)].into_iter();
            let out = observe_action(&JsonObject::new(), "uia-semantic", "uia_api_ack_only", |dispatch| {
                with_selection_readback(dispatch, "InvokePattern.Invoke", "direct-target", "element",
                    || samples.next().unwrap(), || Ok(()))
            }).unwrap();
            assert_eq!(out["lastDispatchPrimitive"], json!("InvokePattern.Invoke"));
            assert_eq!(out["selectionChangeObserved"], json!(true));
            assert_eq!(out["selectionVerified"], json!(false));
            assert_eq!(out["verified"], json!(false));
            assert_eq!(out["verificationMethod"], json!("uia_invoke_selection_observation"));
        }

        #[test]
        fn selection_readback_requires_final_selected_state_and_acknowledgement() {
            for (before, after, ack, changed, verified) in [
                (Some(false), Some(true), true, Some(true), true),
                (Some(true), Some(true), true, Some(false), true),
                (Some(true), Some(false), true, Some(true), false),
                (Some(false), None, true, None, false),
                (None, Some(true), true, None, true),
                (Some(false), Some(true), false, Some(true), false),
            ] {
                let mut out = JsonObject::new();
                attach_selection_readback(&mut out, before, after, ack);
                assert_eq!(out["itemSelectedBefore"], json!(before));
                assert_eq!(out["itemSelectedAfter"], json!(after));
                assert_eq!(out["selectionChangeObserved"], json!(changed));
                assert_eq!(out["selectionVerified"], json!(verified));
            }
        }

        #[test]
        fn selection_child_search_uses_only_the_remaining_container_budget() {
            let start = Instant::now();
            let at = |ms| start + Duration::from_millis(ms);
            let deadline = at(50);
            for finished in [49, 50, 60] {
                let now = std::cell::Cell::new(at(45));
                let result = find_selection_child(
                    0, deadline,
                    || now.get(),
                    |node, _| {
                        now.set(at(finished));
                        Ok(*node == 1)
                    },
                    |node, step| match (*node, step) {
                        (0, WalkStep::FirstChild) => Ok(Some(1)),
                        (1, _) if finished < 50 => Ok(None),
                        _ => panic!("unexpected child navigation"),
                    },
                );
                if finished < 50 {
                    assert_eq!(result.unwrap(), 1);
                } else {
                    let error = result.unwrap_err();
                    assert_eq!(error.code, "timeout");
                    assert_eq!(error.payload["visitedNodes"], 2);
                    assert_eq!(error.payload["truncationReason"], "timeout");
                    assert_eq!(error.payload["searchComplete"], false);
                }
            }
        }

        #[test]
        fn selection_child_search_skips_setup_when_container_consumed_the_budget() {
            let deadline = Instant::now();
            for now in [deadline, deadline + Duration::from_millis(1)] {
                let error = find_selection_child(
                    (), deadline,
                    || now,
                    |_, _| panic!("read child after deadline"),
                    |_, _| panic!("started child search after deadline"),
                )
                .unwrap_err();
                assert_eq!(error.code, "timeout");
                assert_eq!(error.payload["visitedNodes"], 0);
                assert_eq!(error.payload["selectionMatchMode"], "container-exact-name");
                assert_eq!(error.payload["selectionSearchScope"], "descendants");
                assert_eq!(error.payload["searchComplete"], false);
                assert_eq!(error.payload["truncationReason"], "timeout");
            }
        }

        #[test]
        fn selection_child_rejects_duplicates_before_dispatch_and_keeps_expansion_receipts() {
            let now = Instant::now();
            for expanded in [false, true] {
                let error = observe_action(&JsonObject::new(), "uia-semantic", "uia_selection_readback", |dispatch| {
                    if expanded {
                        dispatch.call("ExpandCollapsePattern.Expand", true, || Ok(()))?;
                    }
                    find_selection_child(
                        0, now + Duration::from_millis(50), || now,
                        |node, _| Ok(*node == 1 || *node == 3),
                        |node, step| match (*node, step) {
                            (0, WalkStep::FirstChild) => Ok(Some(1)),
                            (1, WalkStep::NextSibling) => Ok(Some(2)),
                            (2, WalkStep::FirstChild) => Ok(Some(3)),
                            (3, _) => panic!("continued after the second match"),
                            _ => Ok(None),
                        },
                    )?;
                    panic!("selected an ambiguous child")
                }).unwrap_err();
                assert_eq!(error.code, "ambiguous_target");
                assert_eq!(error.payload["visitedNodes"], 4);
                assert_eq!(error.payload["dispatchPrimitiveAttempts"], usize::from(expanded));
                assert_eq!(error.payload["dispatched"], json!((!expanded).then_some(false)));
                assert_eq!(error.payload["partialDispatchPossible"], expanded);
            }
        }

        #[test]
        fn selection_child_never_uses_a_candidate_from_an_incomplete_search() {
            for reason in ["timeout", "read_error", "depth_limit", "node_limit"] {
                let start = Instant::now();
                let now = std::cell::Cell::new(start);
                let deadline = start + Duration::from_millis(50);
                let error = find_selection_child(
                    0usize, deadline, || now.get(),
                    |node, _| Ok(*node == 1),
                    |node, step| match (*node, step, reason) {
                        (0, WalkStep::FirstChild, _) => Ok(Some(1)),
                        (1, WalkStep::NextSibling, "timeout") => { now.set(deadline); Ok(None) }
                        (1, WalkStep::NextSibling, "read_error") => Err(ProviderError::unavailable("lost sibling")),
                        (_, WalkStep::FirstChild, "depth_limit") | (_, WalkStep::NextSibling, "node_limit") => Ok(Some(*node + 1)),
                        _ => Ok(None),
                    },
                ).unwrap_err();
                assert_eq!(error.code, if reason == "timeout" { "timeout" } else { "provider_unavailable" });
                assert_eq!(error.payload["searchComplete"], false);
                if reason == "read_error" {
                    assert_eq!(error.payload["providerReadError"]["message"], "lost sibling");
                } else {
                    assert_eq!(error.payload["truncationReason"], reason);
                }
            }
        }

        #[test]
        fn selection_names_are_exact_while_general_find_retains_substring_matching() {
            let source = json!({"name":"Item 02"});
            let query = UiaQuery::from_object(source.as_object().unwrap()).unwrap();
            assert!(query.matches_name("Item 02 suffix"));
            assert!(query.matches_name("prefix ITEM 02"));
            for name in ["", "  ", "　"] {
                assert!(matches!(UiaQuery::selection_item(name), Err(err) if err.code == "validation_failed"));
            }
            let query = UiaQuery::selection_item("Item 02").unwrap();
            assert!(query.matches_name("Item 02"));
            assert!(!query.matches_name("Item 02 suffix"));
            assert!(!query.matches_name("prefix Item 02"));
            assert!(!query.matches_name("item 02"));
            let query = UiaQuery::selection_item(" Item 02 ").unwrap();
            assert!(query.matches_name(" Item 02 "));
            assert!(!query.matches_name("Item 02"));
            let query = UiaQuery::selection_item("選択 中文").unwrap();
            assert!(query.matches_name("選択 中文"));
            assert!(!query.matches_name("選択 中文 suffix"));
        }

        #[test]
        fn uia_query_rejects_runtime_id_drift_even_when_the_exact_label_is_unchanged() {
            for input in [json!({"runtimeIdHash":"A"}), json!({"runtimeIdHash":"A", "nameExact":"Save"})] {
                let query = UiaQuery::from_object(input.as_object().unwrap()).unwrap();
                let mut target = JsonObject::new();
                let err = query.bind_identity(&mut target, "B", "Save").unwrap_err();
                assert_eq!(err.code, "stale_target");
                assert_eq!(err.payload["mismatchedSelector"], "runtimeIdHash");
                assert!(target.is_empty());
                query.bind_identity(&mut target, "a", "Save").unwrap();
                assert_eq!(target["runtimeIdHash"], "a");
                let action = target_to_action_query(&target);
                let refind = UiaQuery::from_object(&action).unwrap();
                assert_eq!(refind.runtime_id_hash, Some("a"));
                let err = refind.bind_identity(&mut JsonObject::new(), "B", "Save").unwrap_err();
                assert_eq!(err.code, "stale_target");
            }
        }

        #[test]
        fn uia_query_checks_readback_before_using_fallbacks_or_binding_a_name() {
            let input = json!({
                "automationId":"ID", "className":"WinButton", "controlType":"Button", "name":"save",
            });
            let query = UiaQuery::from_object(input.as_object().unwrap()).unwrap();
            query.check_properties("id", Some("BUTTON"), "winbutton").unwrap();
            for (id, kind, class, field) in [
                ("Other", Some("Button"), "WinButton", "automationId"),
                ("ID", Some("Edit"), "WinButton", "controlType"),
                ("ID", Some("Button"), "", "className"),
            ] {
                let err = query.check_properties(id, kind, class).unwrap_err();
                assert_eq!(err.code, "stale_target");
                assert_eq!(err.payload["mismatchedSelector"], field);
                assert_eq!(err.payload["targetResolved"], false);
            }
            let mut target = JsonObject::new();
            let err = query.bind_identity(&mut target, "rid", "Cancel").unwrap_err();
            assert_eq!(err.payload["mismatchedSelector"], "name");
            assert!(target.is_empty());
            query.bind_identity(&mut target, "rid", "Save as").unwrap();
            assert_eq!(target["name"], "Save as");

            // A failed CurrentControlType read is not a match for the display fallback.
            let generic = UiaQuery { control_type: Some("Control"), ..Default::default() };
            assert_eq!(generic.check_properties("", None, "").unwrap_err().code, "stale_target");
            generic.check_properties("", Some("Control"), "").unwrap();
            UiaQuery::default().check_properties("", None, "").unwrap();
        }

        #[test]
        fn uia_query_exact_name_survives_target_cache_and_action_refind() {
            let input = json!({"nameExact":" Save 保存 ", "controlType":"Button"});
            let query = UiaQuery::from_object(input.as_object().unwrap()).unwrap();
            assert!(query.has_filter());
            let mut target = JsonObject::new();
            query.bind_identity(&mut target, "rid", " Save 保存 ").unwrap();
            assert_eq!(target["nameMatch"], "exact");
            assert_eq!(target["runtimeIdHash"], "rid");
            assert_ne!(target["targetId"], "uia:rid");
            let action = target_to_action_query(&target);
            let refind = UiaQuery::from_object(&action).unwrap();
            assert_eq!(refind.runtime_id_hash, Some("rid"));
            assert!(refind.matches_name(" Save 保存 "));
            for changed in ["", "Save 保存", " save 保存 ", " Save 保存 As"] {
                assert!(!refind.matches_name(changed));
                let mut stale = JsonObject::new();
                let err = query.bind_identity(&mut stale, "rid", changed).unwrap_err();
                assert_eq!(err.code, "stale_target");
                assert!(stale.is_empty());
            }
            let renamed = json!({"nameExact":"Save 保存"});
            let mut other = JsonObject::new();
            UiaQuery::from_object(renamed.as_object().unwrap()).unwrap()
                .bind_identity(&mut other, "rid", "Save 保存").unwrap();
            assert_ne!(other["targetId"], target["targetId"]);

            let substring = json!({"name":" save "});
            let mut original = JsonObject::new();
            UiaQuery::from_object(substring.as_object().unwrap()).unwrap()
                .bind_identity(&mut original, "rid", " Save 保存 ").unwrap();
            assert_eq!(original["targetId"], "uia:rid");
            let action = target_to_action_query(&original);
            assert!(UiaQuery::from_object(&action).unwrap().matches_name("SAVE 保存 As"));
        }

        #[test]
        fn uia_query_invalid_exact_names_stop_before_com() {
            for input in [json!({"nameExact":42}), json!({"nameExact":"　"}),
                json!({"name":"Save", "nameExact":"Save"})] {
                let err = uia_find(input.as_object().unwrap(), 50).unwrap_err();
                assert_eq!(err.code, "validation_failed");
                assert_eq!(err.payload["inputPath"], "$.query.nameExact");
                assert_eq!(err.payload["uiaInitializationAttempted"], false);
                assert_eq!(err.payload["visitedNodes"], 0);
            }
        }

        #[test]
        fn uia_find_rejects_empty_query_with_validation_failed() {
            let q = JsonObject::new();
            let err = uia_find(&q, 100).unwrap_err();
            assert_eq!(err.code, "validation_failed");
        }

        #[test]
        fn uia_query_rejects_non_string_selectors_and_blank_window_hash_before_com_or_foreground_scan() {
            for (key, bad_value) in [
                ("windowHandleHash", json!(123)),
                ("windowHandleHash", json!("")),
                ("windowHandleHash", json!("   ")),
                ("windowHandleHash", Value::Null),
                ("name", json!(123)),
                ("automationId", json!(456)),
                ("controlType", json!(true)),
                ("className", json!(["Edit"])),
                ("runtimeIdHash", json!({"id": "r1"})),
            ] {
                let mut q = JsonObject::new();
                q.insert("name".to_string(), json!("OK"));
                q.insert(key.to_string(), bad_value.clone());
                let err = uia_find(&q, 50).unwrap_err();
                assert_eq!(err.code, "validation_failed", "{key}: {bad_value}");
                assert_eq!(err.payload["inputPath"], json!(format!("$.query.{key}")));
                assert_eq!(err.payload["degradedReason"], json!("uia_query_selector_invalid"));
                for flag in [
                    "uiaInitializationAttempted",
                    "uiaSearchAttempted",
                    "targetResolved",
                    "searchComplete",
                    "observationCompleted",
                    "captureAttempted",
                    "captureProduced",
                    "dispatched",
                    "verified",
                    "minimizedWakeAttempted",
                    "minimizedWakeApplied",
                ] {
                    assert_eq!(err.payload[flag], json!(false), "{key}/{flag}");
                }
                assert_eq!(err.payload["visitedNodes"], json!(0));
                assert_eq!(err.payload["observationStatus"], json!("unavailable"));
                assert_eq!(err.payload.get("visualChangeObserved"), Some(&Value::Null));
            }

            // Stored targets created by element_to_target may contain empty strings for
            // omitted optional properties and null windowHandleHash; refind_or_stale remains compatible.
            let stored_target = json!({
                "windowHandleHash": Value::Null,
                "runtimeIdHash": "rid-1",
                "automationId": "",
                "controlType": "Button",
                "className": "",
                "name": "Save",
            })
            .as_object()
            .cloned()
            .unwrap();
            let action_query = target_to_action_query(&stored_target);
            let parsed = UiaQuery::from_object(&action_query).unwrap();
            assert_eq!(parsed.window_handle_hash, None);
            assert_eq!(parsed.runtime_id_hash, Some("rid-1"));
            assert_eq!(parsed.automation_id, None);
            assert_eq!(parsed.control_type, Some("Button"));
            assert_eq!(parsed.class_name, None);
            assert_eq!(parsed.name, Some("Save"));
        }

        #[test]
        fn uia_find_unknown_window_returns_target_not_found() {
            let mut q = JsonObject::new();
            q.insert("windowHandleHash".to_string(), json!("nonexistent-hwnd-hash"));
            q.insert("name".to_string(), json!("Submit"));
            let err = uia_find(&q, 100).unwrap_err();
            assert_eq!(err.code, "target_not_found");
            assert_eq!(err.payload["uiaFailureStage"], "root_resolution");
            assert_eq!(err.payload["uiaSearchTiming"]["budgetMs"], 100);
            assert!(err.payload["uiaSearchTiming"]["windowLookupMs"].is_u64());
            assert_eq!(err.payload["uiaSearchTiming"].get("elementFromHandleMs"), Some(&Value::Null));
            assert_eq!(err.payload["uiaSearchTiming"]["walkerInitializationMs"], 0);
            assert_eq!(err.payload["uiaSearchTiming"]["traversalMs"], 0);
            assert_eq!(err.payload["visitedNodes"], 0);
            assert_eq!(err.payload["searchComplete"], false);
            assert_eq!(err.payload["observationCompleted"], json!(false));
            assert_eq!(err.payload["observationStatus"], json!("unavailable"));
            assert_eq!(err.payload["captureRoute"], "none");
            for key in ["captureAttempted", "minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified"] {
                assert_eq!(err.payload[key], false, "{key}");
            }
            assert_eq!(err.payload.get("visualChangeObserved"), Some(&Value::Null));
        }

        #[test]
        fn semantic_actions_fail_before_dispatch_for_an_unresolved_window() {
            let target = json!({
                "windowHandleHash": "nonexistent-hwnd-hash", "name": "fixture"
            }).as_object().cloned().unwrap();
            for result in [
                uia_invoke(&target, 50),
                uia_scroll(&target, "left", 2, 50),
                uia_set_value(&target, "fixture", 50),
                uia_select(&target, "fixture", 50),
            ] {
                let err = result.unwrap_err();
                assert_eq!(err.payload["route"], json!("uia-semantic"));
                assert_eq!(err.payload["uiaFailureStage"], "root_resolution");
                assert_eq!(err.payload["uiaSearchTiming"]["budgetMs"], 50);
                assert_eq!(err.payload["searchComplete"], false);
                assert_eq!(err.payload["dispatched"], json!(false));
                assert_eq!(err.payload["dispatchStage"], json!("before_dispatch"));
                assert_eq!(err.payload["dispatchPrimitiveAttempts"], json!(0));
                assert_eq!(err.payload["partialDispatchPossible"], json!(false));
                assert_eq!(err.payload["verified"], json!(false));
                assert!(err.payload.contains_key("foregroundPreserved"));
                assert!(err.payload.contains_key("cursorPreserved"));
                assert!(!err.message.is_empty());
            }
        }

        #[test]
        fn tree_navigation_distinguishes_successful_null_from_provider_failure() {
            let end = unsafe { element_from_walk_result(S_OK, std::ptr::null_mut()) }.unwrap();
            assert!(end.is_none());
            assert!(unsafe {
                element_from_walk_result(
                    windows::Win32::Foundation::E_FAIL, std::ptr::null_mut(),
                )
            }.is_err());
        }

        #[test]
        fn uia_root_binding_obeys_the_original_deadline_and_records_only_attempted_calls() {
            let start = Instant::now();
            let deadline = start + Duration::from_millis(50);
            let unstarted = json!(UiaSearchTiming::new(50));
            for field in ["windowLookupMs", "elementFromHandleMs", "traversalDeadlineOperation"] {
                assert_eq!(unstarted.get(field), Some(&Value::Null));
            }
            for millis in [49, 50, 51] {
                let mut timing = UiaSearchTiming::new(50);
                let mut calls = 0;
                let now = std::cell::Cell::new(start + Duration::from_millis(millis));
                timing.window_lookup_ms = Some(millis);
                let result = timing.bind_window(deadline, || now.get(), || {
                    calls += 1;
                    now.set(now.get() + Duration::from_millis(2));
                });
                if millis == 49 {
                    assert!(result.is_ok());
                    assert_eq!(calls, 1);
                    assert_eq!(timing.element_from_handle_ms, Some(2));
                    assert!(now.get() >= deadline);
                } else {
                    assert_eq!(calls, 0);
                    let error = timing.setup_failure(result.unwrap_err(), "root_resolution", now.get() - start);
                    assert_eq!(error.code, "timeout");
                    let evidence = &error.payload["uiaSearchTiming"];
                    assert_eq!(evidence["windowLookupMs"], millis);
                    assert_eq!(evidence.get("elementFromHandleMs"), Some(&Value::Null));
                    assert_eq!(evidence["budgetExpiredBeforeTraversal"], true);
                }
            }
        }

        #[test]
        fn uia_traversal_stops_before_the_next_property_and_preserves_late_read_errors() {
            let deadline = Instant::now() + Duration::from_millis(50);
            let now = std::cell::Cell::new(deadline - Duration::from_millis(1));
            let mut budget = TraversalBudget::new(deadline, || now.get());
            assert_eq!(budget.read("CurrentAutomationId", || Ok(1)).unwrap(), Some(1));
            let late = budget.read("CurrentControlType", || {
                now.set(deadline);
                Ok("Button")
            }).unwrap();
            assert!(late.is_none());
            let skipped = budget.read::<()>("CurrentName", || panic!("started a late property read"));
            assert_eq!(skipped.unwrap(), None);
            assert_eq!(budget.crossed_by, Some("CurrentControlType"));

            now.set(deadline - Duration::from_millis(1));
            let mut budget = TraversalBudget::new(deadline, || now.get());
            let error = budget.read::<()>("GetFirstChildElement", || {
                now.set(deadline + Duration::from_millis(1));
                Err(ProviderError::unavailable("navigation failed"))
            }).unwrap_err();
            assert_eq!(error.message, "navigation failed");
            assert_eq!(budget.crossed_by, Some("GetFirstChildElement"));
        }

        #[test]
        fn uia_setup_timeout_records_the_last_attempted_stage_without_traversal() {
            let timing = UiaSearchTiming {
                root_resolution_ms: 10, walker_initialization_ms: 40, ..UiaSearchTiming::new(50)
            };
            let err = timing.setup_failure(
                uia_error("timeout", "Expired", "find"), "walker_initialization", Duration::from_millis(50),
            );
            assert_eq!(err.payload["uiaFailureStage"], "walker_initialization");
            assert_eq!(err.payload["uiaSearchTiming"]["budgetExpiredBeforeTraversal"], true);
            assert_eq!(err.payload["uiaSearchTiming"]["elapsedMs"], 50);
            assert_eq!(err.payload["visitedNodes"], 0);
            assert_eq!(err.payload["searchComplete"], false);
            assert_eq!(err.payload["observationStatus"], "incomplete");
            assert_eq!(err.payload["truncationReason"], "timeout");
        }

        #[test]
        fn uia_runtime_id_lookup_skips_unreadable_peers_without_proving_absence() {
            let now = Instant::now();
            for (index, candidate) in [(0, "RID"), (0, "other"), (1, "RID")] {
                let outcome = walk_breadth_first(
                    0, UiaSearchScope::Subtree, index,
                    TraversalBudget::new(now + Duration::from_millis(50), || now),
                    |node, budget| budget.matches_runtime_id("rid", index, || match node {
                        0 => Err(ProviderError::unavailable("no runtime ID")),
                        _ => Ok(candidate.to_string()),
                    }),
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        _ => None,
                    }),
                );
                assert_eq!(outcome.visited_nodes, if index == 0 { 2 } else { 1 });
                if index == 0 && candidate == "RID" {
                    outcome.check_read_error().unwrap();
                    assert_eq!(outcome.found, Some(1));
                    let mut evidence = JsonObject::new();
                    outcome.insert_evidence(&mut evidence);
                    assert_eq!(evidence["searchComplete"], false);
                    assert_eq!(evidence["providerReadError"]["message"], "no runtime ID");
                } else {
                    assert!(outcome.found.is_none());
                    let err = outcome.check_read_error().unwrap_err();
                    assert_eq!(err.code, "provider_unavailable");
                    assert_eq!(err.payload["observationCompleted"], false);
                    assert_eq!(err.payload["searchComplete"], false);
                }
            }
        }

        #[test]
        fn uia_runtime_id_lookup_preserves_navigation_failures_and_deadlines() {
            let deadline = Instant::now() + Duration::from_millis(50);
            for failure in ["navigation", "timeout", "late read"] {
                let now = std::cell::Cell::new(deadline - Duration::from_millis(1));
                let outcome = walk_breadth_first(
                    0, UiaSearchScope::Subtree, 0, TraversalBudget::new(deadline, || now.get()),
                    |_, budget| budget.matches_runtime_id("rid", 0, || {
                        if failure == "late read" { now.set(deadline); }
                        Err(ProviderError::unavailable("no runtime ID"))
                    }),
                    |_, _| match failure {
                        "navigation" => Err(ProviderError::unavailable("navigation failed")),
                        "timeout" => { now.set(deadline); Ok(Some(1)) }
                        _ => panic!("unexpected navigation after deadline"),
                    },
                );
                assert!(outcome.found.is_none());
                match failure {
                    "navigation" => assert_eq!(outcome.check_read_error().unwrap_err().message, "navigation failed"),
                    "timeout" => {
                        outcome.check_read_error().unwrap();
                        assert!(outcome.truncated_by_timeout);
                    }
                    _ => {
                        assert_eq!(outcome.check_read_error().unwrap_err().message, "no runtime ID");
                        assert_eq!(outcome.deadline_operation, Some("GetRuntimeId"));
                    }
                }
            }
        }

        #[test]
        fn uia_walk_first_child_hit_skips_sibling_navigation() {
            let now = Instant::now();
            let budget = TraversalBudget::new(now + Duration::from_millis(50), || now);
            let outcome = walk_breadth_first(
                0, UiaSearchScope::Subtree, 0, budget, |node, _| Ok(*node == 1),
                |node, step| match (*node, step) {
                    (0, WalkStep::FirstChild) => Ok(Some(1)),
                    _ => panic!("unexpected navigation after the first match"),
                },
            );
            assert_eq!(outcome.found, Some(1));
            assert_eq!(outcome.visited_nodes, 2);
            assert_eq!(outcome.max_depth_reached, 1);
            assert!(!outcome.is_truncated());
        }

        #[test]
        fn uia_list_pages_after_filtering_and_only_reads_returned_controls() {
            for (buttons, offset, expected, more) in [
                (50, 0, 50, false), (51, 0, 50, true), (51, 50, 1, false), (51, 51, 0, false),
            ] {
                let now = Instant::now();
                let budget = TraversalBudget::new(now + Duration::from_millis(50), || now);
                let mut page = ControlPage {
                    filter: ControlFilter { control_type: Some("bUtToN"), ..Default::default() },
                    unknown_filter: None, skip: offset, limit: 50, controls: Vec::new(),
                };
                let mut reads = Vec::new();
                let mut flags = 0;
                let outcome = walk_breadth_first(
                    0usize, UiaSearchScope::Descendants, 0, budget,
                    |node, budget| {
                        let kind = if node % 2 == 0 { "Button" } else { "Text" };
                        page.visit(kind, budget, |_| { flags += 1; None }, |_| panic!("unfiltered name"),
                            |_| panic!("unfiltered automation ID"), |_| panic!("unfiltered class"), |_, _, _| {
                            reads.push(*node);
                            let label = if *node == 102 { "Export" } else { "Open" };
                            Ok(Some(JsonObject::from_iter([("name".into(), json!(label))])))
                        })
                    },
                    |node, step| Ok(match step {
                        WalkStep::FirstChild if *node == 0 => Some(1),
                        WalkStep::NextSibling if *node < buttons * 2 => Some(*node + 1),
                        _ => None,
                    }),
                );
                assert_eq!(outcome.found.is_some(), more);
                assert_eq!(page.controls.len(), expected);
                assert_eq!(flags, expected * 3);
                assert!(page.controls.iter().all(|row| row.get("isEnabled") == Some(&Value::Null)));
                assert!(page.controls.iter().all(|row| row.get("isSelected") == Some(&Value::Null)));
                assert_eq!(reads, (1..=expected).map(|i| (i + offset) * 2).collect::<Vec<_>>());
                if offset == 50 {
                    assert_eq!(page.controls[0]["name"], "Export");
                }
            }
        }

        #[test]
        fn uia_list_class_samples_require_bstr_without_coercion() {
            assert_eq!(class_name_sample(Ok(VARIANT::from("Button"))).unwrap().to_string(), "Button");
            for value in [VARIANT::default(), VARIANT::from(1i32), VARIANT::from(true)] {
                assert_eq!(class_name_sample(Ok(value)), Err("read_failed"));
            }
            assert_eq!(class_name_sample(Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_FAIL))), Err("read_failed"));
        }

        #[test]
        fn uia_list_matches_full_class_names_before_paging_without_resampling() {
            let expected = format!("{}Button", "中".repeat(130));
            let matching = format!("{}bUtToN", "中".repeat(130));
            let now = Instant::now();
            let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
            let mut page = ControlPage {
                filter: ControlFilter { class_name: Some(&expected), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            for (index, class) in ["Button".to_owned(), format!("{matching} copy"), matching.clone(),
                matching.clone(), format!(" {matching}"), matching,
            ].iter().enumerate() {
                let done = page.visit("Button", &mut budget, |_| None,
                    |_| panic!("unfiltered name"), |_| panic!("unfiltered automation ID"),
                    |_| Ok(Some(Ok(BSTR::from(class.as_str())))), |_, _, _| {
                        assert_eq!(index, 3);
                        Ok(Some(JsonObject::new()))
                    }).unwrap();
                assert_eq!(done, index == 5);
            }
            assert_eq!(page.skip, 0);
            assert_eq!(page.controls.len(), 1);
            assert!(page.unknown_filter.is_none());
            page.filter.class_name = Some("é");
            assert!(!page.visit("Button", &mut budget, |_| None, |_| panic!("unfiltered name"),
                |_| panic!("unfiltered automation ID"), |_| Ok(Some(Ok(BSTR::from("É")))),
                |_, _, _| panic!("non-ASCII case must not match")).unwrap());
        }

        #[test]
        fn uia_list_unknown_class_cannot_consume_offset_and_known_mismatches_still_exclude() {
            let now = Instant::now();
            for (enabled, class, unknown) in [(Some(false), Err("read_failed"), false),
                (None, Ok("Other"), false), (Some(true), Err("read_failed"), true)] {
                let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
                let mut page = ControlPage {
                    filter: ControlFilter { class_name: Some("Button"), is_enabled: Some(true), ..Default::default() },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let done = page.visit("Button", &mut budget, |_| enabled, |_| panic!("unfiltered name"),
                    |_| panic!("unfiltered automation ID"), |_| Ok(Some(class.map(BSTR::from))),
                    |_, _, _| panic!("unexpected row read")).unwrap();
                assert_eq!(done, unknown);
                assert_eq!(page.unknown_filter, unknown.then_some("className"));
                assert_eq!(page.skip, 1);
                assert!(page.controls.is_empty());
            }
            let mut page = ControlPage {
                filter: ControlFilter { class_name: Some("Button"), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            let outcome = walk_breadth_first(0, UiaSearchScope::Descendants, 0,
                TraversalBudget::new(now + Duration::from_secs(1), || now),
                |_, budget| page.visit("Button", budget, |_| None, |_| panic!("unfiltered name"),
                    |_| panic!("unfiltered automation ID"), |_| Ok(Some(Err("read_failed"))),
                    |_, _, _| panic!("unexpected row read")),
                |node, step| Ok(match (*node, step) { (0, WalkStep::FirstChild) => Some(1), _ => None }));
            let mut evidence = JsonObject::new();
            page.insert_evidence(&outcome, &mut evidence);
            assert_eq!(evidence["searchComplete"], false);
            assert_eq!(evidence["truncationReason"], "class_name_unavailable");
        }

        #[test]
        fn uia_list_class_only_filter_keeps_protected_rows_without_reading_labels() {
            let now = Instant::now();
            let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
            let mut page = ControlPage {
                filter: ControlFilter { class_name: Some("Edit"), ..Default::default() },
                unknown_filter: None, skip: 0, limit: 1, controls: Vec::new(),
            };
            assert!(!page.visit("Edit", &mut budget, |_| None,
                |_| panic!("class filter must not read name"),
                |_| panic!("class filter must not read automation ID"),
                |_| Ok(Some(Ok(BSTR::from("Edit")))), |_, name, id| {
                    assert!(name.is_none() && id.is_none());
                    Ok(Some(JsonObject::from_iter([("labelsOmitted".into(), json!("protected_control"))])))
                }).unwrap());
            assert_eq!(page.controls.len(), 1);
            assert_eq!(page.controls[0]["labelsOmitted"], "protected_control");
            assert!(page.controls[0].get("name").is_none());
            assert!(page.unknown_filter.is_none());
        }

        #[test]
        fn uia_list_class_filter_discards_late_property_samples() {
            let deadline = Instant::now() + Duration::from_secs(1);
            let now = std::cell::Cell::new(deadline - Duration::from_millis(1));
            let mut budget = TraversalBudget::new(deadline, || now.get());
            let mut page = ControlPage {
                filter: ControlFilter { class_name: Some("Button"), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            assert!(!page.visit("Button", &mut budget, |_| None, |_| panic!("unfiltered name"),
                |_| panic!("unfiltered automation ID"), |budget| budget.read("ClassName", || {
                    now.set(deadline); Ok(Ok(BSTR::from("Button")))
                }), |_, _, _| panic!("late row")).unwrap());
            assert_eq!(page.skip, 1);
            assert!(page.controls.is_empty());
        }

        #[test]
        fn uia_list_matches_full_names_before_paging_and_reuses_the_sample() {
            let long = format!("{}Save 文档", "中".repeat(130));
            for (expected, exact, skip) in [("sAvE 文档", false, 1), (long.as_str(), true, 0)] {
                let now = Instant::now();
                let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
                let mut page = ControlPage {
                    filter: ControlFilter { name: Some(expected), exact_name: exact, ..Default::default() },
                    unknown_filter: None, skip, limit: 1, controls: Vec::new(),
                };
                for (i, name) in ["Open", "Save 文档 copy", &long, "Other", &long].into_iter().enumerate() {
                    let done = page.visit("Button", &mut budget, |_| None, |_| Ok(Some(Ok(BSTR::from(name)))),
                        |_| panic!("unfiltered automation ID"), |_| panic!("unfiltered class"), |_, sample, _| {
                            assert_eq!(i, 2);
                            let mut row = JsonObject::new();
                            bounded_control_text(&mut row, "name", sample.unwrap());
                            Ok(Some(row))
                        }).unwrap();
                    assert_eq!(done, i == 4);
                }
                assert_eq!(page.skip, 0);
                assert_eq!(page.controls.len(), 1);
                assert_eq!(page.controls[0]["namePreview"], "中".repeat(128));
                assert!(page.controls[0].get("name").is_none());
                assert!(page.unknown_filter.is_none());
            }
        }

        #[test]
        fn uia_list_matches_full_automation_ids_before_paging_and_reuses_the_sample() {
            let long = format!("{}Save", "中".repeat(130));
            let query = format!("{}sAvE", "中".repeat(130));
            let now = Instant::now();
            let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
            let mut page = ControlPage {
                filter: ControlFilter { automation_id: Some(&query), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            for (i, id) in ["Save".to_string(), format!("{long} copy"), long.clone(), long.clone(), format!(" {long}"), long].iter().enumerate() {
                let done = page.visit("Button", &mut budget, |_| None, |_| panic!("unfiltered name"),
                    |_| Ok(Some(Ok(BSTR::from(id.as_str())))), |_| panic!("unfiltered class"), |_, name, sample| {
                        assert_eq!(i, 3);
                        assert!(name.is_none());
                        let mut row = JsonObject::new();
                        bounded_control_text(&mut row, "automationId", sample.unwrap());
                        Ok(Some(row))
                    }).unwrap();
                assert_eq!(done, i == 5);
            }
            assert_eq!(page.skip, 0);
            assert_eq!(page.controls.len(), 1);
            assert_eq!(page.controls[0]["automationIdPreview"], "中".repeat(128));
            assert!(page.controls[0].get("automationId").is_none());
            assert!(page.unknown_filter.is_none());

            let mut page = ControlPage {
                filter: ControlFilter { automation_id: Some("é"), ..Default::default() },
                unknown_filter: None, skip: 0, limit: 1, controls: Vec::new(),
            };
            assert!(!page.visit("Button", &mut budget, |_| None, |_| panic!("unfiltered name"),
                |_| Ok(Some(Ok(BSTR::from("É")))), |_| panic!("unfiltered class"), |_, _, _| panic!("non-ASCII case must not match")).unwrap());
            assert!(page.controls.is_empty());
        }

        #[test]
        fn uia_list_automation_id_filter_preserves_protection_and_stops_on_unknown_labels() {
            for reason in ["protection_unknown", "read_failed"] {
                let now = Instant::now();
                let mut page = ControlPage {
                    filter: ControlFilter {
                        automation_id: Some("Save"), name: Some("Save"), is_enabled: Some(true), ..Default::default()
                    },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let outcome = walk_breadth_first(
                    0, UiaSearchScope::Descendants, 0, TraversalBudget::new(now + Duration::from_secs(1), || now),
                    |node, budget| page.visit("Button", budget,
                        |_| match node { 1 => None, 2 => Some(false), _ => Some(true) },
                        |_| Ok(Some(if *node == 1 { Err("read_failed") } else { Ok(BSTR::from("Save")) })),
                        |_| Ok(Some(match node {
                            1 => Ok(BSTR::from("Other")), // a known ID mismatch rules out unknown name and state
                            3 => Err("protected_control"),
                            4 => Err(reason),
                            _ => panic!("unexpected automation ID read"),
                        })),
                        |_| panic!("unfiltered class"), |_, _, _| panic!("unexpected row read")),
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (1..=3, WalkStep::NextSibling) => Some(*node + 1),
                        _ => None,
                    }),
                );
                let mut evidence = JsonObject::new();
                page.insert_evidence(&outcome, &mut evidence);
                assert_eq!(evidence["searchComplete"], false);
                assert_eq!(evidence["truncationReason"], "automation_id_unavailable");
                assert_eq!(page.skip, 1);
                assert!(page.controls.is_empty());
            }
        }

        #[test]
        fn uia_list_name_filter_excludes_protected_controls_and_stops_on_unknown_labels() {
            for reason in ["protection_unknown", "read_failed"] {
                let now = Instant::now();
                let mut page = ControlPage {
                    filter: ControlFilter { name: Some("Save"), is_enabled: Some(true), ..Default::default() },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let outcome = walk_breadth_first(
                    0, UiaSearchScope::Descendants, 0, TraversalBudget::new(now + Duration::from_secs(1), || now),
                    |node, budget| page.visit("Button", budget,
                        |_| match node { 1 => None, 2 => Some(false), _ => Some(true) },
                        |_| Ok(Some(match node {
                            1 => Ok(BSTR::from("Open")), // a known mismatch rules out an unknown enabled state
                            3 => Err("protected_control"),
                            4 => Err(reason),
                            _ => panic!("unexpected name read"),
                        })),
                        |_| panic!("unfiltered automation ID"), |_| panic!("unfiltered class"), |_, _, _| panic!("unexpected row read")),
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (1..=3, WalkStep::NextSibling) => Some(*node + 1),
                        _ => None,
                    }),
                );
                let mut evidence = JsonObject::new();
                page.insert_evidence(&outcome, &mut evidence);
                assert_eq!(evidence["searchComplete"], false);
                assert_eq!(evidence["truncationReason"], "name_unavailable");
                assert_eq!(page.skip, 1);
                assert!(page.controls.is_empty());
            }
        }

        #[test]
        fn uia_list_filters_states_before_offset_and_stops_on_undecidable_matches() {
            for (last, reason) in [(Some(false), None), (Some(true), Some("result_limit")), (None, Some("state_unknown"))] {
                let now = Instant::now();
                let mut page = ControlPage {
                    filter: ControlFilter { control_type: Some("Button"), is_enabled: Some(true), is_offscreen: Some(false), ..Default::default() },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let mut samples = Vec::new();
                let outcome = walk_breadth_first(
                    0, UiaSearchScope::Descendants, 0, TraversalBudget::new(now + Duration::from_secs(1), || now),
                    |node, budget| {
                        let (kind, enabled, offscreen) = match node {
                            1 => ("Text", None, None),
                            2 => ("Button", None, Some(true)), // a known mismatch rules this out
                            3 | 4 => ("Button", Some(true), Some(false)),
                            5 => ("Button", last, Some(false)),
                            _ => unreachable!(),
                        };
                        page.visit(kind, budget, |property| {
                            samples.push((*node, property));
                            if property == UIA_IsEnabledPropertyId { enabled }
                            else if property == UIA_IsOffscreenPropertyId { offscreen }
                            else { assert_eq!(property, UIA_SelectionItemIsSelectedPropertyId); None }
                        }, |_| panic!("unfiltered name"), |_| panic!("unfiltered automation ID"), |_| panic!("unfiltered class"), |_, _, _| {
                            assert_eq!(*node, 4);
                            Ok(Some(JsonObject::new()))
                        })
                    },
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (1..=4, WalkStep::NextSibling) => Some(*node + 1),
                        _ => None,
                    }),
                );
                assert_eq!(samples, [(2,UIA_IsEnabledPropertyId),(2,UIA_IsOffscreenPropertyId),
                    (3,UIA_IsEnabledPropertyId),(3,UIA_IsOffscreenPropertyId),
                    (4,UIA_IsEnabledPropertyId),(4,UIA_IsOffscreenPropertyId),(4,UIA_SelectionItemIsSelectedPropertyId),
                    (5,UIA_IsEnabledPropertyId)].into_iter()
                    .chain((last != Some(false)).then_some((5,UIA_IsOffscreenPropertyId))).collect::<Vec<_>>());
                assert_eq!(page.controls, [json!({"isEnabled":true,"isOffscreen":false,"isSelected":null})]);
                let mut evidence = JsonObject::new();
                page.insert_evidence(&outcome, &mut evidence);
                assert_eq!(evidence["searchComplete"], reason.is_none());
                assert_eq!(evidence.get("truncationReason").and_then(Value::as_str), reason);
                assert_eq!(evidence.get("unknownState").and_then(Value::as_str), last.is_none().then_some("isEnabled"));
            }
        }

        #[test]
        fn uia_list_selection_filters_before_offset_and_limit_without_resampling_matches() {
            for selected in [false, true] {
                let now = Instant::now();
                let mut page = ControlPage {
                    filter: ControlFilter { is_selected: Some(selected), ..Default::default() },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let mut selection_reads = Vec::new();
                let mut row_reads = Vec::new();
                let outcome = walk_breadth_first(
                    0usize, UiaSearchScope::Descendants, 0,
                    TraversalBudget::new(now + Duration::from_secs(1), || now),
                    |node, budget| page.visit("TabItem", budget, |property| {
                        if property == UIA_SelectionItemIsSelectedPropertyId {
                            // A returned row must retain the matched sample, not re-read it.
                            assert!(!selection_reads.contains(node));
                            selection_reads.push(*node);
                            Some(if *node == 1 { !selected } else { selected })
                        } else {
                            assert!(property == UIA_IsEnabledPropertyId || property == UIA_IsOffscreenPropertyId);
                            None
                        }
                    }, |_| panic!("unfiltered name"), |_| panic!("unfiltered automation ID"),
                        |_| panic!("unfiltered class"), |_, _, _| {
                            row_reads.push(*node);
                            Ok(Some(JsonObject::new()))
                        }),
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (1..=3, WalkStep::NextSibling) => Some(*node + 1),
                        _ => None,
                    }),
                );
                assert_eq!(selection_reads, [1,2,3,4]);
                assert_eq!(row_reads, [3]);
                assert_eq!(page.skip, 0);
                assert_eq!(page.controls, [json!({"isEnabled":null,"isOffscreen":null,"isSelected":selected})]);
                let mut evidence = JsonObject::new();
                page.insert_evidence(&outcome, &mut evidence);
                assert_eq!(evidence["searchComplete"], false);
                assert_eq!(evidence["truncationReason"], "result_limit");
                assert!(!evidence.contains_key("unknownState"));
            }
        }

        #[test]
        fn uia_list_unknown_selection_never_matches_false_or_consumes_an_offset() {
            for selected in [false, true] {
                let now = Instant::now();
                let mut page = ControlPage {
                    filter: ControlFilter { is_selected: Some(selected), ..Default::default() },
                    unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
                };
                let outcome = walk_breadth_first(
                    0usize, UiaSearchScope::Descendants, 0,
                    TraversalBudget::new(now + Duration::from_secs(1), || now),
                    |_, budget| page.visit("TabItem", budget, |property| {
                        assert_eq!(property, UIA_SelectionItemIsSelectedPropertyId);
                        None
                    }, |_| panic!("unfiltered name"), |_| panic!("unfiltered automation ID"),
                        |_| panic!("unfiltered class"), |_, _, _| panic!("unknown selection reached row read")),
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        _ => panic!("unknown selection must stop paging"),
                    }),
                );
                assert_eq!(page.skip, 1);
                assert!(page.controls.is_empty());
                let mut evidence = JsonObject::new();
                page.insert_evidence(&outcome, &mut evidence);
                assert_eq!(evidence["searchComplete"], false);
                assert_eq!(evidence["truncationReason"], "state_unknown");
                assert_eq!(evidence["unknownState"], "isSelected");
            }
        }

        #[test]
        fn uia_list_selection_known_mismatch_excludes_unknown_peer_conditions() {
            let now = Instant::now();
            let mut page = ControlPage {
                filter: ControlFilter { is_enabled: Some(true), is_selected: Some(true), name:Some("Save"), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
            // Unknown enabled cannot block a definite selection mismatch.
            assert!(!page.visit("TabItem", &mut budget, |property| {
                if property == UIA_IsEnabledPropertyId { None }
                else { assert_eq!(property, UIA_SelectionItemIsSelectedPropertyId); Some(false) }
            }, |_| panic!("known mismatch must not read the name"), |_| panic!("unfiltered automation ID"),
                |_| panic!("unfiltered class"), |_, _, _| panic!("mismatch reached row read")).unwrap());
            // Conversely, a known name mismatch can rule out unknown selection.
            assert!(!page.visit("TabItem", &mut budget, |property| {
                if property == UIA_IsEnabledPropertyId { Some(true) }
                else { assert_eq!(property, UIA_SelectionItemIsSelectedPropertyId); None }
            }, |_| Ok(Some(Ok(BSTR::from("Open")))), |_| panic!("unfiltered automation ID"),
                |_| panic!("unfiltered class"), |_, _, _| panic!("mismatch reached row read")).unwrap());
            assert_eq!(page.skip, 1);
            assert_eq!(page.unknown_filter, None);
            assert!(page.controls.is_empty());
        }

        #[test]
        fn uia_list_unknown_is_not_false_and_cannot_consume_an_offset() {
            let now = Instant::now();
            let mut budget = TraversalBudget::new(now + Duration::from_secs(1), || now);
            let mut page = ControlPage {
                filter: ControlFilter { is_offscreen: Some(false), ..Default::default() },
                unknown_filter: None, skip: 1, limit: 1, controls: Vec::new(),
            };
            assert!(page.visit("Button", &mut budget, |property| {
                assert_eq!(property, UIA_IsOffscreenPropertyId);
                None
            }, |_| panic!("unfiltered name"), |_| panic!("unfiltered automation ID"),
                |_| panic!("unfiltered class"), |_, _, _| panic!("unexpected row read")).unwrap());
            assert_eq!(page.skip, 1);
            assert_eq!(page.unknown_filter, Some("isOffscreen"));
        }

        #[test]
        fn uia_walk_preserves_peer_priority_scope_and_match_index() {
            // Root 0 has children 1 and 2. Their children are 3 and 4 respectively.
            for (scope, index, expected) in [
                (UiaSearchScope::Subtree, 0, 0), (UiaSearchScope::Subtree, 1, 2),
                (UiaSearchScope::Descendants, 0, 2), (UiaSearchScope::Descendants, 1, 3),
                (UiaSearchScope::Descendants, 2, 4),
            ] {
                let now = Instant::now();
                let budget = TraversalBudget::new(now + Duration::from_millis(50), || now);
                let mut checked = Vec::new();
                let outcome = walk_breadth_first(
                    0usize, scope, index, budget,
                    |node, _| { checked.push(*node); Ok(*node != 1) },
                    |node, step| Ok(match (*node, step) {
                        (0, WalkStep::FirstChild) => Some(1),
                        (1, WalkStep::NextSibling) => Some(2),
                        (1, WalkStep::FirstChild) => Some(3),
                        (2, WalkStep::FirstChild) => Some(4),
                        _ => None,
                    }),
                );
                assert_eq!(outcome.found, Some(expected));
                assert_eq!(outcome.visited_nodes, expected + 1);
                let first = usize::from(matches!(scope, UiaSearchScope::Descendants));
                assert_eq!(checked, (first..=expected).collect::<Vec<_>>());
            }
        }

        #[test]
        fn uia_walk_rejects_late_siblings_and_keeps_navigation_errors() {
            for failure in [false, true] {
                let start = Instant::now();
                let now = std::cell::Cell::new(start);
                let deadline = start + Duration::from_millis(50);
                let budget = TraversalBudget::new(deadline, || now.get());
                let mut outcome = walk_breadth_first(
                    0, UiaSearchScope::Subtree, 0, budget, |node, _| Ok(*node == 2),
                    |node, step| match (*node, step) {
                        (0, WalkStep::FirstChild) => Ok(Some(1)),
                        (1, WalkStep::NextSibling) => {
                            now.set(deadline);
                            if failure { Err(ProviderError::unavailable("navigation failed")) } else { Ok(Some(2)) }
                        }
                        _ => panic!("navigation after deadline"),
                    },
                );
                outcome.finish_by(deadline, now.get());
                assert!(outcome.found.is_none());
                assert_eq!(outcome.visited_nodes, 2);
                assert_eq!(outcome.deadline_operation, Some("GetNextSiblingElement"));
                assert_eq!(outcome.truncation_reason(), Some("timeout"));
                assert_eq!(outcome.read_error.is_some(), failure);
            }
        }

        #[test]
        fn uia_walk_reports_incomplete_search_at_depth_and_node_limits() {
            for deep in [false, true] {
                let now = Instant::now();
                let budget = TraversalBudget::new(now + Duration::from_millis(50), || now);
                let outcome = walk_breadth_first(
                    0usize, UiaSearchScope::Subtree, 0, budget, |_, _| Ok(false),
                    |node, step| Ok(match step {
                        WalkStep::FirstChild if deep || *node == 0 => Some(*node + 1),
                        WalkStep::NextSibling if !deep => Some(*node + 1),
                        _ => None,
                    }),
                );
                let mut evidence = JsonObject::new();
                outcome.insert_evidence(&mut evidence);
                assert_eq!(evidence["searchComplete"], false);
                if deep {
                    assert_eq!(outcome.max_depth_reached, MAX_TRAVERSAL_DEPTH);
                    assert_eq!(outcome.visited_nodes, MAX_TRAVERSAL_DEPTH + 1);
                    assert_eq!(outcome.truncation_reason(), Some("depth_limit"));
                } else {
                    assert_eq!(outcome.visited_nodes, MAX_TRAVERSAL_NODES);
                    assert_eq!(outcome.truncation_reason(), Some("node_limit"));
                }
            }
        }

        #[test]
        fn uia_search_completeness_requires_no_truncation_or_read_error() {
            let mut outcome: WalkOutcome = WalkOutcome {
                found: None, visited_nodes: 1, max_depth_reached: 0,
                truncated_by_nodes: false, truncated_by_depth: false, truncated_by_timeout: false,
                deadline_operation: None, read_error: None, deferred_id_error: None, search_timing: None,
            };
            let mut evidence = JsonObject::new();
            outcome.insert_evidence(&mut evidence);
            assert_eq!(evidence["searchComplete"], json!(true));
            assert!(!evidence.contains_key("uiaSearchTiming"));
            outcome.read_error = Some(ProviderError::unavailable("Tree read failed."));
            outcome.insert_evidence(&mut evidence);
            assert_eq!(evidence["searchComplete"], json!(false));
            assert_eq!(evidence["providerReadError"]["code"], json!("provider_unavailable"));
            outcome.read_error = None;
            let deadline = Instant::now() + Duration::from_millis(1);
            outcome.finish_by(deadline, deadline - Duration::from_nanos(1));
            assert!(!outcome.is_truncated());
            outcome.finish_by(deadline, deadline);
            outcome.insert_evidence(&mut evidence);
            assert_eq!(evidence["searchComplete"], json!(false));
            assert_eq!(evidence["truncationReason"], json!("timeout"));
            outcome.search_timing = Some(UiaSearchTiming {
                root_resolution_ms: 60, elapsed_ms: 60, budget_expired_before_traversal: true,
                scope: "synthetic", ..UiaSearchTiming::new(50)
            });
            outcome.insert_evidence(&mut evidence);
            assert_eq!(evidence["uiaSearchTiming"]["budgetMs"], json!(50));
            assert_eq!(evidence["uiaSearchTiming"]["rootResolutionMs"], json!(60));
            assert_eq!(evidence["uiaSearchTiming"]["walkerInitializationMs"], json!(0));
            assert_eq!(evidence["uiaSearchTiming"]["traversalMs"], json!(0));
            assert_eq!(evidence["uiaSearchTiming"]["budgetExpiredBeforeTraversal"], json!(true));
            assert_eq!(evidence["searchComplete"], json!(false));
        }

        #[test]
        fn uia_actions_return_stale_target_for_missing_window() {
            let mut target = JsonObject::new();
            target.insert("windowHandleHash".to_string(), json!("missing-window-123"));
            target.insert("name".to_string(), json!("OK"));

            assert_eq!(uia_invoke(&target, 100).unwrap_err().code, "stale_target");
            assert_eq!(
                uia_scroll(&target, "down", 1, 100).unwrap_err().code,
                "stale_target"
            );
            assert_eq!(
                uia_set_value(&target, "hello", 100).unwrap_err().code,
                "stale_target"
            );
            assert_eq!(
                uia_select(&target, "Item1", 100).unwrap_err().code,
                "stale_target"
            );
        }

        #[test]
        fn uia_scroll_rejects_invalid_direction_before_lookup() {
            let target = JsonObject::new();
            let err = uia_scroll(&target, "diagonal", 1, 100).unwrap_err();
            assert_eq!(err.code, "validation_failed");
        }

        #[test]
        fn target_to_action_query_extracts_non_null_selectors() {
            let mut target = JsonObject::new();
            target.insert("windowHandleHash".to_string(), json!("h1"));
            target.insert("runtimeIdHash".to_string(), json!("r1"));
            target.insert("automationId".to_string(), Value::Null);
            target.insert("name".to_string(), json!("Save"));
            target.insert("ignoredField".to_string(), json!("x"));

            let q = target_to_action_query(&target);
            assert_eq!(q.get("windowHandleHash"), Some(&json!("h1")));
            assert_eq!(q.get("runtimeIdHash"), Some(&json!("r1")));
            assert_eq!(q.get("name"), Some(&json!("Save")));
            assert!(!q.contains_key("automationId"));
            assert!(!q.contains_key("ignoredField"));
        }
    }
}

#[cfg(windows)]
pub use imp::{uia_find, uia_invoke, uia_read, uia_read_with_options, uia_read_with_text_offset, uia_read_with_text_scope, uia_scroll, uia_scroll_into_view, uia_select, uia_set_expansion, uia_set_toggle_state, uia_set_scroll_percent, uia_set_range_value, uia_set_value};

#[cfg(windows)]
pub(crate) use imp::{ComGuard, WaitReader, create_automation, uia_list};

#[derive(Clone, Copy, Default)]
pub(crate) enum StateProperty {
    #[default]
    Toggle,
    Expansion,
    RangeValue,
    ValueEquals,
    Enabled,
    Offscreen,
    Selected,
}

impl StateProperty {
    fn action(self) -> &'static str {
        match self {
            Self::Toggle => "read_toggle_state",
            Self::Expansion => "read_expansion_state",
            Self::RangeValue => "read_range_value",
            Self::ValueEquals => "compare_value",
            Self::Enabled => "read_enabled",
            Self::Offscreen => "read_offscreen",
            Self::Selected => "read_selected",
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::Toggle => "IUIAutomationTogglePattern.CurrentToggleState",
            Self::Expansion => "IUIAutomationElement.GetCurrentPropertyValueEx(ExpandCollapse.ExpandCollapseState, true)",
            Self::RangeValue => "IUIAutomationElement.GetCurrentPropertyValueEx(RangeValue.Value, true)",
            Self::ValueEquals => "IUIAutomationElement.GetCurrentPropertyValueEx(Value.Value, true)",
            Self::Enabled => "IUIAutomationElement.GetCurrentPropertyValueEx(IsEnabled, true)",
            Self::Offscreen => "IUIAutomationElement.GetCurrentPropertyValueEx(IsOffscreen, true)",
            Self::Selected => "IUIAutomationElement.GetCurrentPropertyValueEx(SelectionItem.IsSelected, true)",
        }
    }

    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Toggle => "toggleState",
            Self::Expansion => "expansionState",
            Self::RangeValue => "rangeValue",
            Self::ValueEquals => "valueMatches",
            Self::Enabled => "isEnabled",
            Self::Offscreen => "isOffscreen",
            Self::Selected => "isSelected",
        }
    }

    fn observation(self) -> &'static str {
        match self {
            Self::Toggle => "toggleStateObservation",
            Self::Expansion => "expansionStateObservation",
            Self::RangeValue => "rangeValueObservation",
            Self::ValueEquals => "valueObservation",
            Self::Enabled => "enabledObservation",
            Self::Offscreen => "offscreenObservation",
            Self::Selected => "selectedObservation",
        }
    }
}

fn mark_state_read_only(payload: &mut crate::types::JsonObject, property: StateProperty) {
    use serde_json::{Value, json};
    crate::providers::screenshot::mark_capture_not_attempted(payload);
    payload.insert("provider".into(), json!("windows-rust"));
    payload.insert("mode".into(), json!("rust-uia"));
    payload.insert("route".into(), json!("uia"));
    payload.insert("action".into(), json!(property.action()));
    for key in ["minimizedWakeAttempted", "minimizedWakeApplied", "dispatched", "verified"] {
        payload.insert(key.into(), json!(false));
    }
    payload.insert("visualChangeObserved".into(), Value::Null);
}

#[cfg(not(windows))]
#[derive(Default)]
pub(crate) struct WaitReader {}

#[cfg(not(windows))]
impl WaitReader {
    pub(crate) fn value_equals(
        &mut self, query: &crate::types::JsonObject, _expected: &str, timeout_ms: u64,
    ) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
        self.read(StateProperty::ValueEquals, query, timeout_ms)
    }

    pub(crate) fn find(
        &mut self, query: &crate::types::JsonObject, timeout_ms: u64,
    ) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
        uia_find(query, timeout_ms)
    }

    pub(crate) fn read(
        &mut self, property: StateProperty, query: &crate::types::JsonObject, _timeout_ms: u64,
    ) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
        use serde_json::{Value, json};
        let before = crate::providers::window::SessionSnapshot::capture();
        let mut error = crate::providers::ProviderError::unavailable(
            "COM IUIAutomation provider is only available on Windows.",
        );
        let payload = &mut error.payload;
        mark_state_read_only(payload, property);
        payload.insert("requestedIndex".into(), query.get("index").cloned().unwrap_or(json!(0)));
        payload.insert("uiaStateIdentityScope".into(), json!("top_level_handle_thread_process_snapshots"));
        payload.insert("uiaStateIdentityPhase".into(), json!("not_checked"));
        payload.insert("uiaStateIdentityMatched".into(), Value::Null);
        payload.insert(property.field().into(), Value::Null);
        payload.insert(property.observation().into(), json!({
            "method": property.method(),
            "readAttempted": false, "readCompleted": false, "rawState": null,
            "hresult": null, "error": error.message, "elapsedMs": 0,
        }));
        for key in ["uiaInitializationAttempted", "uiaSearchAttempted", "targetResolved", "searchComplete", "observationCompleted"] {
            payload.insert(key.into(), json!(false));
        }
        payload.insert("observationStatus".into(), json!("unavailable"));
        crate::providers::window::SessionSnapshot::capture().observation_since(before).attach(payload, false);
        Err(error)
    }
}

#[cfg(not(windows))]
pub(crate) fn uia_list(
    _root: ControlListRoot<'_>, _filter: ControlFilter<'_>, _offset: usize, _limit: usize, _timeout_ms: u64,
) -> Result<(Vec<serde_json::Value>, crate::types::JsonObject), crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_find(
    _query: &crate::types::JsonObject,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_read(
    _target: &crate::types::JsonObject, _include_value: bool, _include_text: bool, _include_range_value: bool, _max_chars: usize, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_read_with_text_scope(
    _target: &crate::types::JsonObject, _include_value: bool, _include_text: bool, _selection_text: bool,
    _include_range_value: bool, _max_chars: usize, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_read_with_options(
    _target: &crate::types::JsonObject, _include_value: bool, _include_text: bool, _selection_text: bool,
    _include_range_value: bool, _include_scroll: bool, _max_chars: usize, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_read_with_text_offset(
    _target: &crate::types::JsonObject, _include_value: bool, _include_text: bool, _selection_text: bool,
    _include_range_value: bool, _include_scroll: bool, _max_chars: usize, _timeout_ms: u64, _text_offset: usize,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_invoke(
    target: &crate::types::JsonObject,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    unavailable_action(target)
}

#[cfg(not(windows))]
pub fn uia_scroll(
    target: &crate::types::JsonObject,
    _direction: &str,
    _amount: usize,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    unavailable_action(target)
}

#[cfg(not(windows))]
pub fn uia_scroll_into_view(
    target: &crate::types::JsonObject, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_scroll_item_readback", |_| {
        let mut error = crate::providers::ProviderError::unavailable(
            "COM IUIAutomation provider is only available on Windows.",
        );
        attach_scroll_item_readback(&mut error.payload, None, None, false);
        Err(error)
    })
}

#[cfg(not(windows))]
pub fn uia_set_toggle_state(
    target: &crate::types::JsonObject, on: bool, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_toggle_readback", |_| {
        let mut error = crate::providers::ProviderError::unavailable(
            "COM IUIAutomation provider is only available on Windows.",
        );
        attach_set_toggle_readback(&mut error.payload, None, None, on, false, false);
        Err(error)
    })
}

#[cfg(not(windows))]
pub fn uia_set_expansion(
    target: &crate::types::JsonObject, expand: bool, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_expansion_readback", |_| {
        let mut error = crate::providers::ProviderError::unavailable(
            "COM IUIAutomation provider is only available on Windows.",
        );
        for key in ["expansionStateBefore", "expansionStateAfter", "expansionChangeObserved"] {
            error.payload.insert(key.into(), serde_json::Value::Null);
        }
        error.payload.insert("expectedExpansionState".into(), serde_json::json!(if expand { "expanded" } else { "collapsed" }));
        error.payload.insert("expansionVerified".into(), serde_json::json!(false));
        error.payload.insert("expansionSetAcknowledged".into(), serde_json::json!(false));
        error.payload.insert("expansionAlreadySatisfied".into(), serde_json::json!(false));
        Err(error)
    })
}

#[cfg(not(windows))]
pub fn uia_set_scroll_percent(
    target: &crate::types::JsonObject, horizontal: Option<f64>, vertical: Option<f64>, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_set_scroll_percent_readback", |_| {
        let mut error = validate_scroll_percent_input(horizontal, vertical).err().unwrap_or_else(||
            crate::providers::ProviderError::unavailable("COM IUIAutomation provider is only available on Windows."));
        attach_scroll_percent_readback(&mut error.payload, (horizontal, vertical), (None, None), (None, None), false, false);
        Err(error)
    })
}

#[cfg(not(windows))]
pub fn uia_set_range_value(
    target: &crate::types::JsonObject, value: f64, _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_range_value_readback", |_| {
        let mut error = if value.is_finite() {
            crate::providers::ProviderError::unavailable("COM IUIAutomation provider is only available on Windows.")
        } else {
            let mut payload = crate::types::JsonObject::new();
            payload.insert("inputPath".into(), serde_json::json!("$.rangeValue"));
            crate::providers::ProviderError::new(
                "validation_failed", "The requested range value must be finite.", payload,
            )
        };
        attach_range_value_readback(&mut error.payload, &Err("not_attempted"), &Err("not_attempted"), value, false);
        Err(error)
    })
}

#[cfg(not(windows))]
pub fn uia_set_value(
    target: &crate::types::JsonObject,
    _value: &str,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    unavailable_action(target)
}

#[cfg(not(windows))]
pub fn uia_select(
    target: &crate::types::JsonObject,
    _value: &str,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    unavailable_action(target)
}

#[cfg(not(windows))]
fn unavailable_action(
    target: &crate::types::JsonObject,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    super::action_evidence::observe_action(target, "uia-semantic", "uia_api_ack_only", |_| {
        Err(crate::providers::ProviderError::unavailable(
            "COM IUIAutomation provider is only available on Windows.",
        ))
    })
}
