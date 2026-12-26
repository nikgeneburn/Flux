use super::Renderer;
use crate::Application::Event;
use crate::FileSystem::Sorting::Fold;
use crate::FileSystem::{AttributeDirectory, AttributeReadOnly, AttributeSystem, Entry, Listing};
use crate::Platform::Imaging::{self, Pixels};
use crate::Platform::Shell;
use crate::Services::Workers::{EventSink, NewIdentifier, Spawn};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap;
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ThumbKey {
    Item: PathBuf,
    Size: u32,
    Modified: i64,
}

enum MediaJob {
    Icon { Item: PathBuf, Attributes: u32 },
    Thumbnail { Key: ThumbKey, Token: u64, ThumbnailOnly: bool, Refresh: bool },
}

pub enum MediaResult {
    Icon { Item: PathBuf, Index: i32 },
    Thumbnail { Key: ThumbKey, Token: u64, Image: Option<Pixels> },
}

struct Queue {
    Jobs: Mutex<(Vec<MediaJob>, bool)>,
    Signal: Condvar,
}

enum ThumbState {
    Loading(u64),
    Ready { Image: Option<ID2D1Bitmap>, Width: u32, Height: u32, Bytes: usize },
}

struct Thumb {
    Directory: bool,
    State: ThumbState,
    Used: u64,
}

impl Thumb {
    fn IsLoading(&self, Token: u64) -> bool {
        matches!(self.State, ThumbState::Loading(Current) if Current == Token)
    }

    fn Bytes(&self) -> usize {
        match self.State {
            ThumbState::Ready { Bytes, .. } => Bytes,
            _ => 0,
        }
    }
}

pub struct Media {
    Shared: Arc<Queue>,
    ExtensionIcons: HashMap<(Vec<u16>, bool), i32>,
    PathIcons: HashMap<PathBuf, i32>,
    PendingIcons: HashSet<PathBuf>,
    WantedIcons: HashSet<PathBuf>,
    Bitmaps: HashMap<(i32, u32), Option<ID2D1Bitmap>>,
    Thumbs: HashMap<ThumbKey, Thumb>,
    DirtyFolders: HashSet<PathBuf>,
    UsedBytes: usize,
    Budget: usize,
    Clock: u64,
    Generation: u64,
}

const UniqueIconExtensions: [&str; 11] = ["exe", "ico", "lnk", "url", "cur", "ani", "msc", "cpl", "scr", "appref-ms", "website"];
const QueueLimit: usize = 256;
const DirtyFolderLimit: usize = 8192;

fn Worker(Shared: Arc<Queue>, Sink: EventSink) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
    }
    loop {
        let Job = {
            let mut Guard = Shared.Jobs.lock().unwrap_or_else(|Poisoned| Poisoned.into_inner());
            loop {
                if Guard.1 {
                    unsafe { CoUninitialize() };
                    return;
                }
                if let Some(Job) = Guard.0.pop() {
                    break Job;
                }
                Guard = Shared.Signal.wait(Guard).unwrap_or_else(|Poisoned| Poisoned.into_inner());
            }
        };
        let Result = match Job {
            MediaJob::Icon { Item, Attributes } => {
                let Index = Shell::IconIndex(&Item, Attributes, false);
                MediaResult::Icon { Item, Index }
            }
            MediaJob::Thumbnail { Key, Token, ThumbnailOnly, Refresh } => {
                let Image = Imaging::Thumbnail(&Key.Item, Key.Size, ThumbnailOnly, Refresh);
                MediaResult::Thumbnail { Key, Token, Image }
            }
        };
        Sink.Send(Event::Media(Result));
    }
}

pub fn Bucket(PixelSize: u32) -> u32 {
    [32u32, 48, 64, 96, 128, 192, 256, 384, 512, 768].into_iter().find(|&Size| Size >= PixelSize).unwrap_or(1024)
}

impl Media {
    pub fn New(Sink: EventSink, BudgetMegabytes: u32) -> Media {
        let Shared = Arc::new(Queue { Jobs: Mutex::new((Vec::new(), false)), Signal: Condvar::new() });
        let WorkerShared = Shared.clone();
        let _ = Spawn("Media", move || Worker(WorkerShared, Sink));
        Media {
            Shared,
            ExtensionIcons: HashMap::new(),
            PathIcons: HashMap::new(),
            PendingIcons: HashSet::new(),
            WantedIcons: HashSet::new(),
            Bitmaps: HashMap::new(),
            Thumbs: HashMap::new(),
            DirtyFolders: HashSet::new(),
            UsedBytes: 0,
            Budget: BudgetMegabytes as usize * 1024 * 1024,
            Clock: 0,
            Generation: 0,
        }
    }

    pub fn SetBudget(&mut self, BudgetMegabytes: u32) {
        self.Budget = BudgetMegabytes as usize * 1024 * 1024;
        self.Trim();
    }

    fn Submit(&mut self, Job: MediaJob) {
        let mut Guard = self.Shared.Jobs.lock().unwrap_or_else(|Poisoned| Poisoned.into_inner());
        Guard.0.push(Job);
        let Dropped: Vec<MediaJob> = if Guard.0.len() > QueueLimit {
            let Excess = Guard.0.len() - QueueLimit;
            Guard.0.drain(..Excess).collect()
        } else {
            Vec::new()
        };
        drop(Guard);
        self.Shared.Signal.notify_one();
        for Job in Dropped {
            match Job {
                MediaJob::Icon { Item, .. } => {
                    self.PendingIcons.remove(&Item);
                }
                MediaJob::Thumbnail { Key, Token, .. } => {
                    if self.Thumbs.get(&Key).is_some_and(|Entry| Entry.IsLoading(Token)) {
                        self.Thumbs.remove(&Key);
                    }
                }
            }
        }
    }

    pub fn BeginFrame(&mut self, Draw: &Renderer) {
        if Draw.Generation != self.Generation {
            self.Generation = Draw.Generation;
            self.Bitmaps.clear();
            self.Thumbs.clear();
            self.UsedBytes = 0;
        }
        self.Clock += 1;
    }

    pub fn EndFrame(&mut self) {
        let mut Guard = self.Shared.Jobs.lock().unwrap_or_else(|Poisoned| Poisoned.into_inner());
        Guard.0.retain(|Job| match Job {
            MediaJob::Icon { Item, .. } => {
                let Keep = self.WantedIcons.contains(Item);
                if !Keep {
                    self.PendingIcons.remove(Item);
                }
                Keep
            }
            MediaJob::Thumbnail { Key, Token, .. } => {
                let Some(Entry) = self.Thumbs.get(Key) else { return false };
                if !Entry.IsLoading(*Token) {
                    return false;
                }
                if Entry.Used != self.Clock {
                    self.Thumbs.remove(Key);
                    return false;
                }
                true
            }
        });
        drop(Guard);
        self.WantedIcons.clear();
        self.Trim();
    }

    fn NeedsPerFileIcon(Data: &Listing, Index: u32) -> bool {
        if Data.Archive.is_some() {
            return false;
        }
        let Item = &Data.Entries[Index as usize];
        if Data.Root.is_none() && Data.Drives.len() == Data.Entries.len() && !Data.Drives.is_empty() {
            return true;
        }
        if Item.Attributes & AttributeDirectory != 0 {
            return Item.Attributes & (AttributeReadOnly | AttributeSystem) != 0;
        }
        let Extension = Data.Extension(Index);
        UniqueIconExtensions.iter().any(|Candidate| Candidate.len() == Extension.len() && Candidate.bytes().zip(Extension).all(|(A, &B)| A as u16 == Fold(B)))
    }

    pub fn IconIndex(&mut self, Data: &mut Listing, Index: u32) -> i32 {
        let Cached = Data.Entries[Index as usize].Icon;
        if Cached >= 0 {
            return Cached;
        }
        let IsDirectory = Data.IsDirectory(Index);
        if Self::NeedsPerFileIcon(Data, Index) {
            let Item = Data.FullPath(Index);
            if let Some(&Known) = self.PathIcons.get(&Item) {
                Data.Entries[Index as usize].Icon = Known;
                return Known;
            }
            if self.PendingIcons.insert(Item.clone()) {
                self.Submit(MediaJob::Icon { Item: Item.clone(), Attributes: Data.Entries[Index as usize].Attributes });
            }
            self.WantedIcons.insert(Item);
        }
        let Key: Vec<u16> = Data.Extension(Index).iter().map(|&Unit| Fold(Unit)).collect();
        let Resolved = *self.ExtensionIcons.entry((Key, IsDirectory)).or_insert_with_key(|(Extension, Directory)| Shell::ExtensionIconIndex(Extension, *Directory));
        if !Self::NeedsPerFileIcon(Data, Index) {
            Data.Entries[Index as usize].Icon = Resolved;
        }
        Resolved
    }

    pub fn IconBitmap(&mut self, Draw: &Renderer, Index: i32, PixelSize: u32) -> Option<ID2D1Bitmap> {
        if Index < 0 {
            return None;
        }
        let Size = match PixelSize {
            0..=16 => 16,
            17..=32 => 32,
            33..=48 => 48,
            _ => 256,
        };
        self.Bitmaps
            .entry((Index, Size))
            .or_insert_with(|| Imaging::SystemIcon(Index, Size).and_then(|Image| Draw.CreateBitmap(Image.Width, Image.Height, &Image.Data)))
            .clone()
    }

    pub fn Thumbnail(&mut self, Item: PathBuf, Data: &Entry, PixelSize: u32, ThumbnailOnly: bool) -> Option<(ID2D1Bitmap, u32, u32)> {
        let Key = ThumbKey { Item, Size: Bucket(PixelSize), Modified: Data.Modified };
        if let Some(Entry) = self.Thumbs.get_mut(&Key) {
            Entry.Used = self.Clock;
            return match &Entry.State {
                ThumbState::Ready { Image, Width, Height, .. } => Image.clone().map(|Image| (Image, *Width, *Height)),
                ThumbState::Loading(_) => None,
            };
        }
        let Directory = Data.Attributes & AttributeDirectory != 0;
        let Refresh = Directory && self.DirtyFolders.contains(&Key.Item);
        let Token = NewIdentifier();
        self.Thumbs.insert(Key.clone(), Thumb { Directory, State: ThumbState::Loading(Token), Used: self.Clock });
        self.Submit(MediaJob::Thumbnail { Key, Token, ThumbnailOnly, Refresh });
        None
    }

    pub fn Accept(&mut self, Result: MediaResult, Draw: &Renderer) {
        match Result {
            MediaResult::Icon { Item, Index } => {
                self.PendingIcons.remove(&Item);
                if self.PathIcons.len() > 8192 {
                    self.PathIcons.clear();
                }
                self.PathIcons.insert(Item, Index);
            }
            MediaResult::Thumbnail { Key, Token, Image } => {
                let Some(Entry) = self.Thumbs.get_mut(&Key) else { return };
                if !Entry.IsLoading(Token) {
                    return;
                }
                if Entry.Directory {
                    self.DirtyFolders.remove(&Key.Item);
                }
                let (Bitmap, Width, Height, Bytes) = match Image {
                    Some(Image) => {
                        let Bytes = Image.Data.len();
                        (Draw.CreateBitmap(Image.Width, Image.Height, &Image.Data), Image.Width, Image.Height, Bytes)
                    }
                    None => (None, 0, 0, 0),
                };
                self.UsedBytes += Bytes;
                Entry.State = ThumbState::Ready { Image: Bitmap, Width, Height, Bytes };
                self.Trim();
            }
        }
    }

    fn Trim(&mut self) {
        if self.UsedBytes <= self.Budget && self.Thumbs.len() <= 20000 {
            return;
        }
        let mut Ages: Vec<(u64, ThumbKey)> = self.Thumbs.iter().map(|(Key, Entry)| (Entry.Used, Key.clone())).collect();
        Ages.sort_unstable_by_key(|(Used, _)| *Used);
        for (_, Key) in Ages {
            if self.UsedBytes <= self.Budget * 3 / 4 && self.Thumbs.len() <= 15000 {
                break;
            }
            if let Some(Removed) = self.Thumbs.remove(&Key) {
                self.UsedBytes -= Removed.Bytes();
            }
        }
    }

    fn Forget(&mut self, Changed: impl Fn(&Path) -> bool) {
        self.Thumbs.retain(|Key, Entry| {
            if !Changed(&Key.Item) {
                return true;
            }
            if Entry.Directory {
                Self::MarkDirty(&mut self.DirtyFolders, &Key.Item);
            }
            self.UsedBytes -= Entry.Bytes();
            false
        });
        self.PathIcons.retain(|Item, _| !Changed(Item));
    }

    fn MarkDirty(Folders: &mut HashSet<PathBuf>, Item: &Path) {
        if Folders.contains(Item) {
            return;
        }
        if Folders.len() >= DirtyFolderLimit {
            Folders.clear();
        }
        Folders.insert(Item.to_path_buf());
    }

    pub fn FoldersChanged(&mut self, Folders: HashSet<&Path>) {
        if Folders.is_empty() {
            return;
        }
        self.Forget(|Item| Folders.contains(Item));
        for Folder in Folders {
            Self::MarkDirty(&mut self.DirtyFolders, Folder);
        }
    }

    pub fn DirectoryChanged(&mut self, Directory: &Path, Changed: &HashSet<PathBuf>) {
        self.Forget(|Item| Item == Directory || Changed.contains(Item));
        Self::MarkDirty(&mut self.DirtyFolders, Directory);
    }

    pub fn RefreshDirectory(&mut self, Directory: &Path) {
        self.Forget(|Item| Item == Directory || Item.parent() == Some(Directory));
        Self::MarkDirty(&mut self.DirtyFolders, Directory);
    }

    pub fn CacheBytes(&self) -> usize {
        self.UsedBytes
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        if let Ok(mut Guard) = self.Shared.Jobs.lock() {
            Guard.0.clear();
            Guard.1 = true;
        }
        self.Shared.Signal.notify_all();
    }
}
