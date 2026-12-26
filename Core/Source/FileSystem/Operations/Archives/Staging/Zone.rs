use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, GetVolumeInformationByHandleW};
use windows::Win32::System::SystemServices::FILE_NAMED_STREAMS;

const Limit: usize = 64 << 10;

fn Stream(Item: &Path) -> PathBuf {
    let mut Name = Item.as_os_str().to_owned();
    Name.push(":Zone.Identifier");
    Name.into()
}

fn Contents(File: &mut File) -> io::Result<Vec<u8>> {
    let Length = File.metadata()?.len();
    if Length > Limit as u64 { return Err(io::Error::other("The archive download mark exceeds the supported size.")); }
    let mut Bytes = Vec::with_capacity(Length as usize);
    File.take(Limit as u64 + 1).read_to_end(&mut Bytes)?;
    if Bytes.len() > Limit { return Err(io::Error::other("The archive download mark exceeds the supported size.")); }
    Ok(Bytes)
}

pub fn Read(Item: &Path, Base: &File) -> io::Result<Option<Vec<u8>>> {
    let Result = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0).open(Stream(Item));
    match Result {
        Ok(mut Mark) => Contents(&mut Mark).map(Some),
        Err(Problem) if Problem.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(Problem) => {
            let mut Flags = 0;
            let Check = unsafe { GetVolumeInformationByHandleW(HANDLE(Base.as_raw_handle()), None, None, None, Some(&mut Flags), None) };
            if Check.is_ok() && Flags & FILE_NAMED_STREAMS == 0 { Ok(None) } else {
                Err(io::Error::other(format!("Cannot read the archive's download mark: {Problem}")))
            }
        }
    }
}

fn Level(Bytes: &[u8]) -> Option<u8> {
    let Text = if Bytes.starts_with(&[0xff, 0xfe]) || Bytes.starts_with(&[0xfe, 0xff]) {
        let Little = Bytes[0] == 0xff;
        let mut Pairs = Bytes[2..].chunks_exact(2);
        if !Pairs.remainder().is_empty() { return None; }
        let Units = Pairs.by_ref().map(|Pair| if Little { u16::from_le_bytes([Pair[0], Pair[1]]) } else { u16::from_be_bytes([Pair[0], Pair[1]]) });
        Cow::Owned(char::decode_utf16(Units).collect::<Result<String, _>>().ok()?)
    } else {
        String::from_utf8_lossy(Bytes)
    };
    let mut InSection = false;
    let mut Number = None;
    for Line in Text.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if Line.starts_with('[') { InSection = Line.eq_ignore_ascii_case("[ZoneTransfer]"); continue; }
        if !InSection { continue; }
        if let Some((Key, Value)) = Line.split_once('=') && Key.trim().eq_ignore_ascii_case("ZoneId") {
            let Level = Value.trim().parse::<u8>().ok().filter(|&Level| Level <= 4)?;
            if Number.replace(Level).is_some() { return None; }
        }
    }
    Number
}

pub fn Apply(Item: &Path, Mark: &[u8]) -> io::Result<()> {
    let Stream = Stream(Item);
    let Apply = || -> io::Result<()> {
        let mut Settings = OpenOptions::new();
        Settings.read(true).write(true).share_mode(0).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
        match Settings.create_new(true).open(&Stream) {
            Ok(mut File) => File.write_all(Mark),
            Err(Problem) if Problem.kind() == io::ErrorKind::AlreadyExists => {
                let mut File = Settings.create_new(false).open(&Stream)?;
                let Previous = Contents(&mut File)?;
                if Previous == Mark { return Ok(()); }
                let (Some(Old), Some(New)) = (Level(&Previous), Level(Mark)) else {
                    return Err(io::Error::other("The existing and archive download marks cannot be safely compared."));
                };
                if Old >= New { return Ok(()); }
                File.rewind()?;
                File.write_all(Mark)?;
                File.set_len(Mark.len() as u64)
            }
            Err(Problem) => Err(Problem),
        }
    };
    Apply().map_err(|Problem| io::Error::other(format!("Cannot preserve the archive's download mark on {}: {Problem}", Item.display())))
}
