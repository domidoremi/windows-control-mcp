use std::io;

use crate::AgentSession;

#[cfg(windows)]
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
#[cfg(windows)]
use windows::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
#[cfg(windows)]
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, TerminateProcess, WaitForSingleObject,
};

#[cfg(windows)]
fn running_process(
    pid: u32,
    recorded_at_ms: Option<i64>,
    for_stop: bool,
) -> io::Result<Option<OwnedHandle>> {
    if pid == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid agent PID"));
    }
    let mut access = PROCESS_SYNCHRONIZE;
    if recorded_at_ms.is_some() {
        access |= PROCESS_QUERY_LIMITED_INFORMATION;
    }
    if for_stop {
        access |= PROCESS_TERMINATE;
    }
    let raw = match unsafe { OpenProcess(access, false, pid) } {
        Ok(handle) => handle,
        Err(err) if err.code() == windows::core::HRESULT::from_win32(ERROR_INVALID_PARAMETER.0) => {
            return Ok(None);
        }
        Err(err) => return Err(err.into()),
    };
    // OpenProcess transfers one owned handle. Keep it through the exit wait so
    // a PID cannot refer to a different process between the check and stop.
    let handle = unsafe { OwnedHandle::from_raw_handle(raw.0) };
    match unsafe { WaitForSingleObject(raw, 0) } {
        WAIT_OBJECT_0 => return Ok(None),
        WAIT_TIMEOUT => {}
        _ => return Err(io::Error::last_os_error()),
    }
    if let Some(recorded_at) = recorded_at_ms {
        let [mut created, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
        unsafe { GetProcessTimes(raw, &mut created, &mut exit, &mut kernel, &mut user) }?;
        let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
        // FILETIME is in 100 ns intervals since 1601, session time in Unix milliseconds.
        let created_ms = (ticks / 10_000) as i64 - 11_644_473_600_000;
        if created_ms > recorded_at {
            return Ok(None); // PID reused after the recorded agent exited.
        }
    }
    Ok(Some(handle))
}

#[cfg(windows)]
fn terminate_and_wait(handle: OwnedHandle) -> io::Result<()> {
    let raw = HANDLE(handle.as_raw_handle());
    unsafe { TerminateProcess(raw, 0) }?;
    match unsafe { WaitForSingleObject(raw, 1_000) } {
        WAIT_OBJECT_0 => Ok(()),
        WAIT_TIMEOUT => Err(io::Error::new(io::ErrorKind::TimedOut, "agent exit not confirmed")),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(windows)]
pub fn is_process_alive(pid: u32) -> bool {
    matches!(running_process(pid, None, false), Ok(Some(_)))
}

#[cfg(windows)]
pub fn terminate_process(pid: u32) -> bool {
    match running_process(pid, None, true) {
        Ok(Some(handle)) => terminate_and_wait(handle).is_ok(),
        _ => false,
    }
}

#[cfg(windows)]
pub(super) fn session_running(session: &AgentSession) -> io::Result<bool> {
    Ok(running_process(session.pid, Some(session.started_at_ms), false)?.is_some())
}

#[cfg(windows)]
pub(super) fn stop_session(session: &AgentSession) -> io::Result<()> {
    if let Some(handle) = running_process(session.pid, Some(session.started_at_ms), true)? {
        terminate_and_wait(handle)?;
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(not(windows))]
pub fn terminate_process(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(not(windows))]
pub(super) fn session_running(session: &AgentSession) -> io::Result<bool> {
    if session.pid == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid agent PID"));
    }
    std::path::Path::new(&format!("/proc/{}", session.pid)).try_exists()
}

#[cfg(not(windows))]
pub(super) fn stop_session(session: &AgentSession) -> io::Result<()> {
    use std::time::{Duration, Instant};

    if !session_running(session)? {
        return Ok(());
    }
    if !terminate_process(session.pid) {
        return Err(io::Error::other("agent termination failed"));
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    while session_running(session)? {
        if Instant::now() >= deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "agent exit not confirmed"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
