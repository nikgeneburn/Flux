mod Instances;

pub use Instances::{AccountFolders, AccountKey, Arrange, Elevated, Launching, LocalFolder, Lock, OwnedByAccount, RestartElevated, RestartPermit, SafeStartupTarget, Startup};

use crate::FileSystem::{Location, WideString};
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, LPARAM, WIN32_ERROR};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_READ, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteKeyValueW, RegDeleteKeyW, RegDeleteTreeW, RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegSetKeyValueW};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{GPFIDL_DEFAULT, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify, SHGetPathFromIDListEx, SHParseDisplayName};
use windows::core::{PCWSTR, w};

pub const ForwardSignature: usize = 0x464C5558;

const BackupKey: &str = "Software\\Flux\\ShellBackup";
const DirectoryShell: &str = "Software\\Classes\\Directory\\shell";
const DirectoryCommand: &str = "Software\\Classes\\Directory\\shell\\open\\command";
const DriveShell: &str = "Software\\Classes\\Drive\\shell";
const DriveCommand: &str = "Software\\Classes\\Drive\\shell\\open\\command";
const NewWindowCommand: &str = "Software\\Classes\\CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\\shell\\opennewwindow\\command";
const NewWindowVerb: &str = "Software\\Classes\\CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\\shell\\opennewwindow";
const BackgroundVerb: &str = "Software\\Classes\\Directory\\Background\\shell\\Flux";
const BackgroundCommand: &str = "Software\\Classes\\Directory\\Background\\shell\\Flux\\command";
const NewWindowShell: &str = "Software\\Classes\\CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}\\shell";
const NewWindowClass: &str = "Software\\Classes\\CLSID\\{52205fd8-5dfb-447d-801a-d0b52f2e83e1}";
const ArchiveCommand: &str = "Software\\Classes\\CompressedFolder\\shell\\Open\\command";
const ArchiveVerb: &str = "Software\\Classes\\CompressedFolder\\shell\\Open";
const ArchiveShell: &str = "Software\\Classes\\CompressedFolder\\shell";
const ArchiveClass: &str = "Software\\Classes\\CompressedFolder";

const TakenValues: [(&str, &str); 9] = [
    (DirectoryShell, ""),
    (DirectoryCommand, ""),
    (DirectoryCommand, "DelegateExecute"),
    (DriveShell, ""),
    (DriveCommand, ""),
    (DriveCommand, "DelegateExecute"),
    (NewWindowCommand, ""),
    (ArchiveCommand, ""),
    (ArchiveCommand, "DelegateExecute"),
];

fn ValueName(Name: &str) -> Option<Vec<u16>> {
    if Name.is_empty() { None } else { Some(WideString(Name)) }
}

fn ReadString(Key: &str, Name: &str) -> Result<Option<String>, String> {
    let KeyText = WideString(Key);
    let NameText = ValueName(Name);
    let NamePointer = NameText.as_ref().map_or(PCWSTR::null(), |Text| PCWSTR(Text.as_ptr()));
    let mut Bytes = 0u32;
    let Status = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr()), NamePointer, RRF_RT_REG_SZ, None, None, Some(&mut Bytes)) };
    if Status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if Status != ERROR_SUCCESS {
        return Err(Describe(Key, Status));
    }
    let mut Buffer = vec![0u16; Bytes as usize / 2 + 1];
    let mut Size = (Buffer.len() * 2) as u32;
    let Status = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr()), NamePointer, RRF_RT_REG_SZ, None, Some(Buffer.as_mut_ptr() as *mut _), Some(&mut Size)) };
    if Status != ERROR_SUCCESS {
        return Err(Describe(Key, Status));
    }
    let Length = Buffer.iter().position(|&Unit| Unit == 0).unwrap_or(Buffer.len());
    Ok(Some(String::from_utf16_lossy(&Buffer[..Length])))
}

fn WriteString(Key: &str, Name: &str, Text: &str) -> Result<(), String> {
    let KeyText = WideString(Key);
    let NameText = ValueName(Name);
    let NamePointer = NameText.as_ref().map_or(PCWSTR::null(), |Value| PCWSTR(Value.as_ptr()));
    let Data = WideString(Text);
    let Status = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr()), NamePointer, REG_SZ.0, Some(Data.as_ptr() as *const _), (Data.len() * 2) as u32) };
    if Status == ERROR_SUCCESS { Ok(()) } else { Err(Describe(Key, Status)) }
}

fn DeleteValue(Key: &str, Name: &str) -> Result<(), String> {
    let KeyText = WideString(Key);
    let NameText = ValueName(Name);
    let NamePointer = NameText.as_ref().map_or(PCWSTR::null(), |Value| PCWSTR(Value.as_ptr()));
    let Status = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr()), NamePointer) };
    if Status == ERROR_SUCCESS || Status == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(Describe(Key, Status)) }
}

pub fn FluxIsDefault() -> bool {
    !Elevated() && std::env::current_exe().is_ok_and(|Executable| IsRegistered(&Executable))
}

pub fn ApplyTaskbarIdentity() {
    if FluxIsDefault() {
        let _ = unsafe { windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(w!("Microsoft.Windows.Explorer")) };
    }
}

fn DeleteIfEmpty(Key: &str) {
    let KeyText = WideString(Key);
    let mut Handle = HKEY::default();
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr()), None, KEY_READ, &mut Handle) } != ERROR_SUCCESS {
        return;
    }
    let (mut Subkeys, mut Values) = (0u32, 0u32);
    let Status = unsafe { RegQueryInfoKeyW(Handle, None, None, None, Some(&mut Subkeys), None, None, Some(&mut Values), None, None, None, None) };
    let _ = unsafe { RegCloseKey(Handle) };
    if Status == ERROR_SUCCESS && Subkeys == 0 && Values == 0 {
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr())) };
    }
}

fn DeleteTree(Key: &str) -> Result<(), String> {
    let KeyText = WideString(Key);
    let Status = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr())) };
    if Status == ERROR_SUCCESS || Status == ERROR_FILE_NOT_FOUND {
        let _ = unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(KeyText.as_ptr())) };
        Ok(())
    } else {
        Err(Describe(Key, Status))
    }
}

fn Describe(Key: &str, Status: WIN32_ERROR) -> String {
    format!("HKCU\\{Key}: {}", windows::core::Error::from(Status.to_hresult()).message())
}

fn BackupName(Key: &str, Name: &str) -> String {
    format!("{Key}|{Name}")
}

fn CommandFor(Executable: &Path, Argument: &str) -> String {
    format!("\"{}\" \"{Argument}\"", Executable.display())
}

pub fn IsRegistered(Executable: &Path) -> bool {
    let Expected = CommandFor(Executable, "%1").to_lowercase();
    matches!(ReadString(DirectoryCommand, ""), Ok(Some(Current)) if Current.to_lowercase() == Expected)
}

pub fn Register(Executable: &Path) -> Result<(), String> {
    let First = ReadString(BackupKey, "Registered")?.is_none();
    for (Key, Name) in TakenValues {
        if First || ReadString(BackupKey, &BackupName(Key, Name))?.is_none() {
            let Saved = match ReadString(Key, Name)? {
                Some(Text) => format!("1{Text}"),
                None => "0".to_string(),
            };
            WriteString(BackupKey, &BackupName(Key, Name), &Saved)?;
        }
    }
    if First {
        WriteString(BackupKey, "NewWindowVerbExisted", if ReadString(NewWindowVerb, "")?.is_some() || ReadString(NewWindowCommand, "")?.is_some() { "1" } else { "0" })?;
        WriteString(BackupKey, "Registered", "1")?;
    }
    let Open = CommandFor(Executable, "%1");
    WriteString(DirectoryShell, "", "open")?;
    WriteString(DirectoryCommand, "", &Open)?;
    WriteString(DirectoryCommand, "DelegateExecute", "")?;
    WriteString(DriveShell, "", "open")?;
    WriteString(DriveCommand, "", &Open)?;
    WriteString(DriveCommand, "DelegateExecute", "")?;
    WriteString(NewWindowCommand, "", &format!("\"{}\"", Executable.display()))?;
    WriteString(NewWindowCommand, "DelegateExecute", "")?;
    WriteString(BackgroundVerb, "", "Open in Flux")?;
    WriteString(BackgroundVerb, "Icon", &Executable.display().to_string())?;
    WriteString(BackgroundCommand, "", &CommandFor(Executable, "%V"))?;
    WriteString(ArchiveCommand, "", &Open)?;
    WriteString(ArchiveCommand, "DelegateExecute", "")?;
    NotifyShell();
    Ok(())
}

pub fn Unregister() -> Result<(), String> {
    if ReadString(BackupKey, "Registered")?.is_some() {
        for (Key, Name) in TakenValues {
            match ReadString(BackupKey, &BackupName(Key, Name))? {
                Some(Saved) if Saved.starts_with('1') => WriteString(Key, Name, &Saved[1..])?,
                _ => DeleteValue(Key, Name)?,
            }
        }
        if ReadString(BackupKey, "NewWindowVerbExisted")?.as_deref() != Some("1") {
            DeleteTree(NewWindowVerb)?;
        } else {
            DeleteValue(NewWindowCommand, "DelegateExecute")?;
        }
        DeleteTree(BackupKey)?;
    } else {
        for (Key, Name) in TakenValues {
            DeleteValue(Key, Name)?;
        }
        DeleteTree(NewWindowVerb)?;
    }
    for Key in [DirectoryCommand, DriveCommand, ArchiveCommand] {
        if ReadString(Key, "")?.is_none() {
            DeleteValue(Key, "DelegateExecute")?;
        }
    }
    DeleteTree(BackgroundVerb)?;
    for Key in [DirectoryCommand, "Software\\Classes\\Directory\\shell\\open", DriveCommand, "Software\\Classes\\Drive\\shell\\open", NewWindowCommand, NewWindowVerb, NewWindowShell, NewWindowClass, DirectoryShell, DriveShell, ArchiveCommand, ArchiveVerb, ArchiveShell, ArchiveClass] {
        DeleteIfEmpty(Key);
    }
    NotifyShell();
    Ok(())
}

fn NotifyShell() {
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
}

pub fn DecodeForward(LParameter: LPARAM) -> Option<String> {
    let Data = unsafe { (LParameter.0 as *const COPYDATASTRUCT).as_ref()? };
    if Data.dwData != ForwardSignature {
        return None;
    }
    if Data.cbData == 0 {
        return Some(String::new());
    }
    if Data.cbData > 65536 || Data.cbData % 2 != 0 || Data.lpData.is_null() {
        return None;
    }
    let Units = unsafe { std::slice::from_raw_parts(Data.lpData.cast::<u16>(), Data.cbData as usize / 2) };
    if Units.contains(&0) { None } else { String::from_utf16(Units).ok() }
}

pub fn StartupTarget(Arguments: &[String]) -> Option<String> {
    let mut Index = 1;
    while Index < Arguments.len() {
        let Item = &Arguments[Index];
        if Item.starts_with("--") {
            Index += if matches!(Item.as_str(), "--bench-ui" | "--output") { 2 } else { 1 };
            continue;
        }
        return Some(Item.trim_matches('"').to_string());
    }
    None
}

pub fn ForwardText(Arguments: &[String]) -> String {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let Raw = StartupTarget(Arguments).unwrap_or_default();
    match ResolveTarget(&Raw) {
        Some((Location::Computer, _)) => "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}".to_string(),
        Some((Location::Directory(_), Some(Item))) => format!("/select,{}", Item.display()),
        Some((Location::Directory(Folder), None)) => Folder.display().to_string(),
        _ => Raw,
    }
}

fn ShellFolderPath(Text: &str) -> Option<PathBuf> {
    let Wide: Vec<u16> = Text.encode_utf16().chain(std::iter::once(0)).collect();
    let mut Pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(Wide.as_ptr()), None, &mut Pidl, 0, None) }.ok()?;
    let mut Buffer = vec![0u16; 32768];
    let Found = unsafe { SHGetPathFromIDListEx(Pidl, &mut Buffer, GPFIDL_DEFAULT) }.as_bool();
    unsafe { CoTaskMemFree(Some(Pidl as *const _)) };
    let Folder = crate::FileSystem::PathFromWide(&Buffer);
    (Found && Folder.is_dir()).then_some(Folder)
}

pub fn ResolveTarget(Text: &str) -> Option<(Location, Option<PathBuf>)> {
    let Trimmed = Text.trim().trim_matches('"');
    if Trimmed.to_ascii_uppercase().contains("20D04FE0-3AEA-1069-A2D8-08002B30309D") {
        return Some((Location::Computer, None));
    }
    if Trimmed.is_empty() {
        return None;
    }
    if Trimmed.starts_with("::") || Trimmed.to_ascii_lowercase().starts_with("shell:") {
        return ShellFolderPath(Trimmed).map(|Folder| (Location::Directory(Folder), None));
    }
    let Selected = Trimmed.strip_prefix("/select,").map(|Rest| Rest.trim().trim_matches('"'));
    let mut Text = Selected.unwrap_or(Trimmed).to_string();
    if Text.len() == 2 && Text.ends_with(':') {
        Text.push('\\');
    }
    let Candidate = PathBuf::from(Text);
    let Absolute = std::path::absolute(&Candidate).unwrap_or(Candidate);
    if Selected.is_none() && crate::FileSystem::Operations::Archives::Detect(&Absolute).is_some() {
        return Some((Location::Directory(Absolute), None));
    }
    if Selected.is_none() && Absolute.is_file() && crate::Platform::Shell::IsArchive(&Absolute) {
        return Some((Location::Directory(Absolute), None));
    }
    if Selected.is_some() || Absolute.is_file() {
        let Parent = Absolute.parent()?.to_path_buf();
        return Some((Location::Directory(Parent), Some(Absolute)));
    }
    Some((Location::Directory(Absolute), None))
}
