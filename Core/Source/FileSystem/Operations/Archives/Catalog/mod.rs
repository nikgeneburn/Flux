use super::{Check, Codec, Entry, Error};
use crate::FileSystem::ValidateName;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;

pub(super) const MaxItems: usize = 1_000_000;
pub(super) const MaxNameBytes: usize = 128 << 20;
pub(super) const MaxDepth: usize = 256;

pub(crate) fn Component(Name: &str) -> Result<(), Error> {
    if Name.ends_with([' ', '.']) || Name.encode_utf16().count() > 255 {
        return Err(Error::Message("An archive name ends in a space or dot, or is too long for Windows.".into()));
    }
    ValidateName(Name).map_err(|Reason| Error::Message(format!("Unsafe archive name: {Reason}.")))?;
    let Stem = Name.split('.').next().unwrap_or_default().trim_end_matches(' ').to_ascii_uppercase();
    if matches!(Stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CLOCK$" | "CONIN$" | "CONOUT$")
        || Stem.strip_prefix("COM").or_else(|| Stem.strip_prefix("LPT")).is_some_and(|Port| matches!(Port, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
    {
        return Err(Error::Message("The archive uses a reserved Windows device name.".into()));
    }
    Ok(())
}

pub(super) fn Normalize(Raw: &str, Directory: bool) -> Result<String, Error> {
    if Raw.is_empty() || Raw.starts_with(['/', '\\']) || Raw.encode_utf16().count() >= 32767 {
        return Err(Error::Message("Archive paths must be nonempty, relative paths of a supported length.".into()));
    }
    let Slashes = Raw.replace('\\', "/");
    let mut Name = Slashes.as_str();
    while let Some(Rest) = Name.strip_prefix("./") {
        Name = Rest;
    }
    if Directory && (Name.is_empty() || Name == ".") {
        return Ok(String::new());
    }
    if Directory {
        Name = Name.strip_suffix('/').unwrap_or(Name);
    }
    for (Level, Part) in Name.split('/').enumerate() {
        if Level >= MaxDepth {
            return Err(Error::Message("The archive exceeds the supported directory depth.".into()));
        }
        Component(Part)?;
    }
    Ok(Name.to_string())
}


#[derive(Debug)]
pub(super) struct Node {
    pub Info: Entry,
    pub Parent: usize,
    pub Index: Option<u32>,
    pub Expected: Option<u64>,
    Children: Vec<usize>,
}

#[derive(Debug)]
pub struct Snapshot {
    pub Encrypted: bool,
    pub(super) Nodes: Vec<Node>,
    Names: HashMap<String, usize>,
}

pub(super) struct Selection {
    pub Base: usize,
    pub Members: Vec<usize>,
}

impl Snapshot {
    pub(super) fn Build(Raw: Vec<Codec::Entry>, Protected: bool, Cancel: &AtomicBool) -> Result<Self, Error> {
        if Raw.len() > MaxItems {
            return Err(Error::Message("The archive contains too many entries.".into()));
        }
        let Root = Entry { Path: String::new(), Directory: true, Size: 0, Modified: 0 };
        let mut Tree = Self {
            Encrypted: Protected,
            Names: HashMap::new(),
            Nodes: vec![Node { Info: Root, Parent: 0, Index: None, Expected: None, Children: Vec::new() }],
        };
        let mut Used = 0usize;
        for (Position, Item) in Raw.into_iter().enumerate() {
            Check(Cancel)?;
            if Item.Index as usize != Position || Item.Special {
                return Err(Error::Message("This archive contains a link, alternate stream, special item or invalid member record. Nothing was extracted.".into()));
            }
            Tree.Encrypted |= Item.Encrypted;
            let Name = Normalize(&Item.Name, Item.IsDir)?;
            if Name.is_empty() {
                if Tree.Nodes[0].Index.replace(Item.Index).is_some() {
                    return Err(Error::Message("The archive contains duplicate root records.".into()));
                }
                continue;
            }
            let mut Parent = 0;
            for End in Name.match_indices('/').map(|(Offset, _)| Offset).chain(std::iter::once(Name.len())) {
                let Path = &Name[..End];
                let Last = End == Name.len();
                let Folder = !Last || Item.IsDir;
                let Key = Path.to_uppercase();
                let Id = if let Some(&Id) = Tree.Names.get(&Key) {
                    let Known = &Tree.Nodes[Id];
                    if Known.Info.Path != Path || Known.Info.Directory != Folder || (Last && Known.Index.is_some()) {
                        return Err(Error::Message(format!("Duplicate or conflicting archive path: {Path}")));
                    }
                    Id
                } else {
                    Used = Used.saturating_add(Path.len()).saturating_add(Key.len());
                    if Tree.Nodes.len() > MaxItems || Used > MaxNameBytes {
                        return Err(Error::Message("The archive directory index exceeds the supported size.".into()));
                    }
                    let Id = Tree.Nodes.len();
                    let Info = Entry { Path: Path.to_string(), Directory: Folder, Size: 0, Modified: 0 };
                    Tree.Nodes.push(Node { Info, Parent, Index: None, Expected: None, Children: Vec::new() });
                    Tree.Nodes[Parent].Children.push(Id);
                    Tree.Names.insert(Key, Id);
                    Id
                };
                if Last {
                    let Row = &mut Tree.Nodes[Id];
                    Row.Index = Some(Item.Index);
                    Row.Info.Size = Item.Size.unwrap_or(0);
                    Row.Info.Modified = Item.Modified;
                    Row.Expected = Item.Size;
                }
                Parent = Id;
            }
        }
        Ok(Tree)
    }

    fn Id(&self, Path: &str) -> Option<usize> {
        if Path.is_empty() { Some(0) } else { self.Names.get(&Path.to_uppercase()).copied() }
    }

    pub fn Find(&self, Path: &str) -> Option<&Entry> {
        self.Id(Path).map(|Id| &self.Nodes[Id].Info)
    }

    pub fn Children(&self, Directory: &str) -> impl Iterator<Item = &Entry> {
        self.Id(Directory).into_iter().flat_map(|Id| self.Nodes[Id].Children.iter().map(|&Child| &self.Nodes[Child].Info))
    }

    pub(super) fn Plan(&self, Directory: &str, Selected: &[String], Cancel: &AtomicBool) -> Result<Selection, Error> {
        let Base = self.Id(Directory).filter(|&Id| self.Nodes[Id].Info.Directory)
            .ok_or_else(|| Error::Message("The selected archive folder no longer exists.".into()))?;
        let mut Flags = vec![0u8; self.Nodes.len()];
        if Selected.is_empty() {
            Flags[Base] = 2;
        } else {
            for Name in Selected {
                Check(Cancel)?;
                let Id = self.Id(Name).ok_or_else(|| Error::Message(format!("The selected archive entry no longer exists: {Name}")))?;
                let mut Parent = Id;
                while Parent != Base && Parent != 0 {
                    Parent = self.Nodes[Parent].Parent;
                }
                if Parent != Base || Id == Base {
                    return Err(Error::Message("The selected entry is outside the current archive folder.".into()));
                }
                Flags[Id] = 2;
            }
        }
        for Id in Base + 1..self.Nodes.len() {
            Check(Cancel)?;
            if Flags[self.Nodes[Id].Parent] == 2 {
                Flags[Id] = 2;
            }
        }
        let mut Members = Vec::new();
        for Id in (Base + 1..self.Nodes.len()).rev() {
            Check(Cancel)?;
            if Flags[Id] != 0 {
                Members.push(Id);
                let Parent = self.Nodes[Id].Parent;
                Flags[Parent] = Flags[Parent].max(1);
            }
        }
        Members.reverse();
        Ok(Selection { Base, Members })
    }

    pub(super) fn Relative(&self, Base: usize, Id: usize) -> &str {
        let Offset = if Base == 0 { 0 } else { self.Nodes[Base].Info.Path.len() + 1 };
        &self.Nodes[Id].Info.Path[Offset..]
    }
}
