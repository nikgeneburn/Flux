mod Extract;

use super::Abi::*;
use super::Bridge::Streams::FileInput;
use super::Bridge::{Activity, Property, WithActivity};
use super::{Cancellation, Entry, Error, Format, MaxEntries, Progress};
use std::fs::File;
use std::io::{Read, Seek};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{E_ABORT, E_FAIL, S_FALSE, S_OK};
use windows::core::{HRESULT, Interface, w};
use windows_core::implement;

#[implement(OpenCallback, ReadPassword)]
struct Opening<'a> { State: Arc<Activity<'a>> }

impl WithActivity for Opening_Impl<'_> {
    fn Activity(&self) -> &Activity<'_> { &self.State }
}
impl OpenCallback_Impl for Opening_Impl<'_> {
    unsafe fn SetTotal(&self, _: *const u64, _: *const u64) -> HRESULT { self.State.Check() }
    unsafe fn SetCompleted(&self, _: *const u64, _: *const u64) -> HRESULT { self.State.Check() }
}

pub struct Reader<'a> {
    Archive: InArchive,
    State: Arc<Activity<'a>>,
    Kind: Format,
    Count: u32,
}

impl Drop for Reader<'_> {
    fn drop(&mut self) { let _ = unsafe { self.Archive.Close() }; }
}

impl<'a> Reader<'a> {
    pub fn Open(mut File: File, Kind: Format, Password: Option<&'a [u16]>, Cancel: &'a Cancellation<'a>) -> Result<Self, Error> {
        let State = Activity::New(Password, Cancel, &|_, _| {})?;
        File.rewind()?;
        let Class = if Kind == Format::Rar {
            let mut Signature = [0u8; 8];
            File.read_exact(&mut Signature)?;
            File.rewind()?;
            if Signature == *b"Rar!\x1a\x07\x01\x00" { 0xCC } else { Kind.Class() }
        } else { Kind.Class() };
        let Archive: InArchive = Handler(Class)?;
        if Class == 0xCC || Kind == Format::SevenZip {
            let Name = if Class == 0xCC { w!("memx") } else { w!("memuse") };
            Property::SetOptions(&Archive, [Name], [Property::FromU32(512 * 1024 * 1024)])?;
        }
        let Input: SeekIn = FileInput { File, State: State.clone() }.into();
        let Callback: OpenCallback = Opening { State: State.clone() }.into();
        let Status = unsafe { Archive.Open(Input.as_raw(), &0, Callback.as_raw()) };
        let mut Reader = Self { Archive, State, Kind, Count: 0 };
        if let Some(Reason) = Reader.State.StoredError() { return Err(Reason); }
        if Cancel() { return Err(Error::Cancelled); }
        let Asked = Reader.State.Requested.load(Ordering::Relaxed);
        if Asked && matches!(Status, S_FALSE | E_FAIL | E_ABORT) { return Err(Error::NeedPassword); }
        Reader.State.Finish(Status, "open")?;
        let Errors = Reader.Property(None, Key::ErrorFlags)?.Number()?.unwrap_or(0);
        if Errors & 4 != 0 || (Asked && Errors & (1 | 2 | 512 | 1024) != 0) { return Err(Error::NeedPassword); }
        let Warnings = Reader.Property(None, Key::WarningFlags)?.Number()?.unwrap_or(0);
        if Errors != 0 || Warnings != 0 || Reader.Property(None, Key::ErrorText)?.Present() || Reader.Property(None, Key::WarningText)?.Present() {
            return Err(Error::Message(format!("The archive has damaged, incomplete or unsupported headers (errors 0x{Errors:X}, warnings 0x{Warnings:X}).")));
        }
        let Status = unsafe { Reader.Archive.Count(&mut Reader.Count) };
        Reader.State.Finish(Status, "listing")?;
        if Reader.Count as usize > MaxEntries { return Err(Error::Message("The archive exceeds the one-million-member safety limit.".into())); }
        Ok(Reader)
    }

    fn Property(&self, Index: Option<u32>, Id: u32) -> Result<Property, Error> {
        let mut Item = Property::default();
        let Status = unsafe { match Index {
            Some(Index) => self.Archive.ItemProperty(Index, Id, &mut Item.0),
            None => self.Archive.ArchiveProperty(Id, &mut Item.0),
        } };
        if Status != S_OK { self.State.Finish(Status, "metadata read")?; }
        Ok(Item)
    }

    pub fn Entries(&self, Report: &Progress<'_>) -> Result<Vec<Entry>, Error> {
        if (self.State.Cancel)() { return Err(Error::Cancelled); }
        let mut LastReport = Instant::now();
        Report(0, u64::from(self.Count));
        let mut Entries = Vec::with_capacity(self.Count as usize);
        let mut NameBytes = 0usize;
        for Index in 0..self.Count {
            if (self.State.Cancel)() { return Err(Error::Cancelled); }
            let Get = |Id| self.Property(Some(Index), Id);
            let Name = Get(Key::Path)?.Text()?;
            NameBytes += Name.len();
            if NameBytes > 128 * 1024 * 1024 { return Err(Error::Message("The archive member names exceed the 128 MiB safety limit.".into())); }
            let IsDir = Get(Key::IsDir)?.Boolean()?.unwrap_or(false);
            let Size = if self.Kind == Format::Gzip { None } else { Get(Key::Size)?.Number()? };
            let Modified = Get(Key::Modified)?.Time()?;
            let Encrypted = Get(Key::Encrypted)?.Boolean()?.unwrap_or(self.Kind == Format::Zip);
            let Attributes = Get(Key::Attributes)?.Number()?.unwrap_or(0);
            let Mode = Get(Key::PosixAttributes)?.Number()?.unwrap_or(0);
            let ModeKind = |Value| match Value & 0o170000u64 { 0 => false, 0o100000 => IsDir, 0o040000 => !IsDir, _ => true };
            let mut Special = Attributes & (0x40 | 0x400) != 0 || ModeKind(Mode) || (Attributes & 0x8000 != 0 && ModeKind(Attributes >> 16));
            for Id in [Key::SplitBefore, Key::SplitAfter, Key::Anti, Key::AltStream, Key::Auxiliary, Key::Deleted] {
                Special |= Get(Id)?.Boolean()?.unwrap_or(false);
            }
            for Id in [Key::SymLink, Key::Reparse, Key::HardLink, Key::CopyLink, Key::ErrorText, Key::WarningText] { Special |= Get(Id)?.Present(); }
            if self.Kind == Format::Tar {
                let Detail = Get(Key::Characteristics)?.Text()?;
                let mut Flags = Detail.split_ascii_whitespace();
                Special |= !matches!(Flags.next(), Some("[00]" | "0" | "5" | "7" | "S"));
                Special |= Flags.any(|Flag| matches!(Flag, "WARNING" | "ERROR" | "METHOD_ERROR" | "PAX_error"));
            }
            Entries.push(Entry { Index, Name, IsDir, Size, Modified, Encrypted, Special });
            let Done = Index + 1;
            if Done == self.Count || (Done % 64 == 0 && LastReport.elapsed() >= Duration::from_millis(100)) {
                Report(u64::from(Done), u64::from(self.Count));
                LastReport = Instant::now();
            }
        }
        Ok(Entries)
    }
}
