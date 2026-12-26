use crate::FileSystem::{AttributeDirectory, ShellPath, WideNull, WideString};
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HWND;
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDataObject,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_Videos,
    FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, FileOpenDialog, IFileOpenDialog, IShellItem, ILFree, KF_FLAG_DEFAULT, OAIF_ALLOW_REGISTRATION,
    OAIF_EXEC, OPENASINFO, SEE_MASK_FLAG_NO_UI, SEE_MASK_INVOKEIDLIST, SEE_MASK_NOASYNC, SHCreateDataObject, SHCreateItemFromParsingName, SHELLEXECUTEINFOW,
    SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW, SHGetKnownFolderPath, SHMultiFileProperties,
    SHOP_FILEPATH, SHObjectProperties, SHOpenWithDialog, SHParseDisplayName, SIGDN_FILESYSPATH, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{GUID, PCWSTR, w};

pub struct OwnedPidl(pub *mut ITEMIDLIST);

impl Drop for OwnedPidl {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ILFree(Some(self.0)) };
        }
    }
}

pub fn ParsePidl(Item: &Path) -> Option<OwnedPidl> {
    let Wide = ShellPath(Item);
    let mut Pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(Wide.as_ptr()), None, &mut Pidl, 0, None) }.ok()?;
    if Pidl.is_null() { None } else { Some(OwnedPidl(Pidl)) }
}

pub fn DataObject(Items: &[PathBuf]) -> Option<(IDataObject, Vec<OwnedPidl>)> {
    use windows::Win32::UI::Shell::{ILFindLastID, IShellFolder, SHBindToParent};
    let Pidls: Vec<OwnedPidl> = Items.iter().filter_map(|Item| ParsePidl(Item)).collect();
    if Pidls.is_empty() {
        return None;
    }
    let Shared = Items.first().and_then(|First| First.parent()).is_some_and(|Folder| Items.iter().all(|Item| Item.parent().is_some_and(|Other| crate::FileSystem::SamePath(Other, Folder))));
    if Shared && Pidls.len() == Items.len() {
        let mut Last: *mut ITEMIDLIST = std::ptr::null_mut();
        if let Ok(Parent) = unsafe { SHBindToParent::<IShellFolder>(Pidls[0].0, Some(&mut Last)) } {
            let Children: Vec<*const ITEMIDLIST> = Pidls.iter().map(|Pidl| unsafe { ILFindLastID(Pidl.0) } as *const _).collect();
            if let Ok(Object) = unsafe { Parent.GetUIObjectOf::<IDataObject>(HWND::default(), &Children, None) } {
                return Some((Object, Pidls));
            }
        }
    }
    let Raw: Vec<*const ITEMIDLIST> = Pidls.iter().map(|Pidl| Pidl.0 as *const _).collect();
    let Object: IDataObject = unsafe { SHCreateDataObject(None, Some(&Raw), None) }.ok()?;
    Some((Object, Pidls))
}

pub fn ShellItem(Item: &Path) -> Option<IShellItem> {
    let Wide = ShellPath(Item);
    unsafe { SHCreateItemFromParsingName(PCWSTR(Wide.as_ptr()), None) }.ok()
}

fn Execute(Window: HWND, Options: SHELLEXECUTEINFOW) -> Result<(), String> {
    let mut Info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: Options.fMask | SEE_MASK_FLAG_NO_UI,
        hwnd: Window,
        nShow: SW_SHOWNORMAL.0,
        ..Options
    };
    unsafe { ShellExecuteExW(&mut Info) }.map_err(|Error| Error.message())
}

fn ExecuteItem(Window: HWND, Item: &Path, Verb: Option<&str>) -> Result<(), String> {
    let File = ShellPath(Item);
    let Directory = Item.parent().map(ShellPath);
    let VerbWide = Verb.map(WideString);
    Execute(Window, SHELLEXECUTEINFOW {
        fMask: SEE_MASK_INVOKEIDLIST,
        lpVerb: VerbWide.as_ref().map(|Text| PCWSTR(Text.as_ptr())).unwrap_or(PCWSTR::null()),
        lpFile: PCWSTR(File.as_ptr()),
        lpDirectory: Directory.as_ref().map(|Text| PCWSTR(Text.as_ptr())).unwrap_or(PCWSTR::null()),
        ..Default::default()
    })
}

pub fn OpenItem(Window: HWND, Item: &Path) -> Result<(), String> {
    ExecuteItem(Window, Item, None)
}

pub fn ZipDocumentType(Item: &Path) -> bool {
    const Documents: &[&str] = &[
        "txt", "log", "md", "pdf", "rtf", "csv", "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub",
        "png", "jpg", "jpeg", "jpe", "gif", "bmp", "tif", "tiff", "webp", "avif", "heic", "heif", "ico",
        "wav", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wma", "mp4", "m4v", "mkv", "mov", "avi", "webm", "mpeg", "mpg", "wmv",
    ];
    Item.extension().is_some_and(|Extension| Documents.iter().any(|Kind| Extension.eq_ignore_ascii_case(Kind)))
}

fn ZipDocumentPidl(Window: HWND, Root: &Path, Member: &str) -> Result<OwnedPidl, String> {
    use windows::Win32::System::SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER, SFGAO_LINK, SFGAO_STREAM};
    use windows::Win32::UI::Shell::{AssocIsDangerous, BHID_SFObject, ILCombine, IShellFolder, SHCreateItemFromIDList};
    let Item = Path::new(Member);
    let Error = |Problem: windows::core::Error| Problem.message();
    if !ZipDocumentType(Item) { return Err("Extract this file before opening it.".into()); }
    let Extension = WideString(&format!(".{}", Item.extension().unwrap_or_default().to_string_lossy()));
    if unsafe { AssocIsDangerous(PCWSTR(Extension.as_ptr())) }.as_bool() { return Err("Windows requires this file type to be extracted first.".into()); }
    let mut Absolute = ParsePidl(Root).ok_or("Windows could not open this ZIP. Use Extract selected instead.")?;
    let Shell: IShellItem = unsafe { SHCreateItemFromIDList(Absolute.0) }.map_err(Error)?;
    let Wanted = SFGAO_FOLDER | SFGAO_STREAM;
    if unsafe { Shell.GetAttributes(Wanted) }.map_err(Error)?.0 & Wanted.0 != Wanted.0 {
        return Err("Windows no longer recognizes this ZIP as a compressed folder.".into());
    }
    let mut Folder: IShellFolder = unsafe { Shell.BindToHandler(None, &BHID_SFObject) }.map_err(Error)?;
    let mut Components = Member.split('/').peekable();
    while let Some(Name) = Components.next() {
        if Name.is_empty() || Name == "." || Name == ".." || Name.contains([':', '\\', '\0']) { return Err("Invalid archive member.".into()); }
        let Text = WideString(Name);
        let mut Child = OwnedPidl(std::ptr::null_mut());
        unsafe { Folder.ParseDisplayName(Window, None, PCWSTR(Text.as_ptr()), None, &mut Child.0, std::ptr::null_mut()) }.map_err(Error)?;
        if Child.0.is_null() { return Err("Windows could not resolve the ZIP member.".into()); }
        if Components.peek().is_some() { Folder = unsafe { Folder.BindToObject(Child.0, None) }.map_err(Error)?; }
        let Joined = OwnedPidl(unsafe { ILCombine(Some(Absolute.0), Some(Child.0)) });
        if Joined.0.is_null() { return Err("Windows could not resolve the ZIP member.".into()); }
        Absolute = Joined;
    }
    let Document: IShellItem = unsafe { SHCreateItemFromIDList(Absolute.0) }.map_err(Error)?;
    let Unsafe = SFGAO_FOLDER | SFGAO_LINK | SFGAO_FILESYSTEM;
    if unsafe { Document.GetAttributes(Unsafe) }.map_err(Error)?.0 & Unsafe.0 != 0 {
        return Err("Windows did not return an ordinary ZIP document. Use Extract selected instead.".into());
    }
    Ok(Absolute)
}

pub fn OpenZipDocuments(Window: HWND, Root: &Path, Members: &[String], Cancelled: &dyn Fn() -> bool) -> Result<(), String> {
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
    use windows::Win32::UI::Shell::SEE_MASK_NOASYNC;
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) { unsafe { OleUninitialize() }; }
    }
    if super::Integration::Elevated() { return Err("Extract the file first or open it in a normal Flux window.".into()); }
    unsafe { OleInitialize(None) }.map_err(|Error| Error.message())?;
    let _Apartment = Apartment;
    let mut Items = Vec::with_capacity(Members.len());
    for Name in Members {
        if Cancelled() { return Err("Opening cancelled.".into()); }
        Items.push(ZipDocumentPidl(Window, Root, Name)?);
    }
    for Item in Items {
        if Cancelled() { return Err("Opening cancelled.".into()); }
        let mut Info = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_NOASYNC,
            hwnd: Window,
            lpVerb: windows::core::w!("open"),
            lpIDList: Item.0.cast(),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { ShellExecuteExW(&mut Info) }.map_err(|Error| format!("{} Use Extract selected if Windows cannot open this ZIP document.", Error.message()))?;
    }
    Ok(())
}

pub fn RunAsAdministrator(Window: HWND, Item: &Path) -> Result<(), String> {
    ExecuteItem(Window, Item, Some("runas"))
}

pub fn ShowSystemProperties() -> Result<(), String> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok().map_err(|Error| Error.message())?;
    let Result = Execute(HWND::default(), SHELLEXECUTEINFOW {
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: w!("ms-settings:about"),
        ..Default::default()
    });
    unsafe { CoUninitialize() };
    Result
}

pub fn OpenWithDialog(Window: HWND, Item: &Path) -> Result<(), String> {
    let File = ShellPath(Item);
    let Info = OPENASINFO { pcszFile: PCWSTR(File.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC | OAIF_ALLOW_REGISTRATION };
    unsafe { SHOpenWithDialog(Some(Window), &Info) }.map_err(|Error| Error.message())
}

pub fn ShowProperties(Window: HWND, Items: &[PathBuf]) -> Result<(), String> {
    if Items.len() == 1 {
        let File = ShellPath(&Items[0]);
        let Shown = unsafe { SHObjectProperties(Some(Window), SHOP_FILEPATH, PCWSTR(File.as_ptr()), PCWSTR::null()) };
        return if Shown.as_bool() { Ok(()) } else { Err("The properties dialog could not be opened".to_string()) };
    }
    let (Object, _Pidls) = DataObject(Items).ok_or_else(|| "The selected items could not be resolved by the shell".to_string())?;
    unsafe { SHMultiFileProperties(&Object, 0) }.map_err(|Error| Error.message())
}

fn KnownFolder(Identifier: &GUID) -> Option<PathBuf> {
    unsafe {
        let Raw = SHGetKnownFolderPath(Identifier, KF_FLAG_DEFAULT, None).ok()?;
        let Path = PathBuf::from(OsString::from_wide(Raw.as_wide()));
        CoTaskMemFree(Some(Raw.0 as *const _));
        Some(Path)
    }
}

pub fn KnownFolders() -> Vec<(String, PathBuf)> {
    let Folders = [
        ("Home", FOLDERID_Profile),
        ("Desktop", FOLDERID_Desktop),
        ("Documents", FOLDERID_Documents),
        ("Downloads", FOLDERID_Downloads),
        ("Pictures", FOLDERID_Pictures),
        ("Music", FOLDERID_Music),
        ("Videos", FOLDERID_Videos),
    ];
    Folders.iter().filter_map(|(Name, Identifier)| KnownFolder(Identifier).map(|Path| (Name.to_string(), Path))).collect()
}

pub fn IconIndex(Item: &Path, Attributes: u32, AttributesOnly: bool) -> i32 {
    let Wide = if AttributesOnly { WideNull(Item.file_name().unwrap_or(Item.as_os_str())) } else { ShellPath(Item) };
    let mut Info = SHFILEINFOW::default();
    let Flags = if AttributesOnly { SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES } else { SHGFI_SYSICONINDEX };
    let Result = unsafe {
        SHGetFileInfoW(PCWSTR(Wide.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(Attributes & 0x3FFFF), Some(&mut Info), std::mem::size_of::<SHFILEINFOW>() as u32, Flags)
    };
    if Result == 0 { -1 } else { Info.iIcon }
}

pub fn ExtensionIconIndex(Extension: &[u16], IsDirectory: bool) -> i32 {
    let mut Name: Vec<u16> = "f".encode_utf16().collect();
    if !IsDirectory && !Extension.is_empty() {
        Name.push(b'.' as u16);
        Name.extend_from_slice(Extension);
    }
    let Attributes = if IsDirectory { AttributeDirectory } else { 0x80 };
    IconIndex(&PathBuf::from(OsString::from_wide(&Name)), Attributes, true)
}

pub fn TypeName(Extension: &[u16], IsDirectory: bool) -> String {
    let mut Name: Vec<u16> = "f".encode_utf16().collect();
    if !IsDirectory && !Extension.is_empty() {
        Name.push(b'.' as u16);
        Name.extend_from_slice(Extension);
    }
    Name.push(0);
    let mut Info = SHFILEINFOW::default();
    let Attributes = if IsDirectory { AttributeDirectory } else { 0x80 };
    let Result = unsafe {
        SHGetFileInfoW(PCWSTR(Name.as_ptr()), FILE_FLAGS_AND_ATTRIBUTES(Attributes), Some(&mut Info), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES)
    };
    let Length = Info.szTypeName.iter().position(|&Unit| Unit == 0).unwrap_or(0);
    if Result == 0 || Length == 0 {
        if IsDirectory {
            "File folder".to_string()
        } else if Extension.is_empty() {
            "File".to_string()
        } else {
            format!("{} File", String::from_utf16_lossy(Extension).to_uppercase())
        }
    } else {
        String::from_utf16_lossy(&Info.szTypeName[..Length])
    }
}

pub fn PickFolder(Window: HWND, Title: &str) -> Option<PathBuf> {
    unsafe {
        let Dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let Options = Dialog.GetOptions().ok()?;
        Dialog.SetOptions(Options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let TitleWide = WideString(Title);
        let _ = Dialog.SetTitle(PCWSTR(TitleWide.as_ptr()));
        Dialog.Show(Some(Window)).ok()?;
        let Item = Dialog.GetResult().ok()?;
        let Raw = Item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let Path = PathBuf::from(OsString::from_wide(Raw.as_wide()));
        CoTaskMemFree(Some(Raw.0 as *const _));
        Some(Path)
    }
}

fn FindOnPath(Program: &str) -> Option<PathBuf> {
    let Paths = std::env::var_os("PATH")?;
    std::env::split_paths(&Paths).map(|Directory| Directory.join(Program)).find(|Candidate| Candidate.is_file())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Terminal {
    WindowsTerminal,
    PowerShellCore,
    PowerShell,
    CommandPrompt,
}

impl Terminal {
    pub fn Label(self) -> &'static str {
        match self {
            Terminal::WindowsTerminal => "Windows Terminal",
            Terminal::PowerShellCore => "PowerShell 7",
            Terminal::PowerShell => "Windows PowerShell",
            Terminal::CommandPrompt => "Command Prompt",
        }
    }

    fn Executable(self) -> Option<PathBuf> {
        match self {
            Terminal::WindowsTerminal => FindOnPath("wt.exe").or_else(|| {
                std::env::var_os("LOCALAPPDATA").map(|Local| PathBuf::from(Local).join("Microsoft\\WindowsApps\\wt.exe")).filter(|Candidate| Candidate.exists())
            }),
            Terminal::PowerShellCore => FindOnPath("pwsh.exe"),
            Terminal::PowerShell => FindOnPath("powershell.exe"),
            Terminal::CommandPrompt => FindOnPath("cmd.exe").or_else(|| Some(PathBuf::from("cmd.exe"))),
        }
    }
}

static Terminals: std::sync::LazyLock<Vec<(Terminal, PathBuf)>> = std::sync::LazyLock::new(|| {
    [Terminal::WindowsTerminal, Terminal::PowerShellCore, Terminal::PowerShell, Terminal::CommandPrompt]
        .into_iter()
        .filter_map(|Kind| Kind.Executable().map(|Program| (Kind, Program)))
        .collect()
});

pub fn AvailableTerminals() -> Vec<Terminal> {
    Terminals.iter().map(|(Kind, _)| *Kind).collect()
}

pub fn OpenTerminal(Directory: &Path, Kind: Terminal) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let Text = crate::FileSystem::PathFromWide(&ShellPath(Directory));
    let Program = Terminals.iter().find(|(Candidate, _)| *Candidate == Kind).map(|(_, Program)| Program.clone()).ok_or_else(|| format!("{} is not installed", Kind.Label()))?;
    let Quoted = Text.to_string_lossy().replace('\'', "''");
    let mut Process = std::process::Command::new(Program);
    match Kind {
        Terminal::WindowsTerminal => {
            Process.arg("-d").arg(&Text);
        }
        Terminal::PowerShellCore | Terminal::PowerShell => {
            Process.raw_arg(format!("-NoExit -Command \"Set-Location -LiteralPath '{Quoted}'\"")).creation_flags(0x00000010);
        }
        Terminal::CommandPrompt => {
            Process.raw_arg(format!("/K pushd \"{}\"", Text.display())).creation_flags(0x00000010);
        }
    }
    if !Text.to_string_lossy().starts_with("\\\\") {
        Process.current_dir(&Text);
    }
    Process.spawn().map(|_| ()).map_err(|Error| Error.to_string())
}

pub fn LaunchTerminal(Directory: &Path, Template: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let Text = crate::FileSystem::PathFromWide(&ShellPath(Directory));
    if let Some(Label) = Template.strip_prefix("terminal:") {
        if let Some(Kind) = AvailableTerminals().into_iter().find(|Kind| Kind.Label() == Label) {
            return OpenTerminal(Directory, Kind);
        }
    }
    if !Template.trim().is_empty() && !Template.starts_with("terminal:") {
        let CommandLine = Template.replace("{path}", &Text.to_string_lossy());
        return std::process::Command::new("cmd.exe")
            .raw_arg(format!("/C start \"\" {CommandLine}"))
            .current_dir(&Text)
            .creation_flags(0x08000000)
            .spawn()
            .map(|_| ())
            .map_err(|Error| Error.to_string());
    }
    let Preferred = AvailableTerminals().into_iter().next().unwrap_or(Terminal::CommandPrompt);
    OpenTerminal(Directory, Preferred)
}

pub fn OpenInExplorer(Item: &Path, Select: bool) -> Result<(), String> {
    let Text = crate::FileSystem::PathFromWide(&ShellPath(Item));
    let mut Process = std::process::Command::new("explorer.exe");
    if Select {
        use std::os::windows::process::CommandExt;
        Process.raw_arg(format!("/select,\"{}\"", Text.display()));
    } else {
        Process.arg(&Text);
    }
    Process.spawn().map(|_| ()).map_err(|Error| Error.to_string())
}

pub fn OpenInExplorerRaw(Text: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let mut Process = std::process::Command::new("explorer.exe");
    if !Text.trim().is_empty() {
        Process.raw_arg(format!("\"{}\"", Text.trim().trim_matches('"')));
    }
    Process.spawn().map(|_| ()).map_err(|Error| Error.to_string())
}

pub fn IsArchive(Item: &Path) -> bool {
    use windows::Win32::System::SystemServices::{SFGAO_FOLDER, SFGAO_STREAM};
    let Ok(Shell) = ShellItem(Item).ok_or(()) else { return false };
    let Wanted = SFGAO_FOLDER | SFGAO_STREAM;
    unsafe { Shell.GetAttributes(Wanted) }.is_ok_and(|Flags| Flags.0 & Wanted.0 == Wanted.0)
}

pub fn ShortcutTarget(Item: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::Interface;
    unsafe {
        let Link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let File: IPersistFile = Link.cast().ok()?;
        let Wide = ShellPath(Item);
        File.Load(PCWSTR(Wide.as_ptr()), STGM_READ).ok()?;
        let mut Buffer = vec![0u16; 32768];
        Link.GetPath(&mut Buffer, std::ptr::null_mut(), 0).ok()?;
        let Target = crate::FileSystem::PathFromWide(&Buffer);
        if Target.as_os_str().is_empty() { None } else { Some(Target) }
    }
}

#[cfg(test)]
mod ZipDocumentTests {
    use super::*;
    use crate::FileSystem::Operations::Archives::{Create, Format};
    use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

    #[test]
    fn ResolvesOnlyOrdinaryVirtualZipDocumentsWithoutLaunchingThem() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        struct Apartment;
        impl Drop for Apartment {
            fn drop(&mut self) { unsafe { OleUninitialize() }; }
        }
        let Unique = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap().to_u128();
        let Sandbox = Fixture(std::env::temp_dir().join(format!("Flux-Zip-Document-{Unique:032x}")));
        let Documents = Sandbox.0.join("docs");
        std::fs::create_dir_all(&Documents).unwrap();
        std::fs::write(Documents.join("note.txt"), b"member").unwrap();
        std::fs::write(Documents.join("script.cmd"), b"").unwrap();
        let Root = Sandbox.0.join("documents.zip");
        Create(&[Documents], &Root, Format::Zip, None, &std::sync::atomic::AtomicBool::new(false), &|_, _| {}).unwrap();
        unsafe { OleInitialize(None) }.unwrap();
        let _Apartment = Apartment;
        drop(ZipDocumentPidl(HWND::default(), &Root, "docs/note.txt").unwrap());
        assert!(ZipDocumentPidl(HWND::default(), &Root, "docs/script.cmd").is_err());
        assert!(ZipDocumentPidl(HWND::default(), &Root, "../docs/note.txt").is_err());
        assert!(ZipDocumentPidl(HWND::default(), &Sandbox.0, "docs/note.txt").is_err());
    }
}
