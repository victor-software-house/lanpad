use std::ffi::{OsStr, c_void};
use std::os::windows::ffi::OsStrExt as _;
use std::{iter, ptr};

pub(super) const SC_MANAGER_ALL_ACCESS: u32 = 0x000f_003f;
pub(super) const SERVICE_ALL_ACCESS: u32 = 0x000f_01ff;
pub(super) const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
pub(super) const SERVICE_AUTO_START: u32 = 0x0000_0002;
pub(super) const SERVICE_ERROR_NORMAL: u32 = 0x0000_0001;

pub(super) const SERVICE_STOPPED: u32 = 0x0000_0001;
pub(super) const SERVICE_START_PENDING: u32 = 0x0000_0002;
pub(super) const SERVICE_STOP_PENDING: u32 = 0x0000_0003;
pub(super) const SERVICE_RUNNING: u32 = 0x0000_0004;

pub(super) const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
pub(super) const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
pub(super) const SERVICE_CONTROL_STOP: u32 = 0x0000_0001;
pub(super) const SERVICE_CONTROL_SHUTDOWN: u32 = 0x0000_0005;

pub(super) const NO_ERROR: u32 = 0;
pub(super) const ERROR_BAD_ARGUMENTS: u32 = 160;
pub(super) const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
pub(super) const ERROR_SERVICE_MARKED_FOR_DELETE: u32 = 1072;

pub(super) const INVALID_SESSION_ID: u32 = 0xffff_ffff;
pub(super) const WAIT_OBJECT_0: u32 = 0;

const TOKEN_DUPLICATE: u32 = 0x0002;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ASSIGN_PRIMARY: u32 = 0x0001;
const TOKEN_ADJUST_DEFAULT: u32 = 0x0080;
const TOKEN_ADJUST_SESSIONID: u32 = 0x0100;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const TOKEN_ALL_PRIMARY: u32 = TOKEN_ASSIGN_PRIMARY
    | TOKEN_DUPLICATE
    | TOKEN_QUERY
    | TOKEN_ADJUST_DEFAULT
    | TOKEN_ADJUST_SESSIONID;
const SECURITY_IMPERSONATION: i32 = 2;
const TOKEN_PRIMARY: i32 = 1;
const TOKEN_SESSION_ID_CLASS: u32 = 12;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_UNICODE_ENVIRONMENT: u32 = 0x0000_0400;

#[repr(C)]
pub(super) struct ServiceStatus {
    pub(super) svc_flags: u32,
    pub(super) current_state: u32,
    pub(super) controls_accepted: u32,
    pub(super) win32_exit_code: u32,
    pub(super) service_specific_exit_code: u32,
    pub(super) check_point: u32,
    pub(super) wait_hint: u32,
}

#[repr(C)]
pub(super) struct ServiceTableEntryW {
    pub(super) service_name: *const u16,
    pub(super) service_proc: Option<unsafe extern "system" fn(u32, *mut *mut u16)>,
}

#[repr(C)]
pub(super) struct SecurityAttributes {
    pub(super) n_length: u32,
    pub(super) lp_security_descriptor: *mut c_void,
    pub(super) b_inherit_handle: i32,
}

#[repr(C)]
struct StartupBlock {
    cb: u32,
    lp_reserved: *mut u16,
    lp_desktop: *mut u16,
    lp_title: *mut u16,
    dw_x: u32,
    dw_y: u32,
    dw_x_size: u32,
    dw_y_size: u32,
    dw_x_count_chars: u32,
    dw_y_count_chars: u32,
    dw_fill_attribute: u32,
    dw_flags: u32,
    w_show_window: u16,
    cb_reserved2: u16,
    lp_reserved2: *mut u8,
    h_std_input: *mut c_void,
    h_std_output: *mut c_void,
    h_std_error: *mut c_void,
}

#[repr(C)]
pub(super) struct ChildProcRecord {
    pub(super) h_process: *mut c_void,
    pub(super) h_thread: *mut c_void,
    pub(super) dw_process_id: u32,
    pub(super) dw_thread_id: u32,
}

pub(super) type HandlerExFn = unsafe extern "system" fn(
    control: u32,
    event_code: u32,
    event_ptr: *mut c_void,
    ctx: *mut c_void,
) -> u32;

#[expect(unsafe_code, reason = "Win32 kernel32 process and session bindings")]
#[link(name = "kernel32")]
unsafe extern "system" {
    pub(super) fn GetLastError() -> u32;
    pub(super) fn CloseHandle(handle: *mut c_void) -> i32;
    pub(super) fn LocalFree(mem: *mut c_void) -> *mut c_void;
    fn GetCurrentProcess() -> *mut c_void;
    fn WTSGetActiveConsoleSessionId() -> u32;
    fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
    fn TerminateProcess(handle: *mut c_void, exit_code: u32) -> i32;
    fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> *mut c_void;
    fn SetEvent(handle: *mut c_void) -> i32;
    pub(super) fn CreateDirectoryW(path: *const u16, attrs: *mut SecurityAttributes) -> i32;
    pub(super) fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        attrs: *mut c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    pub(super) fn GetFinalPathNameByHandleW(
        handle: *mut c_void,
        buf: *mut u16,
        buf_len: u32,
        flags: u32,
    ) -> u32;
    pub(super) fn GetFileInformationByHandle(handle: *mut c_void, out: *mut c_void) -> i32;
}

#[expect(unsafe_code, reason = "Win32 advapi32 service and token bindings")]
#[link(name = "advapi32")]
unsafe extern "system" {
    pub(super) fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> *mut c_void;
    pub(super) fn CloseServiceHandle(handle: *mut c_void) -> i32;
    pub(super) fn CreateServiceW(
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
    pub(super) fn OpenServiceW(scm: *mut c_void, name: *const u16, access: u32) -> *mut c_void;
    pub(super) fn StartServiceW(
        service: *mut c_void,
        num_args: u32,
        args: *const *const u16,
    ) -> i32;
    pub(super) fn ControlService(
        service: *mut c_void,
        control: u32,
        status: *mut ServiceStatus,
    ) -> i32;
    pub(super) fn QueryServiceStatus(service: *mut c_void, status: *mut ServiceStatus) -> i32;
    pub(super) fn DeleteService(service: *mut c_void) -> i32;
    pub(super) fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntryW) -> i32;
    pub(super) fn RegisterServiceCtrlHandlerExW(
        name: *const u16,
        handler: HandlerExFn,
        ctx: *mut c_void,
    ) -> *mut c_void;
    pub(super) fn SetServiceStatus(handle: *mut c_void, status: *const ServiceStatus) -> i32;
    fn OpenProcessToken(proc_handle: *mut c_void, access: u32, out: *mut *mut c_void) -> i32;
    fn DuplicateTokenEx(
        existing: *mut c_void,
        access: u32,
        attrs: *mut c_void,
        imp_level: i32,
        token_form: i32,
        out: *mut *mut c_void,
    ) -> i32;
    fn SetTokenInformation(token: *mut c_void, class: u32, buf: *const c_void, len: u32) -> i32;
    fn CreateProcessAsUserW(
        token: *mut c_void,
        app: *const u16,
        cmd_line: *mut u16,
        proc_attrs: *mut c_void,
        thread_attrs: *mut c_void,
        inherit: i32,
        flags: u32,
        env_block: *mut c_void,
        cwd: *const u16,
        startup: *mut StartupBlock,
        proc_out: *mut ChildProcRecord,
    ) -> i32;
    pub(super) fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        out_sd: *mut *mut c_void,
        out_size: *mut u32,
    ) -> i32;
    pub(super) fn GetSecurityDescriptorDacl(
        sd: *mut c_void,
        present: *mut i32,
        out_dacl: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
    pub(super) fn GetSecurityDescriptorOwner(
        sd: *mut c_void,
        out_owner: *mut *mut c_void,
        defaulted: *mut i32,
    ) -> i32;
    pub(super) fn GetSecurityInfo(
        handle: *mut c_void,
        obj_form: u32,
        sec_flags: u32,
        owner: *mut *mut c_void,
        group: *mut *mut c_void,
        dacl: *mut *mut c_void,
        sacl: *mut *mut c_void,
        sd: *mut *mut c_void,
    ) -> u32;
    pub(super) fn ConvertStringSidToSidW(text: *const u16, out_sid: *mut *mut c_void) -> i32;
    pub(super) fn EqualSid(sid1: *mut c_void, sid2: *mut c_void) -> i32;
    pub(super) fn SetSecurityInfo(
        handle: *mut c_void,
        obj_form: u32,
        sec_flags: u32,
        owner: *mut c_void,
        group: *mut c_void,
        dacl: *mut c_void,
        sacl: *mut c_void,
    ) -> u32;
}

pub(super) fn to_wide(text: &str) -> Vec<u16> {
    OsStr::new(text)
        .encode_wide()
        .chain(iter::once(0))
        .collect()
}

pub(super) fn last_error() -> u32 {
    #[expect(unsafe_code, reason = "Read Win32 GetLastError")]
    // Safety: Thread-local error lookup.
    unsafe {
        GetLastError()
    }
}

pub(super) fn close_svc_handle(handle: *mut c_void) {
    #[expect(unsafe_code, reason = "Close Windows service handle")]
    // Safety: Valid non-null handle.
    unsafe {
        let _ = CloseServiceHandle(handle);
    }
}

pub(super) fn active_console_session() -> u32 {
    #[expect(unsafe_code, reason = "Query active console session id")]
    // Safety: Function takes no arguments.
    unsafe {
        WTSGetActiveConsoleSessionId()
    }
}

pub(super) fn wait_object(handle: *mut c_void, millis: u32) -> u32 {
    #[expect(unsafe_code, reason = "Wait on child process handle")]
    // Safety: `handle` is an open process handle.
    unsafe {
        WaitForSingleObject(handle, millis)
    }
}

pub(super) fn graceful_stop_and_close(rec: ChildProcRecord) {
    if !rec.h_process.is_null() {
        let evt_name = format!(r"Global\lanpad-stop-{}", rec.dw_process_id);
        let evt_w = to_wide(&evt_name);
        #[expect(unsafe_code, reason = "Open named shutdown event for receiver child")]
        // Safety: `evt_w` is null-terminated.
        let evt = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, evt_w.as_ptr()) };
        let mut exited = false;
        if !evt.is_null() {
            #[expect(
                unsafe_code,
                reason = "Signal receiver child to release input and exit"
            )]
            // Safety: `evt` is a valid event handle opened above.
            unsafe {
                let _ = SetEvent(evt);
            }
            #[expect(unsafe_code, reason = "Close shutdown event handle")]
            // Safety: `evt` was opened above.
            unsafe {
                let _ = CloseHandle(evt);
            }
            exited = wait_object(rec.h_process, 1_500) == WAIT_OBJECT_0;
        }
        if !exited {
            #[expect(unsafe_code, reason = "Force-stop timed-out receiver child")]
            // Safety: `h_process` is valid until closed below.
            unsafe {
                let _ = TerminateProcess(rec.h_process, 0);
            }
            let _ = wait_object(rec.h_process, 2_000);
        }
    }
    close_child(rec);
}

pub(super) fn close_child(rec: ChildProcRecord) {
    if !rec.h_thread.is_null() {
        #[expect(unsafe_code, reason = "Close child thread handle")]
        // Safety: `h_thread` is owned by this struct.
        unsafe {
            let _ = CloseHandle(rec.h_thread);
        }
    }
    if !rec.h_process.is_null() {
        #[expect(unsafe_code, reason = "Close child process handle")]
        // Safety: `h_process` is owned by this struct.
        unsafe {
            let _ = CloseHandle(rec.h_process);
        }
    }
}

pub(super) fn spawn_in_session(
    session_id: u32,
    exe_w: &[u16],
    cmd_w: &mut Vec<u16>,
) -> Result<ChildProcRecord, u32> {
    let mut self_tok = ptr::null_mut();
    #[expect(unsafe_code, reason = "Open current service process token")]
    // Safety: Current process pseudo-handle stays valid.
    let proc_tok_ok =
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_PRIMARY, &mut self_tok) };
    if proc_tok_ok == 0 {
        return Err(last_error());
    }

    let mut dup_tok = ptr::null_mut();
    #[expect(unsafe_code, reason = "Duplicate service primary token")]
    // Safety: `self_tok` is a valid process token.
    let dup_ok = unsafe {
        DuplicateTokenEx(
            self_tok,
            TOKEN_ALL_PRIMARY,
            ptr::null_mut(),
            SECURITY_IMPERSONATION,
            TOKEN_PRIMARY,
            &mut dup_tok,
        )
    };
    #[expect(unsafe_code, reason = "Close original token handle")]
    // Safety: `self_tok` was opened above.
    unsafe {
        let _ = CloseHandle(self_tok);
    }
    if dup_ok == 0 {
        return Err(last_error());
    }

    let sid = session_id;
    let sid_len = u32::try_from(size_of::<u32>()).unwrap_or(4);
    #[expect(unsafe_code, reason = "Assign active console session id to token")]
    // Safety: `sid` is stack-allocated `u32` and `dup_tok` is primary.
    let set_ok = unsafe {
        SetTokenInformation(
            dup_tok,
            TOKEN_SESSION_ID_CLASS,
            ptr::from_ref(&sid).cast(),
            sid_len,
        )
    };
    if set_ok == 0 {
        let code = last_error();
        #[expect(unsafe_code, reason = "Close token after session error")]
        // Safety: `dup_tok` was created above.
        unsafe {
            let _ = CloseHandle(dup_tok);
        }
        return Err(code);
    }

    let mut desktop_w = to_wide(r"winsta0\default");
    let mut startup = StartupBlock {
        cb: u32::try_from(size_of::<StartupBlock>()).unwrap_or(104),
        lp_reserved: ptr::null_mut(),
        lp_desktop: desktop_w.as_mut_ptr(),
        lp_title: ptr::null_mut(),
        dw_x: 0,
        dw_y: 0,
        dw_x_size: 0,
        dw_y_size: 0,
        dw_x_count_chars: 0,
        dw_y_count_chars: 0,
        dw_fill_attribute: 0,
        dw_flags: 0,
        w_show_window: 0,
        cb_reserved2: 0,
        lp_reserved2: ptr::null_mut(),
        h_std_input: ptr::null_mut(),
        h_std_output: ptr::null_mut(),
        h_std_error: ptr::null_mut(),
    };
    let mut rec = ChildProcRecord {
        h_process: ptr::null_mut(),
        h_thread: ptr::null_mut(),
        dw_process_id: 0,
        dw_thread_id: 0,
    };
    #[expect(unsafe_code, reason = "Spawn receiver in active console session")]
    // Safety: All wide buffers and structs are valid and initialized.
    let spawned = unsafe {
        CreateProcessAsUserW(
            dup_tok,
            exe_w.as_ptr(),
            cmd_w.as_mut_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            ptr::null_mut(),
            ptr::null(),
            &mut startup,
            &mut rec,
        )
    };
    let spawn_err = last_error();
    #[expect(unsafe_code, reason = "Close session primary token")]
    // Safety: `dup_tok` was duplicated above.
    unsafe {
        let _ = CloseHandle(dup_tok);
    }
    if spawned == 0 {
        return Err(spawn_err);
    }
    Ok(rec)
}
