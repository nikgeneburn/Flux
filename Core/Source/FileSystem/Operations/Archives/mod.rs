mod Catalog;
mod Codec;
mod Packing;
mod Staging;
#[cfg(test)]
mod Tests;

pub(crate) use Catalog::Component as ValidateComponent;
pub use Catalog::Snapshot;
use Staging::OpenSource;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering, compiler_fence};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Entry {
    pub Path: String,
    pub Directory: bool,
    pub Size: u64,
    pub Modified: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZip,
    Rar,
    Tar,
    TarGz,
}

impl Format {
    pub fn Extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::SevenZip => "7z",
            Self::Rar => "rar",
            Self::Tar => "tar",
            Self::TarGz => "tar.gz",
        }
    }

    fn Handler(self) -> Codec::Format {
        match self {
            Self::Zip => Codec::Format::Zip,
            Self::SevenZip => Codec::Format::SevenZip,
            Self::Rar => Codec::Format::Rar,
            Self::Tar => Codec::Format::Tar,
            Self::TarGz => Codec::Format::Gzip,
        }
    }
}

pub fn Detect(Item: &Path) -> Option<Format> {
    let Ext = Item.extension()?.to_str()?;
    if Ext.eq_ignore_ascii_case("gz") {
        let Inner = Path::new(Item.file_stem()?).extension()?.to_str()?;
        return Inner.eq_ignore_ascii_case("tar").then_some(Format::TarGz);
    }
    if Ext.eq_ignore_ascii_case("tgz") { return Some(Format::TarGz); }
    [Format::Zip, Format::SevenZip, Format::Rar, Format::Tar].into_iter().find(|Kind| Ext.eq_ignore_ascii_case(Kind.Extension()))
}

#[derive(Debug)]
pub enum Error {
    NeedPassword,
    Cancelled,
    Message(String),
}

impl fmt::Display for Error {
    fn fmt(&self, Formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NeedPassword => Formatter.write_str("A password is required or the supplied password was incorrect."),
            Self::Cancelled => Formatter.write_str("Archive operation cancelled."),
            Self::Message(Message) => Formatter.write_str(Message),
        }
    }
}

impl std::error::Error for Error {}

impl From<Codec::Error> for Error {
    fn from(Reason: Codec::Error) -> Self {
        match Reason {
            Codec::Error::NeedPassword => Self::NeedPassword,
            Codec::Error::Cancelled => Self::Cancelled,
            Codec::Error::Message(Text) => Self::Message(Text),
        }
    }
}

impl From<io::Error> for Error {
    fn from(Value: io::Error) -> Self { Self::Message(Value.to_string()) }
}

impl Error {
    fn At(Item: &Path, Problem: io::Error) -> Self { Self::Message(format!("{}: {Problem}", Item.display())) }
}

struct Passphrase(Option<Vec<u16>>);

impl Passphrase {
    fn New(Text: Option<&str>) -> Result<Self, Error> {
        if Text.is_some_and(|Value| Value.contains('\0')) { return Err(Error::Message("A password cannot contain a null character.".into())); }
        Ok(Self(Text.map(|Value| {
            let mut Units = Vec::with_capacity(Value.len());
            Units.extend(Value.encode_utf16());
            Units
        })))
    }

    fn Units(&self) -> Option<&[u16]> { self.0.as_deref() }
}

impl Drop for Passphrase {
    fn drop(&mut self) {
        if let Some(Secret) = &mut self.0 {
            for Unit in Secret { unsafe { std::ptr::write_volatile(Unit, 0) }; }
            compiler_fence(Ordering::SeqCst);
        }
    }
}

type Progress<'a> = dyn Fn(u64, u64) + Sync + 'a;

fn Check(Cancel: &AtomicBool) -> Result<(), Error> {
    if Cancel.load(Ordering::Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
}

struct Bounded<'a> {
    File: File,
    Written: u64,
    Limit: u64,
    Space: Arc<AtomicU64>,
    Report: Option<&'a Progress<'a>>,
    Last: Instant,
}

impl Write for Bounded<'_> {
    fn write(&mut self, Buffer: &[u8]) -> io::Result<usize> {
        let Count = Buffer.len() as u64;
        if Count > self.Limit - self.Written {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Decoded archive data exceeds its declared size or the temporary TAR working-space limit."));
        }
        self.Space.try_update(Ordering::Relaxed, Ordering::Relaxed, |Free| Free.checked_sub(Count))
            .map_err(|_| io::Error::other("Not enough available space for the decoded archive data."))?;
        let Result = self.File.write(Buffer);
        let Wrote = Result.as_ref().copied().unwrap_or(0) as u64;
        if Wrote != Count { self.Space.fetch_add(Count - Wrote, Ordering::Relaxed); }
        self.Written += Wrote;
        if let Some(Report) = self.Report && self.Last.elapsed() >= Duration::from_millis(100) {
            Report(self.Written, 0);
            self.Last = Instant::now();
        }
        Result
    }

    fn flush(&mut self) -> io::Result<()> { self.File.flush() }
}

fn Open<'a>(
    Archive: &Path, Units: Option<&'a [u16]>, Stop: &'a (dyn Fn() -> bool + Sync), Report: &Progress<'_>, PreserveZone: bool,
) -> Result<(Codec::Reader<'a>, Option<Vec<u8>>), Error> {
    let Kind = Detect(Archive).ok_or_else(|| Error::Message("This archive format is not supported.".into()))?;
    let (File, Mark) = Staging::WithSource(Archive, |File| {
        let Mark = if PreserveZone { Staging::Zone::Read(Archive, &File)? } else { None };
        Ok((File, Mark))
    }).map_err(|Problem| Error::At(Archive, Problem))?;
    let mut Reader = Codec::Reader::Open(File, Kind.Handler(), Units, Stop)?;
    if Kind == Format::TarGz {
        let Raw = Reader.Entries(Report)?;
        let [Payload] = Raw.as_slice() else { return Err(Error::Message("A gzip wrapper must contain one TAR data stream.".into())) };
        if Payload.Special || Payload.IsDir || Payload.Encrypted { return Err(Error::Message("Invalid gzip data stream.".into())); }
        if !Payload.Name.is_empty() { Catalog::Normalize(&Payload.Name, false)?; }
        let (File, Free) = Staging::Scratch()?;
        let Limit = Free.saturating_sub(64 << 20).min(64 << 30);
        let mut Spool = Bounded { File, Limit, Space: Arc::new(AtomicU64::new(Free)), Written: 0, Report: Some(Report), Last: Instant::now() };
        Reader.Extract(Payload.Index, &mut Spool)?;
        drop(Reader);
        if Stop() { return Err(Error::Cancelled); }
        Spool.File.rewind()?;
        Reader = Codec::Reader::Open(Spool.File, Codec::Format::Tar, None, Stop)?;
    }
    Ok((Reader, Mark))
}

pub fn List(Archive: &Path, Password: Option<&str>, Cancel: &AtomicBool, Report: &Progress<'_>) -> Result<Snapshot, Error> {
    Check(Cancel)?;
    Report(0, 0);
    let Units = Passphrase::New(Password)?;
    let Stop = || Cancel.load(Ordering::Relaxed);
    let (Reader, _) = Open(Archive, Units.Units(), &Stop, Report, false)?;
    let Tree = Snapshot::Build(Reader.Entries(Report)?, Password.is_some(), Cancel)?;
    Check(Cancel)?;
    let Count = (Tree.Nodes.len() - 1) as u64;
    Report(Count, Count);
    Ok(Tree)
}

fn InTree<T>(Root: &Path, Relative: &str, Work: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let mut Item = Root.to_path_buf();
    let mut Holds = Vec::new();
    let mut Components = Relative.split('/').peekable();
    while let Some(Name) = Components.next() {
        Item.push(Name);
        if Components.peek().is_some() { Holds.push(Staging::Directory(&Item)?); }
    }
    Work(&Item)
}

pub(super) fn WithScratchDirectory<T>(Work: impl FnOnce(&Path) -> Result<T, Error>) -> Result<T, Error> {
    Staging::Stage::With(&std::env::temp_dir(), |Private| {
        let Folder = Private.Path.join("files");
        fs::create_dir(&Folder)?;
        Work(&Folder)
    })
}

pub fn Extract(
    Archive: &Path, Directory: &str, Selected: &[String], Destination: &Path, Password: Option<&str>, Cancel: &AtomicBool, Report: &Progress<'_>,
) -> Result<(), Error> {
    Check(Cancel)?;
    Report(0, 0);
    let Units = Passphrase::New(Password)?;
    let Stop = || Cancel.load(Ordering::Relaxed);
    let (mut Reader, Mark) = Open(Archive, Units.Units(), &Stop, Report, true)?;
    let Tree = Snapshot::Build(Reader.Entries(Report)?, Password.is_some(), Cancel)?;
    let Selection = Tree.Plan(Directory, Selected, Cancel)?;
    let mut Roots = Vec::new();
    let mut Files = Vec::new();
    let mut Required = 0u64;
    for &Id in &Selection.Members {
        Check(Cancel)?;
        let Node = &Tree.Nodes[Id];
        if Node.Parent == Selection.Base {
            let Name = Tree.Relative(Selection.Base, Id);
            Roots.push((Name, Name, Node.Info.Directory));
        }
        if !Node.Info.Directory {
            let Index = Node.Index.ok_or_else(|| Error::Message("An archive file is missing its data index.".into()))?;
            Files.push((Index, Id));
            Required = Required.checked_add(Node.Info.Size).ok_or_else(|| Error::Message("The total extracted size is too large.".into()))?;
        }
    }
    Files.sort_unstable_by_key(|&(Index, _)| Index);
    Roots.sort_by_key(|&(_, _, Folder)| Folder);
    Staging::Stage::With(Destination, |Stage| {
        for &(_, Name, _) in &Roots { Check(Cancel)?; Staging::Absent(&Destination.join(Name))?; }
        let Free = Staging::FreeSpace(Destination)?;
        if Required > Free { return Err(Error::Message("There is not enough space in the destination for the selected archive entries.".into())); }
        let Space = Arc::new(AtomicU64::new(Free));
        let Data = Stage.Path.join("contents");
        fs::create_dir(&Data)?;
        let _Data = Staging::Directory(&Data)?;
        for &Id in &Selection.Members {
            Check(Cancel)?;
            if Tree.Nodes[Id].Info.Directory {
                InTree(&Data, Tree.Relative(Selection.Base, Id), |Item| fs::create_dir(Item))?;
            }
        }
        if !Files.is_empty() {
            let Indices: Vec<_> = Files.iter().map(|&(Index, _)| Index).collect();
            let mut Sink = |Index| -> io::Result<Box<dyn Write + Send>> {
                let Position = Indices.binary_search(&Index).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Unexpected extraction member."))?;
                let Id = Files[Position].1;
                let File = InTree(&Data, Tree.Relative(Selection.Base, Id), Staging::NewFile)?;
                let Limit = Tree.Nodes[Id].Expected.unwrap_or(u64::MAX);
                Ok(Box::new(Bounded { File, Written: 0, Limit, Space: Space.clone(), Report: None, Last: Instant::now() }))
            };
            Reader.ExtractMany(&Indices, &mut Sink, Report)?;
        }
        drop(Reader);
        for &Id in Selection.Members.iter().rev() {
            Check(Cancel)?;
            let Node = &Tree.Nodes[Id];
            InTree(&Data, Tree.Relative(Selection.Base, Id), |Item| {
                if !Node.Info.Directory {
                    let (_Held, Actual) = Staging::Inspect(Item)?;
                    if !Actual.is_file() || Node.Expected.is_some_and(|Size| Actual.len() != Size) {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "The decoded archive entry is incomplete."));
                    }
                    if let Some(Mark) = &Mark { Staging::Zone::Apply(Item, Mark)?; }
                }
                Staging::SetModified(Item, Node.Info.Modified)
            })?;
        }
        let Written = Free - Space.load(Ordering::Relaxed);
        Report(Written, Written);
        Stage.Publish(&Data, &Roots, Cancel)
    })
}

pub fn Create(
    Inputs: &[PathBuf], Output: &Path, Kind: Format, Password: Option<&str>, Cancel: &AtomicBool, Report: &Progress<'_>,
) -> Result<(), Error> {
    Packing::Run(Inputs, Output, Kind, Password, Cancel, Report)
}
