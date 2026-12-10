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
        CUIAutomation, ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
        ExpandCollapseState_PartiallyExpanded, IUIAutomation, IUIAutomationElement,
        IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
        IUIAutomationScrollPattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
        IUIAutomationTreeWalker, IUIAutomationValuePattern, ScrollAmount_NoAmount,
        ScrollAmount_SmallDecrement, ScrollAmount_SmallIncrement, UIA_ButtonControlTypeId,
        UIA_CONTROLTYPE_ID, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
        UIA_CustomControlTypeId, UIA_DataGridControlTypeId, UIA_DataItemControlTypeId,
        UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
        UIA_GroupControlTypeId, UIA_HyperlinkControlTypeId, UIA_ImageControlTypeId,
        UIA_InvokePatternId, UIA_ListControlTypeId, UIA_ListItemControlTypeId,
        UIA_MenuBarControlTypeId, UIA_MenuControlTypeId, UIA_MenuItemControlTypeId,
        UIA_PaneControlTypeId, UIA_RadioButtonControlTypeId, UIA_ScrollBarControlTypeId,
        UIA_ScrollPatternId, UIA_SelectionItemPatternId, UIA_SliderControlTypeId,
        UIA_TabControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
        UIA_TogglePatternId, UIA_ToolBarControlTypeId, UIA_TreeControlTypeId,
        UIA_TreeItemControlTypeId, UIA_ValuePatternId, UIA_WindowControlTypeId,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    use windows::core::BSTR;

    use crate::providers::window::{find_window_by_hash, hash_handle_from_hwnd};
    use crate::providers::{ProviderError, bounds_object, hash_text_16};
    use crate::types::JsonObject;

    const MAX_TRAVERSAL_NODES: usize = 2_000;
    const MAX_TRAVERSAL_DEPTH: usize = 24;
    const MAX_TRAVERSAL_QUEUE: usize = 4_000;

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

    struct SafeArrayAccessGuard(*mut SAFEARRAY);

    impl Drop for SafeArrayAccessGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                let _ = unsafe { SafeArrayUnaccessData(self.0) };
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
        let span = i64::from(ubound) - i64::from(lbound) + 1;
        if span <= 0 || span > 1024 {
            return hash_text_16("uia:bounds");
        }
        let count = span as usize;
        let mut data_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
        if unsafe { SafeArrayAccessData(guard.0, &mut data_ptr) }.is_err() || data_ptr.is_null() {
            return hash_text_16("uia:access");
        }
        let _access_guard = SafeArrayAccessGuard(guard.0);
        let slice = unsafe { std::slice::from_raw_parts(data_ptr.cast::<i32>(), count) };
        let mut joined = String::new();
        for (idx, part) in slice.iter().enumerate() {
            if idx > 0 {
                joined.push('.');
            }
            joined.push_str(&part.to_string());
        }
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

    struct WalkOutcome {
        found: Option<IUIAutomationElement>,
        visited_nodes: usize,
        max_depth_reached: usize,
        truncated_by_nodes: bool,
        truncated_by_depth: bool,
        truncated_by_timeout: bool,
    }

    impl WalkOutcome {
        fn is_truncated(&self) -> bool {
            self.truncated_by_nodes || self.truncated_by_depth || self.truncated_by_timeout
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
            obj.insert("visitedNodes".to_string(), json!(self.visited_nodes));
            obj.insert("maxDepthReached".to_string(), json!(self.max_depth_reached));
            obj.insert("truncated".to_string(), json!(self.is_truncated()));
            if let Some(reason) = self.truncation_reason() {
                obj.insert("truncationReason".to_string(), json!(reason));
            }
        }
    }

    fn walk_and_find(
        walker: &IUIAutomationTreeWalker,
        root: IUIAutomationElement,
        query: &UiaQuery<'_>,
        deadline: Instant,
    ) -> WalkOutcome {
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        queue.push_back((root, 0));
        let mut visited = 0usize;
        let mut max_depth_reached = 0usize;
        let mut matches_seen = 0usize;
        let mut truncated_by_nodes = false;
        let mut truncated_by_depth = false;
        let mut truncated_by_timeout = false;

        while let Some((node, depth)) = queue.pop_front() {
            if Instant::now() >= deadline {
                truncated_by_timeout = true;
                break;
            }
            if visited >= MAX_TRAVERSAL_NODES {
                truncated_by_nodes = true;
                break;
            }
            visited += 1;
            max_depth_reached = max_depth_reached.max(depth);

            if query.matches(&node) {
                if matches_seen == query.index {
                    return WalkOutcome {
                        found: Some(node),
                        visited_nodes: visited,
                        max_depth_reached,
                        truncated_by_nodes,
                        truncated_by_depth,
                        truncated_by_timeout,
                    };
                }
                matches_seen += 1;
            }

            if depth >= MAX_TRAVERSAL_DEPTH {
                truncated_by_depth = true;
                continue;
            }
            let Ok(mut child) = (unsafe { walker.GetFirstChildElement(&node) }) else {
                continue;
            };
            loop {
                let next = unsafe { walker.GetNextSiblingElement(&child) }.ok();
                if visited.saturating_add(queue.len()) < MAX_TRAVERSAL_QUEUE {
                    queue.push_back((child, depth + 1));
                } else {
                    truncated_by_nodes = true;
                }
                match next {
                    Some(sib) => child = sib,
                    None => break,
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
        }
    }

    fn find_element(
        automation: &IUIAutomation,
        query_obj: &JsonObject,
        timeout_ms: u64,
    ) -> Result<(IUIAutomationElement, JsonObject, u64, WalkOutcome), ProviderError> {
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
        let mut outcome = walk_and_find(&walker, root, &query, deadline);
        let Some(found) = outcome.found.take() else {
            let mut err = uia_error(
                "target_not_found",
                "No UI Automation element matched the requested query within the bounded timeout.",
                "find",
            );
            outcome.insert_evidence(&mut err.payload);
            return Err(err);
        };
        let target = element_to_target(&found, resolved_hash.as_deref(), root_scope);
        let latency_ms = started.elapsed().as_millis() as u64;
        Ok((found, target, latency_ms, outcome))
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
        let (el, fresh_target, _, _) = match find_element(automation, &query, timeout_ms) {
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
        let (_el, target, latency_ms, outcome) = find_element(&automation, query, timeout_ms)?;
        let mut out = JsonObject::new();
        out.insert("ok".to_string(), json!(true));
        out.insert("provider".to_string(), json!("windows-rust"));
        out.insert("mode".to_string(), json!("rust-uia"));
        out.insert("route".to_string(), json!("uia"));
        out.insert("target".to_string(), Value::Object(target));
        out.insert("latencyMs".to_string(), json!(latency_ms));
        outcome.insert_evidence(&mut out);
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
        } else if let Ok(ec) = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        } {
            let state = unsafe { ec.CurrentExpandCollapseState() };
            match state {
                Ok(s) if s == ExpandCollapseState_Expanded => {
                    unsafe { ec.Collapse() }.map_err(|e| {
                        uia_error(
                            "intrusive_fallback_required",
                            format!("ExpandCollapsePattern.Collapse failed: {e}"),
                            "invoke",
                        )
                    })?;
                }
                _ => {
                    unsafe { ec.Expand() }.map_err(|e| {
                        uia_error(
                            "intrusive_fallback_required",
                            format!("ExpandCollapsePattern.Expand failed: {e}"),
                            "invoke",
                        )
                    })?;
                }
            }
            "ExpandCollapsePattern"
        } else {
            return Err(uia_error(
                "intrusive_fallback_required",
                "UIA target does not expose InvokePattern, TogglePattern, SelectionItemPattern, or ExpandCollapsePattern.",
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
        let (el, fresh_target) = refind_or_stale(&automation, target, "scroll", timeout_ms)?;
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
            // If container is collapsed (e.g., ComboBox/TreeItem), expand before searching children.
            if let Ok(ec) = unsafe {
                el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                    UIA_ExpandCollapsePatternId,
                )
            } && let Ok(state) = unsafe { ec.CurrentExpandCollapseState() }
                && (state == ExpandCollapseState_Collapsed
                    || state == ExpandCollapseState_PartiallyExpanded)
            {
                let _ = unsafe { ec.Expand() };
            }
            // Search child items by name for ComboBox/List containers.
            let walker = unsafe { automation.ControlViewWalker() }
                .map_err(|e| ProviderError::unavailable(format!("ControlViewWalker failed: {e}")))?;
            let mut child_query = JsonObject::new();
            child_query.insert("name".to_string(), json!(value));
            let q = UiaQuery::from_object(&child_query);
            let deadline = Instant::now() + Duration::from_millis(timeout_ms.clamp(50, 5000));
            let mut outcome = walk_and_find(&walker, el, &q, deadline);
            let Some(item_el) = outcome.found.take() else {
                let mut err = uia_error(
                    "target_not_found",
                    format!("No selectable child item matched '{value}'."),
                    "select",
                );
                outcome.insert_evidence(&mut err.payload);
                return Err(err);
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

    #[cfg(test)]
    mod tests {
        use serde_json::json;

        use super::*;

        #[test]
        fn com_guard_supports_nested_initialization_safely() {
            let g1 = ComGuard::init().unwrap();
            let g2 = ComGuard::init().unwrap();
            drop(g2);
            drop(g1);
        }

        #[test]
        fn uia_find_rejects_empty_query_with_validation_failed() {
            let q = JsonObject::new();
            let err = uia_find(&q, 100).unwrap_err();
            assert_eq!(err.code, "validation_failed");
        }

        #[test]
        fn uia_find_unknown_window_returns_target_not_found() {
            let mut q = JsonObject::new();
            q.insert("windowHandleHash".to_string(), json!("nonexistent-hwnd-hash"));
            q.insert("name".to_string(), json!("Submit"));
            let err = uia_find(&q, 100).unwrap_err();
            assert_eq!(err.code, "target_not_found");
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
