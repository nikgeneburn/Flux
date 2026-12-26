mod Access;
pub(super) mod Zone;

use super::{Catalog, Check, Error};
use crate::FileSystem::{ApiPath, AttributeReparsePoint};
use std::cell::Cell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::AtomicBool;
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT, FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT, FileRenameInformation,
    NtCreateFile, NtSetInformationFile,
};
use windows::Win32::Foundation::{FILETIME, HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Security::{
    ACL, ACL_REVISION, AddAccessAllowedAceEx, CONTAINER_INHERIT_ACE, CreateWellKnownSid, InitializeAcl, InitializeSecurityDescriptor, OBJECT_INHERIT_ACE,
    PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SECURITY_DESCRIPTOR, SetSecurityDescriptorControl, SetSecurityDescriptorDacl, WinCreatorOwnerRightsSid,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_TEMPORARY, FILE_DISPOSITION_INFO,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FILE_TRAVERSE, FILE_WRITE_ATTRIBUTES, FileDispositionInfo, GetDiskFreeSpaceExW, GetFileInformationByHandle, READ_CONTROL, SYNCHRONIZE, SetFileInformationByHandle,
    SetFileTime, WRITE_DAC,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::core::{PCWSTR, PWSTR};

fn OsError(Value: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(super::super::Code(&Value) as i32)
}

fn Invalid(Reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, Reason)
}

pub(super) fn Nonce() -> io::Result<u128> {
    let mut Bytes = [0; 16];
    let Status = unsafe { BCryptGenRandom(None, &mut Bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if !Status.is_ok() {
        return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(Status) } as i32));
    }
    Ok(u128::from_le_bytes(Bytes))
}

pub(super) fn Leaf(Name: &OsStr) -> io::Result<&str> {
    let Name = Name.to_str().ok_or_else(|| Invalid("A name is not valid Unicode."))?;
    Catalog::Component(Name).map_err(|Problem| Invalid(&Problem.to_string()))?;
    Ok(Name)
}

fn CheckPath(Item: &Path) -> io::Result<()> {
    let mut Parts = Item.components();
    let Prefix = match Parts.next() {
        Some(Component::Prefix(Value)) if Item.is_absolute() => Value.kind(),
        _ => return Err(Invalid("Choose an absolute drive or network share path.")),
    };
    match Prefix {
        Prefix::Disk(Drive) | Prefix::VerbatimDisk(Drive) if Drive.is_ascii_alphabetic() => (),
        Prefix::UNC(Server, Share) | Prefix::VerbatimUNC(Server, Share) => {
            let Share = Leaf(Share)?;
            let Server = Leaf(Server)?;
            if Server == "." || ["pipe", "mailslot", "ipc$"].iter().any(|Name| Share.eq_ignore_ascii_case(Name)) {
                return Err(Invalid("Archive operations cannot use a Windows device namespace."));
            }
        }
        _ => return Err(Invalid("Archive operations cannot use a Windows device namespace.")),
    }
    for Part in Parts {
        match Part {
            Component::Normal(Name) => { Leaf(Name)?; }
            Component::RootDir => (),
            _ => return Err(Invalid("Archive operations do not follow relative path components.")),
        }
    }
    Ok(())
}

fn OpenGuard(Item: &Path, Access: u32, Share: u32) -> io::Result<(File, Metadata)> {
    let File = OpenOptions::new().access_mode(Access | FILE_READ_ATTRIBUTES.0).share_mode(Share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0).open(Item)?;
    let Details = File.metadata()?;
    if Details.file_attributes() & (AttributeReparsePoint | FILE_ATTRIBUTE_DEVICE.0) != 0 {
        return Err(Invalid("Archive operations refuse reparse points, links and special devices. Choose a normal file or folder."));
    }
    Ok((File, Details))
}

fn Guard(Item: &Path, Access: u32) -> io::Result<(File, Metadata)> {
    OpenGuard(Item, Access, FILE_SHARE_READ.0)
}

pub(super) fn Directory(Item: &Path) -> io::Result<File> {
    let (Held, Details) = Guard(Item, FILE_TRAVERSE.0)?;
    if !Details.is_dir() { return Err(Invalid("An archive destination or parent is not a directory.")); }
    Ok(Held)
}

fn PinChain(Item: &Path) -> io::Result<Vec<File>> {
    let Chain: Vec<_> = Item.ancestors().collect();
    Chain.into_iter().rev().map(Directory).collect()
}
pub(super) fn PinDirectory(Item: &Path) -> io::Result<Vec<File>> {
    CheckPath(Item)?;
    PinChain(Item)
}


pub(super) fn PinParents(Item: &Path) -> io::Result<Vec<File>> {
    CheckPath(Item)?;
    PinChain(Item.parent().ok_or_else(|| Invalid("A file name is required, not a whole drive or share."))?)
}

pub(super) fn Inspect(Item: &Path) -> io::Result<(File, Metadata)> {
    Guard(Item, FILE_READ_DATA.0)
}

pub(super) fn WithSource<T>(Item: &Path, Work: impl FnOnce(File) -> io::Result<T>) -> io::Result<T> {
    let _Parents = PinParents(Item)?;
    let (Source, Details) = Inspect(Item)?;
    if !Details.is_file() { return Err(Invalid("The archive source is not a regular file.")); }
    Work(Source)
}

pub(super) fn OpenSource(Item: &Path) -> io::Result<File> { WithSource(Item, Ok) }

pub(super) fn FreeSpace(Directory: &Path) -> io::Result<u64> {
    let mut Available = 0;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(ApiPath(Directory).as_ptr()), Some(&mut Available), None, None) }.map_err(OsError)?;
    Ok(Available.saturating_sub(1 << 20))
}

pub(super) fn Scratch() -> io::Result<(File, u64)> {
    let Location = std::env::temp_dir();
    let _Guards = PinDirectory(&Location)?;
    let Limit = FreeSpace(&Location)?;
    let Name = Location.join(format!("Flux-Tar-{:032x}.tmp", Nonce()?));
    let Scratch = OpenOptions::new().read(true).write(true).create_new(true).share_mode(0)
        .attributes(FILE_ATTRIBUTE_TEMPORARY.0).custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0 | FILE_FLAG_OPEN_REPARSE_POINT.0).open(Name)?;
    Ok((Scratch, Limit))
}

pub(super) fn NewFile(Item: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).write(true).create_new(true).share_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(Item)
}

pub(super) fn Absent(Item: &Path) -> Result<(), Error> {
    match fs::symlink_metadata(Item) {
        Err(Problem) if Problem.kind() == io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(Error::Message(format!("Already exists: {}. Choose an empty folder or a different output name; nothing will be overwritten.", Item.display()))),
        Err(Problem) => Err(Error::At(Item, Problem)),
    }
}

pub(super) fn SetModified(Item: &Path, Modified: u64) -> io::Result<()> {
    if Modified == 0 { return Ok(()); }
    let (File, _) = Guard(Item, FILE_WRITE_ATTRIBUTES.0)?;
    let Time = FILETIME { dwLowDateTime: Modified as u32, dwHighDateTime: (Modified >> 32) as u32 };
    unsafe { SetFileTime(HANDLE(File.as_raw_handle()), None, None, Some(&Time)) }.map_err(OsError)
}

fn PrivateDirectory(Parent: &File, Name: &str) -> io::Result<File> {
    let mut Sid = [0u32; 17];
    let mut Length = size_of_val(&Sid) as u32;
    let Owner = PSID(Sid.as_mut_ptr().cast());
    unsafe { CreateWellKnownSid(WinCreatorOwnerRightsSid, None, Some(Owner), &mut Length) }.map_err(OsError)?;
    let mut Storage = [0u32; 32];
    let Acl = Storage.as_mut_ptr().cast::<ACL>();
    unsafe { InitializeAcl(Acl, size_of_val(&Storage) as u32, ACL_REVISION) }.map_err(OsError)?;
    unsafe { AddAccessAllowedAceEx(Acl, ACL_REVISION, OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE, FILE_ALL_ACCESS.0, Owner) }.map_err(OsError)?;
    let mut Descriptor = SECURITY_DESCRIPTOR::default();
    let Pointer = PSECURITY_DESCRIPTOR((&raw mut Descriptor).cast());
    unsafe { InitializeSecurityDescriptor(Pointer, 1) }.map_err(OsError)?;
    unsafe { SetSecurityDescriptorDacl(Pointer, true, Some(Acl), false) }.map_err(OsError)?;
    unsafe { SetSecurityDescriptorControl(Pointer, SE_DACL_PROTECTED, SE_DACL_PROTECTED) }.map_err(OsError)?;
    let mut Units: Vec<_> = Name.encode_utf16().collect();
    let Length = u16::try_from(size_of_val(Units.as_slice())).map_err(|_| Invalid("The temporary directory name is too long."))?;
    let Name = UNICODE_STRING { Length, MaximumLength: Length, Buffer: PWSTR(Units.as_mut_ptr()) };
    let Object = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32, RootDirectory: HANDLE(Parent.as_raw_handle()), ObjectName: &Name,
        Attributes: OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE, SecurityDescriptor: &Descriptor, ..Default::default()
    };
    let mut Handle = HANDLE::default();
    let Access = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let Flags = FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT;
    let Status = unsafe { NtCreateFile(&mut Handle, Access, &Object, &mut IO_STATUS_BLOCK::default(), None, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_CREATE, Flags, None, 0) };
    if !Status.is_ok() { return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(Status) } as i32)); }
    Ok(unsafe { File::from_raw_handle(Handle.0) })
}

fn RenameInto(Source: &File, Parent: &File, Name: &OsStr) -> io::Result<()> {
    let Wide: Vec<_> = Name.encode_wide().collect();
    let Bytes = size_of_val(Wide.as_slice());
    let Length = (offset_of!(FILE_RENAME_INFORMATION, FileName) + Bytes).max(size_of::<FILE_RENAME_INFORMATION>());
    let mut Buffer = vec![0usize; Length.div_ceil(size_of::<usize>())];
    let Data = Buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*Data).RootDirectory = HANDLE(Parent.as_raw_handle());
        (*Data).FileNameLength = Bytes as u32;
        std::ptr::copy_nonoverlapping(Wide.as_ptr(), (&raw mut (*Data).FileName).cast::<u16>(), Wide.len());
    }
    let Status = unsafe { NtSetInformationFile(HANDLE(Source.as_raw_handle()), &mut IO_STATUS_BLOCK::default(), Data.cast(), Length as u32, FileRenameInformation) };
    if Status.is_ok() { Ok(()) } else { Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(Status) } as i32)) }
}

fn Identity(File: &File) -> io::Result<((u32, u32, u32), u32)> {
    let mut Info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(File.as_raw_handle()), &mut Info) }.map_err(OsError)?;
    Ok(((Info.dwVolumeSerialNumber, Info.nFileIndexHigh, Info.nFileIndexLow), Info.nNumberOfLinks))
}

fn RemoveHeld(File: &File) -> io::Result<()> {
    let Remove = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(HANDLE(File.as_raw_handle()), FileDispositionInfo, (&raw const Remove).cast(), size_of_val(&Remove) as u32) }.map_err(OsError)
}

pub(super) struct Stage {
    pub Path: PathBuf,
    Location: PathBuf,
    Parents: Vec<File>,
    Held: Option<File>,
    Retain: Cell<bool>,
}

impl Stage {
    pub fn With<T>(Location: &Path, Work: impl FnOnce(&Self) -> Result<T, Error>) -> Result<T, Error> {
        let Parents = PinDirectory(Location).map_err(|Problem| Error::At(Location, Problem))?;
        Self::WithPinned(Location, Parents, Work)
    }

    pub fn WithPinned<T>(Location: &Path, Parents: Vec<File>, Work: impl FnOnce(&Self) -> Result<T, Error>) -> Result<T, Error> {
        let Parent = Parents.last().ok_or_else(|| Error::Message("A destination directory is required.".into()))?;
        Access::Access::RequirePrivateStaging(Parent).map_err(|Reason| Error::At(Location, Reason))?;
        let Name = format!(".Flux-Archive-{:032x}", Nonce()?);
        let Path = Location.join(&Name);
        let Held = PrivateDirectory(Parent, &Name).map_err(|Problem| Error::At(&Path, Problem))?;
        let mut Stage = Self { Path, Location: Location.to_path_buf(), Parents, Held: Some(Held), Retain: Cell::new(false) };
        let Outcome = (|| {
            let (Anchor, _) = OpenGuard(Location, FILE_TRAVERSE.0 | READ_CONTROL.0, (FILE_SHARE_READ | FILE_SHARE_WRITE).0)
                .map_err(|Reason| Error::Message(format!("Cannot pin {} and read its destination permissions: {Reason}", Location.display())))?;
            *Stage.Parents.last_mut().ok_or_else(|| Error::Message("Missing destination directory.".into()))? = Anchor;
            Work(&Stage)
        })();
        if let Err(Problem) = Stage.Clean() {
            let Outcome = match Outcome { Ok(_) => "The operation completed".to_string(), Err(Reason) => Reason.to_string() };
            return Err(Error::Message(format!("{Outcome}. Could not remove temporary data at {}: {Problem}", Stage.Path.display())));
        }
        Outcome
    }

    fn Clean(&mut self) -> io::Result<()> {
        let Some(Held) = &self.Held else { return Ok(()) };
        if self.Retain.get() {
            self.Held.take();
            return Err(io::Error::other("Unexpected or inaccessible temporary items were left untouched. Inspect the temporary directory before removing it."));
        }
        let Original = Identity(Held)?.0;
        for Item in fs::read_dir(&self.Path)? {
            let Item = Item?;
            let Type = Item.file_type()?;
            if Type.is_dir() { fs::remove_dir_all(Item.path())?; } else { fs::remove_file(Item.path())?; }
        }
        self.Held.take();
        let (File, Details) = Guard(&self.Path, DELETE.0 | FILE_LIST_DIRECTORY.0)?;
        if !Details.is_dir() || Identity(&File)?.0 != Original { return Err(Invalid("The temporary directory was replaced.")); }
        RemoveHeld(&File)
    }

    pub fn Publish(&self, Tree: &Path, Roots: &[(&str, &str, bool)], Cancel: &AtomicBool) -> Result<(), Error> {
        let _Origin = Directory(Tree)?;
        let Destination = self.Parents.last().ok_or_else(|| Error::Message("Missing destination directory.".into()))?;
        if Roots.is_empty() { return Check(Cancel); }
        let mut Inheritance = Access::Access::New(Destination)
            .map_err(|Reason| Error::Message(format!("Cannot determine permissions for {}: {Reason}", self.Location.display())))?;
        for &(_, Target, _) in Roots {
            Check(Cancel)?;
            Absent(&self.Location.join(Target))?;
        }
        let mut Prepared = HashMap::new();
        let mut Undo = Vec::new();
        let mut Published = 0usize;
        let mut Preserve = false;
        self.Retain.set(true);
        let Result = (|| -> Result<(), Error> {
            let mut Used = (0, 0);
            for (Position, &(Name, _, Folder)) in Roots.iter().enumerate() {
                Check(Cancel)?;
                if !Folder { continue; }
                let Path = Tree.join(Name);
                let (File, Details) = Guard(&Path, FILE_READ_DATA.0)?;
                if !Details.is_dir() { return Err(Error::Message("A staged directory changed before publication.".into())); }
                let mut Prepare = || -> io::Result<()> {
                    let Record = Access::Original::Capture(&Path, &File, true, 0, &mut Used, Cancel)?;
                    Prepared.entry(Position).or_insert(Record).ApplyBelow(&mut Inheritance, &Path, 0, Cancel)
                };
                if let Err(Reason) = Prepare() {
                    Check(Cancel)?;
                    return Err(Error::Message(format!("Cannot apply the destination's inherited permissions to {Name}: {Reason}")));
                }
            }
            Check(Cancel)?;
            for (Position, &(Original, Target, Folder)) in Roots.iter().enumerate() {
                let mut Move = || -> io::Result<File> {
                    let Path = Tree.join(Original);
                    let (File, Details) = Guard(&Path, DELETE.0 | FILE_READ_DATA.0 | WRITE_DAC.0)?;
                    if Details.is_dir() != Folder { return Err(Invalid("A staged item changed before publication.")); }
                    if let Some(Record) = Prepared.get(&Position) { Record.Matches(&File, Folder)?; }
                    if !Folder && Identity(&File)?.1 != 1 { return Err(Invalid("A staged file gained a hard link.")); }
                    Inheritance.Apply(&File, Folder, 0).map_err(|Reason| io::Error::other(format!("Cannot apply the destination's inherited permissions: {Reason}")))?;
                    if let Err(Reason) = RenameInto(&File, Destination, OsStr::new(Target)) {
                        if !Folder && RemoveHeld(&File).is_err() { Preserve = true; }
                        return Err(Reason);
                    }
                    Ok(File)
                };
                let Handle = Move().map_err(|Reason| Error::Message(format!("Could not publish {Target}: {Reason}. Choose an empty folder or a different output name. No existing item was replaced.")))?;
                Published += 1;
                if Folder { Prepared.remove(&Position); } else { Undo.push(Handle); }
            }
            Ok(())
        })();
        if let Err(Reason) = Result {
            for Handle in Undo.into_iter().rev() {
                if RemoveHeld(&Handle).is_ok() { Published -= 1; }
            }
            for (Position, Record) in Prepared {
                if Record.Remove(&Tree.join(Roots[Position].0)).is_err() { Preserve = true; }
            }
            self.Retain.set(Preserve);
            return if Published == 0 { Err(Reason) } else {
                Err(Error::Message(format!("{Reason} {Published} completed top-level item(s) remain in the destination.")))
            };
        }
        self.Retain.set(false);
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = self.Clean();
    }
}
