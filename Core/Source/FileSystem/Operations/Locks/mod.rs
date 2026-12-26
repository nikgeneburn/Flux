#[cfg(test)]
mod Tests;

use super::{Code, Engine, Inspect, OpenHandle, OpenReparse, OwnedHandle, Request};
use crate::FileSystem::{ApiPath, AttributeDirectory, AttributeReparsePoint, ErrorText, PathFromWide, WideNull};
use crate::Services::Workers::CancelToken;
use std::collections::HashMap;
use std::fmt::Write;
use std::path::{Path, PathBuf};
use windows::Wdk::Storage::FileSystem::{FILE_RENAME_INFORMATION, FileRenameInformation, NtSetInformationFile};
use windows::Win32::Foundation::{
    ERROR_FILE_INVALID, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_FUNCTION, ERROR_INVALID_NAME, ERROR_INVALID_PARAMETER, ERROR_LOCK_VIOLATION, ERROR_MORE_DATA,
    ERROR_NOT_SUPPORTED, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, ERROR_USER_MAPPED_FILE, FILETIME, RtlNtStatusToDosError, STATUS_SUCCESS, WIN32_ERROR,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_DEVICE, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
    FILE_TRAVERSE, FileDispositionInfo, FileDispositionInfoEx, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, OPEN_EXISTING, SetFileInformationByHandle,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::RestartManager::{CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RM_UNIQUE_PROCESS, RmEndSession, RmGetList, RmRegisterResources, RmStartSession};
use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Shell::{COPYENGINE_E_SHARING_VIOLATION_DEST, COPYENGINE_E_SHARING_VIOLATION_SRC};
use windows::core::{PCWSTR, PWSTR};

pub fn Regular(Attributes: u32) -> bool {
    Attributes & (AttributeDirectory | AttributeReparsePoint | FILE_ATTRIBUTE_DEVICE.0) == 0
}

pub(super) fn IsLock(Value: u32) -> bool {
    [ERROR_SHARING_VIOLATION.0, ERROR_LOCK_VIOLATION.0, ERROR_USER_MAPPED_FILE.0, COPYENGINE_E_SHARING_VIOLATION_SRC.0 as u32, COPYENGINE_E_SHARING_VIOLATION_DEST.0 as u32].contains(&Value)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stamp {
    Volume: u64,
    File: [u8; 16],
    Created: FILETIME,
    Modified: FILETIME,
    Size: u64,
}

impl Stamp {
    pub(super) fn Read(Item: &Path) -> Option<Self> {
        let Handle = OpenReparse(Item, 0).ok()?;
        Self::FromHandle(Handle.0)
    }

    fn FromHandle(Handle: windows::Win32::Foundation::HANDLE) -> Option<Self> {
        let mut Data = BY_HANDLE_FILE_INFORMATION::default();
        unsafe { GetFileInformationByHandle(Handle, &mut Data) }.ok()?;
        if !Regular(Data.dwFileAttributes) {
            return None;
        }
        let mut Id = FILE_ID_INFO::default();
        unsafe { GetFileInformationByHandleEx(Handle, FileIdInfo, (&raw mut Id).cast(), size_of_val(&Id) as u32) }.ok()?;
        if Id.FileId.Identifier == [0; 16] {
            return None;
        }
        Some(Self {
            Volume: Id.VolumeSerialNumber,
            File: Id.FileId.Identifier,
            Created: Data.ftCreationTime,
            Modified: Data.ftLastWriteTime,
            Size: u64::from(Data.nFileSizeHigh) << 32 | u64::from(Data.nFileSizeLow),
        })
    }
}

#[derive(Debug)]
pub struct Guards(HashMap<PathBuf, Stamp>);

impl Guards {
    pub(super) fn Matches(&self, Item: &Path) -> bool {
        self.0.get(Item).is_some_and(|Expected| Some(*Expected) == Stamp::Read(Item))
    }

    pub(super) fn MatchesHandle(&self, Item: &Path, Handle: windows::Win32::Foundation::HANDLE) -> bool {
        self.0.get(Item).is_some_and(|Expected| Some(*Expected) == Stamp::FromHandle(Handle))
    }

    pub(super) fn Pin(&self, Item: &Path, Access: u32) -> Result<OwnedHandle, u32> {
        let Name = ApiPath(Item);
        let Raw = unsafe { CreateFileW(PCWSTR(Name.as_ptr()), Access | FILE_READ_ATTRIBUTES.0, FILE_SHARE_READ, None, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT, None) }
            .map_err(|Error| Code(&Error))?;
        let Handle = OwnedHandle(Raw, false);
        if self.MatchesHandle(Item, Raw) { Ok(Handle) } else { Err(ERROR_FILE_INVALID.0) }
    }
}

pub struct Retry {
    pub Work: Request,
    pub Guards: Guards,
}

#[derive(Default, Debug)]
pub struct Failures {
    pub Files: Vec<PathBuf>,
    Known: Vec<(PathBuf, Option<PathBuf>, Stamp)>,
}

impl Failures {
    pub(super) fn Known(&mut self, Item: &Path, Destination: Option<&Path>, Original: Option<Stamp>, Value: u32) {
        if IsLock(Value) && let Some(Stamp) = Original {
            self.Known.push((Item.to_path_buf(), Destination.map(Path::to_path_buf), Stamp));
        }
    }

    pub fn TakeRetry(&mut self, Original: &Request) -> Option<Retry> {
        if self.Known.is_empty() {
            return None;
        }
        let mut Expected = HashMap::new();
        let mut Pairs = Vec::new();
        let mut Items = Vec::new();
        for (Item, Destination, Stamp) in self.Known.drain(..) {
            if Expected.insert(Item.clone(), Stamp).is_some() {
                return None;
            }
            if let Some(To) = Destination {
                Pairs.push((Item, To));
            } else {
                Items.push(Item);
            }
        }
        let Work = match Original {
            Request::MoveInto { .. } | Request::MovePairs(_) if Items.is_empty() => Request::MovePairs(Pairs),
            Request::Recycle(_) if Pairs.is_empty() => Request::Recycle(Items),
            Request::DeletePermanently(_) if Pairs.is_empty() => Request::DeletePermanently(Items),
            Request::SecureDelete(_) if Pairs.is_empty() => Request::SecureDelete(Items),
            _ => return None,
        };
        Some(Retry { Work, Guards: Guards(Expected) })
    }
}

impl Engine {
    pub(super) fn OriginalStamp(&self, Item: &Path) -> Option<Stamp> {
        match &self.Guards {
            Some(Expected) => Expected.0.get(Item).copied(),
            None => Stamp::Read(Item),
        }
    }

    pub(super) fn RenameOriginal(&self, Source: &Path, Target: &Path, Replace: bool) -> Result<(), u32> {
        let Some(Guard) = &self.Guards else { return super::Rename(Source, Target, Replace) };
        let SourceHandle = Guard.Pin(Source, DELETE.0)?;
        let Directory = Target.parent().ok_or(ERROR_INVALID_NAME.0)?;
        let Parent = OpenHandle(Directory, FILE_TRAVERSE.0, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS.0)?;
        let Name = WideNull(Target.file_name().ok_or(ERROR_INVALID_NAME.0)?);
        let Bytes = (Name.len() - 1) * size_of::<u16>();
        let Length = (std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName) + Bytes).max(size_of::<FILE_RENAME_INFORMATION>());
        let Length = u32::try_from(Length).map_err(|_| ERROR_INVALID_NAME.0)?;
        let mut Buffer = vec![0usize; (Length as usize).div_ceil(size_of::<usize>())];
        let Info = Buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        unsafe {
            (*Info).Anonymous.ReplaceIfExists = Replace;
            (*Info).RootDirectory = Parent.0;
            (*Info).FileNameLength = Bytes as u32;
            std::ptr::copy_nonoverlapping(Name.as_ptr(), (&raw mut (*Info).FileName).cast::<u16>(), Name.len() - 1);
        }
        let Status = unsafe { NtSetInformationFile(SourceHandle.0, &mut IO_STATUS_BLOCK::default(), Info.cast(), Length, FileRenameInformation) };
        if Status == STATUS_SUCCESS { Ok(()) } else { Err(unsafe { RtlNtStatusToDosError(Status) }) }
    }

    pub(super) fn RemoveOriginal(&self, Item: &Path, Attributes: u32) -> Result<(), u32> {
        let Some(Guard) = &self.Guards else { return super::RemoveItem(Item, Attributes) };
        let Handle = Guard.Pin(Item, DELETE.0)?;
        let Remove = FILE_DISPOSITION_INFO_EX { Flags: FILE_DISPOSITION_INFO_EX_FLAGS(FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0) };
        match unsafe { SetFileInformationByHandle(Handle.0, FileDispositionInfoEx, (&raw const Remove).cast(), size_of_val(&Remove) as u32) } {
            Ok(()) => Ok(()),
            Err(Error) if [ERROR_INVALID_PARAMETER.0, ERROR_NOT_SUPPORTED.0, ERROR_INVALID_FUNCTION.0].contains(&Code(&Error)) => {
                let Remove = FILE_DISPOSITION_INFO { DeleteFile: true };
                unsafe { SetFileInformationByHandle(Handle.0, FileDispositionInfo, (&raw const Remove).cast(), size_of_val(&Remove) as u32) }.map_err(|Error| Code(&Error))
            }
            Err(Error) => Err(Code(&Error)),
        }
    }

    pub(super) fn MoveLock(&mut self, Source: &Path, Target: &Path, Value: u32, Replacing: bool, Atomic: bool, Original: Option<Stamp>) {
        if !IsLock(Value) {
            return;
        }
        let Existing = Inspect(Target);
        if Existing.is_ok_and(|Entry| Regular(Entry.Attributes)) && !crate::FileSystem::SamePath(Source, Target) {
            self.Result.Locked.Files.push(Target.to_path_buf());
        }
        if Atomic || (!Replacing && Existing.is_err_and(|Code| Code == windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.0)) {
            self.Result.Locked.Known(Source, Some(Target), Original, Value);
        }
    }

    pub(super) fn RetryPermits(&mut self, Item: &Path) -> bool {
        if self.Guards.as_ref().is_some_and(|Expected| !Expected.Matches(Item)) {
            self.FailText(Item, "Not retried: the original file changed, was replaced, or could not be identified.");
            return false;
        }
        true
    }
}

struct Session(u32);

fn WindowsResult(Code: WIN32_ERROR) -> Result<(), String> {
    if Code == ERROR_SUCCESS { Ok(()) } else { Err(ErrorText(Code.0)) }
}

impl Session {
    fn Start() -> Result<Self, String> {
        let mut Id = 0;
        let mut Key = [0; CCH_RM_SESSION_KEY as usize + 1];
        WindowsResult(unsafe { RmStartSession(&mut Id, None, PWSTR(Key.as_mut_ptr())) })?;
        Ok(Self(Id))
    }

    fn Processes(&self, Cancel: &CancelToken) -> Result<(Vec<RM_PROCESS_INFO>, u32), String> {
        let mut Entries: Vec<RM_PROCESS_INFO> = Vec::new();
        for _ in 0..8 {
            if Cancel.IsCancelled() {
                return Err("Cancelled".to_owned());
            }
            let mut Needed = 0;
            let mut Count = Entries.len() as u32;
            let mut Reasons = 0;
            let Output = if Entries.is_empty() { None } else { Some(Entries.as_mut_ptr()) };
            let Status = unsafe { RmGetList(self.0, &mut Needed, &mut Count, Output, &mut Reasons) };
            if Status == ERROR_MORE_DATA {
                if Needed > 32_768 {
                    return Err("Windows reported too many processes to display safely".to_owned());
                }
                Entries.resize(Needed as usize, RM_PROCESS_INFO::default());
                continue;
            }
            WindowsResult(Status)?;
            if Count as usize > Entries.len() {
                return Err("Windows returned an incomplete process list".to_owned());
            }
            Entries.truncate(Count as usize);
            return Ok((Entries, Reasons));
        }
        Err("The process list kept changing. Inspect the files again.".to_owned())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = unsafe { RmEndSession(self.0) };
    }
}

fn ProcessPath(Process: &RM_UNIQUE_PROCESS) -> Result<PathBuf, String> {
    let Explain = |Error: windows::core::Error| ErrorText(Code(&Error));
    let Handle = OwnedHandle(unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, Process.dwProcessId) }.map_err(Explain)?, false);
    let (mut Start, mut End, mut Kernel, mut User) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(Handle.0, &mut Start, &mut End, &mut Kernel, &mut User) }.map_err(Explain)?;
    if Start != Process.ProcessStartTime {
        return Err("the original process exited and its PID was reused".to_owned());
    }
    let mut Buffer = vec![0u16; 512];
    loop {
        let mut Length = Buffer.len() as u32;
        match unsafe { QueryFullProcessImageNameW(Handle.0, PROCESS_NAME_WIN32, PWSTR(Buffer.as_mut_ptr()), &mut Length) } {
            Ok(()) => return Ok(PathFromWide(&Buffer[..Length as usize])),
            Err(Error) if Code(&Error) == ERROR_INSUFFICIENT_BUFFER.0 && Buffer.len() < 32_768 => Buffer.resize(Buffer.len() * 2, 0),
            Err(Error) => return Err(Explain(Error)),
        }
    }
}

fn Name(Wide: &[u16]) -> String {
    String::from_utf16_lossy(&Wide[..Wide.iter().position(|&Unit| Unit == 0).unwrap_or(Wide.len())])
}

fn Describe(Process: &RM_PROCESS_INFO, Text: &mut String) {
    let Exe = ProcessPath(&Process.Process);
    let mut Label = Name(&Process.strAppName);
    if Label.is_empty() {
        Label = Name(&Process.strServiceShortName);
    }
    if Label.is_empty() {
        Label = Exe.as_ref().ok().and_then(|Path| Path.file_name()).map(|Name| Name.to_string_lossy().into_owned()).unwrap_or_else(|| "Unknown process".to_owned());
    }
    let _ = writeln!(Text, "{Label} (PID {})", Process.Process.dwProcessId);
    match Exe {
        Ok(Path) => { let _ = writeln!(Text, "    {}", Path.display()); }
        Err(Why) => { let _ = writeln!(Text, "    Executable unavailable: {Why}"); }
    }
}

pub fn InspectFiles(Items: &[PathBuf], Cancel: &CancelToken) -> String {
    let mut Text = String::new();
    for File in Items.iter().take(12) {
        let _ = writeln!(Text, "{}", File.display());
    }
    if Items.len() > 12 {
        let _ = writeln!(Text, "and {} more files", Items.len() - 12);
    }
    Text.push('\n');
    let mut Count = 0usize;
    let mut Skipped = 0usize;
    let Result = (|| {
        if Cancel.IsCancelled() {
            return Err("Cancelled".to_owned());
        }
        let Active = Session::Start()?;
        for Batch in Items.chunks(256) {
            let mut Names = Vec::with_capacity(Batch.len());
            for Item in Batch {
                if Cancel.IsCancelled() {
                    return Err("Cancelled".to_owned());
                }
                let Why = match Inspect(Item) {
                    Ok(Info) if Item.is_absolute() && Regular(Info.Attributes) => {
                        Names.push(WideNull(Item.as_os_str()));
                        continue;
                    }
                    Ok(_) => "not a regular file".to_owned(),
                    Err(Value) => ErrorText(Value),
                };
                if Skipped < 20 {
                    let _ = writeln!(Text, "Could not inspect {}: {Why}", Item.display());
                }
                Skipped += 1;
            }
            if !Names.is_empty() {
                let Pointers: Vec<_> = Names.iter().map(|Name| PCWSTR(Name.as_ptr())).collect();
                WindowsResult(unsafe { RmRegisterResources(Active.0, Some(&Pointers), None, None) })?;
                Count += Names.len();
            }
        }
        if Skipped > 20 {
            let _ = writeln!(Text, "{} more files could not be inspected.", Skipped - 20);
        }
        if Count == 0 {
            return Ok(());
        }
        let (Entries, Reasons) = Active.Processes(Cancel)?;
        if Entries.is_empty() {
            let _ = writeln!(Text, "Windows reported no processes for {}.", if Count == 1 { "this file" } else { "these files" });
        } else {
            if Count == 1 {
                Text.push_str("Processes Windows reported for this file:\n\n");
            } else {
                let _ = writeln!(Text, "Processes Windows reported for one or more of these {Count} files:\n");
            }
            for Process in &Entries {
                if Cancel.IsCancelled() {
                    return Err("Cancelled".to_owned());
                }
                Describe(Process, &mut Text);
            }
        }
        if Reasons != 0 {
            Text.push_str("Windows also reported a reboot reason; its process list may be incomplete.\n");
        }
        Ok(())
    })();
    if let Err(Why) = Result {
        let _ = writeln!(Text, "Windows could not complete the inspection: {Why}");
    }
    Text.push_str("\nThis is a snapshot, not proof that a file is unlocked. System, remote and other holders may not be reported. A listed process may allow the operation. Flux does not close any process.");
    Text
}
