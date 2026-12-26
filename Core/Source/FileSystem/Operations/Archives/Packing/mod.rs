use super::{Catalog, Check, Codec, Error, Format, Passphrase, Progress, Staging};
use std::collections::HashSet;
use std::fs::{self, File, ReadDir};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Folder {
    Contents: ReadDir,
    Names: HashSet<String>,
    Id: usize,
    _Held: File,
}

struct Inputs<'a> {
    Items: Vec<Codec::Source>,
    Used: usize,
    LastReport: Instant,
    Cancel: &'a AtomicBool,
    Report: &'a Progress<'a>,
}

impl Inputs<'_> {
    fn Add(&mut self, Path: PathBuf, Parent: Option<usize>, Seen: &mut HashSet<String>) -> Result<Option<Folder>, Error> {
        Check(self.Cancel)?;
        let Leaf = Path.file_name().ok_or_else(|| Error::Message("Select files or folders, not a whole drive or share.".into()))?;
        let Leaf = Staging::Leaf(Leaf).map_err(|Problem| Error::At(&Path, Problem))?;
        if !Seen.insert(Leaf.to_uppercase()) {
            return Err(Error::Message(format!("More than one input would have the same archive name: {Leaf}")));
        }
        let Name = Parent.map_or_else(|| Leaf.to_string(), |Id| format!("{}/{Leaf}", self.Items[Id].Name));
        self.Used = self.Used.saturating_add(Name.len()).saturating_add(Path.as_os_str().len());
        if self.Used > Catalog::MaxNameBytes || self.Items.len() >= Catalog::MaxItems || Name.encode_utf16().count() >= 32767 {
            return Err(Error::Message("The selected input tree exceeds the supported archive index size.".into()));
        }
        let (Held, Details) = Staging::Inspect(&Path).map_err(|Problem| Error::At(&Path, Problem))?;
        let IsDir = Details.is_dir();
        if !IsDir && !Details.is_file() {
            return Err(Error::Message(format!("Select only regular files and directories: {}", Path.display())));
        }
        let Contents = if IsDir { Some(fs::read_dir(&Path).map_err(|Problem| Error::At(&Path, Problem))?) } else { None };
        let Id = self.Items.len();
        self.Items.push(Codec::Source { Path, Name, IsDir, Size: if IsDir { 0 } else { Details.len() }, Modified: Details.last_write_time() });
        if self.LastReport.elapsed() >= Duration::from_millis(100) {
            (self.Report)(self.Items.len() as u64, 0);
            self.LastReport = Instant::now();
        }
        Ok(Contents.map(|Contents| Folder { Contents, Names: HashSet::new(), Id, _Held: Held }))
    }

    fn Collect(&mut self, Roots: &[PathBuf]) -> Result<(), Error> {
        if Roots.is_empty() { return Err(Error::Message("Select at least one file or folder to archive.".into())); }
        let mut Top = HashSet::new();
        let mut Stack = Vec::new();
        for Root in Roots {
            Check(self.Cancel)?;
            let _Parents = Staging::PinParents(Root).map_err(|Problem| Error::At(Root, Problem))?;
            if let Some(Start) = self.Add(Root.clone(), None, &mut Top)? { Stack.push(Start); }
            while !Stack.is_empty() {
                let Depth = Stack.len();
                let Current = &mut Stack[Depth - 1];
                Check(self.Cancel)?;
                let Some(Child) = Current.Contents.next() else { Stack.pop(); continue };
                let Child = Child.map_err(|Problem| Error::At(&self.Items[Current.Id].Path, Problem))?;
                if Depth >= Catalog::MaxDepth {
                    return Err(Error::Message("The selected input exceeds the supported directory depth.".into()));
                }
                if let Some(Next) = self.Add(Child.path(), Some(Current.Id), &mut Current.Names)? {
                    Stack.push(Next);
                }
            }
        }
        Ok(())
    }
}

pub(super) fn Run(
    Sources: &[PathBuf], Output: &Path, Kind: Format, Password: Option<&str>, Cancel: &AtomicBool, Report: &Progress<'_>,
) -> Result<(), Error> {
    Check(Cancel)?;
    if Kind == Format::Rar { return Err(Error::Message("RAR archives can be browsed and extracted, but not created.".into())); }
    if matches!(Kind, Format::Tar | Format::TarGz) && Password.is_some() {
        return Err(Error::Message("TAR and TAR.GZ do not support encryption. Create an encrypted .7z archive instead.".into()));
    }
    if Password == Some("") { return Err(Error::Message("Enter a nonempty password to create an encrypted archive.".into())); }
    if super::Detect(Output) != Some(Kind) { return Err(Error::Message(format!("Choose an output name ending in .{}.", Kind.Extension()))); }
    let Units = Passphrase::New(Password)?;
    let Name = Output.file_name().ok_or_else(|| Error::Message("Choose an archive file name.".into()))?;
    let Name = Staging::Leaf(Name)?;
    let Parent = Output.parent().ok_or_else(|| Error::Message("Choose an output folder.".into()))?;
    let TargetGuards = Staging::PinParents(Output).map_err(|Problem| Error::At(Output, Problem))?;
    Staging::Absent(Output)?;
    Report(0, 0);
    let mut Plan = Inputs { Items: Vec::new(), Used: 0, LastReport: Instant::now(), Cancel, Report };
    Plan.Collect(Sources)?;
    Check(Cancel)?;
    Staging::Stage::WithPinned(Parent, TargetGuards, |Stage| {
        Staging::Absent(Output)?;
        let Stop = || Cancel.load(Ordering::Relaxed);
        let Final = Stage.Path.join("output");
        let mut File = Staging::NewFile(&Final)?;
        if Kind == Format::TarGz {
            let Inner = Stage.Path.join("payload.tar");
            let mut Tar = Staging::NewFile(&Inner)?;
            Codec::Create(&mut Tar, Codec::Format::Tar, &Plan.Items, None, &Stop, Report)?;
            drop(Tar);
            Check(Cancel)?;
            let Details = fs::metadata(&Inner)?;
            let Name = if Name.len() > 7 && Name.as_bytes()[Name.len() - 7..].eq_ignore_ascii_case(b".tar.gz") { &Name[..Name.len() - 3] } else { "archive.tar" };
            let Source = Codec::Source { Name: Name.to_string(), Path: Inner, IsDir: false, Size: Details.len(), Modified: Details.last_write_time() };
            Codec::Create(&mut File, Codec::Format::Gzip, &[Source], None, &Stop, Report)?;
        } else {
            Codec::Create(&mut File, Kind.Handler(), &Plan.Items, Units.Units(), &Stop, Report)?;
        }
        Check(Cancel)?;
        let Encoded = File.metadata()?.len();
        Report(Encoded, Encoded);
        Check(Cancel)?;
        File.sync_all()?;
        drop(File);
        Stage.Publish(&Stage.Path, &[("output", Name, false)], Cancel)
    })
}
