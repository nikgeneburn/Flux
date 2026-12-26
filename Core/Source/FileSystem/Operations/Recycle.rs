use super::{Archives, Code, Engine, HresultCode, Inspect, Locks, Operation, Phase, Request, Shared};
use crate::FileSystem::{ArchiveRoot, ErrorText, IsSameOrInside, PathFromWide, SamePath, ShellPath};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::Win32::Foundation::{E_ABORT, E_NOINTERFACE, E_POINTER, ERROR_FILE_INVALID, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HWND, MAX_PATH, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FOFX_RECYCLEONDELETE, FileOperation, IFileOperation,
    IFileOperationProgressSink, IFileOperationProgressSink_Vtbl, IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, PCWSTR};

const TooLong: &str = "The path is too long for the Recycle Bin; delete the item permanently instead";

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[repr(C)]
struct DeleteSink {
    Table: *const IFileOperationProgressSink_Vtbl,
    References: AtomicU32,
    State: Arc<Shared>,
    Requested: RefCell<Vec<(PathBuf, Option<Locks::Stamp>)>>,
    Outcomes: RefCell<std::collections::HashMap<PathBuf, Result<(), u32>>>,
    Guards: Option<Arc<Locks::Guards>>,
}

static SinkTable: IFileOperationProgressSink_Vtbl = IFileOperationProgressSink_Vtbl {
    base__: IUnknown_Vtbl { QueryInterface: SinkQuery, AddRef: SinkAddRef, Release: SinkRelease },
    StartOperations: IgnoreEvent,
    FinishOperations: IgnoreFinish,
    PreRenameItem: IgnoreNamed,
    PostRenameItem: IgnorePostRename,
    PreMoveItem: IgnoreTransfer,
    PostMoveItem: IgnorePostTransfer,
    PreCopyItem: IgnoreTransfer,
    PostCopyItem: IgnorePostTransfer,
    PreDeleteItem: SinkPreDelete,
    PostDeleteItem: SinkPostDelete,
    PreNewItem: IgnoreNamed,
    PostNewItem: IgnorePostNew,
    UpdateProgress: SinkUpdate,
    ResetTimer: IgnoreEvent,
    PauseTimer: IgnoreEvent,
    ResumeTimer: IgnoreEvent,
};

unsafe fn SinkOf<'a>(This: *mut c_void) -> &'a DeleteSink {
    unsafe { &*(This as *const DeleteSink) }
}

unsafe extern "system" fn SinkQuery(This: *mut c_void, Identifier: *const GUID, Output: *mut *mut c_void) -> HRESULT {
    if Output.is_null() || Identifier.is_null() {
        return E_POINTER;
    }
    let Wanted = unsafe { *Identifier };
    if Wanted == IUnknown::IID || Wanted == IFileOperationProgressSink::IID {
        unsafe {
            SinkAddRef(This);
            *Output = This;
        }
        S_OK
    } else {
        unsafe { *Output = std::ptr::null_mut() };
        E_NOINTERFACE
    }
}

unsafe extern "system" fn SinkAddRef(This: *mut c_void) -> u32 {
    unsafe { SinkOf(This) }.References.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "system" fn SinkRelease(This: *mut c_void) -> u32 {
    let Remaining = unsafe { SinkOf(This) }.References.fetch_sub(1, Ordering::AcqRel) - 1;
    if Remaining == 0 {
        drop(unsafe { Box::from_raw(This as *mut DeleteSink) });
    }
    Remaining
}

unsafe extern "system" fn IgnoreEvent(_: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnoreFinish(_: *mut c_void, _: HRESULT) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnoreNamed(_: *mut c_void, _: u32, _: *mut c_void, _: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnorePostRename(_: *mut c_void, _: u32, _: *mut c_void, _: PCWSTR, _: HRESULT, _: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnoreTransfer(_: *mut c_void, _: u32, _: *mut c_void, _: *mut c_void, _: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnorePostTransfer(_: *mut c_void, _: u32, _: *mut c_void, _: *mut c_void, _: PCWSTR, _: HRESULT, _: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "system" fn IgnorePostNew(_: *mut c_void, _: u32, _: *mut c_void, _: PCWSTR, _: PCWSTR, _: u32, _: HRESULT, _: *mut c_void) -> HRESULT {
    S_OK
}

unsafe extern "system" fn SinkPreDelete(This: *mut c_void, _: u32, Item: *mut c_void) -> HRESULT {
    let Sink = unsafe { SinkOf(This) };
    if Sink.State.IsCancelled() {
        return E_ABORT;
    }
    if let Some(Found) = unsafe { Sink.Matching(Item) } {
        if Sink.Guards.as_ref().is_some_and(|Expected| !Expected.Matches(&Found)) {
            Sink.Outcomes.borrow_mut().insert(Found, Err(ERROR_FILE_INVALID.0));
            return E_ABORT;
        }
        Sink.State.SetCurrent(&Found);
        Sink.State.Report();
    } else if Sink.Guards.is_some() {
        return E_ABORT;
    }
    S_OK
}

unsafe extern "system" fn SinkPostDelete(This: *mut c_void, _: u32, Item: *mut c_void, Outcome: HRESULT, _: *mut c_void) -> HRESULT {
    let Sink = unsafe { SinkOf(This) };
    if let Some(Found) = unsafe { Sink.Matching(Item) } {
        Sink.State.AddItems(1);
        if Outcome == S_OK || Outcome.is_err() {
            let Result = if Outcome == S_OK { Ok(()) } else { Err(HresultCode(Outcome)) };
            Sink.Outcomes.borrow_mut().entry(Found).or_insert(Result);
        }
        Sink.State.Report();
    }
    S_OK
}

unsafe extern "system" fn SinkUpdate(This: *mut c_void, _: u32, _: u32) -> HRESULT {
    let Sink = unsafe { SinkOf(This) };
    if Sink.State.IsCancelled() {
        return E_ABORT;
    }
    Sink.State.Report();
    S_OK
}

impl DeleteSink {
    unsafe fn Matching(&self, Item: *mut c_void) -> Option<PathBuf> {
        let Shell = unsafe { IShellItem::from_raw_borrowed(&Item) }?;
        let Name = unsafe { Shell.GetDisplayName(SIGDN_FILESYSPATH) }.ok()?;
        let Found = PathFromWide(unsafe { Name.as_wide() });
        unsafe { CoTaskMemFree(Some(Name.0 as *const c_void)) };
        self.Requested.borrow().iter().find(|(Candidate, _)| SamePath(Candidate, &Found)).map(|(Candidate, _)| Candidate.clone())
    }
}

pub(super) fn Run(Worker: &mut Engine, Items: &[PathBuf], Owner: isize) {
    let State = Worker.State.clone();
    State.AddTotals(Items.len() as u64, 0);
    State.SetPhase(Phase::Working);
    State.Report();
    let Initialized = unsafe { CoInitializeEx(None, COINIT(COINIT_APARTMENTTHREADED.0 | COINIT_DISABLE_OLE1DDE.0)) };
    let _Apartment = Initialized.is_ok().then_some(Apartment);
    let Shell: IFileOperation = match unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) } {
        Ok(Value) => Value,
        Err(Error) => {
            for Item in Items {
                Worker.Fail(Item, Code(&Error));
            }
            return;
        }
    };
    let Flags = FOF_ALLOWUNDO.0 | FOFX_RECYCLEONDELETE.0 | FOF_NOCONFIRMATION.0 | FOF_WANTNUKEWARNING.0 | FOF_SILENT.0 | FOF_NOERRORUI.0;
    if let Err(Error) = unsafe { Shell.SetOperationFlags(FILEOPERATION_FLAGS(Flags)) } {
        for Item in Items {
            Worker.Fail(Item, Code(&Error));
        }
        return;
    }
    if Owner != 0 {
        let _ = unsafe { Shell.SetOwnerWindow(HWND(Owner as *mut c_void)) };
    }
    let Raw = Box::into_raw(Box::new(DeleteSink {
        Table: &SinkTable,
        References: AtomicU32::new(1),
        State: State.clone(),
        Requested: RefCell::new(Vec::new()),
        Outcomes: RefCell::default(),
        Guards: Worker.Guards.clone(),
    }));
    let Sink = unsafe { IFileOperationProgressSink::from_raw(Raw as *mut c_void) };
    let Data = unsafe { &*Raw };
    let Cookie = unsafe { Shell.Advise(&Sink) }.ok();
    if Worker.Guards.is_some() && Cookie.is_none() {
        for Item in Items {
            Worker.FailText(Item, "Not retried: Windows could not verify individual Recycle Bin operations.");
        }
        return;
    }
    for Item in Items {
        if State.IsCancelled() {
            break;
        }
        if !Worker.RetryPermits(Item) {
            continue;
        }
        let Wide = ShellPath(Item);
        if Wide.len() > MAX_PATH as usize {
            Worker.FailText(Item, TooLong);
            continue;
        }
        let Original = Worker.OriginalStamp(Item);
        let Queued =
            unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(Wide.as_ptr()), None) }.and_then(|Target| unsafe { Shell.DeleteItem(&Target, None) });
        match Queued {
            Ok(()) => Data.Requested.borrow_mut().push((Item.clone(), Original)),
            Err(Error) => {
                let Value = Code(&Error);
                Worker.Fail(Item, Value);
                Worker.Result.Locked.Known(Item, None, Original, Value);
            }
        }
    }
    let HasItems = !Data.Requested.borrow().is_empty();
    let Performed = if !HasItems || State.IsCancelled() { Ok(()) } else { unsafe { Shell.PerformOperations() } };
    if let Some(Value) = Cookie {
        let _ = unsafe { Shell.Unadvise(Value) };
    }
    let Aborted = unsafe { Shell.GetAnyOperationsAborted() }.ok().map(|Value| Value.as_bool());
    if HasItems && Aborted == Some(true) {
        State.Cancelled.store(true, Ordering::Release);
    }
    let Outcomes = Data.Outcomes.take();
    let Accepted = Data.Requested.take();
    drop(Sink);
    let BatchLock = Performed.as_ref().err().map(Code).filter(|Value| Locks::IsLock(*Value));
    let mut Unconfirmed = 0;
    for (Item, Original) in Accepted {
        let Outcome = Outcomes.get(&Item).copied();
        match Inspect(&Item) {
            Err(Code) if Code == ERROR_FILE_NOT_FOUND.0 || Code == ERROR_PATH_NOT_FOUND.0 => {
                if Outcome == Some(Ok(())) || (Outcome.is_none() && Performed.is_ok() && Aborted == Some(false) && !State.IsCancelled()) {
                    Worker.Result.Removed.push(Item);
                } else {
                    Worker.FailText(&Item, "The source is gone, but Windows did not confirm that it was recycled. It will not be retried.");
                }
                continue;
            }
            Err(Code) => {
                Worker.Fail(&Item, Code);
                continue;
            }
            Ok(_) => {}
        }
        if let Some(Err(Value)) = Outcome {
            Worker.Fail(&Item, Value);
            Worker.Result.Locked.Known(&Item, None, Original, Value);
        } else if BatchLock.is_some() {
            Worker.Result.Locked.Files.push(Item);
            Unconfirmed += 1;
        } else if !State.IsCancelled() {
            match &Performed {
                Err(Error) => Worker.Fail(&Item, Code(Error)),
                Ok(()) => Worker.FailText(&Item, "The item was not moved to the Recycle Bin"),
            }
        }
    }
    if let Some(Value) = BatchLock.filter(|_| Unconfirmed != 0) {
        Worker.FailText(Path::new("Recycle Bin"), &format!("{} for this batch. Windows did not confirm the outcome of {Unconfirmed} item(s); they will not be retried.", ErrorText(Value)));
    }
}

fn ShellItemOf(Item: &Path) -> windows::core::Result<IShellItem> {
    let Wide = ShellPath(Item);
    unsafe { SHCreateItemFromParsingName(PCWSTR(Wide.as_ptr()), None) }
}

fn NameOf(Item: &Path) -> Vec<u16> {
    Item.file_name().map(|Name| Name.encode_wide().chain(std::iter::once(0)).collect()).unwrap_or_else(|| vec![0])
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operand {
    Existing,
    NewName,
    Container,
}

impl Request {
    pub fn AnyLocation(&self, mut Check: impl FnMut(&Path, Operand) -> bool) -> bool {
        match self {
            Request::CopyInto { Sources, Destination } | Request::MoveInto { Sources, Destination } => Check(Destination, Operand::Container) || Sources.iter().any(|Item| Check(Item, Operand::Existing)),
            Request::MovePairs(Pairs) => Pairs.iter().any(|(From, To)| Check(From, Operand::Existing) || Check(To, if SamePath(From, To) { Operand::Existing } else { Operand::NewName })),
            Request::Recycle(Items) | Request::DeletePermanently(Items) | Request::SecureDelete(Items) => Items.iter().any(|Item| Check(Item, Operand::Existing)),
            Request::CreateFolder(Item) | Request::CreateFile(Item) => Check(Item, Operand::NewName),
        }
    }
}

impl Operation {
    pub fn EditingArchive(&self) -> bool {
        self.State.ZipEdit.load(Ordering::Acquire)
    }
}

fn ShellMember(Index: &Archives::Snapshot, Root: &Path, Path: &Path, Use: Operand) -> bool {
    let Ok(Relative) = Path.strip_prefix(Root) else { return false };
    let mut Member = String::new();
    for Part in Relative.components() {
        let std::path::Component::Normal(Name) = Part else { return false };
        let Some(Name) = Name.to_str() else { return false };
        if Archives::ValidateComponent(Name).is_err() {
            return false;
        }
        if !Member.is_empty() { Member.push('/'); }
        Member.push_str(Name);
    }
    match Index.Find(&Member) {
        Some(Entry) => Use == Operand::Existing || Use == Operand::Container && Entry.Directory,
        None => Use == Operand::NewName && Index.Find(Member.rsplit_once('/').map_or("", |(Parent, _)| Parent)).is_some_and(|Entry| Entry.Directory),
    }
}

pub(super) fn TryArchive(Worker: &mut Engine, Work: &Request, Owner: isize) -> bool {
    let State = Worker.State.clone();
    let mut Checked: Vec<(PathBuf, Locks::Stamp, Archives::Snapshot)> = Vec::new();
    let mut IntoZip = false;
    let Stopped = Work.AnyLocation(|Item, Use| {
        if State.IsCancelled() { return true; }
        let Some(Root) = ArchiveRoot(Item) else { return false };
        if Use != Operand::Container && SamePath(&Root, Item) { return false; }
        State.ZipEdit.store(true, Ordering::Release);
        IntoZip |= Use == Operand::Container;
        let Position = match Checked.iter().position(|(Known, _, _)| SamePath(Known, &Root)) {
            Some(Position) => Position,
            None => {
                if Archives::Detect(&Root) != Some(Archives::Format::Zip) {
                    Worker.FailText(&Root, "This archive is read-only. Extract its contents before making changes.");
                    return true;
                }
                let Some(Stamp) = Locks::Stamp::Read(&Root) else {
                    Worker.FailText(&Root, "The ZIP file could not be identified safely. No changes were made.");
                    return true;
                };
                let Index = match Archives::List(&Root, None, &State.Cancelled, &|_, _| State.Report()) {
                    Ok(Index) if !Index.Encrypted => Index,
                    Ok(_) | Err(Archives::Error::NeedPassword) => {
                        Worker.FailText(&Root, "Encrypted archives are read-only. No changes were made.");
                        return true;
                    }
                    Err(Archives::Error::Cancelled) => return true,
                    Err(Archives::Error::Message(Message)) => {
                        Worker.FailText(&Root, &Message);
                        return true;
                    }
                };
                Checked.push((Root.clone(), Stamp, Index));
                Checked.len() - 1
            }
        };
        if !ShellMember(&Checked[Position].2, &Root, Item, Use) {
            Worker.FailText(Item, "The ZIP member is missing, unsafe, or the requested name is already in use. No changes were made.");
            return true;
        }
        false
    });
    if Stopped { return true; }
    if let Some(Missing) = Worker.Result.ArchiveRoots.iter().find(|Root| !Checked.iter().any(|(Path, _, _)| SamePath(Path, Root))).cloned() {
        Worker.FailText(&Missing, "The archive was replaced or moved. No changes were made.");
        return true;
    }
    if Checked.is_empty() { return false; }
    for (Root, Stamp, _) in &Checked {
        if Locks::Stamp::Read(Root) != Some(*Stamp) {
            Worker.FailText(Root, "The archive changed. Refresh the folder before trying again.");
            return true;
        }
    }
    let DestinationStamp = if IntoZip {
        match Work {
            Request::CopyInto { Destination, .. } | Request::MoveInto { Destination, .. } =>
                Checked.iter().find(|(Root, _, _)| IsSameOrInside(Destination, Root)).map(|(_, Stamp, _)| *Stamp),
            _ => None,
        }
    } else { None };
    Worker.Result.ArchiveRoots = Checked.into_iter().map(|(Root, _, _)| Root).collect();
    Archive(Worker, Work, Owner, DestinationStamp);
    true
}

fn ExpectedZipMembers(Items: &[PathBuf], Prefix: &str, Existing: &Archives::Snapshot, State: &Shared) -> Result<Vec<(String, bool, u64)>, Archives::Error> {
    use std::os::windows::fs::MetadataExt;
    let mut Pending: Vec<_> = Items.iter().map(|Item| (Item.clone(), Prefix.to_owned())).collect();
    let mut Names = std::collections::HashSet::new();
    let mut Expected = Vec::new();
    let mut Characters = 0usize;
    while let Some((Item, Parent)) = Pending.pop() {
        if State.IsCancelled() { return Err(Archives::Error::Cancelled); }
        let Leaf = Item.file_name().and_then(|Name| Name.to_str()).ok_or_else(|| Archives::Error::Message("Invalid ZIP member name.".into()))?;
        Archives::ValidateComponent(Leaf)?;
        let Member = if Parent.is_empty() { Leaf.to_owned() } else { format!("{Parent}/{Leaf}") };
        Characters = Characters.saturating_add(Member.len());
        if Names.len() >= 1_000_000 || Characters > 128 << 20 {
            return Err(Archives::Error::Message("The input tree exceeds the supported ZIP index size.".into()));
        }
        if !Names.insert(Member.to_uppercase()) || Existing.Find(&Member).is_some() {
            return Err(Archives::Error::Message(format!("Duplicate or existing ZIP name: {Member}. No items were transferred.")));
        }
        let Metadata = std::fs::symlink_metadata(&Item)?;
        if Metadata.file_attributes() & crate::FileSystem::AttributeReparsePoint != 0 || (!Metadata.is_file() && !Metadata.is_dir()) {
            return Err(Archives::Error::Message("ZIP transfers do not follow links or special files.".into()));
        }
        if Metadata.is_dir() {
            for Child in std::fs::read_dir(&Item)? {
                if State.IsCancelled() { return Err(Archives::Error::Cancelled); }
                if Expected.len() + Pending.len() >= 1_000_000 || Member.len().saturating_mul(Pending.len().saturating_add(1)) > 128 << 20 {
                    return Err(Archives::Error::Message("The input tree exceeds the supported ZIP index size.".into()));
                }
                Pending.push((Child?.path(), Member.clone()));
            }
        }
        Expected.push((Member, Metadata.is_dir(), Metadata.len()));
    }
    Ok(Expected)
}

fn TransferIntoZip(Worker: &Engine, Sources: &[PathBuf], Destination: &Path, Moving: bool, Owner: isize, Stamp: Locks::Stamp) -> Result<(), Archives::Error> {
    let State = &Worker.State;
    let Root = Worker.Result.ArchiveRoots.iter().find(|Root| IsSameOrInside(Destination, Root)).ok_or_else(|| Archives::Error::Message("The destination ZIP could not be identified.".into()))?;
    let Drop = |Items: &[PathBuf]| {
        if State.IsCancelled() { return Err(Archives::Error::Cancelled); }
        if Locks::Stamp::Read(Root) != Some(Stamp) { return Err(Archives::Error::Message("The destination ZIP changed while preparing the transfer.".into())); }
        let Prefix = Destination.strip_prefix(Root).map_err(|_| Archives::Error::Message("Invalid ZIP destination.".into()))?.to_string_lossy().replace('\\', "/");
        let Existing = Archives::List(Root, None, &State.Cancelled, &|_, _| State.Report())?;
        if Existing.Encrypted { return Err(Archives::Error::Message("The destination ZIP is encrypted. No items were transferred.".into())); }
        let Expected = ExpectedZipMembers(Items, &Prefix, &Existing, State)?;
        drop(Existing);
        let mut Last = Some(Stamp);
        crate::Platform::Clipboard::DropFiles(HWND(Owner as *mut _), Items, Destination, Moving, &mut || {
            if State.IsCancelled() { return Err("Transfer cancelled".into()); }
            let Current = Locks::Stamp::Read(Root);
            if Current.is_none() || Last == Current { return Ok(false); }
            let Ok(Index) = Archives::List(Root, None, &State.Cancelled, &|_, _| State.Report()) else { return Ok(false) };
            Last = Current;
            Ok(Expected.iter().all(|(Name, Directory, Size)| Index.Find(Name).is_some_and(|Entry| Entry.Directory == *Directory && (*Directory || Entry.Size == *Size))))
        }).map_err(Archives::Error::Message)
    };
    let SourceArchive = Sources.iter().find_map(|Item| Worker.Result.ArchiveRoots.iter().find(|Root| IsSameOrInside(Item, Root) && !SamePath(Item, Root)));
    let Some(SourceArchive) = SourceArchive else { return Drop(Sources) };
    if Moving {
        return Err(Archives::Error::Message("Copy between ZIP archives first, then delete the original entries after checking the copy. No files were moved.".into()));
    }
    let Parent = Sources.first().and_then(|Item| Item.parent()).ok_or_else(|| Archives::Error::Message("No ZIP members selected.".into()))?;
    if !Sources.iter().all(|Item| Item.parent().is_some_and(|Folder| SamePath(Folder, Parent))) {
        return Err(Archives::Error::Message("Copy entries from one ZIP folder at a time.".into()));
    }
    let Relative = |Path: &Path| -> Result<String, Archives::Error> {
        Path.strip_prefix(SourceArchive).ok().and_then(|Relative| Relative.to_str()).map(|Name| Name.replace('\\', "/")).ok_or_else(|| Archives::Error::Message("Invalid ZIP member path.".into()))
    };
    let Directory = Relative(Parent)?;
    let Members = Sources.iter().map(|Path| Relative(Path)).collect::<Result<Vec<_>, _>>()?;
    Archives::WithScratchDirectory(|Scratch| {
        Archives::Extract(SourceArchive, &Directory, &Members, Scratch, None, &State.Cancelled, &|_, _| State.Report())?;
        let Staged = Sources.iter().map(|Item| Item.file_name().map(|Name| Scratch.join(Name)).ok_or_else(|| Archives::Error::Message("Invalid ZIP member name.".into()))).collect::<Result<Vec<_>, _>>()?;
        Drop(&Staged)
    })
}

fn Archive(Worker: &mut Engine, Work: &Request, Owner: isize, DestinationStamp: Option<Locks::Stamp>) {
    let State = Worker.State.clone();
    State.SetPhase(Phase::Working);
    State.Report();
    if let Err(Error) = unsafe { CoInitializeEx(None, COINIT(COINIT_APARTMENTTHREADED.0 | COINIT_DISABLE_OLE1DDE.0)) }.ok() {
        Worker.FailText(Path::new("ZIP"), &Error.message());
        return;
    }
    let _Apartment = Apartment;
    if let Some(Stamp) = DestinationStamp {
        if let Request::CopyInto { Sources, Destination } | Request::MoveInto { Sources, Destination } = Work {
            if Sources.iter().any(|Source| IsSameOrInside(Destination, Source)) {
                Worker.FailText(Destination, "An archive cannot be added to itself or to one of its source folders.");
                return;
            }
            match TransferIntoZip(Worker, Sources, Destination, matches!(Work, Request::MoveInto { .. }), Owner, Stamp) {
                Ok(()) | Err(Archives::Error::Cancelled) => {}
                Err(Problem) => Worker.FailText(Destination, &Problem.to_string()),
            }
            return;
        }
    }
    let Affected: Vec<PathBuf> = match Work {
        Request::CopyInto { Sources, .. } | Request::MoveInto { Sources, .. } => Sources.clone(),
        Request::MovePairs(Pairs) => Pairs.iter().map(|(From, _)| From.clone()).collect(),
        Request::Recycle(Items) | Request::DeletePermanently(Items) | Request::SecureDelete(Items) => Items.clone(),
        Request::CreateFolder(Item) | Request::CreateFile(Item) => vec![Item.clone()],
    };
    State.AddTotals(Affected.len() as u64, 0);
    let Shell: IFileOperation = match unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) } {
        Ok(Value) => Value,
        Err(Error) => {
            for Item in &Affected {
                Worker.Fail(Item, Code(&Error));
            }
            return;
        }
    };
    let Recycling = matches!(Work, Request::Recycle(_));
    let Flags = FOF_ALLOWUNDO.0 | FOF_NOCONFIRMMKDIR.0 | if Recycling { FOFX_RECYCLEONDELETE.0 | FOF_WANTNUKEWARNING.0 } else { 0 };
    if let Err(Error) = unsafe { Shell.SetOperationFlags(FILEOPERATION_FLAGS(Flags)) } {
        for Item in &Affected {
            Worker.Fail(Item, Code(&Error));
        }
        return;
    }
    if Owner != 0 {
        let _ = unsafe { Shell.SetOwnerWindow(HWND(Owner as *mut c_void)) };
    }
    let mut Queued = 0usize;
    let mut Queue = |Item: &Path, Result: windows::core::Result<()>, Worker: &mut Engine| match Result {
        Ok(()) => Queued += 1,
        Err(Error) => Worker.Fail(Item, Code(&Error)),
    };
    match Work {
        Request::CopyInto { Sources, Destination } | Request::MoveInto { Sources, Destination } => {
            let Moving = matches!(Work, Request::MoveInto { .. });
            match ShellItemOf(Destination) {
                Ok(Folder) => {
                    for Source in Sources {
                        let Result = ShellItemOf(Source).and_then(|Item| unsafe {
                            if Moving { Shell.MoveItem(&Item, &Folder, PCWSTR::null(), None) } else { Shell.CopyItem(&Item, &Folder, PCWSTR::null(), None) }
                        });
                        Queue(Source, Result, Worker);
                    }
                }
                Err(Error) => {
                    for Source in Sources {
                        Worker.Fail(Source, Code(&Error));
                    }
                }
            }
        }
        Request::MovePairs(Pairs) => {
            for (From, To) in Pairs {
                let Name = NameOf(To);
                let Result = ShellItemOf(From).and_then(|Item| unsafe {
                    match (From.parent(), To.parent()) {
                        (Some(Before), Some(After)) if SamePath(Before, After) => Shell.RenameItem(&Item, PCWSTR(Name.as_ptr()), None),
                        (_, Some(After)) => ShellItemOf(After).and_then(|Folder| Shell.MoveItem(&Item, &Folder, PCWSTR(Name.as_ptr()), None)),
                        _ => Err(windows::core::Error::from(E_POINTER)),
                    }
                });
                Queue(From, Result, Worker);
            }
        }
        Request::Recycle(Items) | Request::DeletePermanently(Items) => {
            for Item in Items {
                let Result = ShellItemOf(Item).and_then(|Target| unsafe { Shell.DeleteItem(&Target, None) });
                Queue(Item, Result, Worker);
            }
        }
        Request::SecureDelete(Items) => {
            for Item in Items {
                Worker.FailText(Item, "Secure delete is not available inside archives");
            }
        }
        Request::CreateFolder(Item) | Request::CreateFile(Item) => {
            let Attributes = if matches!(Work, Request::CreateFolder(_)) { 0x10 } else { 0x80 };
            let Name = NameOf(Item);
            let Result = Item
                .parent()
                .ok_or_else(|| windows::core::Error::from(E_POINTER))
                .and_then(ShellItemOf)
                .and_then(|Folder| unsafe { Shell.NewItem(&Folder, Attributes, PCWSTR(Name.as_ptr()), PCWSTR::null(), None) });
            Queue(Item, Result, Worker);
        }
    }
    if Queued == 0 || State.IsCancelled() {
        return;
    }
    if let Err(Error) = unsafe { Shell.PerformOperations() } {
        if Error.code() != E_ABORT {
            Worker.Result.Errors.push((Affected.first().cloned().unwrap_or_default(), ErrorText(Code(&Error))));
        } else {
            State.Cancelled.store(true, Ordering::Release);
        }
        return;
    }
    if unsafe { Shell.GetAnyOperationsAborted() }.is_ok_and(|Value| Value.as_bool()) {
        State.Cancelled.store(true, Ordering::Release);
        return;
    }
    if let Request::CreateFolder(Item) | Request::CreateFile(Item) = Work {
        Worker.Result.Created.push(Item.clone());
    }
}

#[cfg(test)]
mod ArchiveMutationTests {
    use super::*;
    use crate::FileSystem::Operations::Notification;
    use crate::Services::Workers::NewIdentifier;

    struct Temp(PathBuf);

    impl Temp {
        fn New() -> Self {
            let Unique = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap();
            let Root = std::env::temp_dir().join(format!("Flux-Archive-Guard-{:032x}.zip", Unique.to_u128()));
            std::fs::create_dir(&Root).unwrap();
            Self(Root)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn Run(Request: Request, Roots: Vec<PathBuf>) -> super::super::Summary {
        let (Sender, Receiver) = std::sync::mpsc::channel();
        let Notice = Arc::new(move |Result| {
            if let Notification::Finished { Summary, .. } = Result { Sender.send(Summary).unwrap(); }
        });
        let _Running = Operation::Start(NewIdentifier(), Request, 0, Notice, None, Roots).unwrap();
        Receiver.recv_timeout(std::time::Duration::from_secs(15)).unwrap()
    }

    #[test]
    fn StaleArchiveIntentCannotDeleteARealFileInAReplacementDirectory() {
        let Folder = Temp::New();
        let File = Folder.0.join("preserve");
        std::fs::write(&File, b"replacement").unwrap();
        let Result = Run(Request::DeletePermanently(vec![File.clone()]), vec![Folder.0.clone()]);
        assert!(!Result.Errors.is_empty());
        assert_eq!(std::fs::read(File).unwrap(), b"replacement");
        let New = Folder.0.join("regular");
        assert!(Run(Request::CreateFile(New.clone()), Vec::new()).Errors.is_empty());
        assert!(New.is_file());
    }

    #[test]
    fn CheckedZipTransfersAcceptRealAndZipSourcesButPreserveReadOnlyArchives() {
        let Folder = Temp::New();
        let Plain = Folder.0.join("ordinary.zip");
        let First = Folder.0.join("first.txt");
        let Second = Folder.0.join("second.txt");
        let Third = Folder.0.join("third.txt");
        for Item in [&First, &Second, &Third] { std::fs::write(Item, Item.file_name().unwrap().as_encoded_bytes()).unwrap(); }
        let Cancel = std::sync::atomic::AtomicBool::new(false);
        let Progress = |_: u64, _: u64| {};
        let Pack = |Source: &PathBuf, Target: &Path, Kind, Key| Archives::Create(std::slice::from_ref(Source), Target, Kind, Key, &Cancel, &Progress).unwrap();
        Pack(&First, &Plain, Archives::Format::Zip, None);
        let Copy = |Source: PathBuf, Target: &PathBuf, Roots| Run(Request::CopyInto { Sources: vec![Source], Destination: Target.clone() }, Roots);
        for (Name, Kind, Key) in [("encrypted.zip", Archives::Format::Zip, Some("fixture-password")), ("plain.tar", Archives::Format::Tar, None)] {
            let Target = Folder.0.join(Name);
            Pack(&First, &Target, Kind, Key);
            let Original = std::fs::read(&Target).unwrap();
            assert!(!Copy(Second.clone(), &Target, vec![Target.clone()]).Errors.is_empty());
            assert_eq!(std::fs::read(Target).unwrap(), Original);
        }
        let Added = Copy(Second.clone(), &Plain, vec![Plain.clone()]);
        assert!(Added.Errors.is_empty(), "{:?}", Added.Errors);
        let From = Folder.0.join("from.zip");
        Pack(&Third, &From, Archives::Format::Zip, None);
        let Copied = Copy(From.join("third.txt"), &Plain, vec![From.clone(), Plain.clone()]);
        assert!(Copied.Errors.is_empty(), "{:?}", Copied.Errors);
        let Out = Folder.0.join("verify");
        std::fs::create_dir(&Out).unwrap();
        Archives::Extract(&Plain, "", &[], &Out, None, &Cancel, &Progress).unwrap();
        let Names = std::fs::read_dir(&Out).unwrap().map(|Item| Item.unwrap().file_name()).collect::<Vec<_>>();
        for Name in ["first.txt", "second.txt", "third.txt"] {
            assert_eq!(std::fs::read(Out.join(Name)).unwrap_or_else(|Problem| panic!("Missing {Name}: {Problem}; extracted {Names:?}")), Name.as_bytes());
        }
        assert!(Second.is_file());
        assert!(Archives::List(&From, None, &Cancel, &Progress).unwrap().Find("third.txt").is_some());
    }
}
