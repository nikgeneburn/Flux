mod Lifecycle;
pub mod Undo;

use crate::FileSystem::{Location, SamePath};
use crate::Platform::Placement;
use crate::Services::Config::Ini;
use std::path::{Path, PathBuf};

pub const RecentLimit: usize = 24;

pub struct Session {
    pub Favorites: Vec<PathBuf>,
    pub Recent: Vec<PathBuf>,
    pub Tabs: [Vec<Location>; 2],
    pub ActiveTabs: [usize; 2],
    pub ActivePane: usize,
    pub DualPane: Option<bool>,
    pub Window: Option<Placement>,
    SavedTabs: [Vec<String>; 2],
    SavedFavorites: Vec<String>,
}

fn LocationText(Item: &Location) -> Option<String> {
    match Item {
        Location::Computer => Some("::Computer".to_string()),
        Location::Directory(Path) => Some(Path.to_string_lossy().into_owned()),
        Location::Search { Root, .. } => Some(Root.to_string_lossy().into_owned()),
        Location::Results { .. } => None,
    }
}

fn ParseLocation(Text: &str) -> Option<Location> {
    if Text == "::Computer" {
        return Some(Location::Computer);
    }
    if Text.is_empty() {
        return None;
    }
    Some(Location::Directory(PathBuf::from(Text)))
}

fn SharedList(Disk: Option<&Ini>, Section: &str, Prefix: &str, Previous: &[String], Local: &[String]) -> Vec<String> {
    let Some(Disk) = Disk else { return Local.to_vec() };
    let Other: Vec<String> = Disk.Section(Section).unwrap_or_default().iter().filter(|(Key, _)| Key.starts_with(Prefix)).map(|(_, Value)| Value.clone()).collect();
    if Local == Previous {
        return Other;
    }
    let mut Values = Vec::new();
    for Value in Local {
        if (!Previous.contains(Value) || Other.contains(Value)) && !Values.contains(Value) {
            Values.push(Value.clone());
        }
    }
    for Value in Other {
        if !Previous.contains(&Value) && !Values.contains(&Value) {
            Values.push(Value);
        }
    }
    Values
}

impl Session {
    pub fn Load(Item: &Path) -> Session {
        Self::FromIni(Ini::Load(Item))
    }

    pub fn LoadSaved(Item: &Path) -> std::io::Result<Session> {
        let Text = std::fs::read_to_string(Item)?;
        let Data = Ini::Parse(&Text);
        if Data.Get("Window", "ActivePane").is_none() || Data.Get("Pane0", "Active").is_none() || Data.Get("Pane1", "Active").is_none() {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "The saved session was incomplete."));
        }
        Ok(Self::FromIni(Some(Data)))
    }

    fn FromIni(Data: Option<Ini>) -> Session {
        let Fresh = Data.is_none();
        let Data = Data.unwrap_or_default();
        let List = |Section: &str| -> Vec<PathBuf> {
            Data.Section(Section).unwrap_or(&[]).iter().filter(|(_, Value)| !Value.is_empty()).map(|(_, Value)| PathBuf::from(Value)).collect()
        };
        let mut Favorites = List("Favorites");
        if Fresh {
            Favorites = crate::Platform::Shell::KnownFolders().into_iter().filter(|(Name, _)| Name != "Music" && Name != "Videos").map(|(_, Path)| Path).collect();
        }
        let mut Recent: Vec<_> = List("Recent").into_iter().take(RecentLimit).collect();
        let mut Tabs = [0usize, 1].map(|Pane| {
            Data.Section(&format!("Pane{Pane}")).unwrap_or(&[]).iter().filter(|(Key, _)| Key.starts_with("Tab")).filter_map(|(_, Value)| ParseLocation(Value)).collect::<Vec<_>>()
        });
        let mut ActiveTabs: [usize; 2] = [0usize, 1].map(|Pane| Data.Get(&format!("Pane{Pane}"), "Active").and_then(|Value| Value.parse().ok()).unwrap_or(0));
        if crate::Platform::Integration::Elevated() {
            for Pane in 0..2 {
                let Active = Tabs[Pane].get(ActiveTabs[Pane]).cloned();
                Tabs[Pane].retain(|Tab| matches!(Tab, Location::Computer) || Tab.DirectoryPath().is_some_and(crate::Platform::Integration::LocalFolder));
                ActiveTabs[Pane] = Tabs[Pane].iter().position(|Tab| Some(Tab) == Active.as_ref()).unwrap_or(0);
            }
            Favorites.retain(|Path| crate::Platform::Integration::LocalFolder(Path));
            Recent.retain(|Path| crate::Platform::Integration::LocalFolder(Path));
        }
        let ActivePane = Data.Get("Window", "ActivePane").and_then(|Value| Value.parse().ok()).unwrap_or(0usize).min(1);
        let DualPane = Data.Get("Window", "DualPane").map(|_| Data.Bool("Window", "DualPane", false));
        let Number = |Key: &str| Data.Get("Window", Key).and_then(|Value| Value.parse::<i32>().ok());
        let Window = match (Number("Left"), Number("Top"), Number("Width"), Number("Height")) {
            (Some(Left), Some(Top), Some(Width), Some(Height)) => Some(Placement { Left, Top, Width, Height, Maximized: Data.Bool("Window", "Maximized", false) }),
            _ => None,
        };
        let SavedTabs = Tabs.each_ref().map(|Pane| Pane.iter().filter_map(LocationText).collect());
        let SavedFavorites = Favorites.iter().map(|Path| Path.to_string_lossy().into_owned()).collect();
        Session { Favorites, Recent, Tabs, ActiveTabs, ActivePane, DualPane, Window, SavedTabs, SavedFavorites }
    }

    pub fn Save(&mut self, Item: &Path) -> std::io::Result<()> {
        let _Guard = crate::Platform::Integration::Lock(Item, "Session")?;
        let Disk = match std::fs::read_to_string(Item) {
            Ok(Text) => Some(Ini::Parse(&Text)),
            Err(Error) if Error.kind() == std::io::ErrorKind::NotFound => None,
            Err(Error) => return Err(Error),
        };
        let LocalFavorites: Vec<_> = self.Favorites.iter().map(|Path| Path.to_string_lossy().into_owned()).collect();
        let LocalTabs = self.Tabs.each_ref().map(|Tabs| Tabs.iter().filter_map(LocationText).collect::<Vec<_>>());
        let mut Data = Ini::default();
        for (Index, Favorite) in SharedList(Disk.as_ref(), "Favorites", "Item", &self.SavedFavorites, &LocalFavorites).iter().enumerate() {
            Data.Push("Favorites", &format!("Item{Index}"), Favorite);
        }
        for (Index, Recent) in self.Recent.iter().enumerate() {
            Data.Push("Recent", &format!("Item{Index}"), &Recent.to_string_lossy());
        }
        for Pane in 0..2 {
            let Section = format!("Pane{Pane}");
            let Tabs = SharedList(Disk.as_ref(), &Section, "Tab", &self.SavedTabs[Pane], &LocalTabs[Pane]);
            let Focus = self.Tabs[Pane].get(self.ActiveTabs[Pane]).and_then(LocationText);
            let Active = Tabs.iter().position(|Tab| Some(Tab) == Focus.as_ref()).unwrap_or(0);
            Data.Set(&Section, "Active", &Active.to_string());
            for (Index, Tab) in Tabs.iter().enumerate() {
                Data.Push(&Section, &format!("Tab{Index}"), Tab);
            }
        }
        Data.Set("Window", "ActivePane", &self.ActivePane.to_string());
        if let Some(DualPane) = self.DualPane {
            Data.Set("Window", "DualPane", if DualPane { "true" } else { "false" });
        }
        if let Some(Place) = &self.Window {
            Data.Set("Window", "Left", &Place.Left.to_string());
            Data.Set("Window", "Top", &Place.Top.to_string());
            Data.Set("Window", "Width", &Place.Width.to_string());
            Data.Set("Window", "Height", &Place.Height.to_string());
            Data.Set("Window", "Maximized", if Place.Maximized { "true" } else { "false" });
        }
        Data.Save(Item)?;
        self.SavedTabs = LocalTabs;
        self.SavedFavorites = LocalFavorites;
        Ok(())
    }

    pub fn AddRecent(&mut self, Item: &Path) {
        self.Recent.retain(|Existing| !SamePath(Existing, Item));
        self.Recent.insert(0, Item.to_path_buf());
        self.Recent.truncate(RecentLimit);
    }

    pub fn IsFavorite(&self, Item: &Path) -> bool {
        self.Favorites.iter().any(|Existing| SamePath(Existing, Item))
    }

    pub fn Pin(&mut self, Item: &Path) -> bool {
        if self.IsFavorite(Item) {
            return false;
        }
        self.Favorites.push(Item.to_path_buf());
        true
    }

    pub fn Unpin(&mut self, Item: &Path) -> bool {
        let Before = self.Favorites.len();
        self.Favorites.retain(|Existing| !SamePath(Existing, Item));
        Before != self.Favorites.len()
    }

    pub fn MoveFavorite(&mut self, From: usize, To: usize) {
        if From < self.Favorites.len() && To < self.Favorites.len() && From != To {
            let Item = self.Favorites.remove(From);
            self.Favorites.insert(To, Item);
        }
    }
}

#[cfg(test)]
mod Tests {
    use super::*;
    use std::fs;

    #[test]
    fn SeparateWindowsKeepChangedTabsAndFavorites() {
        let Key = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap().to_u128();
        let Root = std::env::temp_dir().join(format!("Flux-Session-{Key:032x}"));
        fs::create_dir(&Root).unwrap();
        struct Temporary(PathBuf);
        impl Drop for Temporary {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let _Cleanup = Temporary(Root.clone());
        let File = Root.join("Session.ini");
        let One = Root.join("One");
        let Two = Root.join("Two");
        fs::create_dir(&One).unwrap();
        fs::create_dir(&Two).unwrap();
        fs::write(&File, "[Pane0]\nTab0=::Computer\n").unwrap();
        let mut First = Session::Load(&File);
        let mut Other = Session::Load(&File);
        First.Tabs[0].push(Location::Directory(One.clone()));
        First.Pin(&One);
        First.Save(&File).unwrap();
        Other.Tabs[0].push(Location::Directory(Two.clone()));
        Other.Pin(&Two);
        Other.Save(&File).unwrap();
        let Shared = Session::LoadSaved(&File).unwrap();
        for Folder in [&One, &Two] {
            assert!(Shared.IsFavorite(Folder));
            assert!(Shared.Tabs[0].contains(&Location::Directory(Folder.clone())));
        }
        First.Tabs[0].retain(|Tab| Tab != &Location::Computer);
        First.Unpin(&One);
        First.Save(&File).unwrap();
        Other.Save(&File).unwrap();
        let Shared = Session::LoadSaved(&File).unwrap();
        assert!(!Shared.Tabs[0].contains(&Location::Computer));
        assert!(!Shared.IsFavorite(&One));
        assert!(Shared.IsFavorite(&Two));
    }
}
