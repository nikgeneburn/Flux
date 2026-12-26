mod Jobs;

use crate::Application::{App, Event};
use crate::Control::Panes::{LoadState, Tab};
use crate::FileSystem::Operations::Archives::{self, Error, Format, Snapshot};
use crate::FileSystem::Sorting::{self, SortSpec};
use crate::FileSystem::{ArchiveRoot, AttributeDirectory, IsSameOrInside, Listing, Location, RawEntry};
use crate::Interface::Overlays::{Prompt, PromptPurpose};
use crate::Services::Workers::{CancelToken, EventSink};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub use Jobs::{ArchiveState, Extraction};

struct Secret(String);

impl Drop for Secret {
    fn drop(&mut self) {
        for Byte in unsafe { self.0.as_mut_vec() } {
            unsafe { std::ptr::write_volatile(Byte, 0) };
        }
    }
}

#[derive(Clone)]
pub struct ArchiveView {
    Root: PathBuf,
    Index: Option<Arc<Snapshot>>,
    Key: Option<Arc<Secret>>,
    Challenge: Option<bool>,
    Progress: (u64, u64),
}

impl ArchiveView {
    fn New(Root: PathBuf) -> Self {
        Self { Root, Index: None, Key: None, Challenge: None, Progress: (0, 0) }
    }

    pub fn Contains(&self, Target: &Path) -> bool {
        IsSameOrInside(Target, &self.Root)
    }

    pub fn HasMember(&self, Target: &Path) -> bool {
        self.Index.as_ref().is_some_and(|Index| Relative(&self.Root, Target).is_some_and(|Path| Index.Find(&Path).is_some()))
    }

    pub fn ForListing(&self) -> Self {
        Self { Root: self.Root.clone(), Index: self.Index.clone(), Key: if self.Index.is_none() { self.Key.clone() } else { None }, Challenge: None, Progress: (0, 0) }
    }

    pub fn Folders(&self, Target: &Path) -> Option<FolderQuery> {
        Some(FolderQuery { Index: self.Index.clone(), Member: Relative(&self.Root, Target)? })
    }
}

pub struct FolderQuery {
    Index: Option<Arc<Snapshot>>,
    Member: String,
}

impl FolderQuery {
    pub fn Names(self, Limit: usize) -> Vec<OsString> {
        let Some(Index) = self.Index else { return Vec::new() };
        Index.Children(&self.Member).filter(|Child| Child.Directory).take(Limit).map(|Child| OsString::from(Leaf(&Child.Path))).collect()
    }
}

impl Tab {
    pub fn CanOpenZipDocument(&self, Index: u32) -> bool {
        self.ArchiveEditable() && !crate::Platform::Integration::Elevated() && !self.Listing.IsDirectory(Index)
            && crate::Platform::Shell::ZipDocumentType(&self.Listing.FullPath(Index))
    }

    pub fn NativeArchive(&self) -> bool {
        self.Archive.is_some() || (self.State == LoadState::Loading && self.ArchiveCandidate)
    }

    pub fn ArchiveBoundary(&self) -> Option<&Path> {
        if let Some(View) = &self.Archive {
            return Some(&View.Root);
        }
        if self.NativeArchive() { CandidateRoot(self.Location.DirectoryPath()?) } else { None }
    }

    pub fn SessionLocation(&self) -> std::borrow::Cow<'_, Location> {
        if let Some(Root) = self.ArchiveBoundary() {
            if self.Archive.as_ref().and_then(|View| View.Index.as_ref()).is_none_or(|Index| Index.Encrypted) {
                return std::borrow::Cow::Owned(Location::Directory(Root.to_owned()));
            }
        }
        std::borrow::Cow::Borrowed(&self.Location)
    }

    pub fn ArchiveEditable(&self) -> bool {
        self.Archive.as_ref().is_some_and(|View| {
            self.State == LoadState::Ready && Archives::Detect(&View.Root) == Some(Format::Zip) && View.Index.as_ref().is_some_and(|Index| !Index.Encrypted)
        })
    }

    pub fn InvalidateArchive(&mut self) {
        if let Some(View) = &mut self.Archive {
            View.Index = None;
            View.Key = None;
            View.Challenge = None;
        }
    }

    pub fn CanBrowse(&self, Index: u32) -> bool {
        self.Listing.IsDirectory(Index) || Archives::Detect(&self.Listing.FullPath(Index)).is_some()
    }
}

pub fn CandidateRoot(Target: &Path) -> Option<&Path> {
    Target.ancestors().filter(|Part| Archives::Detect(Part).is_some()).last()
}

fn Relative(Root: &Path, Target: &Path) -> Option<String> {
    if !IsSameOrInside(Target, Root) {
        return None;
    }
    let mut Text = String::new();
    for Part in Target.components().skip(Root.components().count()) {
        let Component::Normal(Name) = Part else { return None };
        if !Text.is_empty() {
            Text.push('/');
        }
        Text.push_str(Name.to_str()?);
    }
    Some(Text)
}

fn Leaf(Member: &str) -> &str {
    Member.rsplit('/').next().unwrap_or(Member)
}

pub enum ArchiveEvent {
    Opening { Token: u64, Root: PathBuf },
    Listed { Token: u64, Result: Result<(Listing, Vec<u32>, Arc<Snapshot>), Error>, Elapsed: Duration },
    Progress { Token: u64, Done: u64, Total: u64 },
    Finished { Token: u64, Result: Result<(), Error> },
}

fn Reporter(Token: u64, Sink: &EventSink) -> impl Fn(u64, u64) + Sync + '_ {
    let Last = Mutex::new(None::<Instant>);
    move |Done, Total| {
        let mut Sent = Last.lock().unwrap_or_else(|Error| Error.into_inner());
        let Now = Instant::now();
        if Sent.is_none_or(|Last| Now.duration_since(Last) >= Duration::from_millis(120)) {
            *Sent = Some(Now);
            Sink.Send(Event::Archive(ArchiveEvent::Progress { Token, Done, Total }));
        }
    }
}

pub fn Browse(Directory: &Path, Cached: Option<ArchiveView>, Token: u64, Cancel: &CancelToken, Sort: SortSpec, Sink: &EventSink) -> bool {
    let Started = Instant::now();
    let View = match Cached {
        Some(View) if View.Contains(Directory) => View,
        _ => {
            let Some(Root) = ArchiveRoot(Directory).filter(|Path| Archives::Detect(Path).is_some()) else { return false };
            ArchiveView::New(Root)
        }
    };
    Sink.Send(Event::Archive(ArchiveEvent::Opening { Token, Root: View.Root.clone() }));
    let Result = (|| {
        let Index = match View.Index {
            Some(Index) => Index,
            None => Arc::new(Archives::List(&View.Root, View.Key.as_ref().map(|Key| Key.0.as_str()), Cancel.Flag(), &Reporter(Token, Sink))?),
        };
        let Folder = Relative(&View.Root, Directory).ok_or_else(|| Error::Message("Invalid archive folder".into()))?;
        let Parent = Index.Find(&Folder).filter(|Item| Item.Directory).ok_or_else(|| Error::Message("That folder is not in this archive. To open a file, extract it first.".into()))?;
        let mut Data = Listing::New(Some(Directory.to_owned()));
        Data.Archive = Some(View.Root);
        let mut Name = Vec::new();
        for Item in Index.Children(&Parent.Path) {
            if Cancel.IsCancelled() {
                return Err(Error::Cancelled);
            }
            Name.clear();
            Name.extend(Leaf(&Item.Path).encode_utf16());
            Data.Push(&[], &RawEntry { Name: &Name, Attributes: if Item.Directory { AttributeDirectory } else { 0x80 }, Size: Item.Size, Modified: Item.Modified as i64, Created: 0 });
        }
        let mut Order = Sorting::LiveIndices(&Data);
        Sorting::SortOrder(&Data, &mut Order, Sort);
        if Cancel.IsCancelled() {
            return Err(Error::Cancelled);
        }
        Ok((Data, Order, Index))
    })();
    Sink.Send(Event::Archive(ArchiveEvent::Listed { Token, Result, Elapsed: Started.elapsed() }));
    true
}

impl App {
    pub fn OnArchiveEvent(&mut self, Update: ArchiveEvent) {
        match Update {
            ArchiveEvent::Opening { Token, Root } => {
                let Some((Pane, Index)) = self.FindToken(Token) else { return };
                let View = self.Panes[Pane].Tabs[Index].Archive.get_or_insert_with(|| ArchiveView::New(Root));
                View.Challenge = None;
                View.Progress = (0, 0);
            }
            ArchiveEvent::Progress { Token, Done, Total } => {
                if let Some((Pane, Index)) = self.FindToken(Token) {
                    if let Some(View) = &mut self.Panes[Pane].Tabs[Index].Archive {
                        View.Progress = (Done, Total);
                    }
                } else {
                    self.Archives.Progress(Token, Done, Total);
                }
            }
            ArchiveEvent::Listed { Token, Result, Elapsed } => {
                let Some((Pane, Index)) = self.FindToken(Token) else { return };
                let Tab = &mut self.Panes[Pane].Tabs[Index];
                let Some(View) = &mut Tab.Archive else { return };
                let Result = if Tab.Cancel.as_ref().is_some_and(CancelToken::IsCancelled) { Err(Error::Cancelled) } else { Result };
                match Result {
                    Ok((Data, Order, Snapshot)) => {
                        View.Index = Some(Snapshot);
                        let Editable = Archives::Detect(&View.Root) == Some(Format::Zip) && View.Index.as_ref().is_some_and(|Index| !Index.Encrypted);
                        Tab.Status = Some(if Editable { "ZIP archive" } else { "Read-only archive" }.into());
                        self.OnListingLoaded(Token, Ok((Data, Order)), Elapsed);
                    }
                    Err(Error::NeedPassword) => {
                        View.Challenge = Some(View.Key.take().is_some());
                        Tab.State = LoadState::Failed("Password required. Refresh to unlock this archive.".into());
                        Tab.Cancel = None;
                        self.NextArchivePassword();
                    }
                    Err(Error::Cancelled) => {
                        Tab.State = LoadState::Failed("Archive loading cancelled. Refresh to try again.".into());
                        Tab.Cancel = None;
                    }
                    Err(Error::Message(Message)) => {
                        View.Key = None;
                        Tab.State = LoadState::Failed(Message);
                        Tab.Cancel = None;
                    }
                }
            }
            ArchiveEvent::Finished { Token, Result } => self.FinishArchiveJob(Token, Result),
        }
    }

    pub fn NextArchivePassword(&mut self) {
        if self.Overlay.is_some() || self.Archives.Closing {
            return;
        }
        let Tab = self.Tab(self.ActivePane);
        let Prompt = self.Archives.Challenge(Tab.Token).or_else(|| {
            let View = Tab.Archive.as_ref()?;
            Some((Tab.Token, View.Challenge?, View.Root.as_path()))
        });
        if let Some((Identifier, Rejected, Root)) = Prompt {
            let Reason = if Rejected { "The password was not accepted. Try again or cancel." } else { "Enter the archive password to continue." };
            let Name = crate::FileSystem::LeafName(Root);
            self.ShowPrompt(Prompt::New("Archive password", &format!("{Name}\n\n{Reason}"), &["Unlock", "Cancel"], PromptPurpose::ArchivePassword(Identifier)).WithPassword());
        }
    }

    pub fn AnswerArchivePassword(&mut self, Token: u64, Password: Option<String>) {
        let Key = Password.filter(|Text| !Text.is_empty()).map(|Text| Arc::new(Secret(Text)));
        if let Some((Pane, Index)) = self.FindToken(Token) {
            let Tab = &mut self.Panes[Pane].Tabs[Index];
            let Some(View) = &mut Tab.Archive else { return };
            if View.Challenge.take().is_none() {
                return;
            }
            View.Key = Key;
            if View.Key.is_some() {
                self.LoadTab(Pane, Index);
            } else {
                Tab.State = LoadState::Failed("Archive remains locked. Refresh to enter a password.".into());
            }
        } else {
            self.AnswerArchiveJob(Token, Key);
        }
    }

    pub fn ArchiveProgress(&self) -> Option<(u64, String, u64, u64)> {
        if let Some(Job) = self.Archives.Running() {
            return Some(Job);
        }
        let Tab = self.Tab(self.ActivePane);
        let View = Tab.Archive.as_ref().filter(|_| Tab.State == LoadState::Loading)?;
        Some((Tab.Token, "Reading archive".into(), View.Progress.0, View.Progress.1))
    }

    pub fn CancelArchive(&mut self, Token: u64) {
        if let Some((Pane, Index)) = self.FindToken(Token) {
            if let Some(Cancel) = &self.Panes[Pane].Tabs[Index].Cancel {
                Cancel.Cancel();
            }
        } else {
            self.CancelArchiveJob(Token);
        }
    }

    pub fn RetainArchive(&mut self, Pane: usize, Index: usize, Target: &Location) {
        let Tab = &mut self.Panes[Pane].Tabs[Index];
        if Tab.Archive.as_ref().is_some_and(|View| !matches!(Target, Location::Directory(Path) if View.Contains(Path))) {
            Tab.Archive = None;
        }
    }
}

#[cfg(test)]
mod Tests {
    use super::*;

    #[test]
    fn MemberPathsCannotEscapeOrMatchAnArchiveWithTheSamePrefix() {
        let Root = Path::new(r"C:\Data\Things.7z");
        assert_eq!(Relative(Root, Path::new(r"c:\DATA\Things.7z\docs\old")), Some("docs/old".into()));
        assert_eq!(Relative(Root, Path::new(r"C:\Data\Things.7z.bak\old")), None);
        assert_eq!(Relative(Root, Path::new(r"C:\Data\Things.7z\..\old")), None);
    }
}
