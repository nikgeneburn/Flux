use super::Reader;
use super::super::Abi::*;
use super::super::Bridge::Streams::{MemberOutput, Sink};
use super::super::Bridge::{Activity, WithActivity};
use super::super::{Error, Format, Progress};
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::{E_ABORT, E_FAIL, E_POINTER, S_OK};
use windows::core::{ComObject, HRESULT, Interface};
use windows_core::implement;

type Factory<'a> = dyn FnMut(u32) -> io::Result<Box<dyn Write + Send>> + Send + 'a;

enum Targets<'a> {
    One(Option<&'a mut (dyn Write + Send)>),
    Many(&'a mut Factory<'a>),
}

struct Selection<'a> {
    Targets: Targets<'a>,
    Seen: Vec<bool>,
    Current: Option<u32>,
    Fault: Option<(Option<u32>, i32)>,
}

#[implement(ExtractCallback, ReadPassword)]
struct Extracting<'a, 'b> {
    State: Arc<Activity<'a>>,
    Indices: &'a [u32],
    Selection: Mutex<Selection<'b>>,
}

impl WithActivity for Extracting_Impl<'_, '_> {
    fn Activity(&self) -> &Activity<'_> { &self.State }
}

impl ExtractCallback_Impl for Extracting_Impl<'_, '_> {
    unsafe fn GetStream(&self, Index: u32, Output: *mut Raw, Mode: i32) -> HRESULT {
        if Output.is_null() { return E_POINTER; }
        unsafe { *Output = std::ptr::null_mut() };
        if (self.State.Cancel)() { return E_ABORT; }
        let mut Batch = self.Selection.lock().unwrap_or_else(|Poison| Poison.into_inner());
        Batch.Current = Some(Index);
        if Mode != 0 { return S_OK; }
        let Ok(Position) = self.Indices.binary_search(&Index) else { return S_OK };
        if Batch.Seen[Position] { return self.State.Fail(Error::Message("The archive requested a member twice.".into())); }
        let Sink = match &mut Batch.Targets {
            Targets::One(Writer) => match Writer.take() {
                Some(Value) => Sink::Borrowed(Value), None => return self.State.Fail(Error::Message("The archive repeated an output stream.".into())),
            },
            Targets::Many(Factory) => match Factory(Index) {
                Ok(Value) => Sink::Owned(Value), Err(Reason) => return self.State.Fail(Reason.into()),
            },
        };
        let Stream: SequentialOut = MemberOutput { Sink: Mutex::new(Sink), State: self.State.clone() }.into();
        unsafe { *Output = Stream.into_raw() };
        Batch.Seen[Position] = true;
        S_OK
    }

    unsafe fn PrepareOperation(&self, _: i32) -> HRESULT { self.State.Check() }

    unsafe fn SetOperationResult(&self, Result: i32) -> HRESULT {
        if Result == 0 { return self.State.Check(); }
        let mut Batch = self.Selection.lock().unwrap_or_else(|Poison| Poison.into_inner());
        let Current = Batch.Current;
        Batch.Fault.get_or_insert((Current, Result));
        E_FAIL
    }
}

impl Reader<'_> {
    fn MemberError(&self, Index: Option<u32>, Result: i32, Asked: bool) -> Result<(), Error> {
        if Result == 9 { return Err(Error::NeedPassword); }
        if matches!(Result, 2 | 3) && Asked && let Some(Index) = Index.filter(|&Value| Value < self.Count)
            && self.Property(Some(Index), Key::Encrypted)?.Boolean()?.unwrap_or(false)
            && (self.Kind != Format::Zip || self.Property(Some(Index), Key::Method)?.Text()?.contains("ZipCrypto")) {
            return Err(Error::NeedPassword);
        }
        let Reason = match Result {
            1 => "unsupported compression method", 2 => "damaged data", 3 => "checksum or authentication mismatch", 4 => "data or volume unavailable",
            5 => "unexpected end of archive", 6 => "data after end of archive", 7 => "not an archive", 8 => "damaged headers", _ => "decoder error",
        };
        Err(Error::Message(format!("Cannot extract archive member: {Reason} ({Result}).")))
    }

    pub fn Extract(&mut self, Index: u32, Output: &mut (dyn Write + Send)) -> Result<(), Error> {
        self.Decode(&[Index], Targets::One(Some(Output)), &|_, _| {})
    }

    pub fn ExtractMany(&mut self, Indices: &[u32], Sink: &mut Factory<'_>, Progress: &Progress<'_>) -> Result<(), Error> {
        self.Decode(Indices, Targets::Many(Sink), Progress)
    }

    fn Decode(&mut self, Indices: &[u32], Targets: Targets<'_>, Progress: &Progress<'_>) -> Result<(), Error> {
        let State = Activity::New(self.State.Password, self.State.Cancel, Progress)?;
        let Some(&Last) = Indices.last() else { return Ok(()) };
        if Last >= self.Count || !Indices.windows(2).all(|Pair| Pair[0] < Pair[1]) {
            return Err(Error::Message("The archive selection must contain valid, unique member indices in ascending order.".into()));
        }
        let Callback = ComObject::new(Extracting {
            State: State.clone(), Indices,
            Selection: Mutex::new(Selection { Targets, Seen: vec![false; Indices.len()], Current: None, Fault: None }),
        });
        let Status = unsafe { self.Archive.Extract(Indices.as_ptr(), Indices.len() as u32, 0, Callback.as_interface::<ExtractCallback>().as_raw()) };
        if let Some(Reason) = self.State.StoredError() { return Err(Reason); }
        let Batch = Callback.Selection.lock().unwrap_or_else(|Poison| Poison.into_inner());
        if let Some((Index, Result)) = Batch.Fault {
            State.Finish(S_OK, "extraction")?;
            return self.MemberError(Index, Result, State.Requested.load(Ordering::Relaxed));
        }
        State.Finish(Status, "extraction")?;
        if Batch.Seen.contains(&false) {
            return Err(Error::Message("The archive did not supply every selected member.".into()));
        }
        Ok(())
    }
}
