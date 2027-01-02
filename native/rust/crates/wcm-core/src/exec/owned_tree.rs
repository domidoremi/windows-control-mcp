//! Lifecycle management for one explicitly opted-in command and its descendants.
//! The caller must spawn the command with CREATE_SUSPENDED and retain the Child
//! until cleanup finishes. This module never discovers or opens other processes.

use std::mem::size_of;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ChildExt;
use std::process::Child;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use windows::Win32::Foundation::{
    ERROR_GEN_FAILURE, ERROR_INVALID_DATA, ERROR_INVALID_PARAMETER, ERROR_INVALID_STATE,
    ERROR_TIMEOUT, HANDLE,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Threading::{ResumeThread, TerminateProcess};
use windows::core::{BOOL, Error, HRESULT};

use crate::types::JsonObject;

const CLEANUP_TIMEOUT: Duration = Duration::from_millis(1500);
const CLEANUP_POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) struct OwnedTree {
    // An unnamed job created without SECURITY_ATTRIBUTES is not inheritable.
    // OwnedHandle closes even on early return; KILL_ON_JOB_CLOSE then applies.
    job: OwnedHandle,
    child_handle: Option<usize>,
    assignment_acknowledged: bool,
    evidence: JsonObject,
}

impl OwnedTree {
    pub(super) fn new() -> Result<Self, Error> {
        let raw = unsafe { CreateJobObjectW(None, None) }?;
        // CreateJobObjectW transfers one owned, non-inheritable kernel handle.
        let job = unsafe { OwnedHandle::from_raw_handle(raw.0) };
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                // No BREAKAWAY_OK or SILENT_BREAKAWAY_OK flags are enabled.
                LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            SetInformationJobObject(
                HANDLE(job.as_raw_handle()),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        }?;
        Ok(Self {
            job,
            child_handle: None,
            assignment_acknowledged: false,
            evidence: json!({
                "processScope":"owned_tree",
                "processCreationAttempted":false,
                "processCreationSucceeded":false,
                "jobAssignmentAttempted":false,
                "jobAssignmentAcknowledged":false,
                "jobMembershipVerified":null,
                "processResumeAttempted":false,
                "processResumeAcknowledged":false,
                "processResumePreviousCount":null,
                "treeCleanupAttempted":false,
                "treeTerminationAttempted":false,
                "treeTerminationAcknowledged":null,
                "treeCleanupCompleted":false,
                "remainingOwnedProcesses":null,
                "childExitConfirmed":false,
                "unassignedChildTerminationAttempted":false,
                "unassignedChildTerminationAcknowledged":null,
                "treeCleanupDeadlineExceeded":false,
                "treeCleanupTimeoutMs":CLEANUP_TIMEOUT.as_millis(),
            }).as_object().cloned().unwrap_or_default(),
        })
    }

    fn job(&self) -> HANDLE {
        HANDLE(self.job.as_raw_handle())
    }

    fn failure(&mut self, stage: &'static str, error: Error, cleanup: bool) -> Error {
        let (stage_key, code_key) = if cleanup {
            ("treeCleanupFailureStage", "treeCleanupNativeErrorCode")
        } else {
            ("treeFailureStage", "treeNativeErrorCode")
        };
        // Preserve the first error in each phase; never include OS error text.
        self.evidence.entry(stage_key.to_string()).or_insert(json!(stage));
        self.evidence.entry(code_key.to_string()).or_insert(json!(error.code().0));
        error
    }

    pub(super) fn admit_and_resume(&mut self, child: &Child) -> Result<(), Error> {
        if self.child_handle.is_some() {
            return Err(self.failure("admission_reused", win32_error(ERROR_INVALID_STATE.0), false));
        }
        self.child_handle = Some(child.as_raw_handle() as usize);
        self.evidence.insert("processCreationAttempted".into(), json!(true));
        self.evidence.insert("processCreationSucceeded".into(), json!(true));
        let process = HANDLE(child.as_raw_handle());
        self.evidence.insert("jobAssignmentAttempted".into(), json!(true));
        unsafe { AssignProcessToJobObject(self.job(), process) }
            .map_err(|error| self.failure("AssignProcessToJobObject", error, false))?;
        self.assignment_acknowledged = true;
        self.evidence.insert("jobAssignmentAcknowledged".into(), json!(true));

        let mut member = BOOL(0);
        unsafe { IsProcessInJob(process, Some(self.job()), &mut member) }
            .map_err(|error| self.failure("IsProcessInJob", error, false))?;
        self.evidence.insert("jobMembershipVerified".into(), json!(member.as_bool()));
        if !member.as_bool() {
            return Err(self.failure("job_membership_mismatch", win32_error(ERROR_INVALID_DATA.0), false));
        }

        self.evidence.insert("processResumeAttempted".into(), json!(true));
        let previous = unsafe { ResumeThread(HANDLE(child.main_thread_handle().as_raw_handle())) };
        if previous == u32::MAX {
            let error = Error::from_win32();
            return Err(self.failure("ResumeThread", error, false));
        }
        self.evidence.insert("processResumePreviousCount".into(), json!(previous));
        if previous != 1 {
            return Err(self.failure("unexpected_suspend_count", win32_error(ERROR_INVALID_STATE.0), false));
        }
        self.evidence.insert("processResumeAcknowledged".into(), json!(true));
        Ok(())
    }

    fn active_processes(&self) -> Result<u32, Error> {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            QueryInformationJobObject(
                Some(self.job()),
                JobObjectBasicAccountingInformation,
                (&mut accounting as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        }?;
        Ok(accounting.ActiveProcesses)
    }

    fn sample_active_processes(&mut self, failed: &mut bool) -> Option<u32> {
        match self.active_processes() {
            Ok(count) => {
                self.evidence.insert("remainingOwnedProcesses".into(), json!(count));
                Some(count)
            }
            Err(error) => {
                self.evidence.insert("remainingOwnedProcesses".into(), Value::Null);
                self.failure("QueryInformationJobObject", error, true);
                *failed = true;
                None
            }
        }
    }

    fn sample_child_exit(&mut self, child: &mut Child, failed: &mut bool) -> bool {
        match child.try_wait() {
            Ok(Some(_)) => {
                self.evidence.insert("childExitConfirmed".into(), json!(true));
                true
            }
            Ok(None) => false,
            Err(error) => {
                let code = error.raw_os_error().map(|code| code as u32).unwrap_or(ERROR_GEN_FAILURE.0);
                self.failure("child_try_wait", win32_error(code), true);
                *failed = true;
                false
            }
        }
    }

    pub(super) fn cleanup(&mut self, child: &mut Child) {
        let deadline = Instant::now() + CLEANUP_TIMEOUT;
        self.evidence.insert("treeCleanupAttempted".into(), json!(true));
        self.evidence.insert("treeCleanupCompleted".into(), json!(false));
        self.evidence.insert("remainingOwnedProcesses".into(), Value::Null);
        self.evidence.insert("treeCleanupDeadlineExceeded".into(), json!(false));
        let mut failed = false;
        // Direct termination must use the exact Child passed at admission, never
        // a PID lookup. A different Child is not evidence about this invocation.
        let same_child = self.child_handle == Some(child.as_raw_handle() as usize);
        if !same_child {
            self.failure("cleanup_child_mismatch", win32_error(ERROR_INVALID_PARAMETER.0), true);
            failed = true;
        }
        let mut child_exited = same_child && self.sample_child_exit(child, &mut failed);
        let mut active = self.sample_active_processes(&mut failed);
        if active != Some(0) {
            self.evidence.insert("treeTerminationAttempted".into(), json!(true));
            let result = unsafe { TerminateJobObject(self.job(), 1) };
            self.evidence.insert("treeTerminationAcknowledged".into(), json!(result.is_ok()));
            if let Err(error) = result {
                self.failure("TerminateJobObject", error, true);
                failed = true;
            }
        }
        if same_child && !self.assignment_acknowledged && !child_exited {
            self.evidence.insert("unassignedChildTerminationAttempted".into(), json!(true));
            let result = unsafe { TerminateProcess(HANDLE(child.as_raw_handle()), 1) };
            self.evidence.insert("unassignedChildTerminationAcknowledged".into(), json!(result.is_ok()));
            if let Err(error) = result {
                self.failure("TerminateProcess", error, true);
                failed = true;
            }
        }
        loop {
            // Termination acknowledgement alone never establishes an empty job.
            if !child_exited && same_child {
                child_exited = self.sample_child_exit(child, &mut failed);
            }
            active = self.sample_active_processes(&mut failed);
            if active == Some(0) && (child_exited || !same_child) {
                self.evidence.insert("treeCleanupCompleted".into(), json!(child_exited && !failed));
                break;
            }
            let now = Instant::now();
            if now >= deadline {
                self.evidence.insert("treeCleanupDeadlineExceeded".into(), json!(true));
                self.failure("cleanup_deadline", win32_error(ERROR_TIMEOUT.0), true);
                break;
            }
            thread::sleep(CLEANUP_POLL_INTERVAL.min(deadline.saturating_duration_since(now)));
        }
    }

    pub(super) fn diagnostics(&self) -> JsonObject {
        self.evidence.clone()
    }
}

fn win32_error(code: u32) -> Error {
    Error::from_hresult(HRESULT::from_win32(code))
}
