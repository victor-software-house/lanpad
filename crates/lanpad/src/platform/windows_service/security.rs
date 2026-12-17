use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io, ptr};

use super::PlatformError;
use super::ffi::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW, CreateDirectoryW,
    EqualSid, GetNamedSecurityInfoW, GetSecurityDescriptorDacl, GetSecurityDescriptorOwner,
    LocalFree, SecurityAttributes, SetNamedSecurityInfoW, last_error, to_wide,
};
use crate::cli::default_data_dir;

const ERROR_ALREADY_EXISTS: u32 = 183;
const SDDL_REVISION_1: u32 = 1;
const SE_FILE_OBJECT: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const ADMIN_ONLY_SDDL: &str = "O:S-1-5-32-544D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)";
const SYSTEM_SID_STR: &str = "S-1-5-18";
const ADMINS_SID_STR: &str = "S-1-5-32-544";
const TRUSTED_INSTALLER_SID_STR: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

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

pub(super) fn ensure_admin_only_data_dir(dir: &Path) -> Result<PathBuf, PlatformError> {
    if !dir.is_absolute() || has_parent_traversal(dir) {
        return Err(PlatformError::Os(format!(
            "refusing relative or parent-traversing service directory '{}'",
            dir.display()
        )));
    }

    let root = default_data_dir();
    let Some(prog_root) = root.parent() else {
        return Err(PlatformError::Os(format!(
            "cannot resolve ProgramData parent for '{}'",
            root.display()
        )));
    };
    verify_owner_and_no_symlink(
        prog_root,
        &[SYSTEM_SID_STR, ADMINS_SID_STR, TRUSTED_INSTALLER_SID_STR],
    )?;

    let created_root = create_protected_directory(&root)?;
    if !created_root {
        verify_owner_and_no_symlink(&root, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
    }
    apply_admin_only_dacl(&root)?;

    let canon_root = fs::canonicalize(&root).map_err(|err| {
        PlatformError::Os(format!(
            "cannot resolve protected service root '{}': {err}",
            root.display()
        ))
    })?;

    let rel_segments = extract_subpath_segments(dir, &root, &canon_root)?;
    let mut cur = canon_root.clone();
    for seg in rel_segments {
        cur.push(seg);
        let created = create_protected_directory(&cur)?;
        if !created {
            verify_owner_and_no_symlink(&cur, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
        }
        apply_admin_only_dacl(&cur)?;
    }

    let canon_dir = fs::canonicalize(&cur).map_err(|err| {
        PlatformError::Os(format!(
            "cannot resolve service directory '{}': {err}",
            cur.display()
        ))
    })?;
    if !path_is_within_or_equal(&canon_dir, &canon_root) {
        return Err(PlatformError::Os(format!(
            "refusing service directory '{}' outside '{}'",
            canon_dir.display(),
            canon_root.display()
        )));
    }

    for name in ["allowed-peers.txt", "identity.key.der", "identity.crt.der"] {
        let child = canon_dir.join(name);
        if fs::symlink_metadata(&child).is_ok() {
            verify_owner_and_no_symlink(&child, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
            apply_admin_only_dacl(&child)?;
        }
    }
    Ok(canon_dir)
}

pub(super) fn ensure_service_file_in_dir(
    canon_dir: &Path,
    file: &Path,
) -> Result<(), PlatformError> {
    if !file.is_absolute() || has_parent_traversal(file) {
        return Err(PlatformError::Os(format!(
            "refusing relative or parent-traversing service file '{}'",
            file.display()
        )));
    }

    let norm_root = normalize_win_path(canon_dir);
    let norm_file = normalize_win_path(file);
    let prefix = format!("{norm_root}\\");
    if !norm_file.starts_with(&prefix) {
        return Err(PlatformError::Os(format!(
            "refusing service file '{}' outside protected directory '{}'",
            file.display(),
            canon_dir.display()
        )));
    }

    match fs::symlink_metadata(file) {
        Ok(_) => {
            verify_owner_and_no_symlink(file, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
            let canon_file = fs::canonicalize(file).map_err(|err| {
                PlatformError::Os(format!(
                    "cannot resolve service file '{}': {err}",
                    file.display()
                ))
            })?;
            if canon_file == canon_dir || !path_is_within_or_equal(&canon_file, canon_dir) {
                return Err(PlatformError::Os(format!(
                    "refusing service file '{}' outside protected directory '{}'",
                    canon_file.display(),
                    canon_dir.display()
                )));
            }
            verify_owner_and_no_symlink(&canon_file, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
            apply_admin_only_dacl(&canon_file)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = file.parent() else {
                return Err(PlatformError::Os(format!(
                    "service file '{}' lacks a parent directory",
                    file.display()
                )));
            };
            verify_owner_and_no_symlink(parent, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
            let canon_parent = fs::canonicalize(parent).map_err(|parent_err| {
                PlatformError::Os(format!(
                    "cannot resolve parent of service file '{}': {parent_err}",
                    file.display()
                ))
            })?;
            if !path_is_within_or_equal(&canon_parent, canon_dir) {
                return Err(PlatformError::Os(format!(
                    "refusing service file '{}' outside protected directory '{}'",
                    file.display(),
                    canon_dir.display()
                )));
            }
        }
        Err(err) => {
            return Err(PlatformError::Os(format!(
                "cannot inspect service file '{}': {err}",
                file.display()
            )));
        }
    }
    Ok(())
}

fn has_parent_traversal(path: &Path) -> bool {
    path.components()
        .any(|comp| matches!(comp, Component::ParentDir))
}

fn extract_subpath_segments(
    dir: &Path,
    raw_root: &Path,
    canon_root: &Path,
) -> Result<Vec<String>, PlatformError> {
    let norm_dir = normalize_win_path(dir);
    for candidate_root in [canon_root, raw_root] {
        let norm_root = normalize_win_path(candidate_root);
        if norm_dir == norm_root {
            return Ok(Vec::new());
        }
        let prefix = format!("{norm_root}\\");
        if let Some(rest) = norm_dir.strip_prefix(&prefix) {
            let mut segments = Vec::new();
            for part in rest.split('\\') {
                if part.is_empty() || part == "." || part == ".." {
                    return Err(PlatformError::Os(format!(
                        "invalid segment in service directory '{}'",
                        dir.display()
                    )));
                }
                segments.push(part.to_owned());
            }
            return Ok(segments);
        }
    }
    Err(PlatformError::Os(format!(
        "refusing service directory '{}' outside '{}'",
        dir.display(),
        canon_root.display()
    )))
}

fn path_is_within_or_equal(path: &Path, root: &Path) -> bool {
    let norm_path = normalize_win_path(path);
    let norm_root = normalize_win_path(root);
    if norm_path == norm_root {
        return true;
    }
    let prefix = format!("{norm_root}\\");
    norm_path.starts_with(&prefix)
}

fn create_protected_directory(dir: &Path) -> Result<bool, PlatformError> {
    let sd = parse_admin_sd()?;
    let mut attrs = SecurityAttributes {
        n_length: u32::try_from(size_of::<SecurityAttributes>()).unwrap_or(24),
        lp_security_descriptor: sd,
        b_inherit_handle: 0,
    };
    let dir_w = to_wide(&dir.to_string_lossy());
    #[expect(
        unsafe_code,
        reason = "Create service directory atomically with protected descriptor"
    )]
    // Safety: `dir_w` is null-terminated and `attrs` stores valid `sd`.
    let created = unsafe { CreateDirectoryW(dir_w.as_ptr(), &mut attrs) };
    let err = last_error();
    #[expect(unsafe_code, reason = "Free parsed Windows security descriptor")]
    // Safety: `sd` is owned by this call.
    unsafe {
        let _ = LocalFree(sd);
    }
    if created != 0 {
        return Ok(true);
    }
    if err == ERROR_ALREADY_EXISTS {
        return Ok(false);
    }
    Err(PlatformError::Os(format!(
        "CreateDirectoryW failed on '{}' with Win32 error {err}",
        dir.display()
    )))
}

fn verify_owner_and_no_symlink(path: &Path, allowed_sids: &[&str]) -> Result<(), PlatformError> {
    let meta = fs::symlink_metadata(path).map_err(|err| {
        PlatformError::Os(format!(
            "cannot inspect service path '{}': {err}",
            path.display()
        ))
    })?;
    if meta.file_type().is_symlink() {
        return Err(PlatformError::Os(format!(
            "refusing symlinked service path '{}'",
            path.display()
        )));
    }

    let path_w = to_wide(&path.to_string_lossy());
    let mut owner = ptr::null_mut();
    let mut sd = ptr::null_mut();
    #[expect(unsafe_code, reason = "Query current Windows object owner")]
    // Safety: `path_w` is null-terminated and outputs point to stack locals.
    let status = unsafe {
        GetNamedSecurityInfoW(
            path_w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut sd,
        )
    };
    if status != 0 || owner.is_null() || sd.is_null() {
        if !sd.is_null() {
            #[expect(unsafe_code, reason = "Free queried Windows security descriptor")]
            // Safety: `sd` came from `GetNamedSecurityInfoW`.
            unsafe {
                let _ = LocalFree(sd);
            }
        }
        return Err(PlatformError::Os(format!(
            "GetNamedSecurityInfoW failed on '{}' with Win32 error {status}",
            path.display()
        )));
    }

    let trusted = allowed_sids
        .iter()
        .any(|sid_str| is_sid_equal(owner, sid_str));
    #[expect(unsafe_code, reason = "Free queried Windows security descriptor")]
    // Safety: `sd` is unused after owner comparison.
    unsafe {
        let _ = LocalFree(sd);
    }
    if !trusted {
        return Err(PlatformError::Os(format!(
            "refusing service path '{}' owned by an untrusted account",
            path.display()
        )));
    }
    Ok(())
}

fn is_sid_equal(owner: *mut c_void, sid_text: &str) -> bool {
    let sid_w = to_wide(sid_text);
    let mut target = ptr::null_mut();
    #[expect(unsafe_code, reason = "Parse built-in Windows security identifier")]
    // Safety: `sid_w` is null-terminated.
    let ok = unsafe { ConvertStringSidToSidW(sid_w.as_ptr(), &mut target) };
    if ok == 0 || target.is_null() {
        return false;
    }
    #[expect(unsafe_code, reason = "Compare Windows security identifiers")]
    // Safety: Both pointers are valid Windows security identifiers.
    let matched = unsafe { EqualSid(owner, target) };
    #[expect(unsafe_code, reason = "Free parsed Windows security identifier")]
    // Safety: `target` came from `ConvertStringSidToSidW`.
    unsafe {
        let _ = LocalFree(target);
    }
    matched != 0
}

fn parse_admin_sd() -> Result<*mut c_void, PlatformError> {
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
    Ok(sd)
}

fn apply_admin_only_dacl(path: &Path) -> Result<(), PlatformError> {
    let sd = parse_admin_sd()?;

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
    #[expect(
        unsafe_code,
        reason = "Extract owner identifier from parsed descriptor"
    )]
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
    let raw = path.to_string_lossy().replace('/', "\\");
    let no_verbatim = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    no_verbatim.trim_end_matches('\\').to_ascii_lowercase()
}
