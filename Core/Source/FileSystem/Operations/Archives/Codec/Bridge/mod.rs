pub mod Streams;

use super::Abi::{ReadPassword_Impl, WorkProgress_Impl};
use super::{Cancellation, Error, Progress};
use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use windows::Win32::Foundation::{E_ABORT, E_FAIL, E_NOTIMPL, E_OUTOFMEMORY, E_POINTER, FILETIME, S_FALSE, S_OK, SysAllocStringLen, VARIANT_BOOL};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear};
use windows::Win32::System::Variant::{VARENUM, VT_BOOL, VT_BSTR, VT_EMPTY, VT_FILETIME, VT_UI4, VT_UI8};
use windows::core::{BSTR, HRESULT, Interface, PCWSTR};

pub struct Activity<'a> {
    pub Cancel: &'a Cancellation<'a>,
    pub Password: Option<&'a [u16]>,
    Progress: &'a Progress<'a>,
    pub Requested: AtomicBool,
    Total: AtomicU64,
    Failure: Mutex<Option<Error>>,
}

impl<'a> Activity<'a> {
    pub fn New(Password: Option<&'a [u16]>, Cancel: &'a Cancellation<'a>, Progress: &'a Progress<'a>) -> Result<Arc<Self>, Error> {
        if Cancel() { return Err(Error::Cancelled); }
        if Password.is_some_and(|Text| Text.len() > 32767 || Text.contains(&0)) {
            return Err(Error::Message("Archive passwords cannot contain a null character or exceed 32,767 UTF-16 units.".into()));
        }
        Ok(Arc::new(Self { Cancel, Password, Progress, Requested: false.into(), Total: 0.into(), Failure: Mutex::new(None) }))
    }

    pub fn Check(&self) -> HRESULT { if (self.Cancel)() { E_ABORT } else { S_OK } }

    pub fn Fail(&self, Reason: Error) -> HRESULT {
        let Status = match Reason { Error::NeedPassword | Error::Cancelled => E_ABORT, Error::Message(_) => E_FAIL };
        self.Failure.lock().unwrap_or_else(|Poison| Poison.into_inner()).get_or_insert(Reason);
        Status
    }

    pub fn StoredError(&self) -> Option<Error> {
        self.Failure.lock().unwrap_or_else(|Poison| Poison.into_inner()).take()
    }

    pub fn Finish(&self, Status: HRESULT, Operation: &str) -> Result<(), Error> {
        if let Some(Reason) = self.StoredError() { return Err(Reason); }
        if (self.Cancel)() { return Err(Error::Cancelled); }
        if Status == S_OK { return Ok(()); }
        let Detail = match Status {
            S_FALSE => "the data is damaged or does not match the archive format",
            E_NOTIMPL => "the archive uses an unsupported feature",
            E_OUTOFMEMORY => "the archive needs more memory than allowed or available",
            _ => "the codec could not complete the operation",
        };
        Err(Error::Message(format!("Archive {Operation} failed: {Detail} (0x{:08X}).", Status.0)))
    }

    pub fn SupplyPassword(&self, Output: *mut *const u16) -> HRESULT {
        if Output.is_null() { return E_POINTER; }
        unsafe { *Output = std::ptr::null() };
        if (self.Cancel)() { return E_ABORT; }
        self.Requested.store(true, Ordering::Relaxed);
        let Some(Text) = self.Password else { return self.Fail(Error::NeedPassword) };
        let Value = unsafe { SysAllocStringLen(Some(Text)) }.into_raw();
        if Value.is_null() { return E_OUTOFMEMORY; }
        unsafe { *Output = Value };
        S_OK
    }
}

pub trait WithActivity {
    fn Activity(&self) -> &Activity<'_>;
}

impl<T: WithActivity> ReadPassword_Impl for T {
    unsafe fn GetPassword(&self, Output: *mut *const u16) -> HRESULT { self.Activity().SupplyPassword(Output) }
}

impl<T: WithActivity> WorkProgress_Impl for T {
    unsafe fn SetTotal(&self, Total: u64) -> HRESULT {
        let State = self.Activity();
        State.Total.store(Total, Ordering::Relaxed);
        State.Check()
    }
    unsafe fn SetCompleted(&self, Completed: *const u64) -> HRESULT {
        let State = self.Activity();
        if (State.Cancel)() { return E_ABORT; }
        if let Some(Done) = unsafe { Completed.as_ref() } { (State.Progress)(*Done, State.Total.load(Ordering::Relaxed)); }
        S_OK
    }
}

#[repr(transparent)]
#[derive(Default)]
pub struct Property(pub PROPVARIANT);

impl Drop for Property {
    fn drop(&mut self) { let _ = unsafe { PropVariantClear(&mut self.0) }; }
}

impl Property {
    pub fn SetOptions<const N: usize>(Object: &impl Interface, Names: [PCWSTR; N], Values: [Self; N]) -> Result<(), Error> {
        let Options: super::Abi::SetProperties = Object.cast()
            .map_err(|Reason| Error::Message(format!("This archive handler cannot set the required options: {}", Reason.message())))?;
        let Status = unsafe { Options.Set(Names.as_ptr().cast(), Values.as_ptr().cast(), N as u32) };
        if Status != S_OK { return Err(Error::Message(format!("The archive handler rejected the required options (0x{:08X}).", Status.0))); }
        Ok(())
    }
    fn New(Kind: VARENUM, Data: PROPVARIANT_0_0_0) -> Self {
        Self(PROPVARIANT { Anonymous: PROPVARIANT_0 { Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 { vt: Kind, Anonymous: Data, ..Default::default() }) } })
    }
    pub fn FromBool(Value: bool) -> Self { Self::New(VT_BOOL, PROPVARIANT_0_0_0 { boolVal: VARIANT_BOOL(if Value { -1 } else { 0 }) }) }
    pub fn FromU32(Value: u32) -> Self { Self::New(VT_UI4, PROPVARIANT_0_0_0 { ulVal: Value }) }
    pub fn FromU64(Value: u64) -> Self { Self::New(VT_UI8, PROPVARIANT_0_0_0 { uhVal: Value }) }
    pub fn FromTime(Value: u64) -> Self {
        Self::New(VT_FILETIME, PROPVARIANT_0_0_0 { filetime: FILETIME { dwLowDateTime: Value as u32, dwHighDateTime: (Value >> 32) as u32 } })
    }
    pub fn FromText(Value: &str) -> Self { Self::New(VT_BSTR, PROPVARIANT_0_0_0 { bstrVal: ManuallyDrop::new(BSTR::from(Value)) }) }
    fn Inner(&self) -> &PROPVARIANT_0_0 { unsafe { &self.0.Anonymous.Anonymous } }
    pub fn Present(&self) -> bool { self.Inner().vt != VT_EMPTY }
    pub fn Number(&self) -> Result<Option<u64>, Error> {
        let Inner = self.Inner();
        match Inner.vt {
            VT_EMPTY => Ok(None), VT_UI4 => Ok(Some(unsafe { Inner.Anonymous.ulVal } as u64)), VT_UI8 => Ok(Some(unsafe { Inner.Anonymous.uhVal })),
            _ => Err(Error::Message("The archive contains invalid numeric metadata.".into())),
        }
    }
    pub fn Boolean(&self) -> Result<Option<bool>, Error> {
        let Inner = self.Inner();
        match Inner.vt {
            VT_EMPTY => Ok(None), VT_BOOL => Ok(Some(unsafe { Inner.Anonymous.boolVal }.0 != 0)),
            _ => Err(Error::Message("The archive contains an invalid flag.".into())),
        }
    }
    pub fn Time(&self) -> Result<u64, Error> {
        let Inner = self.Inner();
        match Inner.vt {
            VT_EMPTY => Ok(0), VT_FILETIME => { let Time = unsafe { Inner.Anonymous.filetime }; Ok((Time.dwHighDateTime as u64) << 32 | Time.dwLowDateTime as u64) }
            _ => Err(Error::Message("The archive contains an invalid timestamp.".into())),
        }
    }
    pub fn Text(&self) -> Result<String, Error> {
        let Inner = self.Inner();
        if Inner.vt == VT_EMPTY { return Ok(String::new()); }
        if Inner.vt != VT_BSTR { return Err(Error::Message("The archive contains an invalid name.".into())); }
        let Text = unsafe { &Inner.Anonymous.bstrVal };
        if Text.len() > 32767 || Text.contains(&0) { return Err(Error::Message("The archive contains an invalid or excessively long name.".into())); }
        String::from_utf16(Text).map_err(|_| Error::Message("The archive contains an invalid Unicode name.".into()))
    }
    pub unsafe fn Transfer(mut self, Output: *mut PROPVARIANT) -> HRESULT {
        if Output.is_null() { return E_POINTER; }
        if let Err(Reason) = unsafe { PropVariantClear(Output) } { return Reason.code(); }
        unsafe { Output.write(std::mem::take(&mut self.0)) };
        S_OK
    }
}
