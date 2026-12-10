#[cfg(windows)]
mod imp {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, SAFEARRAY,
    };
    use windows::Win32::System::Ole::{
        SafeArrayAccessData, SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound,
        SafeArrayUnaccessData,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
        IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
        IUIAutomationTreeWalker, IUIAutomationValuePattern, ScrollAmount_NoAmount,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, UIA_ButtonControlTypeId,
        UIA_CONTROLTYPE_ID, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
        UIA_CustomControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_GroupControlTypeId,
        UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId, UIA_InvokePatternId,
        UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId,
        UIA_MenuControlTypeId, UIA_MenuItemControlTypeId, UIA_PaneControlTypeId,
        UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId, UIA_ScrollPatternId,
        UIA_SelectionItemPatternId, UIA_SliderControlTypeId, UIA_TabControlTypeId,
        UIA_TabItemControlTypeId, UIA_TextControlTypeId, UIA_TogglePatternId,
        UIA_ToolBarControlTypeId, UIA_TreeControlTypeId, UIA_TreeItemControlTypeId,
        UIA_ValuePatternId, UIA_WindowControlTypeId,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::BSTR;

    use crate::providers::window::{find_window_by_hash, hash_handle_from_hwnd};
    use crate::providers::{ProviderError, bounds_object, hash_text_16};
    use crate::types::JsonObject;

    const MAX_TRAVERSAL_NODES: usize = 2_000;
    const MAX_TRAVERSAL_DEPTH: usize = 24;

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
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

    fn create_automation() -> Result<IUIAutomation, ProviderError> {
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| ProviderError::unavailable(format!("CoCreateInstance(CUIAutomation) failed: {e}")))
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

    fn element_runtime_id_hash(el: &IUIAutomationElement) -> String {
        let Ok(raw_sa) = (unsafe { el.GetRuntimeId() }) else {
            return hash_text_16("uia:unknown");
        };
        if raw_sa.is_null() {
            return hash_text_16("uia:empty");
        }
        let guard = SafeArrayGuard(raw_sa);
        let Ok(lbound) = (unsafe { SafeArrayGetLBound(guard.0, 1) }) else {
            return hash_text_16("uia:lbound");
        };
        let Ok(ubound) = (unsafe { SafeArrayGetUBound(guard.0, 1) }) else {
            return hash_text_16("uia:ubound");
        };
        let count = (ubound - lbound + 1).max(0) as usize;
        let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if unsafe { SafeArrayAccessData(guard.0, &mut data_ptr) }.is_err() || data_ptr.is_null() {
            return hash_text_16("uia:access");
        }
        let slice = unsafe { std::slice::from_raw_parts(data_ptr.cast::<i32>(), count) };
        let mut joined = String::new();
        for (idx, part) in slice.iter().enumerate() {
            if idx > 0 {
                joined.push('.');
            }
            joined.push_str(&part.to_string());
        }
        let _ = unsafe { SafeArrayUnaccessData(guard.0) };
        hash_text_16(&format!("uia:{joined}"))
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
        patterns
    }

    fn element_to_target(
        el: &IUIAutomationElement,
        window_handle_hash: Option<&str>,
        root_scope: &str,
    ) -> JsonObject {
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
            .unwrap_or("Control");
        let rect = unsafe { el.CurrentBoundingRectangle() }.unwrap_or_default();
        let is_enabled = unsafe { el.CurrentIsEnabled() }.is_ok_and(|b| b.as_bool());
        let is_offscreen = unsafe { el.CurrentIsOffscreen() }.is_ok_and(|b| b.as_bool());
        let runtime_id_hash = element_runtime_id_hash(el);
        let patterns = supported_patterns(el);

        let mut target = JsonObject::new();
        target.insert(
            "targetId".to_string(),
            json!(format!("uia:{runtime_id_hash}")),
        );
        target.insert("name".to_string(), json!(name));
        target.insert("automationId".to_string(), json!(automation_id));
        target.insert("controlType".to_string(), json!(ctrl_type));
        target.insert("className".to_string(), json!(class_name));
        target.insert("runtimeIdHash".to_string(), json!(runtime_id_hash));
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
        target.insert("isEnabled".to_string(), json!(is_enabled));
        target.insert("isOffscreen".to_string(), json!(is_offscreen));
        target.insert("supportedPatterns".to_string(), json!(patterns));
        target
    }

    struct UiaQuery<'a> {
        name: Option<&'a str>,
        automation_id: Option<&'a str>,
        control_type: Option<&'a str>,
        class_name: Option<&'a str>,
        runtime_id_hash: Option<&'a str>,
        window_handle_hash: Option<&'a str>,
        index: usize,
    }

    impl<'a> UiaQuery<'a> {
        fn from_object(query: &'a JsonObject) -> Self {
            let non_empty = |key: &str| {
                query
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            };
            let index = query
                .get("index")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize;
            Self {
                name: non_empty("name"),
                automation_id: non_empty("automationId"),
                control_type: non_empty("controlType"),
                class_name: non_empty("className"),
                runtime_id_hash: non_empty("runtimeIdHash"),
                window_handle_hash: non_empty("windowHandleHash"),
                index,
            }
        }

        fn has_filter(&self) -> bool {
            self.name.is_some()
                || self.automation_id.is_some()
                || self.control_type.is_some()
                || self.class_name.is_some()
                || self.runtime_id_hash.is_some()
        }

        fn matches(&self, el: &IUIAutomationElement) -> bool {
            if let Some(expected_rid) = self.runtime_id_hash
                && !element_runtime_id_hash(el).eq_ignore_ascii_case(expected_rid)
            {
                return false;
            }
            if let Some(expected_aid) = self.automation_id {
                let actual = unsafe { el.CurrentAutomationId() }
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if !actual.eq_ignore_ascii_case(expected_aid) {
                    return false;
                }
            }
            if let Some(expected_ct) = self.control_type {
                let actual = unsafe { el.CurrentControlType() }
                    .map(control_type_name)
                    .unwrap_or("Control");
                if !actual.eq_ignore_ascii_case(expected_ct) {
                    return false;
                }
            }
            if let Some(expected_cls) = self.class_name {
                let actual = unsafe { el.CurrentClassName() }
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if !actual.eq_ignore_ascii_case(expected_cls) {
                    return false;
                }
            }
            if let Some(expected_name) = self.name {
                let actual = unsafe { el.CurrentName() }
                    .map(|b| b.to_string())
                    .unwrap_or_default();
                if !actual
                    .to_ascii_lowercase()
                    .contains(&expected_name.to_ascii_lowercase())
                {
                    return false;
                }
            }
            true
        }
    }

    fn resolve_root(
        automation: &IUIAutomation,
        window_handle_hash: Option<&str>,
    ) -> Result<(IUIAutomationElement, Option<String>, &'static str), ProviderError> {
        if let Some(hash) = window_handle_hash {
            let Some(hwnd) = find_window_by_hash(hash) else {
                return Err(uia_error(
                    "target_not_found",
                    "windowHandleHash did not match a current top-level window.",
                    "find",
                ));
            };
            let el = unsafe { automation.ElementFromHandle(hwnd) }.map_err(|e| {
                ProviderError::unavailable(format!("ElementFromHandle failed: {e}"))
            })?;
            return Ok((el, Some(hash.to_string()), "window"));
        }
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null()
            && let Ok(el) = unsafe { automation.ElementFromHandle(fg) }
        {
            let hash = hash_handle_from_hwnd(fg);
            return Ok((el, Some(hash), "foreground"));
        }
        let root = unsafe { automation.GetRootElement() }
            .map_err(|e| ProviderError::unavailable(format!("GetRootElement failed: {e}")))?;
        Ok((root, None, "desktop"))
    }

    fn walk_and_find(
        walker: &IUIAutomationTreeWalker,
        root: IUIAutomationElement,
        query: &UiaQuery<'_>,
        deadline: Instant,
    ) -> Option<IUIAutomationElement> {
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((root, 0));
        let mut visited = 0usize;
        let mut matches_seen = 0usize;

        while let Some((node, depth)) = queue.pop_front() {
            if visited >= MAX_TRAVERSAL_NODES || Instant::now() >= deadline {
                break;
            }
            visited += 1;

            if query.matches(&node) {
                if matches_seen == query.index {
                    return Some(node);
                }
                matches_seen += 1;
            }

            if depth >= MAX_TRAVERSAL_DEPTH {
                continue;
            }
            let Ok(mut child) = (unsafe { walker.GetFirstChildElement(&node) }) else {
                continue;
            };
            loop {
                let next = unsafe { walker.GetNextSiblingElement(&child) }.ok();
                queue.push_back((child, depth + 1));
                match next {
                    Some(sib) => child = sib,
                    None => break,
                }
            }
        }
        None
    }

    fn find_element(
        automation: &IUIAutomation,
        query_obj: &JsonObject,
        timeout_ms: u64,
    ) -> Result<(IUIAutomationElement, JsonObject, u64), ProviderError> {
        let started = Instant::now();
        let query = UiaQuery::from_object(query_obj);
        if !query.has_filter() && query.window_handle_hash.is_none() {
            return Err(uia_error(
                "validation_failed",
                "UIA target.resolve requires at least one selector (name, automationId, controlType, className, runtimeIdHash, or windowHandleHash).",
                "find",
            ));
        }
        let (root, resolved_hash, root_scope) = resolve_root(automation, query.window_handle_hash)?;
        let walker = unsafe { automation.ControlViewWalker() }
            .map_err(|e| ProviderError::unavailable(format!("ControlViewWalker failed: {e}")))?;
        let deadline = started + Duration::from_millis(timeout_ms.clamp(50, 5000));
        let Some(found) = walk_and_find(&walker, root, &query, deadline) else {
            return Err(uia_error(
                "target_not_found",
                "No UI Automation element matched the requested query within the bounded timeout.",
                "find",
            ));
        };
        let target = element_to_target(&found, resolved_hash.as_deref(), root_scope);
        let latency_ms = started.elapsed().as_millis() as u64;
        Ok((found, target, latency_ms))
    }

    fn target_to_action_query(target: &JsonObject) -> JsonObject {
        let mut q = JsonObject::new();
        for key in [
            "windowHandleHash",
            "runtimeIdHash",
            "automationId",
            "controlType",
            "className",
            "name",
        ] {
            if let Some(val) = target.get(key)
                && !val.is_null()
            {
                q.insert(key.to_string(), val.clone());
            }
        }
        q
    }

    fn refind_or_stale(
        automation: &IUIAutomation,
        target: &JsonObject,
        action: &str,
        timeout_ms: u64,
    ) -> Result<(IUIAutomationElement, JsonObject), ProviderError> {
        let query = target_to_action_query(target);
        let (el, fresh_target, _) = match find_element(automation, &query, timeout_ms) {
            Ok(found) => found,
            Err(err) if err.code == "target_not_found" => {
                return Err(uia_error(
                    "stale_target",
                    format!("UIA target disappeared before {action}."),
                    action,
                ));
            }
            Err(err) => return Err(err),
        };
        if let Some(expected_rid) = target.get("runtimeIdHash").and_then(Value::as_str)
            && !expected_rid.is_empty()
        {
            let actual_rid = fresh_target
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
        Ok((el, fresh_target))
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
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let (_el, target, latency_ms) = find_element(&automation, query, timeout_ms)?;
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("target".to_string(), Value::Object(target));
        out.insert("latencyMs".to_string(), json!(latency_ms));
        Ok(out)
    }

    pub fn uia_invoke(target: &JsonObject, timeout_ms: u64) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let (el, fresh_target) = refind_or_stale(&automation, target, "invoke", timeout_ms)?;

        let pattern = if let Ok(invoke) =
            unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
        {
            unsafe { invoke.Invoke() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("InvokePattern.Invoke failed: {e}"),
                    "invoke",
                )
            })?;
            "InvokePattern"
        } else if let Ok(toggle) =
            unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
        {
            unsafe { toggle.Toggle() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("TogglePattern.Toggle failed: {e}"),
                    "invoke",
                )
            })?;
            "TogglePattern"
        } else if let Ok(sel) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        } {
            unsafe { sel.Select() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("SelectionItemPattern.Select failed: {e}"),
                    "invoke",
                )
            })?;
            "SelectionItemPattern"
        } else {
            return Err(uia_error(
                "intrusive_fallback_required",
                "UIA target does not expose InvokePattern, TogglePattern, or SelectionItemPattern.",
                "invoke",
            ));
        };

        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("invoke"));
        out.insert("pattern".to_string(), json!(pattern));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_scroll(
        target: &JsonObject,
        direction: &str,
        amount: usize,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let (el, fresh_target) = refind_or_stale(&automation, target, "scroll", timeout_ms)?;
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
        let scroll = unsafe { el.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId) }
            .map_err(|_| {
                uia_error(
                    "intrusive_fallback_required",
                    "UIA target does not expose ScrollPattern.",
                    "scroll",
                )
            })?;
        let steps = amount.clamp(1, 20);
        for _ in 0..steps {
            unsafe { scroll.Scroll(h_amt, v_amt) }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("ScrollPattern.Scroll failed: {e}"),
                    "scroll",
                )
            })?;
        }
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("scroll"));
        out.insert("pattern".to_string(), json!("ScrollPattern"));
        out.insert("direction".to_string(), json!(direction));
        out.insert("amount".to_string(), json!(steps));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_set_value(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let (el, fresh_target) = refind_or_stale(&automation, target, "setValue", timeout_ms)?;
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
        if unsafe { value_pat.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool()) {
            return Err(uia_error(
                "intrusive_fallback_required",
                "UIA target ValuePattern is read-only.",
                "setValue",
            ));
        }
        let bstr = BSTR::from(value);
        unsafe { value_pat.SetValue(&bstr) }.map_err(|e| {
            uia_error(
                "intrusive_fallback_required",
                format!("ValuePattern.SetValue failed: {e}"),
                "setValue",
            )
        })?;
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("setValue"));
        out.insert("pattern".to_string(), json!("ValuePattern"));
        out.insert("valueLength".to_string(), json!(value.len()));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }

    pub fn uia_select(
        target: &JsonObject,
        value: &str,
        timeout_ms: u64,
    ) -> Result<JsonObject, ProviderError> {
        let _com = ComGuard::init()?;
        let automation = create_automation()?;
        let (el, fresh_target) = refind_or_stale(&automation, target, "select", timeout_ms)?;

        if let Ok(sel) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        } {
            unsafe { sel.Select() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("SelectionItemPattern.Select failed: {e}"),
                    "select",
                )
            })?;
        } else {
            // Search child items by name for ComboBox/List containers.
            let walker = unsafe { automation.ControlViewWalker() }
                .map_err(|e| ProviderError::unavailable(format!("ControlViewWalker failed: {e}")))?;
            let mut child_query = JsonObject::new();
            child_query.insert("name".to_string(), json!(value));
            let q = UiaQuery::from_object(&child_query);
            let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(50, 5000));
            let Some(item_el) = walk_and_find(&walker, el, &q, deadline) else {
                return Err(uia_error(
                    "target_not_found",
                    format!("No selectable child item matched '{value}'."),
                    "select",
                ));
            };
            let sel = unsafe {
                item_el
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
            }
            .map_err(|_| {
                uia_error(
                    "intrusive_fallback_required",
                    "Matched UIA child item does not expose SelectionItemPattern.",
                    "select",
                )
            })?;
            unsafe { sel.Select() }.map_err(|e| {
                uia_error(
                    "intrusive_fallback_required",
                    format!("SelectionItemPattern.Select failed: {e}"),
                    "select",
                )
            })?;
        }

        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("action".to_string(), json!("select"));
        out.insert("pattern".to_string(), json!("SelectionItemPattern"));
        out.insert("valueLength".to_string(), json!(value.len()));
        out.insert("pointerMoved".to_string(), json!(false));
        out.insert("foregroundChanged".to_string(), json!(false));
        out.insert("target".to_string(), Value::Object(fresh_target));
        Ok(out)
    }
}

#[cfg(windows)]
pub use imp::{uia_find, uia_invoke, uia_scroll, uia_select, uia_set_value};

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
pub fn uia_invoke(
    _target: &crate::types::JsonObject,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_scroll(
    _target: &crate::types::JsonObject,
    _direction: &str,
    _amount: usize,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_set_value(
    _target: &crate::types::JsonObject,
    _value: &str,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}

#[cfg(not(windows))]
pub fn uia_select(
    _target: &crate::types::JsonObject,
    _value: &str,
    _timeout_ms: u64,
) -> Result<crate::types::JsonObject, crate::providers::ProviderError> {
    Err(crate::providers::ProviderError::unavailable(
        "COM IUIAutomation provider is only available on Windows.",
    ))
}
