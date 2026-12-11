use super::ForwardSignature;
use crate::FileSystem::{WideNull, WideString};
use std::ffi::{OsString, c_void};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER, GetLastError, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM};
use windows::Win32::Security::{GetLengthSid, GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL, TOKEN_QUERY, TOKEN_USER, TokenIntegrityLevel, TokenUser};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW};
use windows::Win32::System::Com::{CoCreateGuid, CoTaskMemFree};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Memory::{CreateFileMappingW, FILE_MAP_WRITE, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile};
use windows::Win32::System::Threading::*;
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};
use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, FindWindowExW, GetPropW, GetWindowThreadProcessId, SMTO_ABORTIFHUNG, SW_SHOWNORMAL, SendMessageTimeoutW, SetPropW, WM_COPYDATA};
use windows::core::{GUID, Owned, PCWSTR, PWSTR, w};

const MediumLevel: u32 = 0x2000;
const ElevatedLevel: u32 = 0x3000;
pub const TakeOverArgument: &str = "--take-over";
const StageProperty: PCWSTR = w!("Flux.RestartStage");
const Adopted: u32 = 1;
const Canceled: u32 = 2;
const HandoffTimeout: u32 = 15000;

pub enum Startup {
    Forwarded,
    Window(Launching),
}

pub struct Launching {
    _Gate: InstanceLock,
    pub Incoming: Option<Handoff>,
}

struct Identity {
    Image: Vec<u16>,
    Account: Vec<u8>,
    Level: u32,
}

static Own: LazyLock<Option<Identity>> = LazyLock::new(|| IdentityOf(unsafe { GetCurrentProcess() }));
static Restarting: AtomicBool = AtomicBool::new(false);

fn OwnIdentity() -> Result<&'static Identity, String> {
    Own.as_ref().ok_or_else(|| "Windows could not verify the Flux account and executable.".to_string())
}

fn TokenData(Token: HANDLE, Class: windows::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut Needed = 0u32;
    let _ = unsafe { GetTokenInformation(Token, Class, None, 0, &mut Needed) };
    if Needed == 0 {
        return None;
    }
    let mut Buffer = vec![0u64; (Needed as usize).div_ceil(8)];
    unsafe { GetTokenInformation(Token, Class, Some(Buffer.as_mut_ptr() as *mut c_void), Needed, &mut Needed) }.ok()?;
    Some(Buffer)
}

fn Image(Process: HANDLE) -> Option<Vec<u16>> {
    let mut Buffer = vec![0u16; 512];
    loop {
        let mut Size = Buffer.len() as u32;
        match unsafe { QueryFullProcessImageNameW(Process, PROCESS_NAME_NATIVE, PWSTR(Buffer.as_mut_ptr()), &mut Size) } {
            Ok(()) if Size != 0 => {
                Buffer.truncate(Size as usize);
                return Some(Buffer);
            }
            Err(Error) if Error.code() == ERROR_INSUFFICIENT_BUFFER.to_hresult() && Size < 32768 && Buffer.len() < 32768 => Buffer.resize(Buffer.len() * 2, 0),
            _ => return None,
        }
    }
}

fn IdentityOf(Process: HANDLE) -> Option<Identity> {
    let mut Raw = HANDLE::default();
    unsafe { OpenProcessToken(Process, TOKEN_QUERY, &mut Raw) }.ok()?;
    let Token = unsafe { Owned::new(Raw) };
    let User = TokenData(*Token, TokenUser)?;
    let Sid = unsafe { (*(User.as_ptr() as *const TOKEN_USER)).User.Sid };
    let Account = unsafe { std::slice::from_raw_parts(Sid.0.cast::<u8>(), GetLengthSid(Sid) as usize) }.to_vec();
    let Label = TokenData(*Token, TokenIntegrityLevel)?;
    let Sid = unsafe { (*(Label.as_ptr() as *const TOKEN_MANDATORY_LABEL)).Label.Sid };
    let Count = unsafe { *GetSidSubAuthorityCount(Sid) };
    let Level = unsafe { *GetSidSubAuthority(Sid, Count.checked_sub(1)? as u32) };
    Some(Identity { Image: Image(Process)?, Account, Level })
}

pub fn Elevated() -> bool {
    Own.as_ref().is_none_or(|Identity| Identity.Level >= ElevatedLevel)
}

pub fn AccountKey() -> Result<String, String> {
    use std::fmt::Write;
    let Sid = &OwnIdentity()?.Account;
    let mut Text = String::with_capacity(Sid.len() * 2);
    for Byte in Sid {
        let _ = write!(Text, "{Byte:02x}");
    }
    Ok(Text)
}

pub fn OwnedByAccount(Item: &Path) -> bool {
    use windows::Win32::Security::{GetFileSecurityW, GetSecurityDescriptorOwner, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID};
    let Ok(Ours) = OwnIdentity() else { return false };
    let Name = WideNull(Item.as_os_str());
    let mut Storage = [0u64; 32];
    let Data = PSECURITY_DESCRIPTOR(Storage.as_mut_ptr().cast());
    let mut Needed = 0;
    let mut Owner = PSID::default();
    let mut Defaulted = windows::core::BOOL::default();
    unsafe {
        GetFileSecurityW(PCWSTR(Name.as_ptr()), OWNER_SECURITY_INFORMATION.0, Some(Data), std::mem::size_of_val(&Storage) as u32, &mut Needed).as_bool()
            && GetSecurityDescriptorOwner(Data, &mut Owner, &mut Defaulted).is_ok()
            && !Owner.0.is_null()
            && Ours.Account == std::slice::from_raw_parts(Owner.0.cast::<u8>(), GetLengthSid(Owner) as usize)
    }
}

pub struct InstanceLock(Owned<HANDLE>);

impl Drop for InstanceLock {
    fn drop(&mut self) {
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
}

pub fn Lock(Item: &Path, Kind: &str) -> io::Result<InstanceLock> {
    let mut Hash = DefaultHasher::new();
    Item.hash(&mut Hash);
    let Name = WideString(&format!("Local\\Flux.{Kind}.{}.{:016x}", AccountKey().map_err(io::Error::other)?, Hash.finish()));
    let Raw = unsafe { CreateMutexExW(None, PCWSTR(Name.as_ptr()), 0, (SYNCHRONIZATION_SYNCHRONIZE | MUTEX_MODIFY_STATE).0) }?;
    let Guard = unsafe { Owned::new(Raw) };
    match unsafe { WaitForSingleObject(*Guard, 5000) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(InstanceLock(Guard)),
        WAIT_TIMEOUT => Err(io::Error::new(io::ErrorKind::TimedOut, "Another Flux window is busy. Try again.")),
        _ => Err(io::Error::last_os_error()),
    }
}

struct Peer {
    Window: HWND,
    Pid: u32,
    Process: Owned<HANDLE>,
    Level: u32,
}

fn WindowPid(Window: HWND) -> u32 {
    let mut Pid = 0;
    unsafe { GetWindowThreadProcessId(Window, Some(&mut Pid)) };
    Pid
}

fn ChildAt(Process: HANDLE, Stage: usize) -> bool {
    let Pid = unsafe { GetProcessId(Process) };
    let mut After = None;
    while let Ok(Window) = unsafe { FindWindowExW(None, After, w!("FluxMainWindow"), PCWSTR::null()) } {
        After = Some(Window);
        if WindowPid(Window) == Pid && unsafe { GetPropW(Window, StageProperty) }.0 as usize == Stage {
            return true;
        }
    }
    false
}

fn Peers(Ours: &Identity, RequireIdentity: bool) -> Result<Vec<Peer>, String> {
    let mut Found = Vec::new();
    let mut After = None;
    while let Ok(Window) = unsafe { FindWindowExW(None, After, w!("FluxMainWindow"), PCWSTR::null()) } {
        After = Some(Window);
        let Pid = WindowPid(Window);
        if Pid == 0 || Pid == std::process::id() {
            continue;
        }
        let Candidate = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, false, Pid) }.ok()
            .map(|Raw| unsafe { Owned::new(Raw) }).and_then(|Process| IdentityOf(*Process).map(|Peer| (Process, Peer)));
        let Some((Process, Theirs)) = Candidate else {
            if RequireIdentity {
                return Err("Windows could not verify all Flux windows. No window was closed.".into());
            }
            continue;
        };
        if Theirs.Image == Ours.Image && Theirs.Account == Ours.Account {
            Found.push(Peer { Window, Pid, Process, Level: Theirs.Level });
        }
    }
    Ok(Found)
}

fn Forward(Window: HWND, Process: u32, Target: &str) -> bool {
    if WindowPid(Window) != Process {
        return false;
    }
    let _ = unsafe { AllowSetForegroundWindow(Process) };
    let Payload: Vec<u16> = Target.encode_utf16().collect();
    let Data = COPYDATASTRUCT { dwData: ForwardSignature, cbData: (Payload.len() * 2) as u32, lpData: Payload.as_ptr() as *mut _ };
    let mut Answer = 0usize;
    let Sent = unsafe { SendMessageTimeoutW(Window, WM_COPYDATA, WPARAM(0), LPARAM(&Data as *const _ as isize), SMTO_ABORTIFHUNG, 3000, Some(&mut Answer)) };
    Sent.0 != 0 && Answer == 1
}

fn Origin(Argument: &str) -> Option<(u32, u128)> {
    let (Pid, Key) = Argument.strip_prefix(TakeOverArgument)?.strip_prefix('=')?.split_once(':')?;
    let Pid: u32 = Pid.parse().ok()?;
    if Pid == 0 || Key.len() != 32 || !Key.bytes().all(|Byte| Byte.is_ascii_hexdigit()) {
        return None;
    }
    Some((Pid, u128::from_str_radix(Key, 16).ok()?))
}

fn EventName(Key: u128, Kind: &str) -> Vec<u16> {
    WideString(&format!("Local\\Flux.Restart.{Key:032x}.{Kind}"))
}

fn NewEvent(Key: u128, Kind: &str) -> Result<OwnedHandle, String> {
    let Name = EventName(Key, Kind);
    let Event = unsafe { CreateEventW(None, true, false, PCWSTR(Name.as_ptr())) }.map_err(|Error| Error.message())?;
    let Existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let Event = unsafe { OwnedHandle::from_raw_handle(Event.0) };
    if Existed { Err("The restart request is already in use.".into()) } else { Ok(Event) }
}

fn ExistingEvent(Key: u128, Kind: &str, Access: SYNCHRONIZATION_ACCESS_RIGHTS) -> Result<Owned<HANDLE>, String> {
    let Name = EventName(Key, Kind);
    let Raw = unsafe { OpenEventW(Access, false, PCWSTR(Name.as_ptr())) }.map_err(|_| "The original Flux window did not request this restart.".to_string())?;
    Ok(unsafe { Owned::new(Raw) })
}

struct Decision {
    _Mapping: OwnedHandle,
    Address: usize,
}

impl Decision {
    fn Open(Key: u128, Create: bool) -> Result<Self, String> {
        let Name = EventName(Key, "Decision");
        let Raw = if Create {
            unsafe { CreateFileMappingW(INVALID_HANDLE_VALUE, None, PAGE_READWRITE, 0, 4, PCWSTR(Name.as_ptr())) }
        } else {
            unsafe { OpenFileMappingW(FILE_MAP_WRITE.0, false, PCWSTR(Name.as_ptr())) }
        }.map_err(|Error| Error.message())?;
        let Existed = Create && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let Mapping = unsafe { OwnedHandle::from_raw_handle(Raw.0) };
        if Existed {
            return Err("The restart request is already in use.".into());
        }
        let View = unsafe { MapViewOfFile(Raw, FILE_MAP_WRITE, 0, 0, 4) };
        if View.Value.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(Self { _Mapping: Mapping, Address: View.Value as usize })
    }

    fn Choose(&self, Value: u32) -> u32 {
        let State = unsafe { AtomicU32::from_ptr(self.Address as *mut u32) };
        match State.compare_exchange(0, Value, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => Value,
            Err(Chosen) => Chosen,
        }
    }
}

impl Drop for Decision {
    fn drop(&mut self) {
        let _ = unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: self.Address as *mut _ }) };
    }
}

struct RequestGuard;

impl Drop for RequestGuard {
    fn drop(&mut self) {
        Restarting.store(false, Ordering::Release);
    }
}

pub struct RestartPermit {
    Saved: OwnedHandle,
    Done: OwnedHandle,
    Decision: Decision,
    Child: OwnedHandle,
    _Request: RequestGuard,
}

impl RestartPermit {
    pub fn Accept(&self) -> Result<(), String> {
        let Child = HANDLE(self.Child.as_raw_handle());
        if unsafe { WaitForSingleObject(Child, 0) } != WAIT_TIMEOUT {
            return Err("The administrator window has already closed.".into());
        }
        unsafe { SetEvent(HANDLE(self.Saved.as_raw_handle())) }.map_err(|Error| Error.message())?;
        unsafe { WaitForMultipleObjects(&[HANDLE(self.Done.as_raw_handle()), Child], false, HandoffTimeout) };
        if self.Decision.Choose(Canceled) == Adopted && ChildAt(Child, 2) && unsafe { WaitForSingleObject(Child, 0) } == WAIT_TIMEOUT {
            Ok(())
        } else {
            Err("The administrator window did not adopt the saved tabs. The original window is still open.".into())
        }
    }
}

impl Drop for RestartPermit {
    fn drop(&mut self) {
        self.Decision.Choose(Canceled);
        let _ = unsafe { SetEvent(HANDLE(self.Done.as_raw_handle())) };
    }
}

pub struct Handoff {
    Ready: Owned<HANDLE>,
    Saved: Owned<HANDLE>,
    Done: Owned<HANDLE>,
    Decision: Decision,
    Source: Owned<HANDLE>,
}

impl Handoff {
    pub fn Confirm<T>(&self, Window: HWND, Load: impl FnOnce() -> io::Result<T>) -> Option<T> {
        unsafe { SetPropW(Window, StageProperty, Some(HANDLE(1usize as *mut _))).ok()? };
        unsafe { SetEvent(*self.Ready).ok()? };
        if unsafe { WaitForMultipleObjects(&[*self.Saved, *self.Done, *self.Source], false, HandoffTimeout) } != WAIT_OBJECT_0 {
            return None;
        }
        let State = Load().ok()?;
        unsafe { SetPropW(Window, StageProperty, Some(HANDLE(2usize as *mut _))).ok()? };
        if self.Decision.Choose(Adopted) != Adopted {
            return None;
        }
        let _ = unsafe { SetEvent(*self.Done) };
        Some(State)
    }
}

impl Drop for Handoff {
    fn drop(&mut self) {
        self.Decision.Choose(Canceled);
        let _ = unsafe { SetEvent(*self.Done) };
    }
}

pub fn Arrange(Reuse: bool, Arguments: &[String], SessionFile: &Path) -> Result<Startup, String> {
    let Ours = OwnIdentity()?;
    let Gate = Lock(SessionFile, "Startup").map_err(|Error| Error.to_string())?;
    let Requested = Arguments.iter().skip(1).find(|Item| *Item == TakeOverArgument || Item.starts_with("--take-over="));
    let mut Peers = Peers(Ours, Requested.is_some())?;
    let Incoming = if let Some(Argument) = Requested {
        let Refused = || "Restart needs one running Flux window from the same account and executable. The original has not been closed.".to_string();
        let (Pid, Key) = Origin(Argument).ok_or_else(Refused)?;
        if !(ElevatedLevel..0x4000).contains(&Ours.Level) || Peers.len() != 1 {
            return Err(Refused());
        }
        let Source = Peers.pop().filter(|Peer| Peer.Pid == Pid && WindowPid(Peer.Window) == Pid && (MediumLevel..ElevatedLevel).contains(&Peer.Level)).ok_or_else(Refused)?;
        Some(Handoff {
            Ready: ExistingEvent(Key, "Ready", EVENT_MODIFY_STATE)?,
            Saved: ExistingEvent(Key, "Saved", SYNCHRONIZATION_SYNCHRONIZE)?,
            Done: ExistingEvent(Key, "Done", SYNCHRONIZATION_SYNCHRONIZE | EVENT_MODIFY_STATE)?,
            Decision: Decision::Open(Key, false)?,
            Source: Source.Process,
        })
    } else {
        if Reuse && !Arguments.iter().any(|Item| Item == "--new-window") {
            if let Some(Peer) = Peers.iter().find(|Peer| Peer.Level == Ours.Level) {
                if !Elevated() && Forward(Peer.Window, Peer.Pid, &super::ForwardText(Arguments)) {
                    return Ok(Startup::Forwarded);
                }
                if Elevated() && super::StartupTarget(Arguments).is_none() {
                    crate::Platform::Activate(Peer.Window);
                    return Ok(Startup::Forwarded);
                }
            }
        }
        None
    };
    Ok(Startup::Window(Launching { _Gate: Gate, Incoming }))
}

fn Quoted(Item: &Path) -> String {
    let Text = Item.display().to_string();
    if Text.ends_with('\\') { format!("\"{Text}\\\"") } else { format!("\"{Text}\"") }
}

pub fn RestartElevated(Folder: Option<&Path>) -> Result<Option<RestartPermit>, String> {
    let Identity = OwnIdentity()?;
    if !(MediumLevel..ElevatedLevel).contains(&Identity.Level) || Restarting.swap(true, Ordering::AcqRel) {
        return Err("A restart is already pending or this window cannot request elevation.".into());
    }
    let Request = RequestGuard;
    let Key = unsafe { CoCreateGuid() }.map_err(|Error| Error.message())?.to_u128();
    let Ready = NewEvent(Key, "Ready")?;
    let Saved = NewEvent(Key, "Saved")?;
    let Done = NewEvent(Key, "Done")?;
    let Decision = Decision::Open(Key, true)?;
    let Executable = std::env::current_exe().map_err(|Error| Error.to_string())?;
    let File = WideNull(Executable.as_os_str());
    let Origin = format!("{TakeOverArgument}={}:{Key:032x}", std::process::id());
    let Parameters = WideString(&match Folder {
        Some(Item) if LocalDrive(Item).is_some() => format!("{Origin} {}", Quoted(Item)),
        Some(_) => return Err("Administrator restart can only open a local folder.".into()),
        None => Origin,
    });
    let mut Info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(File.as_ptr()),
        lpParameters: PCWSTR(Parameters.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    match unsafe { ShellExecuteExW(&mut Info) } {
        Ok(()) if !Info.hProcess.is_invalid() => {}
        Ok(()) => return Err("Windows did not return the administrator process.".into()),
        Err(Error) if Error.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
        Err(Error) => return Err(Error.message()),
    }
    let Child = unsafe { OwnedHandle::from_raw_handle(Info.hProcess.0) };
    let Permit = RestartPermit { Saved, Done, Decision, Child, _Request: Request };
    if !IdentityOf(Info.hProcess).is_some_and(|Peer| Peer.Account == Identity.Account && Peer.Image == Identity.Image && (ElevatedLevel..0x4000).contains(&Peer.Level)) {
        return Err("The administrator must be the same Windows account running the same Flux executable.".into());
    }
    if unsafe { WaitForMultipleObjects(&[HANDLE(Ready.as_raw_handle()), HANDLE(Permit.Done.as_raw_handle()), Info.hProcess], false, 60000) } != WAIT_OBJECT_0 || !ChildAt(Info.hProcess, 1) {
        return Err("The administrator window did not become ready. The original window is still open.".into());
    }
    Ok(Some(Permit))
}

fn KnownFolder(Folder: &GUID) -> Result<PathBuf, String> {
    let Text = unsafe { SHGetKnownFolderPath(Folder, KF_FLAG_DEFAULT, None) }.map_err(|Error| Error.message())?;
    let Path = PathBuf::from(OsString::from_wide(unsafe { Text.as_wide() }));
    unsafe { CoTaskMemFree(Some(Text.0 as *const c_void)) };
    Ok(Path)
}

pub fn AccountFolders() -> Result<(PathBuf, PathBuf), String> {
    Ok((KnownFolder(&FOLDERID_RoamingAppData)?, KnownFolder(&FOLDERID_LocalAppData)?))
}

fn LocalDrive(Item: &Path) -> Option<u8> {
    let mut Parts = Item.components();
    let Component::Prefix(Prefix) = Parts.next()? else { return None };
    let Prefix::Disk(Drive) = Prefix.kind() else { return None };
    if !Drive.is_ascii_alphabetic() || Parts.next() != Some(Component::RootDir) {
        return None;
    }
    Parts.all(|Part| matches!(Part, Component::Normal(Name) if Name.to_str().is_some_and(LocalName))).then_some(Drive)
}

fn LocalName(Name: &str) -> bool {
    let Stem = Name.split('.').next().unwrap_or(Name).trim_end_matches(' ');
    !Name.ends_with(['.', ' ']) && !Name.contains([':', '"', '<', '>', '|', '*', '?']) && !Name.chars().any(char::is_control)
        && !["NUL", "CON", "PRN", "AUX", "CONIN$", "CONOUT$", "CLOCK$"].iter().any(|Device| Stem.eq_ignore_ascii_case(Device))
        && !(Stem.get(..3).is_some_and(|Prefix| Prefix.eq_ignore_ascii_case("COM") || Prefix.eq_ignore_ascii_case("LPT"))
            && Stem.get(3..).is_some_and(|End| End.len() == 1 && End.as_bytes()[0].is_ascii_digit() || matches!(End, "¹" | "²" | "³")))
}

pub fn LocalFolder(Item: &Path) -> bool {
    let Some(Drive) = LocalDrive(Item) else { return false };
    let Root = [Drive as u16, b':' as u16, b'\\' as u16, 0];
    if !matches!(unsafe { GetDriveTypeW(PCWSTR(Root.as_ptr())) }, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
        return false;
    }
    let mut Current = PathBuf::new();
    for Part in Item.components() {
        Current.push(Part);
        if Current.has_root() && !std::fs::symlink_metadata(&Current).is_ok_and(|Info| Info.is_dir() && Info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0) {
            return false;
        }
    }
    true
}

pub fn SafeStartupTarget(Text: &str) -> bool {
    if Text == "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}" {
        return true;
    }
    let Item = Path::new(Text.strip_prefix("/select,").unwrap_or(Text).trim().trim_matches('"'));
    if LocalDrive(Item).is_none() {
        return false;
    }
    LocalFolder(Item) || Item.parent().is_some_and(LocalFolder) && std::fs::symlink_metadata(Item).is_ok_and(|Info| Info.is_file() && Info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0)
}

#[cfg(test)]
mod Tests {
    use super::*;

    #[test]
    fn HandoffRequiresAnExactOrigin() {
        let Key = "00000000111122223333444455556666";
        assert_eq!(Origin(&format!("--take-over=27:{Key}")), Some((27, 0x111122223333444455556666)));
        for Invalid in ["--take-over", "--take-over=27", "--take-over=0:00000000111122223333444455556666", "--take-over=27:0001"] {
            assert!(Origin(Invalid).is_none());
        }
    }

    #[test]
    fn SharedTabsAreLocalFolderMetadata() {
        assert!(LocalDrive(Path::new(r"C:\Users\Example\Documents")).is_some());
        for Invalid in [r"\\server\share", r"\\?\C:\Users\Example", r"C:relative", r"C:\Folder\..\Other", r"C:\CON", r"C:\LPT1.txt", r"C:\Folder. ", "shell:Downloads", "/select,C:\\File"] {
            assert!(LocalDrive(Path::new(Invalid)).is_none(), "{Invalid}");
        }
    }

    #[test]
    fn TimeoutAndAdoptionCannotBothWin() {
        for (First, Late) in [(Canceled, Adopted), (Adopted, Canceled)] {
            let Key = unsafe { CoCreateGuid() }.unwrap().to_u128();
            let Origin = Decision::Open(Key, true).unwrap();
            let Replacement = Decision::Open(Key, false).unwrap();
            assert_eq!(Origin.Choose(First), First);
            assert_eq!(Replacement.Choose(Late), First);
        }
    }
}
