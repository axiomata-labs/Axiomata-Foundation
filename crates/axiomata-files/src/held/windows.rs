//! Windows: folders by handle, every entry with an `NtCreateFile` relative to the handle of its folder.
//!
//! The Win32 calls take whole paths and look each part up anew. The system's own call takes a folder's handle and one
//! name in it, as `openat` does, and `FILE_OPEN_REPARSE_POINT` opens a link itself rather than what it leads to. What
//! was opened is then looked at through its handle: a reparse point of any kind (a symbolic link, a junction, a
//! mounted folder, a file kept elsewhere) is refused, and so is an entry whose own name is another than the one asked
//! for (a short name such as `GIT~1`). Renaming and removing act on the handle too.

use std::ffi::{OsStr, OsString, c_void};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::{AsRawHandle, FromRawHandle as _, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_DELETE,
    FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFORMATION,
    FILE_DISPOSITION_INFORMATION_EX, FILE_DISPOSITION_POSIX_SEMANTICS, FILE_INFORMATION_CLASS,
    FILE_LINK_ENTRY_INFORMATION, FILE_LINKS_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_OPEN,
    FILE_OPEN_REPARSE_POINT, FILE_RENAME_IGNORE_READONLY_ATTRIBUTE, FILE_RENAME_INFORMATION,
    FILE_RENAME_INFORMATION_0, FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS,
    FILE_SYNCHRONOUS_IO_NONALERT, FileDispositionInformation, FileDispositionInformationEx,
    FileHardLinkInformation, FileLinkInformation, FileRenameInformation, FileRenameInformationEx,
    NtCreateFile, NtQueryInformationFile, NtSetInformationFile,
};
use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_CANT_ACCESS_FILE, ERROR_DIR_NOT_EMPTY, ERROR_DIRECTORY,
    ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION,
    ERROR_INVALID_NAME, ERROR_NO_MORE_FILES, ERROR_NOT_A_REPARSE_POINT, ERROR_NOT_SAME_DEVICE,
    ERROR_NOT_SUPPORTED, ERROR_PATH_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE, LocalFree, NTSTATUS,
    OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW,
    STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_DEVICE_REQUEST, STATUS_INVALID_INFO_CLASS,
    STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED, UNICODE_STRING,
};
use windows_sys::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorControl,
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, GetTokenInformation,
    OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, SetKernelObjectSecurity,
    TOKEN_QUERY, TOKEN_USER, TokenUser, UNPROTECTED_DACL_SECURITY_INFORMATION,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, DELETE,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_BOTH_DIR_INFO,
    FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS,
    FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_TRAVERSE, FILE_TYPE_DISK,
    FILE_WRITE_ATTRIBUTES, FileAttributeTagInfo, FileBasicInfo, FileIdBothDirectoryInfo,
    FileIdBothDirectoryRestartInfo, FileIdInfo, FileIdType, FileStandardInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType,
    GetFinalPathNameByHandleW, MAXIMUM_REPARSE_DATA_BUFFER_SIZE, OpenFileById, READ_CONTROL,
    SYNCHRONIZE, SetFileInformationByHandle, VOLUME_NAME_DOS, VOLUME_NAME_NONE, WRITE_DAC,
};
use windows_sys::Win32::System::IO::{DeviceIoControl, IO_STATUS_BLOCK};
use windows_sys::Win32::System::Ioctl::{FSCTL_GET_REPARSE_POINT, FSCTL_SET_REPARSE_POINT};
use windows_sys::Win32::System::SystemServices::{
    IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
};

use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::{Entry, Existing, Fault, Id, Kind, Result, Stat, Why};
use crate::names;

/// As on the other systems, nobody is kept from an entry because it is open here.
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// What a folder is held for: listing it, and looking entries up in it.
const DIR_ACCESS: u32 = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
/// What a new file is opened for: its access list and attributes may be set later (`keep_access`).
const NEW_FILE: u32 = FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | READ_CONTROL | WRITE_DAC;
/// Bytes a folder's entries are read by.
const LISTING_BYTES: usize = 64 * 1024;
/// The longest path the system has, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32 * 1024;

/// A folder held open by its handle.
#[derive(Debug)]
pub(super) struct Dir(pub(super) OwnedHandle);

/// The root of the drive or share `path` starts with, and what it names below.
pub(super) fn top_of(path: &Path) -> Result<(Dir, &Path)> {
    let mut parts = path.components();
    let root = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                OsString::from(format!(r"\\?\{}:\", char::from(drive.to_ascii_uppercase())))
            }
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                let mut root = OsString::from(r"\\?\UNC\");
                root.push(server);
                root.push(r"\");
                root.push(share);
                root.push(r"\");
                root
            }
            _ => return Err(Fault::alias("not a path on a drive or a share")),
        },
        _ => return Err(Fault::alias("not a whole path")),
    };
    // `C:x` is a path in whatever folder the process has there.
    if parts.next() != Some(Component::RootDir) {
        return Err(Fault::alias("not a whole path"));
    }
    let top = Dir::open_root(Path::new(&root))?;
    // A letter can stand for a folder (`subst`) or for a share of another machine.
    if !final_path(&top.0, VOLUME_NAME_DOS)?.eq_ignore_ascii_case(&root) {
        return Err(not_plain());
    }
    Ok((top, parts.as_path()))
}

impl Dir {
    pub(super) fn open_root(path: &Path) -> Result<Self> {
        let folder = OpenOptions::new()
            .access_mode(DIR_ACCESS)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        Self::held(folder.into())
    }

    pub(super) fn open_dir(&self, name: &OsStr) -> Result<Self> {
        Self::held(self.open(name, DIR_ACCESS)?)
    }

    pub(super) fn open_file(&self, name: &OsStr) -> Result<File> {
        let file = File::from(self.open(name, FILE_GENERIC_READ)?);
        match stat_of(&file)?.kind {
            Kind::Link | Kind::Other => Err(not_plain()),
            Kind::File | Kind::Dir => Ok(file),
        }
    }

    pub(super) fn create_new(&self, name: &OsStr) -> Result<File> {
        Ok(self
            .create(name, NEW_FILE, SHARE_ALL, FILE_CREATE, 0)?
            .into())
    }

    pub(super) fn create_new_private(&self, name: &OsStr) -> Result<File> {
        let security = owner_only()?;
        let file = self.call(
            units_of(name)?,
            NEW_FILE,
            SHARE_ALL,
            FILE_CREATE,
            0,
            Some(&security),
        )?;
        Ok(file.into())
    }

    pub(super) fn stat(&self, name: &OsStr) -> Result<Stat> {
        stat(&self.open(name, FILE_READ_ATTRIBUTES | SYNCHRONIZE)?)
    }

    pub(super) fn make_dir(&self, name: &OsStr) -> Result<()> {
        self.create(
            name,
            DIR_ACCESS,
            SHARE_ALL,
            FILE_CREATE,
            FILE_DIRECTORY_FILE,
        )
        .map(drop)
    }

    pub(super) fn keep_access(&self, name: &OsStr, file: &File) -> Result<()> {
        let old = match self.open(name, READ_CONTROL | FILE_READ_ATTRIBUTES | SYNCHRONIZE) {
            Ok(old) => old,
            Err(fault) if fault.why == Why::NotFound => return Ok(()),
            Err(fault) => return Err(fault),
        };
        if stat(&old)?.kind != Kind::File {
            return Ok(());
        }
        if let Some(mut access) = security(&old, DACL_SECURITY_INFORMATION)? {
            let access: PSECURITY_DESCRIPTOR = access.as_mut_ptr().cast();
            let (mut control, mut revision) = (0, 0);
            // SAFETY: `access` is a whole security descriptor, as the system wrote it.
            let read = unsafe {
                GetSecurityDescriptorControl(access, &raw mut control, &raw mut revision)
            };
            if read == 0 {
                return Err(io::Error::last_os_error().into());
            }
            // The new file was made taking nothing from its folder; whether it goes on so, the old one says.
            let from_folder = if control & SE_DACL_PROTECTED == 0 {
                UNPROTECTED_DACL_SECURITY_INFORMATION
            } else {
                PROTECTED_DACL_SECURITY_INFORMATION
            };
            // SAFETY: as above.
            let set = unsafe {
                SetKernelObjectSecurity(
                    file.as_raw_handle(),
                    DACL_SECURITY_INFORMATION | from_folder,
                    access,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        let mut basic: FILE_BASIC_INFO = info(&old, FileBasicInfo)?;
        let kept = basic.FileAttributes
            & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM);
        if kept != 0 {
            // A time of zero is left as it is.
            basic = FILE_BASIC_INFO {
                FileAttributes: kept,
                ..FILE_BASIC_INFO::default()
            };
            // SAFETY: the structure this class takes, by its size.
            let set = unsafe {
                SetFileInformationByHandle(
                    file.as_raw_handle(),
                    FileBasicInfo,
                    (&raw const basic).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            if set == 0 {
                return Err(io::Error::last_os_error().into());
            }
        }
        Ok(())
    }

    pub(super) fn rename(
        &self,
        from: &OsStr,
        target: &Self,
        to: &OsStr,
        existing: Existing,
    ) -> Result<()> {
        let entry = self.open(from, DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
        if existing == Existing::Replace {
            // What is replaced is looked at first: a short name would take the place of another entry.
            match target.open(to, FILE_READ_ATTRIBUTES | SYNCHRONIZE) {
                Err(fault) if fault.why != Why::NotFound => return Err(fault),
                _ => {}
            }
        }
        let to = units_of(to)?;
        let mut flags = FILE_RENAME_POSIX_SEMANTICS;
        if existing == Existing::Replace {
            flags |= FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_IGNORE_READONLY_ATTRIBUTE;
        }
        let rename = |class, how| place(&entry, class, how, target, &to);
        match rename(
            FileRenameInformationEx,
            FILE_RENAME_INFORMATION_0 { Flags: flags },
        ) {
            // Not every file system knows the newer form (FAT, some shares).
            Err(status) if is_unknown(status) => rename(
                FileRenameInformation,
                FILE_RENAME_INFORMATION_0 {
                    ReplaceIfExists: existing == Existing::Replace,
                },
            ),
            done => done,
        }
        .map_err(Fault::from_status)
    }

    pub(super) fn remove_file(&self, name: &OsStr) -> Result<()> {
        let entry = self.open(name, DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
        if stat(&entry)?.kind == Kind::Dir {
            return Err(io::Error::from(io::ErrorKind::IsADirectory).into());
        }
        remove(&entry)
    }

    pub(super) fn remove_dir(&self, name: &OsStr) -> Result<()> {
        let entry = self.open(name, DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE)?;
        if stat(&entry)?.kind != Kind::Dir {
            return Err(not_plain());
        }
        remove(&entry)
    }

    pub(super) fn entries(&self) -> Result<impl Iterator<Item = Result<Entry>> + use<>> {
        // How far a listing is, the handle keeps: each has its own.
        let dir = self.call(
            Vec::new(),
            DIR_ACCESS,
            SHARE_ALL,
            FILE_OPEN,
            FILE_DIRECTORY_FILE,
            None,
        )?;
        let mut listing = Listing {
            dir,
            buffer: vec![0; LISTING_BYTES / 8],
            next: None,
            done: false,
        };
        listing.read(FileIdBothDirectoryRestartInfo)?;
        Ok(listing)
    }

    /// The folder `handle` holds, if it is a plain one.
    fn held(handle: OwnedHandle) -> Result<Self> {
        match stat(&handle)?.kind {
            Kind::Dir => Ok(Self(handle)),
            Kind::File | Kind::Link | Kind::Other => Err(not_plain()),
        }
    }

    /// Opens the entry `name`, a link itself; one whose own name is another is refused.
    fn open(&self, name: &OsStr, access: u32) -> Result<OwnedHandle> {
        self.open_shared(name, access, SHARE_ALL)
    }

    /// [`open`](Self::open), where others may do meanwhile what `share` says.
    fn open_shared(&self, name: &OsStr, access: u32, share: u32) -> Result<OwnedHandle> {
        let entry = self.create(name, access, share, FILE_OPEN, 0)?;
        let own = own_name(&entry)?;
        if names::is_own_name(name, &own) {
            Ok(entry)
        } else {
            Err(Fault::alias("another name of an entry"))
        }
    }

    /// Creates or opens the entry `name`, a link itself.
    fn create(
        &self,
        name: &OsStr,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
    ) -> Result<OwnedHandle> {
        self.call(units_of(name)?, access, share, disposition, options, None)
    }

    /// The system's call for one entry of this folder; for no name it opens the folder itself anew. What it creates gets
    /// the access `security` says, or what the folder hands on.
    fn call(
        &self,
        mut name: Vec<u16>,
        access: u32,
        share: u32,
        disposition: u32,
        options: u32,
        security: Option<&Local>,
    ) -> Result<OwnedHandle> {
        let bytes = (name.len() * 2) as u16;
        let name = UNICODE_STRING {
            Length: bytes,
            MaximumLength: bytes,
            Buffer: name.as_mut_ptr(),
        };
        let attributes = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.0.as_raw_handle(),
            ObjectName: &raw const name,
            Attributes: OBJ_CASE_INSENSITIVE,
            SecurityDescriptor: security
                .map_or(std::ptr::null(), |security| security.0.cast_const().cast()),
            ..OBJECT_ATTRIBUTES::default()
        };
        let mut handle: HANDLE = std::ptr::null_mut();
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: every pointer is to a value that lives through the call.
        let result = unsafe {
            NtCreateFile(
                &raw mut handle,
                access | SYNCHRONIZE,
                &raw const attributes,
                &raw mut status,
                std::ptr::null(),
                FILE_ATTRIBUTE_NORMAL,
                share,
                disposition,
                options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
                std::ptr::null(),
                0,
            )
        };
        if result < 0 {
            return Err(Fault::from_status(result));
        }
        // SAFETY: the call succeeded, so the handle is open and nobody else's.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub(super) fn hard_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        let entry = self.open(name, FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES)?;
        if stat(&entry)?.kind != Kind::File {
            return Err(not_plain());
        }
        let refuse = FILE_RENAME_INFORMATION_0 {
            ReplaceIfExists: false,
        };
        place(&entry, FileLinkInformation, refuse, target, &units_of(to)?)
            .map_err(Fault::from_status)
    }

    pub(super) fn read_link(&self, name: &OsStr) -> Result<PathBuf> {
        let (_, data) = self.link(name)?;
        leads_to(&data).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "a link that names nothing").into()
        })
    }

    pub(super) fn copy_link(&self, name: &OsStr, target: &Self, to: &OsStr) -> Result<()> {
        let (is_dir, data) = self.link(name)?;
        let kind = if is_dir {
            FILE_DIRECTORY_FILE
        } else {
            FILE_NON_DIRECTORY_FILE
        };
        let access = DELETE | FILE_WRITE_ATTRIBUTES | FILE_READ_ATTRIBUTES;
        let made = target.create(to, access, SHARE_ALL, FILE_CREATE, kind)?;
        let mut returned = 0;
        // SAFETY: the data and its length belong together; nothing is written back.
        let set = unsafe {
            DeviceIoControl(
                made.as_raw_handle(),
                FSCTL_SET_REPARSE_POINT,
                data.as_ptr().cast(),
                data.len() as u32,
                std::ptr::null_mut(),
                0,
                &raw mut returned,
                std::ptr::null_mut(),
            )
        };
        if set == 0 {
            let err = io::Error::last_os_error();
            // Made just now, and still an empty file or folder: no link.
            let _ = remove(&made);
            return Err(err.into());
        }
        Ok(())
    }

    /// Whether the link `name` stands for a folder, and what it holds, in the system's own form.
    pub(super) fn link(&self, name: &OsStr) -> Result<(bool, Vec<u8>)> {
        let entry = self.open(name, FILE_READ_ATTRIBUTES)?;
        let tag: FILE_ATTRIBUTE_TAG_INFO = info(&entry, FileAttributeTagInfo)?;
        if kind_from(tag.FileAttributes, tag.ReparseTag) != Kind::Link {
            return Err(io::Error::from_raw_os_error(ERROR_NOT_A_REPARSE_POINT as i32).into());
        }
        let mut data = vec![0_u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
        let mut len = 0;
        // SAFETY: the buffer and its length belong together; the call takes no input.
        let read = unsafe {
            DeviceIoControl(
                entry.as_raw_handle(),
                FSCTL_GET_REPARSE_POINT,
                std::ptr::null(),
                0,
                data.as_mut_ptr().cast(),
                data.len() as u32,
                &raw mut len,
                std::ptr::null_mut(),
            )
        };
        if read == 0 {
            return Err(io::Error::last_os_error().into());
        }
        data.truncate(len as usize);
        Ok((tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0, data))
    }

    pub(super) fn hold_in_place(&self, name: &OsStr) -> Result<File> {
        // Reading is asked for: who asks for attributes alone keeps nobody from anything.
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        self.open_shared(name, FILE_GENERIC_READ, share)
            .map(File::from)
    }
}

/// Where a link leads, out of the data it holds (`REPARSE_DATA_BUFFER`): the name the system follows.
fn leads_to(data: &[u8]) -> Option<PathBuf> {
    let short = |at: usize| Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?));
    let tag = u32::from_le_bytes(data.get(..4)?.try_into().ok()?);
    // The tag, two lengths, where each of two names lies among the names, and for a symbolic link its flags.
    let names = if tag == IO_REPARSE_TAG_SYMLINK {
        20
    } else {
        16
    };
    let start = names + usize::from(short(8)?);
    let name = data.get(start..start + usize::from(short(10)?))?;
    let units: Vec<u16> = name
        .as_chunks()
        .0
        .iter()
        .map(|&unit| u16::from_le_bytes(unit))
        .collect();
    let name = OsString::from_wide(&units);
    // The system's own way to write a whole path. `\\?\` stands for it everywhere else.
    let whole = name.to_str().and_then(|name| name.strip_prefix(r"\??\"));
    let path = match whole {
        Some(whole) => PathBuf::from(format!(r"\\?\{whole}")),
        None => name.into(),
    };
    Some(crate::path_for_programs(&path).into_owned())
}

/// Gives the open entry the name `to` in `target`: a new one or, for `FileLinkInformation`, one more. The structures of
/// both calls are the same, field by field.
fn place(
    entry: &OwnedHandle,
    class: FILE_INFORMATION_CLASS,
    how: FILE_RENAME_INFORMATION_0,
    target: &Dir,
    to: &[u16],
) -> std::result::Result<(), NTSTATUS> {
    let bytes = offset_of!(FILE_RENAME_INFORMATION, FileName) + to.len() * 2;
    let len = bytes.max(size_of::<FILE_RENAME_INFORMATION>());
    // `u64`s, so the structure in front is aligned.
    let mut buffer = vec![0_u64; len.div_ceil(8)];
    let head = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    // SAFETY: the buffer holds the structure and, from its last field on, the whole name.
    unsafe {
        (*head).Anonymous = how;
        (*head).RootDirectory = target.0.as_raw_handle();
        (*head).FileNameLength = (to.len() * 2) as u32;
        let name = (&raw mut (*head).FileName).cast::<u16>();
        std::ptr::copy_nonoverlapping(to.as_ptr(), name, to.len());
        set_info(entry, class, head.cast(), len)
    }
}

/// The names of the open `file`, each by the folder it lies in: the system tells that folder's number, and it is
/// opened by it.
pub(super) fn names_of(file: &File) -> Result<Vec<PathBuf>> {
    let list = links(file)?;
    let head = list.as_ptr().cast::<FILE_LINKS_INFORMATION>();
    let mut names = Vec::new();
    let mut at = offset_of!(FILE_LINKS_INFORMATION, Entry);
    // SAFETY: the system wrote the whole list, so its head is there.
    for _ in 0..unsafe { (*head).EntriesReturned } {
        // SAFETY: it put a record at `at`, its name behind it, all within the buffer. The last one may end before its
        // structure does, so only its fields are read. A name's length counts its letters here, not its bytes.
        let (next, parent, name) = unsafe {
            let record = list
                .as_ptr()
                .byte_add(at)
                .cast::<FILE_LINK_ENTRY_INFORMATION>();
            let name = (&raw const (*record).FileName).cast::<u16>();
            let name = std::slice::from_raw_parts(name, (*record).FileNameLength as usize);
            ((*record).NextEntryOffset, (*record).ParentFileId, name)
        };
        let folder = folder_by_number(file, parent)?;
        let mut path = PathBuf::from(final_path(&folder, VOLUME_NAME_DOS)?);
        path.push(OsString::from_wide(name));
        names.push(path);
        at += next as usize;
    }
    Ok(names)
}

/// The system's list of a file's names, whole (`FILE_LINKS_INFORMATION`).
fn links(file: &File) -> Result<Vec<u64>> {
    // `u64`s, so the records are aligned.
    let mut buffer = vec![0_u64; 128];
    // Again where it was too short, or names were added in between.
    for _ in 0..8 {
        let mut status = IO_STATUS_BLOCK::default();
        // SAFETY: the buffer and its length belong together. The call waits for its answer, on a handle opened for
        // overlapped use too (`IoIsOperationSynchronous`), so nothing is written to either once it has returned.
        let result = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &raw mut status,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * 8) as u32,
                FileHardLinkInformation,
            )
        };
        match result {
            0.. => return Ok(buffer),
            STATUS_BUFFER_OVERFLOW | STATUS_INFO_LENGTH_MISMATCH => {
                // SAFETY: the structure stands at the front of the buffer; its first field says how much is needed.
                let needed = unsafe {
                    (*buffer.as_ptr().cast::<FILE_LINKS_INFORMATION>()).BytesNeeded as usize
                };
                buffer = vec![0; needed.div_ceil(8).max(buffer.len() * 2)];
            }
            _ => return Err(Fault::from_status(result)),
        }
    }
    Err(io::Error::from_raw_os_error(ERROR_INSUFFICIENT_BUFFER as i32).into())
}

/// Opens the folder the file system knows by `number`, on the volume `file` lies on.
fn folder_by_number(file: &File, number: i64) -> Result<OwnedHandle> {
    let id = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: number },
    };
    // SAFETY: the descriptor lives through the call.
    let folder = unsafe {
        OpenFileById(
            file.as_raw_handle(),
            &raw const id,
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            std::ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    if folder == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: the call succeeded, so the handle is open and nobody else's.
    Ok(unsafe { OwnedHandle::from_raw_handle(folder) })
}

pub(super) fn stat_of(file: &File) -> Result<Stat> {
    stat(file)
}

/// The name the entry at `path` has in its folder, a link's own, however `path` spells it.
pub(crate) fn real_name(path: &Path) -> io::Result<OsString> {
    let entry = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    own_name(&entry).map_err(|fault| fault.source)
}

/// How many names the entry at `path` has, a link's own.
pub(crate) fn links_at(path: &Path) -> io::Result<u64> {
    let entry = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let stat = stat_of(&entry).map_err(|fault| fault.source)?;
    Ok(stat.links)
}

/// `name` in UTF-16, if it is one entry's name and nothing else.
fn units_of(name: &OsStr) -> Result<Vec<u16>> {
    // What is no text cannot be asked for; it is only met in a listing, and there it is the entry's own.
    if let Some(reason) = names::not_plain(&name.to_string_lossy()) {
        return Err(Fault::alias(reason));
    }
    let units: Vec<u16> = name.encode_wide().collect();
    if units.len() > usize::from(u16::MAX / 2) {
        return Err(io::Error::from_raw_os_error(ERROR_INVALID_NAME as i32).into());
    }
    Ok(units)
}

/// The last part of the path the system has for an open entry, its long name.
fn own_name(entry: &impl AsRawHandle) -> Result<OsString> {
    let path = final_path(entry, VOLUME_NAME_NONE)?;
    let units: Vec<u16> = path.encode_wide().collect();
    let name = units.rsplit(|&unit| unit == u16::from(b'\\')).next();
    Ok(OsString::from_wide(name.unwrap_or_default()))
}

/// The path the system has for an open entry, in long names, its volume written as `volume` says.
fn final_path(entry: &impl AsRawHandle, volume: u32) -> Result<OsString> {
    let mut path = vec![0_u16; MAX_PATH_UNITS];
    // SAFETY: the buffer and its length belong together.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            entry.as_raw_handle(),
            path.as_mut_ptr(),
            path.len() as u32,
            FILE_NAME_NORMALIZED | volume,
        )
    } as usize;
    if len == 0 {
        return Err(io::Error::last_os_error().into());
    }
    path.get(..len)
        .map(OsString::from_wide)
        .ok_or_else(|| io::Error::from_raw_os_error(ERROR_INSUFFICIENT_BUFFER as i32).into())
}

/// One structure the system fills in for an open entry.
fn info<T: Default>(entry: &impl AsRawHandle, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<T> {
    let mut info = T::default();
    // SAFETY: each caller names the class whose structure `T` is; the size is `T`'s.
    let read = unsafe {
        GetFileInformationByHandleEx(
            entry.as_raw_handle(),
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(info)
}

fn stat(entry: &impl AsRawHandle) -> Result<Stat> {
    // SAFETY: only asks what kind of thing the handle is.
    if unsafe { GetFileType(entry.as_raw_handle()) } != FILE_TYPE_DISK {
        return Ok(Stat {
            kind: Kind::Other,
            size: 0,
            id: Id { volume: 0, file: 0 },
            links: 1,
            modified: UNIX_EPOCH,
            changed: UNIX_EPOCH,
        });
    }
    let tag: FILE_ATTRIBUTE_TAG_INFO = info(entry, FileAttributeTagInfo)?;
    let standard: FILE_STANDARD_INFO = info(entry, FileStandardInfo)?;
    let basic: FILE_BASIC_INFO = info(entry, FileBasicInfo)?;
    Ok(Stat {
        kind: kind_from(tag.FileAttributes, tag.ReparseTag),
        size: standard.EndOfFile as u64,
        id: id_of(entry)?,
        links: u64::from(standard.NumberOfLinks),
        modified: time(basic.LastWriteTime),
        changed: time(basic.ChangeTime),
    })
}

fn id_of(entry: &impl AsRawHandle) -> Result<Id> {
    if let Ok(id) = info::<FILE_ID_INFO>(entry, FileIdInfo) {
        return Ok(Id {
            volume: id.VolumeSerialNumber,
            file: u128::from_le_bytes(id.FileId.Identifier),
        });
    }
    // The older numbers, where the file system does not know the longer ones (FAT, some shares).
    let mut old = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the structure lives through the call.
    if unsafe { GetFileInformationByHandle(entry.as_raw_handle(), &raw mut old) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(Id {
        volume: u64::from(old.dwVolumeSerialNumber),
        file: u128::from(old.nFileIndexHigh) << 32 | u128::from(old.nFileIndexLow),
    })
}

/// Windows counts tenths of a microsecond since 1601.
fn time(ticks: i64) -> SystemTime {
    const TO_1970: i64 = 116_444_736_000_000_000;
    let since = ticks.saturating_sub(TO_1970);
    let (whole, rest) = (
        since.unsigned_abs() / 10_000_000,
        since.unsigned_abs() % 10_000_000,
    );
    let away = Duration::new(whole, rest as u32 * 100);
    if since < 0 {
        UNIX_EPOCH.checked_sub(away)
    } else {
        UNIX_EPOCH.checked_add(away)
    }
    .unwrap_or(UNIX_EPOCH)
}

fn kind_from(attributes: u32, tag: u32) -> Kind {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return match tag {
            IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT => Kind::Link,
            _ => Kind::Other,
        };
    }
    if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Kind::Dir
    } else {
        Kind::File
    }
}

/// `what` is known of who may do what with an open entry, in the system's own form; `None` where the file system keeps
/// none of it.
fn security(
    entry: &impl AsRawHandle,
    what: OBJECT_SECURITY_INFORMATION,
) -> Result<Option<Vec<u64>>> {
    let mut buffer: Vec<u64> = Vec::new();
    // Once for its length, once for the list; again where it grew in between.
    for _ in 0..4 {
        let mut needed = 0;
        let descriptor: PSECURITY_DESCRIPTOR = buffer.as_mut_ptr().cast();
        // SAFETY: the buffer and its length belong together.
        let read = unsafe {
            GetKernelObjectSecurity(
                entry.as_raw_handle(),
                what,
                descriptor,
                (buffer.len() * 8) as u32,
                &raw mut needed,
            )
        };
        if read != 0 {
            return Ok(Some(buffer));
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error().map(|code| code as u32) {
            Some(ERROR_INSUFFICIENT_BUFFER) => buffer = vec![0; (needed as usize).div_ceil(8)],
            Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED) => return Ok(None),
            _ => return Err(err.into()),
        }
    }
    Err(io::Error::from_raw_os_error(ERROR_INSUFFICIENT_BUFFER as i32).into())
}

/// Removes the open entry itself; its name is free at once.
fn remove(entry: &OwnedHandle) -> Result<()> {
    let info = FILE_DISPOSITION_INFORMATION_EX {
        Flags: FILE_DISPOSITION_DELETE
            | FILE_DISPOSITION_POSIX_SEMANTICS
            | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    };
    // SAFETY: the structure this class takes, by its size.
    let removed = unsafe {
        set_info(
            entry,
            FileDispositionInformationEx,
            (&raw const info).cast(),
            size_of::<FILE_DISPOSITION_INFORMATION_EX>(),
        )
    };
    match removed {
        Err(status) if is_unknown(status) => {
            let info = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
            // SAFETY: as above.
            unsafe {
                set_info(
                    entry,
                    FileDispositionInformation,
                    (&raw const info).cast(),
                    size_of::<FILE_DISPOSITION_INFORMATION>(),
                )
            }
        }
        done => done,
    }
    .map_err(Fault::from_status)
}

/// # Safety
///
/// `info` points to `len` bytes that are the structure `class` takes.
unsafe fn set_info(
    entry: &OwnedHandle,
    class: FILE_INFORMATION_CLASS,
    info: *const c_void,
    len: usize,
) -> std::result::Result<(), NTSTATUS> {
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the caller's promise.
    let result = unsafe {
        NtSetInformationFile(
            entry.as_raw_handle(),
            &raw mut status,
            info,
            len as u32,
            class,
        )
    };
    if result < 0 { Err(result) } else { Ok(()) }
}

/// Whether the file system does not know what it was asked for, rather than refusing it.
fn is_unknown(status: NTSTATUS) -> bool {
    matches!(
        status,
        STATUS_INVALID_PARAMETER
            | STATUS_INVALID_INFO_CLASS
            | STATUS_NOT_SUPPORTED
            | STATUS_INVALID_DEVICE_REQUEST
    )
}

/// A folder's entries, read by the block.
struct Listing {
    dir: OwnedHandle,
    /// `u64`s, so each record in it is aligned.
    buffer: Vec<u64>,
    /// Where the next record in `buffer` starts.
    next: Option<usize>,
    done: bool,
}

impl Listing {
    /// Fills the buffer with the next entries, or notes that there are none.
    fn read(&mut self, class: FILE_INFO_BY_HANDLE_CLASS) -> Result<()> {
        // SAFETY: the buffer and its length belong together.
        let read = unsafe {
            GetFileInformationByHandleEx(
                self.dir.as_raw_handle(),
                class,
                self.buffer.as_mut_ptr().cast(),
                (self.buffer.len() * 8) as u32,
            )
        };
        if read != 0 {
            self.next = Some(0);
            return Ok(());
        }
        self.done = true;
        let err = io::Error::last_os_error();
        match err.raw_os_error().map(|code| code as u32) {
            Some(ERROR_NO_MORE_FILES | ERROR_FILE_NOT_FOUND) => Ok(()),
            _ => Err(err.into()),
        }
    }
}

impl Iterator for Listing {
    type Item = Result<Entry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if self.next.is_none()
                && !self.done
                && let Err(fault) = self.read(FileIdBothDirectoryInfo)
            {
                return Some(Err(fault));
            }
            let at = self.next?;
            // SAFETY: the system put a record at `at`, its name behind it, all within the buffer. The last one may end
            // before its structure does, so only its fields are read.
            let (next, attributes, tag, name) = unsafe {
                let record = self
                    .buffer
                    .as_ptr()
                    .byte_add(at)
                    .cast::<FILE_ID_BOTH_DIR_INFO>();
                let name = (&raw const (*record).FileName).cast::<u16>();
                let name = std::slice::from_raw_parts(name, (*record).FileNameLength as usize / 2);
                // For a reparse point the third field holds its tag.
                (
                    (*record).NextEntryOffset,
                    (*record).FileAttributes,
                    (*record).EaSize,
                    name,
                )
            };
            self.next = (next != 0).then(|| at + next as usize);
            let name = OsString::from_wide(name);
            if name == "." || name == ".." {
                continue;
            }
            let kind = kind_from(attributes, tag);
            return Some(Ok(Entry {
                name,
                kind: Some(kind),
            }));
        }
    }
}

fn not_plain() -> Fault {
    Fault::new(
        Why::NotPlain,
        io::Error::from_raw_os_error(ERROR_CANT_ACCESS_FILE as i32),
    )
}

impl Fault {
    fn from_status(status: NTSTATUS) -> Self {
        // SAFETY: only translates a number.
        let code = unsafe { RtlNtStatusToDosError(status) };
        io::Error::from_raw_os_error(code as i32).into()
    }
}

/// The reason in a system error.
pub(super) fn why(err: &io::Error) -> Why {
    match err.raw_os_error().map(|code| code as u32) {
        Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => Why::NotFound,
        Some(ERROR_DIRECTORY | ERROR_CANT_ACCESS_FILE | ERROR_NOT_A_REPARSE_POINT) => Why::NotPlain,
        Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => Why::Exists,
        Some(ERROR_DIR_NOT_EMPTY) => Why::NotEmpty,
        Some(ERROR_NOT_SAME_DEVICE) => Why::OtherVolume,
        Some(ERROR_INVALID_NAME) => Why::Alias,
        _ => Why::Other,
    }
}

/// Opens the file at `path` for reading; a link in its place is refused ([`Why::NotPlain`]). Where the file really
/// is, [`path_of`] says.
pub(crate) fn open_plain(path: &Path) -> Result<File> {
    // A folder on the way may be a link, which `path_of` shows only once Windows has gone there.
    if let Some(folder) = path.parent() {
        crate::paths::stays_here(folder, folder).map_err(|_| not_plain())?;
    }
    let file = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    match stat_of(&file)?.kind {
        Kind::Link | Kind::Other => Err(not_plain()),
        Kind::File | Kind::Dir => Ok(file),
    }
}

/// The path of the open `file`, every link on the way to it resolved.
pub(crate) fn path_of(file: &File) -> Result<PathBuf> {
    Ok(final_path(file, VOLUME_NAME_DOS)?.into())
}

/// Creates the file at `path`, which must not exist, for its owner alone: its access list names the user this process
/// runs as and takes nothing from its folder.
pub(crate) fn create_private(path: &Path) -> io::Result<File> {
    let descriptor = owner_only()?;
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    let path = wide(path.as_os_str());
    // SAFETY: the path ends with a zero, and the descriptor lives through the call.
    let file = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_WRITE,
            SHARE_ALL,
            &raw const security,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if file == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the handle is open and nobody else's.
    Ok(unsafe { File::from_raw_handle(file) })
}

/// The access list of a file for the user this process runs as alone, taking nothing from its folder.
fn owner_only() -> io::Result<Local> {
    described(&format!("D:P(A;;FA;;;{})", user()?))
}

/// The security descriptor `text` writes down, in the system's own form.
fn described(text: &str) -> io::Result<Local> {
    let text = wide(OsStr::new(text));
    let mut descriptor: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: the text ends with a zero; the descriptor is freed when it is dropped.
    let made = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            std::ptr::null_mut(),
        )
    };
    if made == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Local(descriptor))
}

/// See [`make_private_dir`](super::make_private_dir).
pub(super) fn make_private_dir(path: &Path) -> Result<()> {
    let user = user()?;
    let list = described(&format!("D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)"))?;
    if let Some(above) = path.parent() {
        std::fs::create_dir_all(above)?;
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: list.0,
        bInheritHandle: 0,
    };
    // Written `\\?\C:\…`: else a long one is refused.
    let whole = std::path::absolute(path)?;
    let name = wide(crate::paths::as_resolved(&whole).as_os_str());
    // Private from the start: nobody gets in between.
    // SAFETY: the path ends with a zero, and the descriptor lives through the call.
    if unsafe { CreateDirectoryW(name.as_ptr(), &raw const security) } == 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::AlreadyExists {
            return Err(err.into());
        }
    }
    let folder = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | READ_CONTROL | WRITE_DAC)
        .share_mode(SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    if stat(&folder)?.kind != Kind::Dir {
        return Err(not_plain());
    }
    check_owner(&folder, &user)?;
    set_access(&folder, &list)?;
    // Only now nobody else can add anything.
    check_owners(path, &user)
}

/// Fails where something in the folder at `path`, however deep, belongs to somebody else than `user`. Links are not
/// followed.
fn check_owners(path: &Path, user: &str) -> Result<()> {
    let mut folders = vec![path.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = match std::fs::read_dir(folder) {
            // Gone meanwhile: another process of the user's clears up.
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            entries => entries?,
        };
        for entry in entries {
            let path = entry?.path();
            let entry = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | READ_CONTROL)
                .share_mode(SHARE_ALL)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path);
            let entry = match entry {
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                entry => entry?,
            };
            check_owner(&entry, user)?;
            if stat(&entry)?.kind == Kind::Dir {
                folders.push(path);
            }
        }
    }
    Ok(())
}

/// Fails where the open entry belongs to neither `user` nor somebody nothing is kept from.
fn check_owner(entry: &File, user: &str) -> Result<()> {
    /// The administrators and the system, by the numbers they have on every machine: they own what an elevated program
    /// makes.
    const TRUSTED: [&str; 2] = ["S-1-5-32-544", "S-1-5-18"];

    let owner = owner(entry)?;
    if owner == user || TRUSTED.contains(&&*owner) {
        return Ok(());
    }
    let why = "the folder, or something in it, belongs to another user";
    Err(io::Error::new(io::ErrorKind::PermissionDenied, why).into())
}

/// Gives the open `folder` the access list of `list` alone, and hands it on to what is in there already.
fn set_access(folder: &File, list: &Local) -> Result<()> {
    let (mut present, mut defaulted) = (0, 0);
    let mut access: *mut ACL = std::ptr::null_mut();
    // SAFETY: the descriptor is whole, and `access` points into it from now on.
    let read = unsafe {
        GetSecurityDescriptorDacl(
            list.0,
            &raw mut present,
            &raw mut access,
            &raw mut defaulted,
        )
    };
    if read == 0 || present == 0 {
        return Err(io::Error::last_os_error().into());
    }
    // This call hands the list on to what is in the folder already, which setting it on the handle alone does not.
    // SAFETY: the handle is open, and the list lives through the call.
    let set = unsafe {
        SetSecurityInfo(
            folder.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            access,
            std::ptr::null(),
        )
    };
    if set == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(set as i32).into())
    }
}

/// The user an open entry belongs to, by number.
fn owner(entry: &impl AsRawHandle) -> Result<String> {
    let none = || io::Error::other("the folder has no owner");
    let mut descriptor = security(entry, OWNER_SECURITY_INFORMATION)?.ok_or_else(none)?;
    let mut owner: PSID = std::ptr::null_mut();
    let mut defaulted = 0;
    // SAFETY: the system wrote a whole descriptor; `owner` points into it.
    let read = unsafe {
        GetSecurityDescriptorOwner(
            descriptor.as_mut_ptr().cast(),
            &raw mut owner,
            &raw mut defaulted,
        )
    };
    if read == 0 || owner.is_null() {
        return Err(none().into());
    }
    // SAFETY: it points to a whole number within the descriptor.
    Ok(unsafe { number(owner) }?)
}

/// The user this process runs as, by the number Windows knows them by (`S-1-5-21-…`).
fn user() -> io::Result<String> {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the process's own handle is always valid; the token is closed when it is dropped.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so the handle is open and nobody else's.
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // The structure and the number behind it, at most 68 bytes.
    let mut buffer = [0_u64; 32];
    let mut len = 0;
    // SAFETY: the buffer and its length belong together.
    let read = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size_of_val(&buffer) as u32,
            &raw mut len,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the system filled the buffer with this structure, which points to the number behind it.
    unsafe { number((*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid) }
}

/// A user's number as text.
///
/// # Safety
///
/// `sid` points to a whole one.
unsafe fn number(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = std::ptr::null_mut();
    // SAFETY: the caller's promise; the text is freed when it is dropped.
    if unsafe { ConvertSidToStringSidW(sid, &raw mut text) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let text = Local(text.cast());
    let units = text.0.cast::<u16>();
    // SAFETY: the text ends with a zero.
    Ok(unsafe {
        let len = (0..).take_while(|&at| *units.add(at) != 0).count();
        String::from_utf16_lossy(std::slice::from_raw_parts(units, len))
    })
}

/// Memory the system gave to be freed with `LocalFree`.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: the system allocated it for the caller, and nobody else frees it.
        unsafe { LocalFree(self.0) };
    }
}

/// `text` in UTF-16 with the zero the system's calls end it by.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}
