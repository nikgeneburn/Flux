use super::{ArchiveEvent, Archives, Error, Format, Relative, Reporter, Secret};
use crate::Application::{App, Deferred, Event};
use crate::Control::Commands::Command;
use crate::Control::Panes::Tab;
use crate::FileSystem::Operations::{Operand, Request as FileRequest};
use crate::FileSystem::{Location, SamePath};
use crate::Platform::{self, Clipboard};
use crate::Services::Workers::{CancelToken, NewIdentifier, Spawn};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct Extraction {
    Root: PathBuf,
    Directory: String,
    Members: Vec<String>,
    EditableZip: bool,
    Browse: Option<(usize, bool)>,
}

impl Extraction {
    pub fn PickDestination(self, Window: windows::Win32::Foundation::HWND, Owner: u64) {
        let Title = if self.Browse.is_some() {
            "Extract the nested archive, then browse it in Flux. Select or create a destination folder."
        } else {
            "Extract without opening files. Select or create a destination folder."
        };
        if let Some(Folder) = Platform::Shell::PickFolder(Window, Title) {
            crate::Application::WithApp(|App| App.ExtractInto(Owner, Arc::new(self), Folder));
        }
    }

    fn FromTab(Tab: &Tab, All: bool, Targets: &[u32]) -> Option<Self> {
        if let Some(View) = &Tab.Archive {
            if All {
                return Some(Self::Whole(View.Root.clone()));
            }
            if Targets.is_empty() {
                return None;
            }
            let Folder = Relative(&View.Root, Tab.Location.DirectoryPath()?)?;
            let Directory = View.Index.as_ref()?.Find(&Folder)?.Path.clone();
            let Members = Targets.iter().map(|&Index| {
                let Name = Tab.Listing.NameString(Index);
                if Directory.is_empty() { Name } else { format!("{Directory}/{Name}") }
            }).collect();
            Some(Self { Root: View.Root.clone(), Directory, Members, EditableZip: Tab.ArchiveEditable(), Browse: None })
        } else if All && Targets.len() == 1 && !Tab.Listing.IsDirectory(Targets[0]) {
            let Root = Tab.Listing.FullPath(Targets[0]);
            Archives::Detect(&Root).map(|_| Self::Whole(Root))
        } else {
            None
        }
    }

    fn Whole(Root: PathBuf) -> Self {
        Self { Root, Directory: String::new(), Members: Vec::new(), EditableZip: false, Browse: None }
    }

    fn OpenDocuments(&self, Window: isize, Cancel: &CancelToken, Progress: &(dyn Fn(u64, u64) + Sync)) -> Result<(), Error> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
        if !self.EditableZip || Archives::Detect(&self.Root) != Some(Format::Zip) { return Err(Error::Message("Extract this archive member before opening it.".into())); }
        let _Guard = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(&self.Root)?;
        let Index = Archives::List(&self.Root, None, Cancel.Flag(), Progress)?;
        if Index.Encrypted || !self.Members.iter().all(|Name| Index.Find(Name).is_some_and(|Entry| !Entry.Directory && Entry.Path == *Name)) {
            return Err(Error::Message("The archive changed. Refresh it or use Extract selected.".into()));
        }
        let Result = Platform::Shell::OpenZipDocuments(windows::Win32::Foundation::HWND(Window as *mut _), &self.Root, &self.Members, &|| Cancel.IsCancelled());
        if Cancel.IsCancelled() { Err(Error::Cancelled) } else { Result.map_err(Error::Message) }
    }
}

enum Work {
    Extract(Arc<Extraction>, PathBuf),
    Open(Extraction),
    Create { Inputs: Vec<PathBuf>, Output: PathBuf, Format: Format },
}

impl Work {
    fn Root(&self) -> &Path {
        match self {
            Self::Extract(Request, _) => &Request.Root,
            Self::Open(Request) => &Request.Root,
            Self::Create { Output, .. } => Output,
        }
    }

    fn Title(&self) -> &'static str {
        match self {
            Self::Extract(..) => "Extracting archive",
            Self::Open(_) => "Opening ZIP document",
            Self::Create { .. } => "Creating archive",
        }
    }
}

struct Job {
    Token: u64,
    Owner: u64,
    Work: Arc<Work>,
    Cancel: CancelToken,
    Key: Option<Arc<Secret>>,
    Challenge: Option<bool>,
    Done: u64,
    Total: u64,
}

#[derive(Default)]
pub struct ArchiveState {
    Job: Option<Job>,
    Clipboard: Option<(u128, Arc<Extraction>, bool)>,
    pub(super) Closing: bool,
}

impl ArchiveState {
    pub fn Busy(&self) -> bool {
        self.Job.is_some()
    }

    pub fn ClosingForWrites(&self) -> bool {
        self.Closing
    }

    pub(super) fn Progress(&mut self, Token: u64, Done: u64, Total: u64) {
        if let Some(Job) = self.Job.as_mut().filter(|Job| Job.Token == Token) {
            Job.Done = Done;
            Job.Total = Total;
        }
    }

    pub(super) fn Running(&self) -> Option<(u64, String, u64, u64)> {
        let Job = self.Job.as_ref()?;
        let Title = if Job.Challenge.is_some() { "Waiting for archive password" } else { Job.Work.Title() };
        Some((Job.Token, Title.into(), Job.Done, Job.Total))
    }

    pub(super) fn Challenge(&self, Owner: u64) -> Option<(u64, bool, &Path)> {
        let Job = self.Job.as_ref().filter(|Job| Job.Owner == Owner)?;
        Some((Job.Token, Job.Challenge?, Job.Work.Root()))
    }
}

impl App {
    pub fn ExtractArchive(&mut self, All: bool) {
        let Tab = self.Tab(self.ActivePane);
        let Targets = if All && Tab.Archive.is_some() { Vec::new() } else { Tab.Targets() };
        let Some(Request) = Extraction::FromTab(Tab, All, &Targets) else {
            self.Inform(if All { "Open or select a supported archive first" } else { "Select files or folders inside an archive first" });
            return;
        };
        self.Deferred.push(Deferred::ExtractFolder(Tab.Token, Request));
    }

    pub fn OpenArchiveMember(&mut self, Pane: usize, Index: u32, NewTab: bool, Other: bool) {
        let Tab = self.Tab(Pane);
        let Some(mut Request) = Extraction::FromTab(Tab, false, &[Index]) else { return };
        if Tab.CanOpenZipDocument(Index) {
            self.StartArchiveWork(Tab.Token, Work::Open(Request), None);
            return;
        }
        let Nested = Archives::Detect(&Tab.Listing.FullPath(Index)).is_some();
        if Nested {
            Request.Browse = Some((if Other && self.Settings.DualPane { 1 - Pane } else { Pane }, NewTab));
        }
        self.Deferred.push(Deferred::ExtractFolder(Tab.Token, Request));
    }

    pub fn ExtractInto(&mut self, Owner: u64, Request: Arc<Extraction>, Destination: PathBuf) {
        if self.FindToken(Owner).is_none() || self.Archives.Closing {
            return;
        }
        if self.ArchiveDestination(&Destination) || self.ReadOnlyArchiveDestination(&Destination) {
            self.Inform("Choose a real filesystem folder for the extracted files");
            return;
        }
        let Key = self.Panes.iter().flat_map(|Pane| &Pane.Tabs).filter_map(|Tab| Tab.Archive.as_ref()).find_map(|View| {
            if SamePath(&Request.Root, &View.Root) { View.Key.clone() } else { None }
        });
        self.StartArchiveWork(Owner, Work::Extract(Request, Destination), Key);
    }

    pub fn CreateArchive(&mut self, Inputs: Vec<PathBuf>, Output: PathBuf, Format: Format, Password: Option<String>) {
        if Password.as_deref() == Some("") {
            self.Fail("Could not create encrypted archive", "Enter a nonempty password or explicitly choose an unencrypted archive.");
            return;
        }
        let Key = Password.map(|Text| Arc::new(Secret(Text)));
        self.StartArchiveWork(self.Tab(self.ActivePane).Token, Work::Create { Inputs, Output, Format }, Key);
    }

    fn StartArchiveWork(&mut self, Owner: u64, Work: Work, Key: Option<Arc<Secret>>) {
        if self.Archives.Busy() || self.Archives.Closing {
            self.Inform("Finish or cancel the current archive operation first");
            return;
        }
        self.Archives.Job = Some(Job { Token: NewIdentifier(), Owner, Work: Arc::new(Work), Cancel: CancelToken::New(), Key, Challenge: None, Done: 0, Total: 0 });
        self.RunArchiveWork();
    }

    fn RunArchiveWork(&mut self) {
        let Some(Job) = &mut self.Archives.Job else { return };
        let Token = Job.Token;
        let Cancel = Job.Cancel.clone();
        let Work = Job.Work.clone();
        let Key = Job.Key.clone();
        let Sink = self.Sink.clone();
        let Window = self.Window.0 as isize;
        Job.Challenge = None;
        Job.Done = 0;
        Job.Total = 0;
        let Started = Spawn("Archive operation", move || {
            let Key = Key.as_ref().map(|Value| Value.0.as_str());
            let Progress = Reporter(Token, &Sink);
            let Result = match Work.as_ref() {
                Work::Create { Inputs, Output, Format } => Archives::Create(Inputs, Output, *Format, Key, Cancel.Flag(), &Progress),
                Work::Extract(Request, Destination) => Archives::Extract(&Request.Root, &Request.Directory, &Request.Members, Destination, Key, Cancel.Flag(), &Progress),
                Work::Open(Request) => Request.OpenDocuments(Window, &Cancel, &Progress),
            };
            Sink.Send(Event::Archive(ArchiveEvent::Finished { Token, Result }));
        });
        if let Err(Error) = Started {
            self.Archives.Job = None;
            self.Fail("Could not start archive operation", &Error.to_string());
        }
        self.Invalidate();
    }

    pub(super) fn FinishArchiveJob(&mut self, Token: u64, Result: Result<(), Error>) {
        if !self.Archives.Job.as_ref().is_some_and(|Job| Job.Token == Token) {
            return;
        }
        let Some(mut Job) = self.Archives.Job.take() else { return };
        let Owner = self.FindToken(Job.Owner);
        match Result {
            Err(Error::NeedPassword) if !self.Archives.Closing && Owner.is_some() && !Job.Cancel.IsCancelled() && matches!(&*Job.Work, Work::Extract(..)) => {
                Job.Challenge = Some(Job.Key.take().is_some());
                if let Some((Pane, Index)) = Owner {
                    if let Some(View) = &mut self.Panes[Pane].Tabs[Index].Archive {
                        if SamePath(&View.Root, Job.Work.Root()) {
                            View.Key = None;
                        }
                    }
                }
                self.Archives.Job = Some(Job);
                self.NextArchivePassword();
            }
            Err(Error::NeedPassword) if matches!(&*Job.Work, Work::Create { .. }) => self.Fail("Could not create archive", "The archive writer rejected the password"),
            Err(Error::NeedPassword) if matches!(&*Job.Work, Work::Open(_)) => self.Fail("Could not open ZIP document", "The archive is now encrypted. Refresh it and use Extract selected."),
            Err(Error::Cancelled | Error::NeedPassword) => self.Inform("Archive operation cancelled"),
            Err(Error::Message(Message)) => self.Fail(Job.Work.Title(), &Message),
            Ok(()) => match Job.Work.as_ref() {
                Work::Create { Output, .. } => self.Inform(&format!("Created {}", Output.display())),
                Work::Open(_) => self.Inform("Opened with the Windows document handler"),
                Work::Extract(Request, Destination) => {
                    if let Some((Pane, Index)) = Owner {
                        if let Some(View) = &mut self.Panes[Pane].Tabs[Index].Archive {
                            if SamePath(&View.Root, &Request.Root) && Job.Key.is_some() {
                                View.Key = Job.Key.take();
                            }
                        }
                        if let (Some((DestinationPane, NewTab)), [Member]) = (Request.Browse, Request.Members.as_slice()) {
                            if !self.Archives.Closing && self.ActivePane == Pane && self.Panes[Pane].Active == Index {
                                let Target = Location::Directory(Destination.join(super::Leaf(Member)));
                                if NewTab { self.OpenTab(DestinationPane, Target) } else { self.Navigate(DestinationPane, Target) }
                            }
                        }
                    }
                    self.Inform(&format!("Extracted to {}", Destination.display()));
                }
            },
        }
        if self.Archives.Closing && !self.Archives.Busy() {
            Platform::Close(self.Window);
        }
    }

    pub(super) fn AnswerArchiveJob(&mut self, Token: u64, Key: Option<Arc<Secret>>) {
        let Some(Job) = self.Archives.Job.as_mut().filter(|Job| Job.Token == Token && Job.Challenge.is_some()) else { return };
        if Key.is_none() {
            self.Archives.Job = None;
            self.Inform("Extraction cancelled");
            return;
        }
        Job.Key = Key;
        self.RunArchiveWork();
    }

    pub(super) fn CancelArchiveJob(&mut self, Token: u64) {
        let Some(Job) = self.Archives.Job.as_ref().filter(|Job| Job.Token == Token) else { return };
        if Job.Challenge.is_some() {
            self.Archives.Job = None;
            self.Inform("Extraction cancelled");
        } else {
            Job.Cancel.Cancel();
        }
    }

    pub fn ForgetArchiveRequest(&mut self, Owner: u64) {
        let Pending = self.Archives.Job.as_ref().filter(|Job| Job.Owner == Owner).map(|Job| Job.Token);
        if matches!(&self.Overlay, Some(crate::Interface::Overlays::Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, crate::Interface::Overlays::PromptPurpose::ArchivePassword(Id) if Id == Owner || Some(Id) == Pending)) {
            self.Overlay = None;
            self.Focus = crate::Application::Focus::List;
        }
        if let Some(Job) = self.Archives.Job.as_mut().filter(|Job| Job.Owner == Owner) {
            Job.Key = None;
            if matches!(&*Job.Work, Work::Open(_)) { Job.Cancel.Cancel(); }
            if Job.Challenge.is_some() {
                self.Archives.Job = None;
            }
        }
    }

    pub fn StopArchiveWrites(&mut self) -> bool {
        self.Archives.Closing = true;
        let mut Pending = false;
        for Operation in self.Operations.iter().filter(|Operation| Operation.EditingArchive()) {
            Operation.Cancel();
            Pending = true;
        }
        if let Some(Job) = &self.Archives.Job {
            if Job.Challenge.is_some() {
                self.Archives.Job = None;
            } else {
                Job.Cancel.Cancel();
                Pending = true;
            }
        }
        if Pending { self.Inform("Cancelling archive work before closing Flux"); }
        !Pending
    }

    pub fn ArchiveAction(&mut self, Item: Command) -> bool {
        let Pane = self.ActivePane;
        let Tab = self.Tab(Pane);
        if !Tab.NativeArchive() {
            return false;
        }
        match Item {
            Command::Open if Tab.SelectedCount > 1 => {
                let Targets = Tab.Targets();
                if Targets.len() <= 32 && Targets.iter().all(|&Index| Tab.CanOpenZipDocument(Index)) {
                    if let Some(Selection) = Extraction::FromTab(Tab, false, &Targets) {
                        self.StartArchiveWork(Tab.Token, Work::Open(Selection), None);
                    }
                } else {
                    self.ExtractArchive(false);
                }
            }
            Command::Copy | Command::CopyToOtherPane | Command::Cut if Item != Command::Cut || Tab.ArchiveEditable() => {
                let Some(Request) = Extraction::FromTab(Tab, false, &Tab.Targets()) else {
                    self.Inform("Select one or more archive entries first");
                    return true;
                };
                let Owner = Tab.Token;
                let Request = Arc::new(Request);
                if matches!(Item, Command::Copy | Command::Cut) {
                    let Moving = Item == Command::Cut;
                    let Marker = ((std::process::id() as u128) << 64) | NewIdentifier() as u128;
                    let Placed = !Moving && Tab.ArchiveEditable() && Clipboard::SetShellItems(&Tab.TargetPaths(), Clipboard::EffectCopy, Some(Marker));
                    if Placed || Clipboard::SetArchiveMarker(self.Window, Marker) {
                        self.Archives.Clipboard = Some((Marker, Request, Moving));
                        self.Inform(if Moving { "Cut ZIP items. Paste in this Flux window to move them." } else if Placed { "Copied archive items" } else { "Copied archive items. Paste in a filesystem folder in this Flux window." });
                    } else {
                        self.Fail("Copy failed", "The clipboard could not be opened");
                    }
                } else if let Some(Other) = self.OtherPane() {
                    if let Location::Directory(Destination) = &self.Tab(Other).Location {
                        self.CopyArchiveMembers(Owner, Request, Destination.clone());
                    } else {
                        self.Inform("Open a filesystem folder in the other pane first");
                    }
                } else {
                    self.Inform("Enable dual pane (F9) to copy into another folder");
                }
            }
            Command::Rename | Command::Cut | Command::Paste | Command::MoveToOtherPane | Command::Delete | Command::DeletePermanently | Command::NewFolder | Command::NewFile if !Tab.ArchiveEditable() => {
                self.Inform("This archive is read-only. Extract its files to make changes.");
            }
            Command::OpenWith | Command::RunAsAdministrator | Command::OpenTerminal | Command::CalculateSize | Command::Module(_) | Command::Properties => {
                self.Inform("Extract this item to a filesystem folder to use that command");
            }
            _ => return false,
        }
        true
    }

    pub fn PasteArchiveItems(&mut self, Directory: &Path) -> bool {
        let Some((Marker, Items, Moving)) = &self.Archives.Clipboard else { return false };
        if !Clipboard::MatchArchiveMarker(self.Window, *Marker, false) {
            return false;
        }
        if *Moving {
            if self.ReadOnlyArchiveDestination(Directory) {
                self.Inform("This archive is read-only");
                return true;
            }
            let Marker = *Marker;
            let Root = &Items.Root;
            let Sources = Items.Members.iter().map(|Member| Root.join(Member.replace('/', "\\"))).collect();
            if SamePath(Directory, &Root.join(Items.Directory.replace('/', "\\"))) { return true; }
            let Work = FileRequest::MoveInto { Sources, Destination: Directory.to_owned() };
            self.StartZipTransfer(Work, Root.clone());
            Clipboard::MatchArchiveMarker(self.Window, Marker, true);
            self.Archives.Clipboard = None;
        } else {
            self.CopyArchiveMembers(self.Tab(self.ActivePane).Token, Items.clone(), Directory.to_owned());
        }
        true
    }

    fn CopyArchiveMembers(&mut self, Owner: u64, Items: Arc<Extraction>, Destination: PathBuf) {
        if self.ArchiveDestination(&Destination) {
            if !Items.EditableZip || self.ReadOnlyArchiveDestination(&Destination) {
                self.Inform("Choose a filesystem folder. Only ordinary, unencrypted ZIPs support direct archive-to-archive copies.");
                return;
            }
            let Sources = Items.Members.iter().map(|Member| Items.Root.join(Member.replace('/', "\\"))).collect();
            self.StartZipTransfer(FileRequest::CopyInto { Sources, Destination }, Items.Root.clone());
        } else {
            self.ExtractInto(Owner, Items, Destination);
        }
    }

    pub(in crate::Control::Actions) fn StartZipTransfer(&mut self, Work: FileRequest, Root: PathBuf) {
        let mut Roots = self.ExpectedArchiveRoots(&Work);
        if !Roots.iter().any(|Known| SamePath(Known, &Root)) { Roots.push(Root); }
        self.StartPhysicalOperation(Work, crate::Control::Session::Undo::Purpose::Normal, None, Roots);
    }

    pub(in crate::Control::Actions) fn ExpectedArchiveRoots(&self, Work: &FileRequest) -> Vec<PathBuf> {
        let mut Roots = Vec::<PathBuf>::new();
        for Root in self.Panes.iter().flat_map(|Pane| &Pane.Tabs).filter_map(Tab::ArchiveBoundary) {
            if !Roots.iter().any(|Other| SamePath(Other, Root))
                && Work.AnyLocation(|Item, Use| crate::FileSystem::IsSameOrInside(Item, Root) && (Use == Operand::Container || !SamePath(Item, Root))) {
                Roots.push(Root.to_owned());
            }
        }
        Roots
    }

    pub fn ReadOnlyArchiveDestination(&self, Destination: &Path) -> bool {
        self.Panes.iter().flat_map(|Pane| &Pane.Tabs).any(|Tab| {
            if Tab.ArchiveEditable() {
                return false;
            }
            Tab.Archive.as_ref().map_or_else(
                || Tab.NativeArchive() && Tab.Location.DirectoryPath().is_some_and(|Shown| crate::FileSystem::IsSameOrInside(Destination, Shown)),
                |View| View.Contains(Destination),
            )
        })
    }
}
