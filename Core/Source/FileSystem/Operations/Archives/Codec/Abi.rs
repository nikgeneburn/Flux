use super::Error;
use FluxSdk::Utilities::{HashAlgorithm, Hasher, Hex};
use std::ffi::c_void;
use std::fs::File;
use std::io::Read;
use std::sync::OnceLock;
use std::path::Path;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Storage::FileSystem::GetDriveTypeW;
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{GUID, HRESULT, IUnknown, IUnknown_Vtbl, Interface, Owned, PCWSTR, s};
use windows_core::interface;

pub type Raw = *mut c_void;

pub mod Key {
    pub const Path: u32 = 3;
    pub const IsDir: u32 = 6;
    pub const Size: u32 = 7;
    pub const Attributes: u32 = 9;
    pub const Modified: u32 = 12;
    pub const Encrypted: u32 = 15;
    pub const SplitBefore: u32 = 16;
    pub const SplitAfter: u32 = 17;
    pub const Anti: u32 = 21;
    pub const Method: u32 = 22;
    pub const Characteristics: u32 = 47;
    pub const PosixAttributes: u32 = 53;
    pub const SymLink: u32 = 54;
    pub const ErrorText: u32 = 55;
    pub const AltStream: u32 = 63;
    pub const Auxiliary: u32 = 64;
    pub const Deleted: u32 = 65;
    pub const ErrorFlags: u32 = 71;
    pub const WarningFlags: u32 = 72;
    pub const WarningText: u32 = 73;
    pub const Reparse: u32 = 89;
    pub const HardLink: u32 = 90;
    pub const CopyLink: u32 = 95;
}

#[interface("23170f69-40c1-278a-0000-000300010000")]
pub unsafe trait SequentialIn: IUnknown {
    fn Read(&self, Data: Raw, Size: u32, Processed: *mut u32) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000300030000")]
pub unsafe trait SeekIn: SequentialIn {
    fn Seek(&self, Offset: i64, Origin: u32, Position: *mut u64) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000300020000")]
pub unsafe trait SequentialOut: IUnknown {
    fn Write(&self, Data: *const c_void, Size: u32, Processed: *mut u32) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000300040000")]
pub unsafe trait SeekOut: SequentialOut {
    fn Seek(&self, Offset: i64, Origin: u32, Position: *mut u64) -> HRESULT;
    fn SetSize(&self, Size: u64) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000500100000")]
pub unsafe trait ReadPassword: IUnknown {
    fn GetPassword(&self, Password: *mut *const u16) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000500110000")]
pub unsafe trait WritePassword: IUnknown {
    fn GetPassword(&self, Defined: *mut i32, Password: *mut *const u16) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600100000")]
pub unsafe trait OpenCallback: IUnknown {
    fn SetTotal(&self, Files: *const u64, Bytes: *const u64) -> HRESULT;
    fn SetCompleted(&self, Files: *const u64, Bytes: *const u64) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000000050000")]
pub unsafe trait WorkProgress: IUnknown {
    fn SetTotal(&self, Total: u64) -> HRESULT;
    fn SetCompleted(&self, Completed: *const u64) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600200000")]
pub unsafe trait ExtractCallback: WorkProgress {
    fn GetStream(&self, Index: u32, Stream: *mut Raw, Mode: i32) -> HRESULT;
    fn PrepareOperation(&self, Mode: i32) -> HRESULT;
    fn SetOperationResult(&self, Result: i32) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600800000")]
pub unsafe trait UpdateCallback: WorkProgress {
    fn GetItemInfo(&self, Index: u32, Data: *mut i32, Properties: *mut i32, Previous: *mut u32) -> HRESULT;
    fn GetProperty(&self, Index: u32, Id: u32, Value: *mut PROPVARIANT) -> HRESULT;
    fn GetStream(&self, Index: u32, Stream: *mut Raw) -> HRESULT;
    fn SetOperationResult(&self, Result: i32) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600600000")]
pub unsafe trait InArchive: IUnknown {
    pub fn Open(&self, Input: Raw, MaxOffset: *const u64, Callback: Raw) -> HRESULT;
    pub fn Close(&self) -> HRESULT;
    pub fn Count(&self, Count: *mut u32) -> HRESULT;
    pub fn ItemProperty(&self, Index: u32, Id: u32, Value: *mut PROPVARIANT) -> HRESULT;
    pub fn Extract(&self, Indices: *const u32, Count: u32, TestMode: i32, Callback: Raw) -> HRESULT;
    pub fn ArchiveProperty(&self, Id: u32, Value: *mut PROPVARIANT) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600a00000")]
pub unsafe trait OutArchive: IUnknown {
    pub fn Update(&self, Output: Raw, Count: u32, Callback: Raw) -> HRESULT;
}

#[interface("23170f69-40c1-278a-0000-000600030000")]
pub unsafe trait SetProperties: IUnknown {
    pub fn Set(&self, Names: *const *const u16, Values: *const PROPVARIANT, Count: u32) -> HRESULT;
}

type Creator = unsafe extern "system" fn(*const GUID, *const GUID, *mut Raw) -> HRESULT;

struct Library {
    _Module: Owned<HMODULE>,
    CreateObject: Creator,
}

unsafe impl Send for Library {}
unsafe impl Sync for Library {}

fn Verify(File: &mut File) -> Result<(), Error> {
    const Expected: &str = "500DB9EB17F3C21B729BA41DD02ECFE1823DA05028C7E4BA129084CC74CC364E";
    let mut State = Hasher::New(HashAlgorithm::Sha256)?;
    let mut Buffer = [0u8; 32 * 1024];
    if File.metadata()?.len() <= 32 * 1024 * 1024 {
        loop {
            let Count = File.read(&mut Buffer)?;
            if Count == 0 { break; }
            State.Update(&Buffer[..Count])?;
        }
        if Hex(&State.Finish()?).eq_ignore_ascii_case(Expected) { return Ok(()); }
    }
    Err(Error::Message("Administrator mode requires the original 7z.dll. Repair the Flux installation or use a normal Flux window.".into()))
}

impl Library {
    fn Load() -> Result<Self, Error> {
        let Executable = std::env::current_exe()?;
        let Path = Executable.with_file_name("7z.dll");
        if crate::Platform::Integration::Elevated() {
            let Root = Path.ancestors().last().ok_or_else(|| Error::Message("Cannot resolve the local archive codec drive.".into()))?;
            let Root = crate::FileSystem::WideNull(Root.as_os_str());
            if !matches!(unsafe { GetDriveTypeW(PCWSTR(Root.as_ptr())) }, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK) {
                return Err(Error::Message("Administrator mode requires an archive codec on a local drive. Use a normal Flux window.".into()));
            }
            return super::super::Staging::WithSource(&Path, |mut File| {
                Ok(Verify(&mut File).and_then(|()| Self::LoadAt(&Path)))
            }).map_err(|Reason| Error::Message(format!("Cannot securely open the bundled 7z.dll: {Reason}")))?;
        }
        Self::LoadAt(&Path)
    }

    fn LoadAt(Path: &Path) -> Result<Self, Error> {
        let Wide = crate::FileSystem::WideNull(Path.as_os_str());
        let Module = unsafe { LoadLibraryExW(PCWSTR(Wide.as_ptr()), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|Reason| Error::Message(format!("Cannot load the 7z.dll beside Flux: {}. Repair the Flux installation.", Reason.message())))?;
        let Module = unsafe { Owned::new(Module) };
        let Create = unsafe { GetProcAddress(*Module, s!("CreateObject")) }
            .ok_or_else(|| Error::Message("The 7z.dll beside Flux has no archive factory. Repair the Flux installation.".into()))?;
        Ok(Self { _Module: Module, CreateObject: unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, Creator>(Create) } })
    }
}

pub fn Handler<T: Interface>(Class: u8) -> Result<T, Error> {
    static Loaded: OnceLock<Library> = OnceLock::new();
    let Library = if let Some(Value) = Loaded.get() { Value } else {
        let Value = Library::Load()?;
        Loaded.get_or_init(|| Value)
    };
    let Id = GUID::from_values(0x23170f69, 0x40c1, 0x278a, [0x10, 0, 0, 1, 0x10, Class, 0, 0]);
    let mut Object = std::ptr::null_mut();
    let Status = unsafe { (Library.CreateObject)(&Id, &T::IID, &mut Object) };
    if Status.0 != 0 || Object.is_null() {
        return Err(Error::Message(format!("The bundled 7z.dll cannot open this archive format (0x{:08X}).", Status.0)));
    }
    Ok(unsafe { T::from_raw(Object) })
}
