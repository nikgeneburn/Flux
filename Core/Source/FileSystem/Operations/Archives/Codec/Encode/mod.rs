use super::Abi::*;
use super::Bridge::Streams::{FileInput, FileOutput};
use super::Bridge::{Activity, Property, WithActivity};
use super::{Cancellation, Error, Format, MaxEntries, Progress, Source};
use std::fs::File;
use std::io::{Seek, Write};
use std::os::windows::fs::MetadataExt;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use windows::Win32::Foundation::{E_ABORT, E_INVALIDARG, E_POINTER, S_OK};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{HRESULT, Interface, w};
use windows_core::implement;

fn OpenUnchanged(Item: &Source) -> Result<File, Error> {
    let File = super::super::OpenSource(&Item.Path)
        .map_err(|Reason| Error::Message(format!("Cannot read {}: {Reason}", Item.Path.display())))?;
    let Info = File.metadata()?;
    if Info.len() != Item.Size || Info.last_write_time() != Item.Modified {
        return Err(Error::Message(format!("The source changed before it could be archived: {}", Item.Path.display())));
    }
    Ok(File)
}

#[implement(UpdateCallback, WritePassword)]
struct Updating<'a> { State: Arc<Activity<'a>>, Sources: &'a [Source] }

impl WithActivity for Updating_Impl<'_> {
    fn Activity(&self) -> &Activity<'_> { &self.State }
}

impl WritePassword_Impl for Updating_Impl<'_> {
    unsafe fn GetPassword(&self, Defined: *mut i32, Output: *mut *const u16) -> HRESULT {
        if Defined.is_null() || Output.is_null() { return E_POINTER; }
        unsafe { *Defined = i32::from(self.State.Password.is_some()); *Output = std::ptr::null(); }
        if self.State.Password.is_some() { self.State.SupplyPassword(Output) } else { self.State.Check() }
    }
}

impl UpdateCallback_Impl for Updating_Impl<'_> {
    unsafe fn GetItemInfo(&self, Index: u32, Data: *mut i32, Properties: *mut i32, Previous: *mut u32) -> HRESULT {
        if Index as usize >= self.Sources.len() { return E_INVALIDARG; }
        unsafe {
            if !Data.is_null() { *Data = 1; }
            if !Properties.is_null() { *Properties = 1; }
            if !Previous.is_null() { *Previous = u32::MAX; }
        }
        self.State.Check()
    }

    unsafe fn GetProperty(&self, Index: u32, Id: u32, Output: *mut PROPVARIANT) -> HRESULT {
        if (self.State.Cancel)() { return E_ABORT; }
        let Some(Item) = self.Sources.get(Index as usize) else { return E_INVALIDARG };
        if Id == Key::Size && !Item.IsDir && Item.Size == 0 && let Err(Reason) = OpenUnchanged(Item) {
            return self.State.Fail(Reason);
        }
        let Value = match Id {
            Key::Path => Property::FromText(&Item.Name),
            Key::IsDir => Property::FromBool(Item.IsDir),
            Key::Size => Property::FromU64(if Item.IsDir { 0 } else { Item.Size }),
            Key::Attributes => Property::FromU32(if Item.IsDir { 0x10 } else { 0x80 }),
            Key::Modified if Item.Modified != 0 => Property::FromTime(Item.Modified),
            Key::Anti => Property::FromBool(false),
            _ => Property::default(),
        };
        unsafe { Value.Transfer(Output) }
    }

    unsafe fn GetStream(&self, Index: u32, Output: *mut Raw) -> HRESULT {
        if Output.is_null() { return E_POINTER; }
        unsafe { *Output = std::ptr::null_mut(); }
        if (self.State.Cancel)() { return E_ABORT; }
        let Some(Item) = self.Sources.get(Index as usize) else { return E_INVALIDARG };
        if Item.IsDir { return S_OK; }
        let File = match OpenUnchanged(Item) { Ok(File) => File, Err(Reason) => return self.State.Fail(Reason) };
        let Stream: SeekIn = FileInput { File, State: self.State.clone() }.into();
        unsafe { *Output = Stream.into_raw() };
        S_OK
    }

    unsafe fn SetOperationResult(&self, Result: i32) -> HRESULT {
        if Result == 0 { self.State.Check() } else { self.State.Fail(Error::Message(format!("The archive encoder rejected a source item ({Result})."))) }
    }
}

pub fn Create(Output: &mut File, Kind: Format, Items: &[Source], Password: Option<&[u16]>, Cancel: &Cancellation<'_>, Progress: &Progress<'_>) -> Result<(), Error> {
    let State = Activity::New(Password, Cancel, Progress)?;
    if Kind == Format::Rar { return Err(Error::Message("RAR creation is not supported. Choose 7z, ZIP or TAR instead.".into())); }
    if Password.is_some_and(<[u16]>::is_empty) { return Err(Error::Message("Enter a nonempty archive password.".into())); }
    if Password.is_some() && matches!(Kind, Format::Tar | Format::Gzip) { return Err(Error::Message("TAR and gzip do not support encryption. Choose encrypted 7z instead.".into())); }
    if Kind == Format::Zip && Password.is_some_and(|Value| Value.len() > 99 || Value.iter().any(|Unit| !(0x20..=0x7F).contains(Unit))) {
        return Err(Error::Message("ZIP AES passwords must contain 1 to 99 ASCII characters from U+0020 to U+007F. Choose encrypted 7z for other characters.".into()));
    }
    if Kind == Format::Gzip && (Items.len() != 1 || Items[0].IsDir) { return Err(Error::Message("Gzip requires exactly one regular input stream.".into())); }
    if Items.len() > MaxEntries { return Err(Error::Message("Too many archive members.".into())); }
    for Item in Items {
        if Cancel() { return Err(Error::Cancelled); }
        if Item.Name.is_empty() || Item.Name.contains('\0') || Item.Name.encode_utf16().count() > 32767 {
            return Err(Error::Message("The archive member name is invalid or too long.".into()));
        }
    }
    if Output.metadata()?.len() != 0 { return Err(Error::Message("The archive destination must be an empty staging file.".into())); }
    Output.rewind()?;
    let Archive: OutArchive = Handler(Kind.Class())?;
    match Kind {
        Format::Zip if Password.is_some() => Property::SetOptions(&Archive, [w!("cu"), w!("em")], [Property::FromBool(true), Property::FromText("AES256")])?,
        Format::Zip => Property::SetOptions(&Archive, [w!("cu")], [Property::FromBool(true)])?,
        Format::SevenZip if Password.is_some() => Property::SetOptions(&Archive, [w!("he"), w!("memuse")], [Property::FromBool(true), Property::FromU32(512 * 1024 * 1024)])?,
        Format::SevenZip => Property::SetOptions(&Archive, [w!("memuse")], [Property::FromU32(512 * 1024 * 1024)])?,
        _ => (),
    }
    let Destination: SeekOut = FileOutput { File: Output, State: State.clone() }.into();
    let Callback: UpdateCallback = Updating { State: State.clone(), Sources: Items }.into();
    let Status = unsafe { Archive.Update(Destination.as_raw(), Items.len() as u32, Callback.as_raw()) };
    drop((Archive, Callback, Destination));
    State.Finish(Status, "creation")?;
    if Password.is_some() && !State.Requested.load(Ordering::Relaxed) { return Err(Error::Message("The encoder did not accept the requested encryption.".into())); }
    Output.flush()?;
    Ok(())
}
