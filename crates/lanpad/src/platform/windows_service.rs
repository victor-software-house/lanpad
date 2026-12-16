use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt as _;
use std::sync::OnceLock;
use std::time::Duration;
use std::{env, iter, ptr, thread};

use lanpad_session::driver::{
    ReceiverConfig, ShutdownHandle, run_receiver_blocking, shutdown_channel,
};
use lanpad_session::{AllowedPeers, Identity};

use super::PlatformError;
use super::windows::WindowsInjector;
use crate::cli::{
    Command, RecvArgs, ServiceAction, default_bind_addr, default_data_dir, parse_args,
};

const SERVICE_NAME: &str = "LanpadService";
const DISPLAY_NAME: &str = "Lanpad Input Receiver";

const SC_MANAGER_ALL_ACCESS: u32 = 0x000f_003f;
const SERVICE_ALL_ACCESS: u32 = 0x000f_01ff;
const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
const SERVICE_AUTO_START: u32 = 0x0000_0002;
const SERVICE_ERROR_NORMAL: u32 = 0x0000_0001;

const SERVICE_STOPPED: u32 = 0x0000_0001;
const SERVICE_START_PENDING: u32 = 0x0000_0002;
const SERVICE_STOP_PENDING: u32 = 0x0000_0003;
const SERVICE_RUNNING: u32 = 0x0000_0004;

const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
const SERVICE_CONTROL_SHUTDOWN: u32 = 0x0000_0005;

const NO_ERROR: u32 = 0;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;

#[repr(C)]
struct ServiceStatus {
    svc_flags: u32,
    current_state: u32,
    controls_accepted: u32,
    win32_exit_code: u32,
    service_specific_exit_code: u32,
    check_point: u32,
    wait_hint: u32,
}

#[repr(C)]
struct ServiceTableEntryW {
    service_name: *const u16,
    service_proc: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
}

type HandlerExFn = unsafe extern "system" fn(
    control: u32,
    event_type: u32,
    event_data: *mut c_void,
    ctx: *mut c_void,
) -> u32;

#[expect(unsafe_code, reason = "Win32 kernel32 GetLastError")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLastError() -> u32;
}

#[expect(unsafe_code, reason = "Win32 advapi32 service control bindings")]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> *mut c_void;
    fn CloseServiceHandle(handle: *mut c_void) -> i32;
    fn CreateServiceW(
        scm: *mut c_void,
        name: *const u16,
        display_name: *const u16,
        access: u32,
        svc_flags: u32,
        start_mode: u32,
        error_control: u32,
        binary_path: *const u16,
        load_order: *const u16,
        tag_id: *mut u32,
        deps: *const u16,
        start_name: *const u16,
        password: *const u16,
    ) -> *mut c_void;
    fn OpenServiceW(scm: *mut c_void, name: *const u16, access: u32) -> *mut c_void;
    fn StartServiceW(service: *mut c_void, num_args: u32, args: *const *const u16) -> i32;
    fn ControlService(service: *mut c_void, control: u32, status: *mut ServiceStatus) -> i32;
    fn DeleteService(service: *mut c_void) -> i32;
    fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntryW) -> i32;
    fn RegisterServiceCtrlHandlerExW(
        name: *const u16,
        handler: HandlerExFn,
        ctx: *mut c_void,
    ) -> *mut c_void;
    fn SetServiceStatus(handle: *mut c_void, status: *const ServiceStatus) -> i32;
}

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
    let mut cmd_line = format!(r#""{}" service run"#, exe.display());
    for arg in forward_args {
        cmd_line.push(' ');
        if arg.contains(' ') {
            cmd_line.push('"');
            cmd_line.push_str(arg);
            cmd_line.push('"');
        } else {
            cmd_line.push_str(arg);
        }
    }

    let _ = uninstall_service();

    let scm = open_scm()?;
    let svc_w = to_wide(SERVICE_NAME);
    let disp_w = to_wide(DISPLAY_NAME);
    let cmd_w = to_wide(&cmd_line);
    #[expect(
        unsafe_code,
        reason = "Install LanpadService in Windows service manager"
    )]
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
    if svc.is_null() {
        let code = last_error();
        close_handle(scm);
        return Err(PlatformError::Os(format!(
            "CreateServiceW failed with Win32 error {code}"
        )));
    }
    #[expect(unsafe_code, reason = "Start newly installed LanpadService")]
    // Safety: `svc` is a valid service handle.
    let started = unsafe { StartServiceW(svc, 0, ptr::null()) };
    let start_err = last_error();
    close_handle(svc);
    close_handle(scm);
    if started == 0 {
        return Err(PlatformError::Os(format!(
            "StartServiceW failed with Win32 error {start_err}"
        )));
    }
    Ok(())
}

fn uninstall_service() -> Result<(), PlatformError> {
    let scm = open_scm()?;
    let svc_w = to_wide(SERVICE_NAME);
    #[expect(unsafe_code, reason = "Open LanpadService for removal")]
    // Safety: `scm` is valid and `svc_w` is zero-terminated.
    let svc = unsafe { OpenServiceW(scm, svc_w.as_ptr(), SERVICE_ALL_ACCESS) };
    if svc.is_null() {
        let code = last_error();
        close_handle(scm);
        if code == ERROR_SERVICE_DOES_NOT_EXIST {
            return Ok(());
        }
        return Err(PlatformError::Os(format!(
            "OpenServiceW failed with Win32 error {code}"
        )));
    }
    let mut status = ServiceStatus {
        svc_flags: SERVICE_WIN32_OWN_PROCESS,
        current_state: SERVICE_STOPPED,
        controls_accepted: 0,
        win32_exit_code: 0,
        service_specific_exit_code: 0,
        check_point: 0,
        wait_hint: 0,
    };
    #[expect(unsafe_code, reason = "Stop running LanpadService before deletion")]
    // Safety: `svc` is valid and `status` is writable.
    unsafe {
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
    }
    thread::sleep(Duration::from_millis(250));
    #[expect(
        unsafe_code,
        reason = "Delete LanpadService from Windows service manager"
    )]
    // Safety: `svc` is valid.
    unsafe {
        let _ = DeleteService(svc);
    }
    close_handle(svc);
    close_handle(scm);
    Ok(())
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

    let parsed = parse_args(env::args_os().skip(1));
    let recv_args = match parsed {
        Ok(Command::Service(svc)) => svc.recv,
        _ => RecvArgs::default(),
    };

    let data_dir = recv_args.identity_dir.unwrap_or_else(default_data_dir);
    let allow_file = recv_args
        .allow_file
        .unwrap_or_else(|| data_dir.join("allowed-peers.txt"));
    let bind_addr = recv_args.bind.unwrap_or_else(default_bind_addr);

    let identity = match Identity::load_or_create(&data_dir) {
        Ok(id) => id,
        Err(_) => {
            report_status(status_handle, SERVICE_STOPPED, 0, 1);
            return;
        }
    };
    let trusted = match AllowedPeers::load(&allow_file) {
        Ok(keys) if !keys.is_empty() => keys,
        _ => {
            report_status(status_handle, SERVICE_STOPPED, 0, 1);
            return;
        }
    };

    report_status(
        status_handle,
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN,
        NO_ERROR,
    );

    let mut injector = WindowsInjector::new(recv_args.return_edge);
    let cfg = ReceiverConfig::new(bind_addr, recv_args.return_edge);
    let _ = run_receiver_blocking(identity, trusted, cfg, &mut injector, shut_rx);
    report_status(status_handle, SERVICE_STOPPED, 0, NO_ERROR);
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

fn open_scm() -> Result<*mut c_void, PlatformError> {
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

fn close_handle(handle: *mut c_void) {
    #[expect(unsafe_code, reason = "Close Windows service manager handle")]
    // Safety: `handle` is a valid non-null handle.
    unsafe {
        let _ = CloseServiceHandle(handle);
    }
}

fn last_error() -> u32 {
    #[expect(unsafe_code, reason = "Read Win32 GetLastError")]
    // Safety: Thread-local Win32 error lookup.
    unsafe {
        GetLastError()
    }
}

fn to_wide(text: &str) -> Vec<u16> {
    OsStr::new(text)
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}
