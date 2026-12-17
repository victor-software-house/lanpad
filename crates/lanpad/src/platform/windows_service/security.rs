use std::ffi::{OsString, c_void};
use std::mem::size_of;
use std::os::windows::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io, ptr};

use super::PlatformError;
use super::ffi::{
    CloseHandle, ConvertStringSecurityDescriptorToSecurityDescriptorW, ConvertStringSidToSidW,
    CreateDirectoryW, CreateFileW, EqualSid, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetSecurityInfo, LocalFree,
    SecurityAttributes, SetSecurityInfo, last_error, to_wide,
};
use crate::cli::default_data_dir;

const ERROR_ALREADY_EXISTS: u32 = 183;
const SDDL_REVISION_1: u32 = 1;
const SE_FILE_OBJECT: u32 = 1;
const OWNER_SECURITY_INFORMATION: u32 = 0x0000_0001;
const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;
const READ_CONTROL: u32 = 0x0002_0000;
const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;
const FILE_SHARE_ALL: u32 = 0x0000_0007;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
const ADMIN_ONLY_SDDL: &str = "O:S-1-5-32-544D:P(A;OICI;FA;;;S-1-5-18)(A;OICI;FA;;;S-1-5-32-544)";
const SYSTEM_SID_STR: &str = "S-1-5-18";
const ADMINS_SID_STR: &str = "S-1-5-32-544";
const TRUSTED_INSTALLER_SID_STR: &str =
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

#[repr(C)]
struct FileHandleRecord {
    file_attributes: u32,
    creation_time: [u32; 2],
    last_access_time: [u32; 2],
    last_write_time: [u32; 2],
    volume_serial: u32,
    file_size_high: u32,
    file_size_low: u32,
    number_of_links: u32,
    file_index_high: u32,
    file_index_low: u32,
}

struct OwnedHandle(*mut c_void);

impl OwnedHandle {
    fn open_no_reparse(path: &Path, access: u32) -> Result<Self, PlatformError> {
        let path_w = to_wide(&path.to_string_lossy());
        let flags = FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS;
        #[expect(
            unsafe_code,
            reason = "Open service path handle without following reparse points"
        )]
        // Safety: `path_w` is null-terminated and optional pointers are null.
        let handle = unsafe {
            CreateFileW(
                path_w.as_ptr(),
                access,
                FILE_SHARE_ALL,
                ptr::null_mut(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == ptr::without_provenance_mut(usize::MAX) {
            return Err(PlatformError::Os(format!(
                "CreateFileW failed on '{}' with Win32 error {}",
                path.display(),
                last_error()
            )));
        }
        Ok(Self(handle))
    }

    fn verify_not_reparse(&self, path: &Path) -> Result<(), PlatformError> {
        let mut record = FileHandleRecord {
            file_attributes: 0,
            creation_time: [0; 2],
            last_access_time: [0; 2],
            last_write_time: [0; 2],
            volume_serial: 0,
            file_size_high: 0,
            file_size_low: 0,
            number_of_links: 0,
            file_index_high: 0,
            file_index_low: 0,
        };
        #[expect(
            unsafe_code,
            reason = "Inspect file attributes on open handle to reject reparse points"
        )]
        // Safety: `self.0` is an open handle and `record` matches `BY_HANDLE_FILE_INFORMATION`.
        let ok = unsafe { GetFileInformationByHandle(self.0, (&raw mut record).cast::<c_void>()) };
        if ok == 0 {
            return Err(PlatformError::Os(format!(
                "GetFileInformationByHandle failed on '{}' with Win32 error {}",
                path.display(),
                last_error()
            )));
        }
        if (record.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(PlatformError::Os(format!(
                "refusing reparse point at service path '{}'",
                path.display()
            )));
        }
        if (record.file_attributes & FILE_ATTRIBUTE_DIRECTORY) == 0 && record.number_of_links > 1 {
            return Err(PlatformError::Os(format!(
                "refusing hard-linked service file '{}'",
                path.display()
            )));
        }
        Ok(())
    }

    fn final_path(&self, label: &Path) -> Result<PathBuf, PlatformError> {
        #[expect(unsafe_code, reason = "Query required buffer length for handle path")]
        // Safety: Null output buffer with length 0 queries required wide length.
        let needed = unsafe { GetFinalPathNameByHandleW(self.0, ptr::null_mut(), 0, 0) };
        if needed == 0 {
            return Err(PlatformError::Os(format!(
                "GetFinalPathNameByHandleW failed on '{}' with Win32 error {}",
                label.display(),
                last_error()
            )));
        }
        let cap = usize::try_from(needed).unwrap_or(512);
        let mut buf = vec![0_u16; cap];
        #[expect(unsafe_code, reason = "Read canonical path directly from open handle")]
        // Safety: `buf` has length `needed`.
        let written = unsafe { GetFinalPathNameByHandleW(self.0, buf.as_mut_ptr(), needed, 0) };
        let written_len = usize::try_from(written).unwrap_or(0);
        if written_len == 0 || written_len >= buf.len() {
            return Err(PlatformError::Os(format!(
                "GetFinalPathNameByHandleW failed on '{}' with Win32 error {}",
                label.display(),
                last_error()
            )));
        }
        Ok(PathBuf::from(OsString::from_wide(&buf[..written_len])))
    }

    fn verify_owner(&self, label: &Path, allowed_sids: &[&str]) -> Result<(), PlatformError> {
        let mut owner = ptr::null_mut();
        let mut sd = ptr::null_mut();
        #[expect(unsafe_code, reason = "Query current Windows object owner via handle")]
        // Safety: `self.0` is an open handle and outputs point to stack locals.
        let status = unsafe {
            GetSecurityInfo(
                self.0,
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
                // Safety: `sd` came from `GetSecurityInfo`.
                unsafe {
                    let _ = LocalFree(sd);
                }
            }
            return Err(PlatformError::Os(format!(
                "GetSecurityInfo failed on '{}' with Win32 error {status}",
                label.display()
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
                label.display()
            )));
        }
        Ok(())
    }

    fn apply_admin_only_dacl(&self, label: &Path) -> Result<(), PlatformError> {
        let sd = parse_admin_sd()?;

        let mut dacl_present = 0_i32;
        let mut dacl = ptr::null_mut();
        let mut dacl_defaulted = 0_i32;
        #[expect(unsafe_code, reason = "Extract access list from parsed descriptor")]
        // Safety: `sd` came from `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
        let got_dacl = unsafe {
            GetSecurityDescriptorDacl(sd, &mut dacl_present, &mut dacl, &mut dacl_defaulted)
        };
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

        let flags = OWNER_SECURITY_INFORMATION
            | DACL_SECURITY_INFORMATION
            | PROTECTED_DACL_SECURITY_INFORMATION;
        #[expect(
            unsafe_code,
            reason = "Lock handle owner and access to administrators and system"
        )]
        // Safety: `self.0` is an open handle and `owner`/`dacl` borrow `sd`.
        let status = unsafe {
            SetSecurityInfo(
                self.0,
                SE_FILE_OBJECT,
                flags,
                owner,
                ptr::null_mut(),
                dacl,
                ptr::null_mut(),
            )
        };
        #[expect(unsafe_code, reason = "Free parsed Windows security descriptor")]
        // Safety: `sd` is unused after `SetSecurityInfo`.
        unsafe {
            let _ = LocalFree(sd);
        }
        if status != 0 {
            return Err(PlatformError::Os(format!(
                "SetSecurityInfo failed on '{}' with Win32 error {status}",
                label.display()
            )));
        }
        Ok(())
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        #[expect(unsafe_code, reason = "Close owned Win32 file handle")]
        // Safety: `self.0` is a valid open handle.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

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
    let prog_handle = OwnedHandle::open_no_reparse(prog_root, READ_CONTROL)?;
    prog_handle.verify_not_reparse(prog_root)?;
    prog_handle.verify_owner(
        prog_root,
        &[SYSTEM_SID_STR, ADMINS_SID_STR, TRUSTED_INSTALLER_SID_STR],
    )?;

    let canon_root = ensure_and_lock_dir(&root, None)?;

    let rel_segments = extract_subpath_segments(dir, &root, &canon_root)?;
    let mut cur = canon_root.clone();
    for seg in rel_segments {
        cur.push(seg);
        cur = ensure_and_lock_dir(&cur, Some(&canon_root))?;
    }

    for name in ["allowed-peers.txt", "identity.key.der", "identity.crt.der"] {
        let child = cur.join(name);
        if fs::symlink_metadata(&child).is_ok() {
            lock_existing_path_within(&child, &cur)?;
        }
    }
    Ok(cur)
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
            lock_existing_path_within(file, canon_dir)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = file.parent() else {
                return Err(PlatformError::Os(format!(
                    "service file '{}' lacks a parent directory",
                    file.display()
                )));
            };
            let handle = OwnedHandle::open_no_reparse(parent, READ_CONTROL)?;
            handle.verify_not_reparse(parent)?;
            let final_parent = handle.final_path(parent)?;
            if !path_is_within_or_equal(&final_parent, canon_dir) {
                return Err(PlatformError::Os(format!(
                    "refusing service file '{}' outside protected directory '{}'",
                    file.display(),
                    canon_dir.display()
                )));
            }
            handle.verify_owner(&final_parent, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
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

fn ensure_and_lock_dir(dir: &Path, must_be_under: Option<&Path>) -> Result<PathBuf, PlatformError> {
    let created = create_protected_directory(dir)?;
    let handle = OwnedHandle::open_no_reparse(dir, READ_CONTROL | WRITE_DAC | WRITE_OWNER)?;
    handle.verify_not_reparse(dir)?;
    let final_dir = handle.final_path(dir)?;
    if let Some(root) = must_be_under
        && !path_is_within_or_equal(&final_dir, root)
    {
        return Err(PlatformError::Os(format!(
            "refusing service directory '{}' outside '{}'",
            final_dir.display(),
            root.display()
        )));
    }
    if !created {
        handle.verify_owner(&final_dir, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
    }
    handle.apply_admin_only_dacl(&final_dir)?;
    Ok(final_dir)
}

fn lock_existing_path_within(path: &Path, canon_dir: &Path) -> Result<(), PlatformError> {
    let handle = OwnedHandle::open_no_reparse(path, READ_CONTROL | WRITE_DAC | WRITE_OWNER)?;
    handle.verify_not_reparse(path)?;
    let final_path = handle.final_path(path)?;
    if normalize_win_path(&final_path) == normalize_win_path(canon_dir)
        || !path_is_within_or_equal(&final_path, canon_dir)
    {
        return Err(PlatformError::Os(format!(
            "refusing service file '{}' outside protected directory '{}'",
            final_path.display(),
            canon_dir.display()
        )));
    }
    handle.verify_owner(&final_path, &[SYSTEM_SID_STR, ADMINS_SID_STR])?;
    handle.apply_admin_only_dacl(&final_path)?;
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

fn normalize_win_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('/', "\\");
    let no_verbatim = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    no_verbatim.trim_end_matches('\\').to_ascii_lowercase()
}
