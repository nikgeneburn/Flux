use super::super::Abi::*;
use super::{Activity, Error};
use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{ERROR_HANDLE_EOF, E_ABORT, E_INVALIDARG, E_POINTER, S_OK};
use windows::core::HRESULT;
use windows_core::implement;

#[link(name = "kernel32")]
unsafe extern "system" {
    #[link_name = "ReadFile"]
    fn ReadInto(Handle: Raw, Data: Raw, Size: u32, Count: *mut u32, Overlapped: Raw) -> i32;
}

fn SeekFile(File: &File, State: &Activity<'_>, Offset: i64, Origin: u32, Position: *mut u64) -> HRESULT {
    if (State.Cancel)() { return E_ABORT; }
    let Target = match Origin {
        0 if Offset >= 0 => SeekFrom::Start(Offset as u64), 1 => SeekFrom::Current(Offset), 2 => SeekFrom::End(Offset), _ => return E_INVALIDARG,
    };
    match (&*File).seek(Target) {
        Ok(Value) => { if !Position.is_null() { unsafe { *Position = Value }; } S_OK }
        Err(Reason) => State.Fail(Reason.into()),
    }
}

#[implement(SeekIn)]
pub struct FileInput<'a> { pub File: File, pub State: Arc<Activity<'a>> }

impl SequentialIn_Impl for FileInput_Impl<'_> {
    unsafe fn Read(&self, Data: Raw, Size: u32, Processed: *mut u32) -> HRESULT {
        if !Processed.is_null() { unsafe { *Processed = 0 }; }
        if (self.State.Cancel)() { return E_ABORT; }
        if Size == 0 { return S_OK; }
        if Data.is_null() { return E_POINTER; }
        let mut Count = 0u32;
        let Success = unsafe { ReadInto(self.File.as_raw_handle(), Data, Size, &mut Count, std::ptr::null_mut()) };
        if Success == 0 {
            let Reason = io::Error::last_os_error();
            if Reason.raw_os_error() == Some(ERROR_HANDLE_EOF.0 as i32) { return S_OK; }
            return self.State.Fail(Reason.into());
        }
        if !Processed.is_null() { unsafe { *Processed = Count }; }
        S_OK
    }
}
impl SeekIn_Impl for FileInput_Impl<'_> {
    unsafe fn Seek(&self, Offset: i64, Origin: u32, Position: *mut u64) -> HRESULT { SeekFile(&self.File, &self.State, Offset, Origin, Position) }
}

fn WriteSome(State: &Activity<'_>, Data: *const c_void, Size: u32, Processed: *mut u32, mut Write: impl FnMut(&[u8]) -> io::Result<usize>) -> HRESULT {
    if !Processed.is_null() { unsafe { *Processed = 0 }; }
    if Size == 0 { return State.Check(); }
    if Data.is_null() { return E_POINTER; }
    let Buffer = unsafe { std::slice::from_raw_parts(Data.cast::<u8>(), Size as usize) };
    let mut Done = 0;
    while Done < Buffer.len() {
        if (State.Cancel)() { return E_ABORT; }
        match Write(&Buffer[Done..]) {
            Ok(Count) if Count > 0 && Count <= Buffer.len() - Done => {
                Done += Count;
                if !Processed.is_null() { unsafe { *Processed = Done as u32 }; }
            }
            Ok(_) => return State.Fail(Error::Message("The archive destination could not accept data.".into())),
            Err(Reason) if Reason.kind() == io::ErrorKind::Interrupted => continue,
            Err(Reason) => return State.Fail(Reason.into()),
        }
    }
    S_OK
}

#[implement(SeekOut)]
pub struct FileOutput<'a> { pub File: &'a File, pub State: Arc<Activity<'a>> }

impl SequentialOut_Impl for FileOutput_Impl<'_> {
    unsafe fn Write(&self, Data: *const c_void, Size: u32, Processed: *mut u32) -> HRESULT {
        WriteSome(&self.State, Data, Size, Processed, |Buffer| (&*self.File).write(Buffer))
    }
}
impl SeekOut_Impl for FileOutput_Impl<'_> {
    unsafe fn Seek(&self, Offset: i64, Origin: u32, Position: *mut u64) -> HRESULT { SeekFile(self.File, &self.State, Offset, Origin, Position) }
    unsafe fn SetSize(&self, Size: u64) -> HRESULT {
        if (self.State.Cancel)() { return E_ABORT; }
        self.File.set_len(Size).map_or_else(|Reason| self.State.Fail(Reason.into()), |()| S_OK)
    }
}

pub enum Sink<'a> { Borrowed(&'a mut (dyn Write + Send)), Owned(Box<dyn Write + Send>) }
impl Sink<'_> {
    fn Writer(&mut self) -> &mut (dyn Write + Send + '_) {
        match self { Self::Borrowed(Value) => *Value, Self::Owned(Value) => Value.as_mut() }
    }
}

#[implement(SequentialOut)]
pub struct MemberOutput<'a> { pub Sink: Mutex<Sink<'a>>, pub State: Arc<Activity<'a>> }

impl SequentialOut_Impl for MemberOutput_Impl<'_> {
    unsafe fn Write(&self, Data: *const c_void, Size: u32, Processed: *mut u32) -> HRESULT {
        WriteSome(&self.State, Data, Size, Processed, |Buffer| self.Sink.lock().unwrap_or_else(|Poison| Poison.into_inner()).Writer().write(Buffer))
    }
}

impl Drop for MemberOutput<'_> {
    fn drop(&mut self) {
        let Sink = self.Sink.get_mut().unwrap_or_else(|Poison| Poison.into_inner());
        if let Err(Reason) = Sink.Writer().flush() { let _ = self.State.Fail(Reason.into()); }
    }
}
