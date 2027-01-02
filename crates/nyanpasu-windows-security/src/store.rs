//! Handle-based trust checks for service-owned files and their ancestors.
use crate::acl::{ADMINISTRATORS_GROUP_SID, SYSTEM_SID};
use anyhow::{Result, ensure};
use std::{
    fs::File,
    os::windows::{ffi::OsStrExt, io::AsRawHandle},
    path::Path,
    ptr,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HLOCAL},
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE},
    },
    core::{Owned, PCWSTR, w},
};

const TRUSTED_INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";

unsafe fn trusted(sid: PSID) -> Result<bool> {
    let text = unsafe { crate::acl::sid_string(sid)? };
    Ok(matches!(
        text.as_str(),
        SYSTEM_SID | ADMINISTRATORS_GROUP_SID | TRUSTED_INSTALLER
    ))
}

pub fn verify(file: &File, dir: bool, ancestor: bool) -> Result<()> {
    check(file, dir, ancestor, false)
}

pub fn verify_private_directory(file: &File) -> Result<()> {
    check(file, true, false, true)
}

fn check(file: &File, dir: bool, ancestor: bool, protected: bool) -> Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: file remains open, all output buffers live through their calls.
    unsafe { GetFileInformationByHandle(handle, &mut info)? };
    ensure!(
        info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
        "reparse point"
    );
    ensure!(dir || info.nNumberOfLinks == 1, "multiple links");
    let mut owner = PSID::default();
    let mut acl = ptr::null_mut();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    unsafe {
        GetSecurityInfo(
            handle,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut owner),
            None,
            Some(&mut acl),
            None,
            Some(&mut sd),
        )
        .ok()?;
    }
    let _sd = unsafe { Owned::new(HLOCAL(sd.0)) };
    // SAFETY: owner, DACL and ACEs refer to the live system descriptor.
    unsafe {
        ensure!(
            trusted(owner)? && !acl.is_null(),
            "untrusted owner or missing DACL"
        );
        if protected {
            let mut control = SECURITY_DESCRIPTOR_CONTROL::default();
            let mut revision = 0;
            GetSecurityDescriptorControl(sd, &mut control.0, &mut revision)?;
            ensure!(
                control.contains(SE_DACL_PROTECTED),
                "service DACL is inherited"
            );
        }
        for index in 0..(*acl).AceCount {
            let mut ace = ptr::null_mut();
            GetAce(acl, index.into(), &mut ace)?;
            let header = &*ace.cast::<ACE_HEADER>();
            if (!protected && header.AceFlags & INHERIT_ONLY_ACE.0 as u8 != 0)
                || u32::from(header.AceType) == ACCESS_DENIED_ACE_TYPE
            {
                continue;
            }
            ensure!(
                u32::from(header.AceType) == ACCESS_ALLOWED_ACE_TYPE,
                "unsupported ACE"
            );
            let allow = &*ace.cast::<ACCESS_ALLOWED_ACE>();
            // System ancestors (e.g. ProgramData) may grant creation of
            // unrelated siblings. They must never allow child replacement.
            let mut forbidden =
                DELETE.0 | WRITE_DAC.0 | WRITE_OWNER.0 | FILE_DELETE_CHILD.0 | 0x50000000;
            if !ancestor {
                forbidden |= FILE_WRITE_DATA.0
                    | FILE_APPEND_DATA.0
                    | FILE_WRITE_ATTRIBUTES.0
                    | FILE_WRITE_EA.0;
            }
            if allow.Mask & forbidden != 0 {
                ensure!(
                    trusted(PSID(ptr::addr_of!(allow.SidStart).cast_mut().cast()))?,
                    "untrusted writer"
                );
            }
        }
    }
    Ok(())
}

/// Apply a protected DACL at creation so no inherited writer can race setup.
pub fn create_private(path: &Path) -> Result<()> {
    with_private_security(path, |name, attrs| unsafe {
        CreateDirectoryW(name, Some(attrs))
    })
}

pub fn create_private_file(path: &Path) -> Result<File> {
    use std::os::windows::io::FromRawHandle;
    with_private_security(path, |name, attrs| unsafe {
        let handle = CreateFileW(
            name,
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_NONE,
            Some(attrs),
            CREATE_NEW,
            FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )?;
        Ok(File::from_raw_handle(handle.0))
    })
}

fn with_private_security<T>(
    path: &Path,
    create: impl FnOnce(PCWSTR, &SECURITY_ATTRIBUTES) -> windows::core::Result<T>,
) -> Result<T> {
    let path: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut sd = PSECURITY_DESCRIPTOR::default();
    // SAFETY: both strings are terminated, sd is retained through creation.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            w!("O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)"),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )?;
        let _sd = Owned::new(HLOCAL(sd.0));
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        Ok(create(PCWSTR(path.as_ptr()), &attrs)?)
    }
}

/// The caller pins a trusted parent. Keep every ancestor open without
/// write/delete sharing through enumeration and disposition. Never change
/// permissions or attributes on a legacy file (it may have another link).
pub fn remove_tree(path: &Path) -> Result<()> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    fn remove(path: &Path, depth: usize) -> Result<()> {
        ensure!(depth < 128, "service tree too deep");
        let file = match File::options()
            .access_mode((DELETE | FILE_READ_ATTRIBUTES).0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
            .open(path)
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        let meta = file.metadata()?;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0,
            "service tree contains a reparse point"
        );
        ensure!(
            depth != 0 || meta.is_dir(),
            "service root is not a directory"
        );
        if meta.is_dir() {
            for entry in std::fs::read_dir(path)? {
                remove(&entry?.path(), depth + 1)?;
            }
        }
        let info = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
                FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
            ),
        };
        // SAFETY: the opened object and disposition buffer remain live for this call.
        unsafe {
            SetFileInformationByHandle(
                HANDLE(file.as_raw_handle()),
                FileDispositionInfoEx,
                (&raw const info).cast(),
                std::mem::size_of_val(&info) as u32,
            )?;
        }
        Ok(())
    }
    // Use a verbatim parent so names with trailing dots are never normalized.
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("missing service parent"))?;
    let name = path
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("missing service name"))?;
    remove(&parent.canonicalize()?.join(name), 0)
}
