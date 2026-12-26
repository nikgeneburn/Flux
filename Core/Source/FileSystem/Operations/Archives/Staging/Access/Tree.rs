use super::Access;
use super::super::{Catalog, Guard, Identity, Invalid, Leaf, RemoveHeld};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Storage::FileSystem::{DELETE, FILE_READ_DATA, WRITE_DAC};

pub(in super::super) struct Original {
    Id: (u32, u32, u32),
    Directory: bool,
    Children: Vec<(OsString, Original)>,
}

fn Check(Cancel: &AtomicBool) -> io::Result<()> {
    if Cancel.load(Ordering::Relaxed) { Err(io::Error::new(io::ErrorKind::Interrupted, "Permission preparation cancelled.")) } else { Ok(()) }
}

impl Original {
    pub fn Capture(Path: &Path, File: &File, Folder: bool, Depth: usize, Used: &mut (usize, usize), Cancel: &AtomicBool) -> io::Result<Self> {
        Check(Cancel)?;
        Used.0 += 1;
        if Depth >= Catalog::MaxDepth || Used.0 > Catalog::MaxItems || Used.1 > Catalog::MaxNameBytes {
            return Err(Invalid("The staged tree exceeds the supported archive index size."));
        }
        let (Id, Links) = Identity(File)?;
        if Id.1 == 0 && Id.2 == 0 || !Folder && Links != 1 { return Err(Invalid("The staged item has no reliable file identity or has additional hard links.")); }
        let mut Children = Vec::new();
        if Folder {
            for Entry in std::fs::read_dir(Path)? {
                let Name = Entry?.file_name();
                Leaf(&Name)?;
                Used.1 = Used.1.saturating_add(Name.len());
                let Path = Path.join(&Name);
                let (Member, Details) = Guard(&Path, FILE_READ_DATA.0)?;
                if !Details.is_dir() && !Details.is_file() { return Err(Invalid("The staged item is not a file or folder.")); }
                Children.push((Name, Self::Capture(&Path, &Member, Details.is_dir(), Depth + 1, Used, Cancel)?));
            }
        }
        Ok(Self { Id, Directory: Folder, Children })
    }

    pub fn Matches(&self, File: &File, Folder: bool) -> io::Result<()> {
        let (Id, Links) = Identity(File)?;
        if Folder != self.Directory || Id != self.Id || !Folder && Links != 1 { return Err(Invalid("A staged entry changed identity or link count.")); }
        Ok(())
    }

    pub fn ApplyBelow(&self, Access: &mut Access, Path: &Path, Depth: usize, Cancel: &AtomicBool) -> io::Result<()> {
        for (Name, Child) in &self.Children {
            Check(Cancel)?;
            let Path = Path.join(Name);
            let (File, Details) = Guard(&Path, WRITE_DAC.0 | FILE_READ_DATA.0)?;
            Child.Matches(&File, Details.is_dir())?;
            Child.ApplyBelow(Access, &Path, Depth + 1, Cancel)?;
            Access.Apply(&File, Child.Directory, Depth + 1)?;
        }
        Ok(())
    }

    pub fn Remove(&self, Path: &Path) -> io::Result<()> {
        let (File, Details) = match Guard(Path, DELETE.0 | FILE_READ_DATA.0) {
            Err(Problem) if Problem.kind() == io::ErrorKind::NotFound => return Ok(()),
            Other => Other?,
        };
        self.Matches(&File, Details.is_dir())?;
        for (Name, Child) in &self.Children { Child.Remove(&Path.join(Name))?; }
        RemoveHeld(&File)
    }
}

#[cfg(test)]
mod Tests {
    use super::*;

    #[test]
    fn RollbackNeverRemovesUnrecordedOrReplacedEntries() {
        let Root = std::env::temp_dir().join(format!("Flux-ACL-{:032x}", super::super::super::Nonce().unwrap()));
        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture { fn drop(&mut self) { std::fs::remove_dir_all(&self.0).unwrap(); } }
        std::fs::create_dir(&Root).unwrap();
        let _Cleanup = Fixture(Root.clone());
        let Tree = Root.join("tree");
        std::fs::create_dir(&Tree).unwrap();
        let Name = Tree.join("owned");
        std::fs::write(&Name, b"owned").unwrap();
        let (Held, _) = Guard(&Tree, FILE_READ_DATA.0).unwrap();
        let Record = Original::Capture(&Tree, &Held, true, 0, &mut (0, 0), &AtomicBool::new(false)).unwrap();
        drop(Held);
        std::fs::rename(&Name, Root.join("original")).unwrap();
        std::fs::write(&Name, b"replacement").unwrap();
        std::fs::write(Tree.join("unexpected"), b"foreign").unwrap();
        assert!(Record.Remove(&Tree).is_err());
        assert_eq!(std::fs::read(&Name).unwrap(), b"replacement");
        assert_eq!(std::fs::read(Tree.join("unexpected")).unwrap(), b"foreign");
        std::fs::remove_file(&Name).unwrap();
        std::fs::rename(Root.join("original"), &Name).unwrap();
        assert!(Record.Remove(&Tree).is_err());
        assert!(!Name.exists());
        assert_eq!(std::fs::read(Tree.join("unexpected")).unwrap(), b"foreign");
    }
}
