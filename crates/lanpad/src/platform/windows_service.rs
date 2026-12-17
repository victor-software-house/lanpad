mod ffi;
mod security;

use std::ffi::c_void;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use std::{env, ptr, thread};

use lanpad_session::driver::{ShutdownHandle, ShutdownSignal, shutdown_channel};
use lanpad_session::{AllowedPeers, Identity};

use self::ffi::{
    ControlService, CreateServiceW, DeleteService, ERROR_BAD_ARGUMENTS,
    ERROR_SERVICE_DOES_NOT_EXIST, ERROR_SERVICE_MARKED_FOR_DELETE, INVALID_SESSION_ID, NO_ERROR,
    OpenSCManagerW, OpenServiceW, QueryServiceStatus, RegisterServiceCtrlHandlerExW,
    SC_MANAGER_ALL_ACCESS, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_ALL_ACCESS,
    SERVICE_AUTO_START, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_ERROR_NORMAL,
    SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_WIN32_OWN_PROCESS, ServiceStatus, ServiceTableEntryW, SetServiceStatus,
    StartServiceCtrlDispatcherW, StartServiceW, WAIT_OBJECT_0, active_console_session, close_child,
    close_svc_handle, graceful_stop_and_close, last_error, spawn_in_session, to_wide, wait_object,
};
use self::security::{
    ensure_admin_only_data_dir, ensure_protected_install_location, ensure_service_file_in_dir,
};
use super::{PlatformError, quote_windows_arg};
use crate::cli::{Command, RecvArgs, ServiceAction, default_data_dir, parse_args};

const SERVICE_NAME: &str = "LanpadService";
const DISPLAY_NAME: &str = "Lanpad Input Receiver";
const SERVICE_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

static SERVICE_SHUTDOWN: OnceLock<ShutdownHandle> = OnceLock::new();
static SERVICE_STATUS_HANDLE: OnceLock<usize> = OnceLock::new();

pub(super) fn handle_service(
    action: ServiceAction,
    forward_args: &[String],
) -> Result<(), PlatformError> {
    match action {
        ServiceAction::Install => install_service(forward_args),
        ServiceAction::Uninstall => uninstall_service(),
        ServiceAction::Run => run_dispatcher(),
    }
}

fn install_service(forward_args: &[String]) -> Result<(), PlatformError> {
    let exe = env::current_exe()
        .map_err(|err| PlatformError::Os(format!("cannot locate current executable: {err}")))?;
    ensure_protected_install_location(&exe)?;

    let parsed = parse_install_recv_args(forward_args)?;
    let data_dir = parsed.identity_dir.unwrap_or_else(default_data_dir);
    let canon_dir = ensure_admin_only_data_dir(&data_dir)?;
    if let Some(allow_file) = parsed.allow_file.as_deref() {
        ensure_service_file_in_dir(&canon_dir, allow_file)?;
    }

    let cmd_line = build_command_line(&exe, "service run", forward_args);
    uninstall_service()?;

    let scm = open_service_db()?;
    let svc_w = to_wide(SERVICE_NAME);
    let disp_w = to_wide(DISPLAY_NAME);
    let cmd_w = to_wide(&cmd_line);
    let svc = create_service_with_retry(scm, &svc_w, &disp_w, &cmd_w)?;
    #[expect(unsafe_code, reason = "Start newly installed LanpadService")]
    // Safety: `svc` is a valid service handle.
    let started = unsafe { StartServiceW(svc, 0, ptr::null()) };
    let start_err = last_error();
    close_svc_handle(svc);
    close_svc_handle(scm);
    if started == 0 {
        return Err(PlatformError::Os(format!(
            "StartServiceW failed with Win32 error {start_err}"
        )));
    }
    Ok(())
}

fn uninstall_service() -> Result<(), PlatformError> {
    let scm = open_service_db()?;
    let svc_w = to_wide(SERVICE_NAME);
    #[expect(unsafe_code, reason = "Open LanpadService for removal")]
    // Safety: `scm` and `svc_w` are valid.
    let svc = unsafe { OpenServiceW(scm, svc_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        let code = last_error();
        close_svc_handle(scm);
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(PlatformError::Os(format!(
            "OpenServiceW failed with Win32 error {code}"
        )));
    }

    let mut status = empty_status(SERVICE_STOPPED);
    #[expect(unsafe_code, reason = "Stop running LanpadService before deletion")]
    // Safety: `svc` is valid and `status` is writable.
    unsafe {
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
    }
    let stopped = wait_for_stopped(svc, SERVICE_WAIT_TIMEOUT);
    #[expect(unsafe_code, reason = "Delete LanpadService from Windows service list")]
    // Safety: `svc` is a valid service handle.
    let deleted = unsafe { DeleteService(svc) };
    let del_err = last_error();
    close_svc_handle(svc);
    close_svc_handle(scm);

    if !stopped {
        return Err(PlatformError::Os(
            "timed out waiting for LanpadService to stop".to_owned(),
        ));
    }
    if deleted == 0 && del_err != ERROR_SERVICE_MARKED_FOR_DELETE {
        return Err(PlatformError::Os(format!(
            "DeleteService failed with Win32 error {del_err}"
        )));
    }
    Ok(())
}

fn create_service_with_retry(
    scm: *mut c_void,
    svc_w: &[u16],
    disp_w: &[u16],
    cmd_w: &[u16],
) -> Result<*mut c_void, PlatformError> {
    let deadline = Instant::now() + SERVICE_WAIT_TIMEOUT;
    loop {
        #[expect(unsafe_code, reason = "Install LanpadService in Windows service list")]
        // Safety: `scm` and wide strings are valid.
        let svc = unsafe {
            CreateServiceW(
                scm,
                svc_w.as_ptr(),
                disp_w.as_ptr(),
                SERVICE_ALL_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                cmd_w.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        };
        if !svc.is_null() {
            return Ok(svc);
        }
        let code = last_error();
        if code == ERROR_SERVICE_MARKED_FOR_DELETE && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        close_svc_handle(scm);
        return Err(PlatformError::Os(format!(
            "CreateServiceW failed with Win32 error {code}"
        )));
    }
}

fn wait_for_stopped(svc: *mut c_void, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let mut status = empty_status(SERVICE_STOP_PENDING);
    loop {
        #[expect(unsafe_code, reason = "Poll service stop state")]
        // Safety: `svc` is valid and `status` is stack-allocated.
        let ok = unsafe { QueryServiceStatus(svc, &mut status) };
        if ok == 0 || status.current_state == SERVICE_STOPPED {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn run_dispatcher() -> Result<(), PlatformError> {
    let svc_w = to_wide(SERVICE_NAME);
    let table = [
        ServiceTableEntryW {
            service_name: svc_w.as_ptr(),
            service_proc: Some(service_main),
        },
        ServiceTableEntryW {
            service_name: ptr::null(),
            service_proc: None,
        },
    ];
    #[expect(
        unsafe_code,
        reason = "Connect LanpadService main thread to dispatcher"
    )]
    // Safety: Null-terminated table with static callbacks.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        let code = last_error();
        return Err(PlatformError::Os(format!(
            "StartServiceCtrlDispatcherW failed with Win32 error {code}"
        )));
    }
    Ok(())
}

#[expect(unsafe_code, reason = "Win32 service entrypoint calling convention")]
unsafe extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let svc_w = to_wide(SERVICE_NAME);
    #[expect(unsafe_code, reason = "Register LanpadService control handler")]
    // Safety: Handler callback matches Win32 shape.
    let status_handle = unsafe {
        RegisterServiceCtrlHandlerExW(svc_w.as_ptr(), service_ctrl_handler, ptr::null_mut())
    };
    if status_handle.is_null() {
        return;
    }
    let _ = SERVICE_STATUS_HANDLE.set(status_handle.expose_provenance());
    report_status(status_handle, SERVICE_START_PENDING, 0, NO_ERROR);

    let (shut_tx, shut_rx) = shutdown_channel();
    let _ = SERVICE_SHUTDOWN.set(shut_tx);

    let raw_args: Vec<String> = env::args_os()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let Ok(Command::Service(svc_args)) = parse_args(&raw_args) else {
        report_status(status_handle, SERVICE_STOPPED, 0, ERROR_BAD_ARGUMENTS);
        return;
    };

    let Ok(exe) = env::current_exe() else {
        report_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    };
    if ensure_protected_install_location(&exe).is_err() {
        report_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    }

    let data_dir = svc_args.recv.identity_dir.unwrap_or_else(default_data_dir);
    let Ok(canon_dir) = ensure_admin_only_data_dir(&data_dir) else {
        report_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    };
    let allow_file = svc_args
        .recv
        .allow_file
        .unwrap_or_else(|| canon_dir.join("allowed-peers.txt"));
    if ensure_service_file_in_dir(&canon_dir, &allow_file).is_err()
        || Identity::load_or_create(&canon_dir).is_err()
        || !AllowedPeers::load(&allow_file).is_ok_and(|keys| !keys.is_empty())
    {
        report_status(status_handle, SERVICE_STOPPED, 0, 1);
        return;
    }

    report_status(
        status_handle,
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        NO_ERROR,
    );

    let forwarded = raw_args.get(2..).unwrap_or(&[]);
    let exit_code = match run_console_broker(&exe, forwarded, &shut_rx) {
        Ok(()) => NO_ERROR,
        Err(_) => 1,
    };
    report_status(status_handle, SERVICE_STOPPED, 0, exit_code);
}

fn run_console_broker(
    exe: &Path,
    forward_args: &[String],
    shut_rx: &ShutdownSignal,
) -> Result<(), u32> {
    let exe_w = to_wide(&exe.to_string_lossy());
    let cmd_str = build_command_line(exe, "recv", forward_args);
    let mut consecutive_failures = 0_u32;

    while !shut_rx.is_triggered() {
        let session_id = active_console_session();
        if session_id == INVALID_SESSION_ID {
            thread::sleep(Duration::from_millis(500));
            continue;
        }
        let mut cmd_w = to_wide(&cmd_str);
        let child = match spawn_in_session(session_id, &exe_w, &mut cmd_w) {
            Ok(proc_rec) => {
                consecutive_failures = 0;
                proc_rec
            }
            Err(code) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                if consecutive_failures >= 10 {
                    return Err(code);
                }
                thread::sleep(Duration::from_millis(500));
                continue;
            }
        };

        loop {
            if shut_rx.is_triggered() {
                graceful_stop_and_close(child);
                return Ok(());
            }
            if active_console_session() != session_id {
                graceful_stop_and_close(child);
                break;
            }
            if wait_object(child.h_process, 250) == WAIT_OBJECT_0 {
                close_child(child);
                thread::sleep(Duration::from_millis(500));
                break;
            }
        }
    }
    Ok(())
}

#[expect(
    unsafe_code,
    reason = "Win32 service control handler calling convention"
)]
unsafe extern "system" fn service_ctrl_handler(
    control: u32,
    _event_code: u32,
    _event_ptr: *mut c_void,
    _ctx: *mut c_void,
) -> u32 {
    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        if let Some(&raw) = SERVICE_STATUS_HANDLE.get() {
            let handle = ptr::with_exposed_provenance_mut(raw);
            report_status(handle, SERVICE_STOP_PENDING, 0, NO_ERROR);
        }
        if let Some(shut) = SERVICE_SHUTDOWN.get() {
            shut.trigger();
        }
    }
    NO_ERROR
}

fn parse_install_recv_args(forward_args: &[String]) -> Result<RecvArgs, PlatformError> {
    let mut synthetic = Vec::with_capacity(forward_args.len().saturating_add(2));
    synthetic.push("service".to_owned());
    synthetic.push("run".to_owned());
    synthetic.extend(forward_args.iter().cloned());
    match parse_args(&synthetic) {
        Ok(Command::Service(svc)) => Ok(svc.recv),
        Ok(_) => Err(PlatformError::Os("unexpected command parse".to_owned())),
        Err(err) => Err(PlatformError::Os(format!(
            "invalid service arguments: {err}"
        ))),
    }
}

fn build_command_line(exe: &Path, subcommand: &str, forward_args: &[String]) -> String {
    let mut cmd_line = quote_windows_arg(&exe.to_string_lossy());
    for part in subcommand.split_whitespace() {
        cmd_line.push(' ');
        cmd_line.push_str(part);
    }
    for arg in forward_args {
        cmd_line.push(' ');
        cmd_line.push_str(&quote_windows_arg(arg));
    }
    cmd_line
}

const fn empty_status(state: u32) -> ServiceStatus {
    ServiceStatus {
        svc_flags: SERVICE_WIN32_OWN_PROCESS,
        current_state: state,
        controls_accepted: 0,
        win32_exit_code: 0,
        service_specific_exit_code: 0,
        check_point: 0,
        wait_hint: 0,
    }
}

fn report_status(handle: *mut c_void, state: u32, accepted: u32, exit_code: u32) {
    let status = ServiceStatus {
        svc_flags: SERVICE_WIN32_OWN_PROCESS,
        current_state: state,
        controls_accepted: accepted,
        win32_exit_code: exit_code,
        service_specific_exit_code: 0,
        check_point: 0,
        wait_hint: 5_000,
    };
    #[expect(unsafe_code, reason = "Report LanpadService state to service manager")]
    // Safety: `handle` is valid and `status` is stack-allocated.
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

fn open_service_db() -> Result<*mut c_void, PlatformError> {
    #[expect(unsafe_code, reason = "Open local Windows Service Control Manager")]
    // Safety: Null fields select the local service store.
    let scm = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_ALL_ACCESS) };
    if scm.is_null() {
        return Err(PlatformError::Os(format!(
            "OpenSCManagerW failed with Win32 error {} (run elevated as Administrator)",
            last_error()
        )));
    }
    Ok(scm)
}
