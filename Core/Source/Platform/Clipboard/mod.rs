pub mod DragDrop;

use crate::FileSystem::{PathFromWide, ShellPath};
use std::path::PathBuf;
use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND, POINT};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::Foundation::GlobalFree;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::UI::Shell::{DROPFILES, DragQueryFileW, HDROP};
use windows::core::{BOOL, w};

pub const EffectCopy: u32 = 1;
pub const EffectMove: u32 = 2;
pub const EffectLink: u32 = 4;

struct ClipboardSession;

impl ClipboardSession {
    fn Open(Window: HWND) -> Option<ClipboardSession> {
        for _ in 0..8 {
            if unsafe { OpenClipboard(Some(Window)) }.is_ok() {
                return Some(ClipboardSession);
            }
            std::thread::sleep(std::time::Duration::from_millis(12));
        }
        None
    }
}

impl Drop for ClipboardSession {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn DropEffectFormat() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Preferred DropEffect")) }
}

fn ArchiveFormat() -> u32 {
    static Format: std::sync::LazyLock<u32> = std::sync::LazyLock::new(|| unsafe { RegisterClipboardFormatW(w!("Flux.ArchiveSelection.1")) });
    *Format
}

pub fn MatchArchiveMarker(Window: HWND, Marker: u128, Consume: bool) -> bool {
    let Format = ArchiveFormat();
    if unsafe { IsClipboardFormatAvailable(Format) }.is_err() || unsafe { OpenClipboard(Some(Window)) }.is_err() {
        return false;
    }
    let _Session = ClipboardSession;
    let Ok(Data) = (unsafe { GetClipboardData(Format) }) else { return false };
    let Memory = HGLOBAL(Data.0);
    if unsafe { windows::Win32::System::Memory::GlobalSize(Memory) } < 16 {
        return false;
    }
    let Raw = unsafe { GlobalLock(Memory) }.cast::<[u8; 16]>();
    if Raw.is_null() {
        return false;
    }
    let Value = unsafe { Raw.read_unaligned() };
    let _ = unsafe { GlobalUnlock(Memory) };
    Value == Marker.to_le_bytes() && (!Consume || unsafe { EmptyClipboard() }.is_ok())
}

pub fn SetArchiveMarker(Window: HWND, Marker: u128) -> bool {
    if unsafe { OpenClipboard(Some(Window)) }.is_err() {
        return false;
    }
    let _Session = ClipboardSession;
    unsafe { EmptyClipboard() }.is_ok() && Place(ArchiveFormat(), &Marker.to_le_bytes())
}

pub fn GlobalFromBytes(Bytes: &[u8]) -> Option<HGLOBAL> {
    unsafe {
        let Memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, Bytes.len().max(1)).ok()?;
        let Pointer = GlobalLock(Memory) as *mut u8;
        if Pointer.is_null() {
            let _ = GlobalFree(Some(Memory));
            return None;
        }
        std::ptr::copy_nonoverlapping(Bytes.as_ptr(), Pointer, Bytes.len());
        let _ = GlobalUnlock(Memory);
        Some(Memory)
    }
}

fn Place(Format: u32, Bytes: &[u8]) -> bool {
    let Some(Memory) = GlobalFromBytes(Bytes) else { return false };
    if unsafe { SetClipboardData(Format, Some(HANDLE(Memory.0))) }.is_err() {
        unsafe {
            let _ = GlobalFree(Some(Memory));
        }
        return false;
    }
    true
}

pub fn DropFilesBytes(Items: &[PathBuf]) -> Vec<u8> {
    let Header = DROPFILES { pFiles: std::mem::size_of::<DROPFILES>() as u32, pt: POINT::default(), fNC: BOOL(0), fWide: BOOL(1) };
    let mut Bytes = Vec::with_capacity(64 + Items.len() * 64);
    Bytes.extend_from_slice(unsafe { std::slice::from_raw_parts(&Header as *const DROPFILES as *const u8, std::mem::size_of::<DROPFILES>()) });
    for Item in Items {
        for Unit in ShellPath(Item) {
            Bytes.extend_from_slice(&Unit.to_le_bytes());
        }
    }
    Bytes.extend_from_slice(&[0, 0]);
    Bytes
}

pub fn SetFiles(Window: HWND, Items: &[PathBuf], Cut: bool) -> bool {
    if Items.is_empty() {
        return false;
    }
    let Effect: u32 = if Cut { EffectMove } else { EffectCopy | EffectLink };
    if Items.iter().any(|Item| crate::FileSystem::InArchive(Item)) {
        return SetShellItems(Items, Effect, None);
    }
    let Some(_Session) = ClipboardSession::Open(Window) else { return false };
    unsafe {
        let _ = EmptyClipboard();
    }
    Place(CF_HDROP.0 as u32, &DropFilesBytes(Items)) && Place(DropEffectFormat(), &Effect.to_le_bytes())
}

pub fn SetShellItems(Items: &[PathBuf], Effect: u32, Marker: Option<u128>) -> bool {
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    let Some((Object, Pidls)) = crate::Platform::Shell::DataObject(Items) else { return false };
    if Pidls.len() != Items.len() { return false; }
    let Set = |Id, Bytes: &[u8]| {
        let Some(Memory) = GlobalFromBytes(Bytes) else { return false };
        let Format = FORMATETC { cfFormat: Id as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
        let Medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: Memory }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        if unsafe { Object.SetData(&Format, &Medium, true) }.is_ok() { return true }
        let _ = unsafe { GlobalFree(Some(Memory)) };
        false
    };
    if Marker.is_some_and(|Marker| !Set(ArchiveFormat(), &Marker.to_le_bytes())) {
        return false;
    }
    Set(DropEffectFormat(), &Effect.to_le_bytes());
    unsafe { windows::Win32::System::Ole::OleSetClipboard(&Object) }.is_ok()
}

fn ShellDataFormat() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Shell IDList Array")) }
}

pub fn PasteShell(Window: HWND, Destination: &std::path::Path) -> Result<(), String> {
    let Object = unsafe { windows::Win32::System::Ole::OleGetClipboard() }.map_err(|Error| Error.message())?;
    let Preferred = PreferredEffect().unwrap_or(EffectCopy);
    DropObject(Window, &Object, Destination, if Preferred & EffectMove != 0 { EffectMove } else { EffectCopy }).map(|_| ())
}

pub fn DropFiles(Window: HWND, Sources: &[PathBuf], Destination: &std::path::Path, Moving: bool, Published: &mut dyn FnMut() -> Result<bool, String>) -> Result<(), String> {
    let (Object, Pidls) = crate::Platform::Shell::DataObject(Sources).ok_or("The items could not be read")?;
    if Pidls.len() != Sources.len() { return Err("Windows could not resolve every selected item. Nothing was transferred.".into()); }
    if let Ok(Async) = windows::core::Interface::cast::<windows::Win32::UI::Shell::IDataObjectAsyncCapability>(&Object) {
        unsafe { Async.SetAsyncMode(false) }.map_err(|Problem| Problem.message())?;
    }
    let Wanted = if Moving { EffectMove } else { EffectCopy };
    let Effect = DropObject(Window, &Object, Destination, Wanted)?;
    if Effect & Wanted == 0 { return Err("Windows did not confirm the requested transfer. Check the destination before retrying.".into()); }
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW, QS_ALLINPUT, TranslateMessage};
    let End = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut Probe = std::time::Instant::now();
    loop {
        let Now = std::time::Instant::now();
        if Now >= Probe {
            if Published()? { return Ok(()); }
            if Now >= End { return Err("Windows did not confirm the completed ZIP transfer. Check the destination before retrying.".into()); }
            Probe = std::time::Instant::now() + std::time::Duration::from_millis(150);
        }
        let Delay = Probe.saturating_duration_since(std::time::Instant::now()).as_millis().max(1) as u32;
        unsafe { MsgWaitForMultipleObjectsEx(None, Delay, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        let mut Message = MSG::default();
        while unsafe { PeekMessageW(&mut Message, None, 0, 0, PM_REMOVE) }.as_bool() {
            let _ = unsafe { TranslateMessage(&Message) };
            unsafe { DispatchMessageW(&Message) };
        }
    }
}

fn DropObject(Window: HWND, Object: &windows::Win32::System::Com::IDataObject, Destination: &std::path::Path, Allowed: u32) -> Result<u32, String> {
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::System::Ole::DROPEFFECT;
    use windows::Win32::System::SystemServices::MK_LBUTTON;
    let Target = DragDrop::FolderDropTarget(Window, Destination).ok_or("The destination does not accept items")?;
    let Point = POINTL::default();
    let mut Effect = DROPEFFECT(Allowed);
    unsafe { Target.DragEnter(Object, MK_LBUTTON, Point, &mut Effect) }.map_err(|Error| Error.message())?;
    if Effect.0 == 0 {
        let _ = unsafe { Target.DragLeave() };
        return Err("The destination does not accept these items".to_string());
    }
    Effect = DROPEFFECT(Allowed);
    unsafe { Target.Drop(Object, MK_LBUTTON, Point, &mut Effect) }.map_err(|Error| Error.message())?;
    Ok(Effect.0)
}

fn PreferredEffect() -> Option<u32> {
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    let Object = unsafe { windows::Win32::System::Ole::OleGetClipboard() }.ok()?;
    let Format = FORMATETC { cfFormat: DropEffectFormat() as u16, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
    let mut Medium = unsafe { Object.GetData(&Format) }.ok()?;
    let Memory = unsafe { Medium.u.hGlobal };
    let Pointer = unsafe { GlobalLock(Memory) } as *const u32;
    let Value = if Pointer.is_null() { None } else { Some(unsafe { Pointer.read_unaligned() }) };
    unsafe {
        if !Pointer.is_null() {
            let _ = GlobalUnlock(Memory);
        }
        windows::Win32::System::Ole::ReleaseStgMedium(&mut Medium);
    }
    Value
}

pub fn FilesFromDrop(Drop: HDROP) -> Vec<PathBuf> {
    let Count = unsafe { DragQueryFileW(Drop, u32::MAX, None) };
    let mut Items = Vec::with_capacity(Count as usize);
    for Index in 0..Count {
        let Length = unsafe { DragQueryFileW(Drop, Index, None) } as usize;
        let mut Buffer = vec![0u16; Length + 1];
        let Copied = unsafe { DragQueryFileW(Drop, Index, Some(&mut Buffer)) } as usize;
        if Copied > 0 {
            Items.push(PathFromWide(&Buffer[..Copied]));
        }
    }
    Items
}

pub fn HasFiles() -> bool {
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32) }.is_ok() || HasShellData() || unsafe { IsClipboardFormatAvailable(ArchiveFormat()) }.is_ok()
}

pub fn HasShellData() -> bool {
    unsafe { IsClipboardFormatAvailable(ShellDataFormat()) }.is_ok()
}

pub fn GetFiles(Window: HWND) -> Option<(Vec<PathBuf>, bool)> {
    let _Session = ClipboardSession::Open(Window)?;
    let Handle = unsafe { GetClipboardData(CF_HDROP.0 as u32) }.ok()?;
    let Memory = HGLOBAL(Handle.0);
    let Locked = unsafe { GlobalLock(Memory) };
    if Locked.is_null() {
        return None;
    }
    let Items = FilesFromDrop(HDROP(Locked));
    unsafe {
        let _ = GlobalUnlock(Memory);
    }
    let mut Cut = false;
    if let Ok(EffectHandle) = unsafe { GetClipboardData(DropEffectFormat()) } {
        let EffectMemory = HGLOBAL(EffectHandle.0);
        let Pointer = unsafe { GlobalLock(EffectMemory) } as *const u32;
        if !Pointer.is_null() {
            Cut = unsafe { Pointer.read_unaligned() } & EffectMove != 0;
            unsafe {
                let _ = GlobalUnlock(EffectMemory);
            }
        }
    }
    if Items.is_empty() { None } else { Some((Items, Cut)) }
}

pub fn ClearIfCut(Window: HWND) {
    let Some(_Session) = ClipboardSession::Open(Window) else { return };
    unsafe {
        let _ = EmptyClipboard();
    }
}

pub fn SetText(Window: HWND, Text: &str) -> bool {
    let Some(_Session) = ClipboardSession::Open(Window) else { return false };
    unsafe {
        let _ = EmptyClipboard();
    }
    let Bytes: Vec<u8> = Text.encode_utf16().chain(std::iter::once(0)).flat_map(|Unit| Unit.to_le_bytes()).collect();
    Place(CF_UNICODETEXT.0 as u32, &Bytes)
}

pub fn WithTextUnits<T>(Window: HWND, Read: impl FnOnce(&[u16]) -> T) -> Option<T> {
    let _Session = ClipboardSession::Open(Window)?;
    let Handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }.ok()?;
    let Memory = HGLOBAL(Handle.0);
    let Pointer = unsafe { GlobalLock(Memory) } as *const u16;
    if Pointer.is_null() {
        return None;
    }
    struct Locked(HGLOBAL);
    impl Drop for Locked {
        fn drop(&mut self) {
            unsafe { let _ = GlobalUnlock(self.0); }
        }
    }
    let _Locked = Locked(Memory);
    let Limit = (unsafe { windows::Win32::System::Memory::GlobalSize(Memory) } / 2).min(1 << 24);
    let Units = unsafe { std::slice::from_raw_parts(Pointer, Limit) };
    let End = Units.iter().position(|&Unit| Unit == 0)?;
    Some(Read(&Units[..End]))
}

pub fn GetText(Window: HWND) -> Option<String> {
    WithTextUnits(Window, String::from_utf16_lossy)
}
