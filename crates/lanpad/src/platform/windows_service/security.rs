use std::path::Path;
use std::{env, fs, ptr};

use super::PlatformError;
use super::ffi::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityDescriptorDacl,
    GetSecurityDescriptorOwner, LocalFree, SetNamedSecurityInfoW, last_error, to_wide,
};

const SDDL_REVISION_1: u32 = 1;
const SE_FILE_OBJECT: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const ADMIN_ONLY_SDDL: &str = "O:S-1-5-32-544D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)";

pub(super) fn ensure_protected_install_location(exe: &Path) -> Result<(), PlatformError> {
    let resolved = fs::canonicalize(exe).map_err(|err| {
        PlatformError::Os(format!(
            "cannot resolve binary path '{}': {err}",
            exe.display()
        ))
    })?;
    let norm_exe = normalize_win_path(&resolved);
    let roots = [
        env::var_os("ProgramFiles"),
        env::var_os("ProgramFiles(x86)"),
    ];
    let allowed = roots.iter().flatten().any(|raw_root| {
        let root_path = Path::new(raw_root);
        let cand = fs::canonicalize(root_path).unwrap_or_else(|_| root_path.to_path_buf());
        let root = normalize_win_path(&cand);
        if norm_exe == root {
            return true;
        }
        let prefix = format!("{root}\\");
        norm_exe.starts_with(&prefix)
    });
    if !allowed {
        return Err(PlatformError::Os(format!(
            "refusing service install from writable location '{}'; place lanpad.exe under Program Files",
            resolved.display()
        )));
    }
    Ok(())
}

pub(super) fn ensure_admin_only_data_dir(dir: &Path) -> Result<(), PlatformError> {
    fs::create_dir_all(dir).map_err(|err| {
        PlatformError::Os(format!(
            "failed to create service data directory '{}': {err}",
            dir.display()
        ))
    })?;
    apply_admin_only_dacl(dir)?;
    for name in ["allowed-peers.txt", "identity.key.der", "identity.crt.der"] {
        let child = dir.join(name);
        if child.exists() {
            apply_admin_only_dacl(&child)?;
        }
    }
    Ok(())
}

fn apply_admin_only_dacl(path: &Path) -> Result<(), PlatformError> {
    let sddl_w = to_wide(ADMIN_ONLY_SDDL);
    let mut sd = ptr::null_mut();
    #[expect(unsafe_code, reason = "Parse protected Windows access descriptor")]
    // Safety: Valid wide descriptor string and output pointer.
    let parsed = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            ptr::null_mut(),
        )
    };
    if parsed == 0 || sd.is_null() {
        return Err(PlatformError::Os(format!(
            "ConvertStringSecurityDescriptorToSecurityDescriptorW failed with error {}",
            last_error()
        )));
    }

    let mut dacl_present = 0_i32;
    let mut dacl = ptr::null_mut();
    let mut dacl_defaulted = 0_i32;
    #[expect(unsafe_code, reason = "Extract access list from parsed descriptor")]
    // Safety: `sd` came from `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    let got_dacl =
        unsafe { GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted) };
    if got_dacl == 0 || dacl_present == 0 || dacl.is_null() {
        let err = last_error();
        #[expect(unsafe_code, reason = "Free parsed Windows security descriptor")]
        // Safety: `sd` is owned by this call.
        unsafe {
            let _ = LocalFree(sd);
        }
        return Err(PlatformError::Os(format!(
            "GetSecurityDescriptorDacl failed with error {err}"
        )));
    }

    let mut owner = ptr::null_mut();
    let mut owner_defaulted = 0_i32;
    #[expect(unsafe_code, reason = "Extract owner SID from parsed descriptor")]
    // Safety: `sd` came from `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
    let got_owner = unsafe { GetSecurityDescriptorOwner(sd, &mut owner, &mut owner_defaulted) };
    if got_owner == 0 || owner.is_null() {
        let err = last_error();
        #[expect(unsafe_code, reason = "Free parsed Windows security descriptor")]
        // Safety: `sd` is owned by this call.
        unsafe {
            let _ = LocalFree(sd);
        }
        return Err(PlatformError::Os(format!(
            "GetSecurityDescriptorOwner failed with error {err}"
        )));
    }

    let mut path_w = to_wide(&path.to_string_lossy());
    let flags = OWNER_SECURITY_INFORMATION
        | DACL_SECURITY_INFORMATION
        | PROTECTED_DACL_SECURITY_INFORMATION;
    #[expect(
        unsafe_code,
        reason = "Lock path owner and access to administrators and system"
    )]
    // Safety: `path_w` is null-terminated and `owner`/`dacl` borrow `sd`.
    let status = unsafe {
        SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            flags,
            owner,
            ptr::null_mut(),
            dacl,
            ptr::null_mut(),
        )
    };
    #[expect(unsafe_code, reason = "Free parsed Windows security descriptor")]
    // Safety: `sd` is unused after `SetNamedSecurityInfoW`.
    unsafe {
        let _ = LocalFree(sd);
    }
    if status != 0 {
        return Err(PlatformError::Os(format!(
            "SetNamedSecurityInfoW failed on '{}' with Win32 error {status}",
            path.display()
        )));
    }
    Ok(())
}

fn normalize_win_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let no_verbatim = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    no_verbatim
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase()
}
