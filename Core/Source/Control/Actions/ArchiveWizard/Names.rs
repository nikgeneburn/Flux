use crate::FileSystem::Operations::Archives::{Detect, Format, ValidateComponent};
use crate::FileSystem::IsSameOrInside;
use std::path::{Component, Path, PathBuf, Prefix};

pub(super) fn Suggested(Directory: &Path, Stem: &str, Format: Format) -> String {
    for Number in 1u64.. {
        let Suffix = if Number == 1 { format!(".{}", Format.Extension()) } else { format!(" ({Number}).{}", Format.Extension()) };
        let mut Room = 255 - Suffix.len();
        let End = Stem.char_indices().find_map(|(Offset, Ch)| {
            if Ch.len_utf16() > Room { Some(Offset) } else { Room -= Ch.len_utf16(); None }
        }).unwrap_or(Stem.len());
        let Base = Stem[..End].trim_end_matches([' ', '.']);
        let Base = if ValidateComponent(Base).is_ok() { Base } else { "Archive" };
        let Name = format!("{Base}{Suffix}");
        if !crate::FileSystem::Enumerate::Exists(&Directory.join(&Name)) {
            return Name;
        }
    }
    unreachable!()
}

pub(super) fn Destination(Directory: &Path, Text: &str, Format: Format, Inputs: &[PathBuf]) -> Result<PathBuf, &'static str> {
    if Text.is_empty() || Text.ends_with(['\\', '/', ' ', '.']) {
        return Err("Enter an archive filename, without a trailing separator, space or dot.");
    }
    let Native = Text.contains('/').then(|| Text.replace('/', "\\"));
    let Typed = Path::new(Native.as_deref().unwrap_or(Text));
    for Part in Typed.components() {
        match Part {
            Component::Prefix(Prefix) if !matches!(Prefix.kind(), Prefix::Disk(_) | Prefix::UNC(_, _)) => return Err("Use a drive path or a network share, not a device path."),
            Component::ParentDir | Component::CurDir => return Err("Use a filename or a full destination path without relative components."),
            Component::Normal(Part) => {
                let Name = Part.to_str().ok_or("Enter a valid filename.")?;
                ValidateComponent(Name).map_err(|_| "This path contains a reserved, invalid or overly long Windows name.")?;
            }
            _ => {}
        }
    }
    let mut Output = if Typed.is_absolute() && Typed.file_name().is_some() {
        Typed.to_owned()
    } else if Typed.file_name() == Some(Typed.as_os_str()) {
        Directory.join(Typed)
    } else {
        return Err("Enter a filename or a full path, including the drive or network share.");
    };
    if Output.extension().is_none() {
        Output.as_mut_os_string().push(".");
        Output.as_mut_os_string().push(Format.Extension());
    }
    if Detect(&Output) != Some(Format) {
        return Err("The filename extension does not match the chosen archive format.");
    }
    if Output.file_name().is_none_or(|Name| std::os::windows::ffi::OsStrExt::encode_wide(Name).count() > 255) {
        return Err("The archive filename is too long. Choose a shorter name.");
    }
    if Inputs.iter().any(|Input| IsSameOrInside(&Output, Input)) {
        return Err("Choose a destination outside the selected files and folders.");
    }
    if !Output.parent().is_some_and(Path::is_dir) {
        return Err("The destination folder does not exist or is not accessible.");
    }
    match Output.symlink_metadata() {
        Ok(_) => Err("This name is already in use. Existing files are not replaced."),
        Err(Error) if Error.kind() == std::io::ErrorKind::NotFound => Ok(Output),
        Err(_) => Err("The destination cannot be checked. Choose another name or folder."),
    }
}
