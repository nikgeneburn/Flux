use super::{Code, Engine, OwnedHandle, Phase};
use crate::FileSystem::{AttributeDirectory, AttributeReparsePoint, ErrorText};
use std::ffi::OsString;
use std::mem::{offset_of, size_of, size_of_val};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::atomic::Ordering;
use windows::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows::Wdk::Storage::FileSystem::{
    FILE_ID_EXTD_DIR_INFORMATION, FILE_NON_DIRECTORY_FILE, FILE_NO_INTERMEDIATE_BUFFERING, FILE_OPEN_NO_RECALL, FILE_OPEN_REPARSE_POINT, FILE_STREAM_INFORMATION,
    FILE_SYNCHRONOUS_IO_NONALERT, FILE_WRITE_THROUGH, FileIdExtdDirectoryInformation, FileStreamInformation, NtOpenFile, NtQueryDirectoryFile, NtQueryInformationFile,
};
use windows::Win32::Foundation::{
    HANDLE, NTSTATUS, OBJ_DONT_REPARSE, RtlNtStatusToDosError, STATUS_BUFFER_OVERFLOW, STATUS_BUFFER_TOO_SMALL, STATUS_END_OF_FILE, STATUS_NO_MORE_FILES, STATUS_SUCCESS,
    UNICODE_STRING,
};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, DELETE, FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_SPARSE_FILE, FILE_ATTRIBUTE_TAG_INFO, FILE_BEGIN,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_FORCE_IMAGE_SECTION_CHECK, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO,
    FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO,
    FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STORAGE_INFO, FILE_TRAVERSE, FILE_WRITE_DATA,
    FileAttributeTagInfo, FileDispositionInfo, FileDispositionInfoEx, FileIdInfo, FileStorageInfo, FlushFileBuffers, GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileSizeEx,
    GetFinalPathNameByHandleW, GetVolumeInformationByHandleW, OPEN_EXISTING, ReadFile, SYNCHRONIZE, SetFileInformationByHandle, SetFilePointerEx, VOLUME_NAME_GUID, WriteFile,
};
use windows::Win32::System::IO::IO_STATUS_BLOCK;
use windows::Win32::System::SystemServices::{FILE_NAMED_STREAMS, FILE_SUPPORTS_POSIX_UNLINK_RENAME, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK};
use windows::Win32::System::WindowsProgramming::{DRIVE_FIXED, DRIVE_REMOVABLE};
use windows::core::{PCWSTR, PWSTR};

const Chunk: usize = 1 << 20;
const Patterns: [Option<u8>; 3] = [Some(0x00), Some(0xFF), None];
const NonLocal: &str = "Secure delete requires a file or folder on a local drive, not a whole drive, network share or device.";
const Special: &str = "Cloud, read-only and special items cannot be securely deleted.";
const Changed: &str = "The item or its streams changed. It was not deleted.";
const StreamError: &str = "The file system could not identify every data stream. The item was not deleted.";
const Cancelled: &str = "Cancelled.";
const Unavailable: u32 = FILE_ATTRIBUTE_DEVICE.0 | FILE_ATTRIBUTE_OFFLINE.0 | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS.0 | FILE_ATTRIBUTE_RECALL_ON_OPEN.0;
const UnsupportedData: u32 = FILE_ATTRIBUTE_COMPRESSED.0 | FILE_ATTRIBUTE_ENCRYPTED.0 | FILE_ATTRIBUTE_SPARSE_FILE.0;

struct Buffers {
    Write: Vec<u8>,
    Read: Vec<u8>,
    Records: Vec<u64>,
}

struct Volume {
    NamedStreams: bool,
    ImmediateUnlink: bool,
    Alignment: usize,
}

struct Stream {
    Name: Vec<u16>,
    Size: u64,
    Writer: Option<OwnedHandle>,
    Reader: OwnedHandle,
}

struct Node {
    Handle: OwnedHandle,
    Streams: Vec<Stream>,
    Directory: bool,
}

fn Win32(Error: windows::core::Error) -> String {
    ErrorText(Code(&Error))
}

fn Random(Output: &mut [u8]) -> Result<(), String> {
    let Status = unsafe { BCryptGenRandom(None, Output, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if Status.is_ok() { Ok(()) } else { Err(format!("The system random number generator failed (0x{:08X})", Status.0 as u32)) }
}

fn Native(Status: NTSTATUS) -> Result<(), String> {
    if Status == STATUS_SUCCESS { Ok(()) } else { Err(ErrorText(unsafe { RtlNtStatusToDosError(Status) })) }
}

fn ValidName(Name: &[u16]) -> bool {
    !Name.is_empty() && Name != [46] && Name != [46, 46] && !Name.iter().any(|Unit| matches!(Unit, 0 | 47 | 58 | 92))
}

fn Relative(Parent: HANDLE, Name: &[u16], Access: u32, Share: FILE_SHARE_MODE, Options: u32) -> Result<OwnedHandle, u32> {
    let Length = u16::try_from(size_of_val(Name)).map_err(|_| windows::Win32::Foundation::ERROR_FILENAME_EXCED_RANGE.0)?;
    let Name = UNICODE_STRING { Length, MaximumLength: Length, Buffer: PWSTR(Name.as_ptr().cast_mut()) };
    let Attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: Parent,
        ObjectName: &Name,
        Attributes: OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut Handle = HANDLE::default();
    let Options = FILE_SYNCHRONOUS_IO_NONALERT.0 | FILE_OPEN_REPARSE_POINT.0 | FILE_OPEN_NO_RECALL.0 | Options;
    let Status = unsafe { NtOpenFile(&mut Handle, Access | SYNCHRONIZE.0, &Attributes, &mut IO_STATUS_BLOCK::default(), Share.0, Options) };
    if Status == STATUS_SUCCESS { Ok(OwnedHandle(Handle, false)) } else { Err(unsafe { RtlNtStatusToDosError(Status) }) }
}

fn Details(Handle: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION, String> {
    let mut Data = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(Handle, &mut Data) }.map_err(Win32)?;
    Ok(Data)
}

fn Identity(Handle: HANDLE) -> Result<FILE_ID_INFO, String> {
    let mut Id = FILE_ID_INFO::default();
    unsafe { GetFileInformationByHandleEx(Handle, FileIdInfo, (&raw mut Id).cast(), size_of_val(&Id) as u32) }.map_err(Win32)?;
    Ok(Id)
}

fn SingleLink(Data: &BY_HANDLE_FILE_INFORMATION) -> Result<(), String> {
    match Data.nNumberOfLinks {
        1 => Ok(()),
        0 => Err(Changed.to_string()),
        Count => Err(format!("This item has {Count} hard links. Overwriting it would affect its other names.")),
    }
}

fn Writable(Handle: HANDLE) -> Result<(), String> {
    let Data = Details(Handle)?;
    if Data.dwFileAttributes & (AttributeReparsePoint | FILE_ATTRIBUTE_READONLY.0 | Unavailable | UnsupportedData) != 0 {
        return Err("This stream is compressed, encrypted, sparse, read-only or otherwise unsuitable for overwriting.".to_string());
    }
    SingleLink(&Data)
}

fn Parents(Item: &Path) -> Result<(Vec<OwnedHandle>, Vec<u16>, Volume), String> {
    let mut Parts = Item.components();
    let Some(Component::Prefix(First)) = Parts.next() else { return Err(NonLocal.to_string()) };
    let (Prefix::Disk(Drive) | Prefix::VerbatimDisk(Drive)) = First.kind() else { return Err(NonLocal.to_string()) };
    if !Drive.is_ascii_alphabetic() || Parts.next() != Some(Component::RootDir) || Parts.as_path().as_os_str().is_empty() {
        return Err(NonLocal.to_string());
    }
    let DriveRoot = [Drive as u16, 58, 92, 0];
    if !matches!(unsafe { GetDriveTypeW(PCWSTR(DriveRoot.as_ptr())) }, DRIVE_FIXED | DRIVE_REMOVABLE) {
        return Err(NonLocal.to_string());
    }
    let Access = FILE_TRAVERSE.0 | FILE_READ_ATTRIBUTES.0;
    let Share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let Root = unsafe { CreateFileW(PCWSTR(DriveRoot.as_ptr()), Access, Share, None, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, None) }
        .map(|Handle| OwnedHandle(Handle, false))
        .map_err(Win32)?;
    if Details(Root.0)?.dwFileAttributes & (AttributeDirectory | AttributeReparsePoint | Unavailable) != AttributeDirectory {
        return Err(NonLocal.to_string());
    }
    let mut Guid = [0u16; 64];
    let Length = unsafe { GetFinalPathNameByHandleW(Root.0, &mut Guid, VOLUME_NAME_GUID) } as usize;
    let Some(Name) = Guid.get(..Length) else { return Err(NonLocal.to_string()) };
    let Name = Name.strip_suffix(&[b'\\' as u16]).unwrap_or(Name);
    if Name.len() != 48 || !Name[..11].iter().copied().eq(r"\\?\Volume{".encode_utf16()) || Name.last() != Some(&(b'}' as u16)) {
        return Err(NonLocal.to_string());
    }
    let mut Flags = 0;
    unsafe { GetVolumeInformationByHandleW(Root.0, None, None, None, Some(&mut Flags), None) }.map_err(Win32)?;
    let mut Storage = FILE_STORAGE_INFO::default();
    unsafe { GetFileInformationByHandleEx(Root.0, FileStorageInfo, (&raw mut Storage).cast(), size_of_val(&Storage) as u32) }.map_err(Win32)?;
    let Alignment = Storage.LogicalBytesPerSector.max(Storage.PhysicalBytesPerSectorForAtomicity).max(Storage.PhysicalBytesPerSectorForPerformance) as usize;
    if !Alignment.is_power_of_two() || Alignment > Chunk || Storage.LogicalBytesPerSector == 0 || Alignment % Storage.LogicalBytesPerSector as usize != 0 {
        return Err("The drive did not report a supported alignment for verification.".to_string());
    }
    let Volume = Volume { NamedStreams: Flags & FILE_NAMED_STREAMS != 0, ImmediateUnlink: Flags & FILE_SUPPORTS_POSIX_UNLINK_RENAME != 0, Alignment };
    let mut Parents = vec![Root];
    let mut Parts = Parts.peekable();
    while let Some(Part) = Parts.next() {
        let Component::Normal(Part) = Part else { return Err(NonLocal.to_string()) };
        let Name: Vec<_> = Part.encode_wide().collect();
        if !ValidName(&Name) {
            return Err(NonLocal.to_string());
        }
        if Parts.peek().is_none() {
            return Ok((Parents, Name, Volume));
        }
        let Dir = Relative(Parents.last().unwrap().0, &Name, Access, Share, 0).map_err(ErrorText)?;
        if Details(Dir.0)?.dwFileAttributes & (AttributeDirectory | AttributeReparsePoint | Unavailable) != AttributeDirectory {
            return Err("Secure delete will not traverse a link, archive, cloud or special folder.".to_string());
        }
        Parents.push(Dir);
    }
    Err(NonLocal.to_string())
}

fn NextChild(Directory: HANDLE, Buffer: &mut [u64; 96]) -> Result<Option<(&[u16], [u8; 16])>, String> {
    let Start = offset_of!(FILE_ID_EXTD_DIR_INFORMATION, FileName);
    loop {
        let mut Io = IO_STATUS_BLOCK::default();
        let Status = unsafe {
            NtQueryDirectoryFile(Directory, None, None, None, &mut Io, Buffer.as_mut_ptr().cast(), size_of_val(Buffer) as u32, FileIdExtdDirectoryInformation, true, None, false)
        };
        if Status == STATUS_NO_MORE_FILES {
            return Ok(None);
        }
        Native(Status)?;
        let Data = unsafe { &*Buffer.as_ptr().cast::<FILE_ID_EXTD_DIR_INFORMATION>() };
        let Length = Data.FileNameLength as usize;
        if Data.NextEntryOffset != 0 || Io.Information > size_of_val(Buffer) || Io.Information < Start || Length > Io.Information - Start || !Length.is_multiple_of(2) {
            return Err(Changed.to_string());
        }
        let Name = unsafe { std::slice::from_raw_parts(Buffer.as_ptr().cast::<u16>().add(Start / 2), Length / 2) };
        if Name == [46] || Name == [46, 46] {
            continue;
        }
        if !ValidName(Name) || Data.FileId.Identifier == [0; 16] {
            return Err(Changed.to_string());
        }
        return Ok(Some((Name, Data.FileId.Identifier)));
    }
}

fn StreamList(Handle: HANDLE, Directory: bool, Named: bool, Memory: &mut Buffers) -> Result<Vec<(Vec<u16>, u64)>, String> {
    if !Named {
        return if Directory { Ok(Vec::new()) } else { Ok(vec![(Vec::new(), Size(Handle)?)]) };
    }
    let Records = &mut Memory.Records;
    let Used = loop {
        let mut Io = IO_STATUS_BLOCK::default();
        let Bytes = size_of_val(Records.as_slice());
        let Status = unsafe { NtQueryInformationFile(Handle, &mut Io, Records.as_mut_ptr().cast(), Bytes as u32, FileStreamInformation) };
        if Status == STATUS_BUFFER_OVERFLOW || Status == STATUS_BUFFER_TOO_SMALL {
            if Bytes >= 16 << 20 {
                return Err(StreamError.to_string());
            }
            Records.resize(Records.len() * 2, 0);
            continue;
        }
        if Status == STATUS_END_OF_FILE {
            return Ok(Vec::new());
        }
        Native(Status).map_err(|Message| format!("Cannot enumerate data streams: {Message}"))?;
        if Io.Information > Bytes {
            return Err(StreamError.to_string());
        }
        break Io.Information;
    };
    let mut Output = Vec::new();
    let mut Offset = 0;
    let Start = offset_of!(FILE_STREAM_INFORMATION, StreamName);
    while Offset < Used {
        if Used - Offset < Start || !Offset.is_multiple_of(8) {
            return Err(StreamError.to_string());
        }
        let Ptr = unsafe { Records.as_ptr().cast::<u8>().add(Offset) };
        let Record = Ptr.cast::<FILE_STREAM_INFORMATION>();
        let (Next, Length, Size) = unsafe { ((*Record).NextEntryOffset as usize, (*Record).StreamNameLength as usize, (*Record).StreamSize) };
        let Available = if Next == 0 { Used - Offset } else { Next };
        if Next != 0 && Next >= Used - Offset || Available < Start || Length > Available - Start || !Length.is_multiple_of(2) || Size < 0 {
            return Err(StreamError.to_string());
        }
        let Name = unsafe { std::slice::from_raw_parts(Ptr.add(Start).cast::<u16>(), Length / 2) };
        let Body = if Name.is_empty() {
            Name
        } else {
            let (Rest, Type) = Name.split_last_chunk::<6>().ok_or(StreamError)?;
            if !Type.iter().copied().eq(":$DATA".encode_utf16()) {
                return Err(StreamError.to_string());
            }
            Rest.strip_prefix(&[b':' as u16]).ok_or(StreamError)?
        };
        let Name = if Body.is_empty() { Vec::new() } else if ValidName(Body) { Name.to_vec() } else { return Err(StreamError.to_string()) };
        Output.push((Name, Size as u64));
        Offset += Available;
    }
    Output.sort_unstable_by(|A, B| A.0.cmp(&B.0));
    if Output.windows(2).any(|Pair| Pair[0].0 == Pair[1].0) {
        return Err(StreamError.to_string());
    }
    Ok(Output)
}

fn Size(Handle: HANDLE) -> Result<u64, String> {
    let mut Length = 0;
    unsafe { GetFileSizeEx(Handle, &mut Length) }.map_err(Win32)?;
    u64::try_from(Length).map_err(|_| Changed.to_string())
}

fn Remove(Handle: HANDLE, Volume: &Volume) -> Result<(), String> {
    if Volume.ImmediateUnlink {
        let Disposition = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_INFO_EX_FLAGS(FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0 | FILE_DISPOSITION_FLAG_FORCE_IMAGE_SECTION_CHECK.0),
        };
        return unsafe { SetFileInformationByHandle(Handle, FileDispositionInfoEx, (&raw const Disposition).cast(), size_of_val(&Disposition) as u32) }.map_err(Win32);
    }
    let Disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    unsafe { SetFileInformationByHandle(Handle, FileDispositionInfo, (&raw const Disposition).cast(), size_of_val(&Disposition) as u32) }.map_err(Win32)
}

fn OpenBase(Parent: HANDLE, Name: &[u16]) -> Result<OwnedHandle, u32> {
    let Access = FILE_READ_DATA.0 | FILE_WRITE_DATA.0 | FILE_READ_ATTRIBUTES.0 | DELETE.0;
    Relative(Parent, Name, Access, FILE_SHARE_READ, FILE_WRITE_THROUGH.0)
}

fn Prepare(Base: OwnedHandle, Parent: HANDLE, Name: &[u16], Expected: Option<[u8; 16]>, Volume: &Volume, Memory: &mut Buffers, OpenError: &mut dyn FnMut(u32) -> String) -> Result<Option<Node>, String> {
    let Access = FILE_READ_DATA.0 | FILE_WRITE_DATA.0 | FILE_READ_ATTRIBUTES.0;
    let Id = Identity(Base.0)?;
    if Expected.is_some_and(|Expected| Id.FileId.Identifier != Expected) {
        return Err(Changed.to_string());
    }
    let Data = Details(Base.0)?;
    let Attributes = Data.dwFileAttributes;
    let Directory = Attributes & AttributeDirectory != 0;
    if Attributes & (Unavailable | FILE_ATTRIBUTE_READONLY.0) != 0 {
        return Err(Special.to_string());
    }
    SingleLink(&Data)?;
    if Attributes & AttributeReparsePoint != 0 {
        let mut Tag = FILE_ATTRIBUTE_TAG_INFO::default();
        unsafe { GetFileInformationByHandleEx(Base.0, FileAttributeTagInfo, (&raw mut Tag).cast(), size_of_val(&Tag) as u32) }.map_err(Win32)?;
        if !matches!(Tag.ReparseTag, IO_REPARSE_TAG_MOUNT_POINT | IO_REPARSE_TAG_SYMLINK) {
            return Err(Special.to_string());
        }
        if StreamList(Base.0, Directory, Volume.NamedStreams, Memory)?.iter().any(|(Name, Size)| !Name.is_empty() || *Size != 0) {
            return Err("This link has its own data streams. It was not deleted.".to_string());
        }
        Remove(Base.0, Volume)?;
        return Ok(None);
    }
    if Attributes & UnsupportedData != 0 {
        return Err("Compressed, encrypted and sparse items are left untouched.".to_string());
    }
    let List = StreamList(Base.0, Directory, Volume.NamedStreams, Memory)?;
    if List.first().is_some_and(|Entry| Entry.0.is_empty()) == Directory {
        return Err(StreamError.to_string());
    }
    let mut Streams = Vec::with_capacity(List.len());
    let mut Named = Vec::new();
    let AllShares = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    for (Suffix, Length) in List {
        let Full = if Suffix.is_empty() {
            Name
        } else {
            Named.clear();
            Named.extend_from_slice(Name);
            Named.extend_from_slice(&Suffix);
            &Named
        };
        let Writer = if Suffix.is_empty() {
            None
        } else {
            Some(Relative(Parent, Full, Access, FILE_SHARE_READ | FILE_SHARE_DELETE, FILE_NON_DIRECTORY_FILE.0 | FILE_WRITE_THROUGH.0).map_err(&mut *OpenError)?)
        };
        let WriterHandle = Writer.as_ref().unwrap_or(&Base).0;
        let Reader = Relative(Parent, Full, FILE_READ_DATA.0 | FILE_READ_ATTRIBUTES.0, AllShares, FILE_NON_DIRECTORY_FILE.0 | FILE_NO_INTERMEDIATE_BUFFERING.0)
            .map_err(|Value| format!("Cannot open the stream for verification: {}", OpenError(Value)))?;
        if Identity(Reader.0)? != Id || Writer.is_some() && Identity(WriterHandle)? != Id || Size(WriterHandle)? != Length || Size(Reader.0)? != Length {
            return Err(Changed.to_string());
        }
        if Writer.is_some() {
            Writable(WriterHandle)?;
        }
        Streams.push(Stream { Name: Suffix, Size: Length, Writer, Reader });
    }
    Ok(Some(Node { Handle: Base, Streams, Directory }))
}

fn Verify(Reader: HANDLE, Offset: u64, Expected: &[u8], Buffer: &mut [u8]) -> Result<(), String> {
    unsafe { SetFilePointerEx(Reader, Offset as i64, None, FILE_BEGIN) }.map_err(Win32)?;
    let mut Read = 0;
    unsafe { ReadFile(Reader, Some(Buffer), Some(&mut Read), None) }.map_err(Win32)?;
    if Read as usize == Expected.len() && Buffer.get(..Expected.len()) == Some(Expected) {
        Ok(())
    } else {
        Err("Verification failed. The bytes read back do not match the random pass. The item was not deleted.".to_string())
    }
}

fn WriteBlock(Base: HANDLE, Writer: HANDLE, Bytes: &[u8]) -> Result<(), String> {
    Writable(Base)?;
    let mut Written = 0;
    unsafe { WriteFile(Writer, Some(Bytes), Some(&mut Written), None) }.map_err(Win32)?;
    if Written as usize != Bytes.len() {
        return Err("The disk did not accept the full write. The item was not deleted.".to_string());
    }
    Writable(Base)
}

fn Overwrite(Worker: &Engine, Memory: &mut Buffers, Base: HANDLE, Stream: &Stream, Alignment: usize) -> Result<(), String> {
    let Handle = Stream.Writer.as_ref().map_or(Base, |Writer| Writer.0);
    let Start = Memory.Read.as_ptr().align_offset(Alignment);
    for Pattern in Patterns {
        unsafe { SetFilePointerEx(Handle, 0, None, FILE_BEGIN) }.map_err(Win32)?;
        let mut Offset = 0;
        while Offset < Stream.Size {
            if Worker.State.IsCancelled() {
                return Err(Cancelled.to_string());
            }
            let Length = (Stream.Size - Offset).min(Chunk as u64) as usize;
            match Pattern {
                Some(Byte) => Memory.Write[..Length].fill(Byte),
                None => Random(&mut Memory.Write[..Length])?,
            }
            WriteBlock(Base, Handle, &Memory.Write[..Length])?;
            if Pattern.is_none() {
                unsafe { FlushFileBuffers(Handle) }.map_err(Win32)?;
                let Request = Length.next_multiple_of(Alignment);
                Verify(Stream.Reader.0, Offset, &Memory.Write[..Length], &mut Memory.Read[Start..Start + Request])?;
            }
            Offset += Length as u64;
            Worker.State.BytesDone.fetch_add(Length as u64, Ordering::Relaxed);
            Worker.State.Report();
        }
        if Pattern.is_some() && Stream.Size != 0 {
            unsafe { FlushFileBuffers(Handle) }.map_err(Win32)?;
        }
    }
    Ok(())
}

fn RemoveUnchanged(Node: &Node, Volume: &Volume, Memory: &mut Buffers) -> Result<(), String> {
    Writable(Node.Handle.0)?;
    let List = StreamList(Node.Handle.0, Node.Directory, Volume.NamedStreams, Memory)?;
    if List.len() != Node.Streams.len() || !List.iter().zip(&Node.Streams).all(|((Name, Size), Data)| *Name == Data.Name && *Size == Data.Size) {
        return Err(Changed.to_string());
    }
    Remove(Node.Handle.0, Volume)
}

fn Finish(Worker: &Engine, Memory: &mut Buffers, Node: &Node, Volume: &Volume) -> Result<(), String> {
    Node.Streams.iter()
        .try_for_each(|Stream| Overwrite(Worker, Memory, Node.Handle.0, Stream, Volume.Alignment))
        .and_then(|()| if Worker.State.IsCancelled() { Err(Cancelled.to_string()) } else { RemoveUnchanged(Node, Volume, Memory) })
        .map_err(|Message| format!("{Message} The item may be partly overwritten."))
}

fn Visit(Worker: &mut Engine, Memory: &mut Buffers, Volume: &Volume, Parent: HANDLE, Name: &[u16], Id: Option<[u8; 16]>, Item: &Path) -> Result<Option<Node>, String> {
    Worker.State.SetCurrent(Item);
    Worker.State.AddTotals(1, 0);
    if Worker.State.IsCancelled() {
        return Err(Cancelled.to_string());
    }
    let Original = if Id.is_none() { Worker.OriginalStamp(Item) } else { None };
    let mut OpenError = |Value| {
        if super::Locks::IsLock(Value) {
            Worker.Result.Locked.Files.push(Item.to_path_buf());
            Worker.Result.Locked.Known(Item, None, Original, Value);
        }
        ErrorText(Value)
    };
    let Base = OpenBase(Parent, Name).map_err(&mut OpenError)?;
    if Worker.Guards.as_ref().is_some_and(|Guard| !Guard.MatchesHandle(Item, Base.0)) {
        return Err(Changed.to_owned());
    }
    if let Some(Node) = Prepare(Base, Parent, Name, Id, Volume, Memory, &mut OpenError)? {
        for Stream in &Node.Streams {
            Worker.State.AddTotals(0, Stream.Size.saturating_mul(Patterns.len() as u64));
        }
        if Node.Directory {
            return Ok(Some(Node));
        }
        Finish(Worker, Memory, &Node, Volume)?;
    }
    Worker.State.AddItems(1);
    Worker.State.Report();
    Ok(None)
}

fn Tree(Worker: &mut Engine, Memory: &mut Buffers, Item: &Path) -> Result<bool, String> {
    let (Parents, Name, Volume) = Parents(Item)?;
    Memory.Read.resize(Chunk + Volume.Alignment - 1, 0);
    let Some(Root) = Visit(Worker, Memory, &Volume, Parents.last().unwrap().0, &Name, None, Item)? else { return Ok(true) };
    let mut Path = Item.to_path_buf();
    let mut Stack = vec![(Root, Worker.Result.Errors.len())];
    let mut DirectoryBuffer = [0u64; 96];
    loop {
        if Worker.State.IsCancelled() {
            return Err(Cancelled.to_string());
        }
        let Parent = Stack.last().unwrap().0.Handle.0;
        match NextChild(Parent, &mut DirectoryBuffer) {
            Ok(Some((Name, Id))) => {
                Path.push(OsString::from_wide(Name));
                match Visit(Worker, Memory, &Volume, Parent, Name, Some(Id), &Path) {
                    Ok(Some(Dir)) => {
                        Stack.push((Dir, Worker.Result.Errors.len()));
                        continue;
                    }
                    Ok(None) => {}
                    Err(Message) => Worker.FailText(&Path, &Message),
                }
                Path.pop();
                continue;
            }
            Ok(None) => {}
            Err(Message) => Worker.FailText(&Path, &Message),
        }
        let (Dir, Before) = Stack.pop().unwrap();
        Worker.State.SetCurrent(&Path);
        if Worker.Result.Errors.len() == Before {
            if let Err(Message) = Finish(Worker, Memory, &Dir, &Volume) {
                Worker.FailText(&Path, &Message);
            }
        }
        Worker.State.AddItems(1);
        Worker.State.Report();
        if Stack.is_empty() {
            return Ok(Worker.Result.Errors.len() == Before);
        }
        Path.pop();
    }
}

pub(super) fn Run(Worker: &mut Engine, Items: &[PathBuf]) {
    Worker.State.SetPhase(Phase::Working);
    Worker.State.Report();
    let mut Memory = Buffers { Write: vec![0; Chunk], Read: Vec::new(), Records: vec![0; 512] };
    for Item in Items {
        if Worker.State.IsCancelled() {
            break;
        }
        match Tree(Worker, &mut Memory, Item) {
            Ok(true) => Worker.Result.Removed.push(Item.clone()),
            Ok(false) => {}
            Err(Message) => Worker.FailText(Item, &Message),
        }
    }
}

#[cfg(test)]
mod Tests {
    use super::*;
    use super::super::{Notification, Operation, Request, Summary};
    use std::fs;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    struct Sandbox(PathBuf);

    impl Sandbox {
        fn New() -> Self {
            let mut Nonce = [0u8; 16];
            Random(&mut Nonce).unwrap();
            let Root = std::env::temp_dir().join(format!("Flux-Shred-{:032x}", u128::from_le_bytes(Nonce)));
            fs::create_dir(&Root).unwrap();
            Self(Root)
        }

        fn Junction(&self) -> PathBuf {
            let Outcome = std::process::Command::new("cmd.exe")
                .args(["/d", "/c", "mklink", "/j", "link", "outside"])
                .current_dir(&self.0)
                .output()
                .unwrap();
            assert!(Outcome.status.success(), "{}", String::from_utf8_lossy(&Outcome.stderr));
            self.0.join("link")
        }
    }

    impl Drop for Sandbox {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn Delete(Item: &Path) -> Summary {
        let (Send, Receive) = mpsc::channel();
        let Notify = Arc::new(move |Event| {
            if let Notification::Finished { Summary, .. } = Event {
                Send.send(Summary).unwrap();
            }
        });
        let _Running = Operation::Start(1, Request::SecureDelete(vec![Item.to_path_buf()]), 0, Notify, None, Vec::new()).unwrap();
        Receive.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn NestedFilesAndDirectoryStreams() {
        let Temp = Sandbox::New();
        let Selected = Temp.0.join("selected");
        let Nested = Selected.join("nested");
        fs::create_dir_all(&Nested).unwrap();
        fs::write(Nested.join("file"), vec![91; Chunk + 17]).unwrap();
        fs::write(Nested.join("empty"), []).unwrap();
        fs::write(Nested.join("file:first"), b"file stream").unwrap();
        fs::write(Selected.join("nested:second"), b"folder stream").unwrap();
        fs::write(Temp.0.join("keep"), b"neighbor").unwrap();
        let Result = Delete(&Selected);
        assert!(Result.Errors.is_empty(), "{:?}", Result.Errors);
        assert_eq!(Result.Removed, [Selected.clone()]);
        assert!(!Selected.exists());
        assert_eq!(fs::read(Temp.0.join("keep")).unwrap(), b"neighbor");
    }

    #[test]
    fn LockedAlternateStreamPreservesFile() {
        let Temp = Sandbox::New();
        let File = Temp.0.join("file");
        let Stream = Temp.0.join("file:locked");
        fs::write(&File, b"original contents").unwrap();
        fs::write(&Stream, b"alternate contents").unwrap();
        let Lock = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE.0).open(&Stream).unwrap();
        let mut Result = Delete(&File);
        drop(Lock);
        assert!(!Result.Errors.is_empty());
        assert!(Result.Removed.is_empty());
        assert_eq!(Result.Locked.Files, [File.clone()]);
        assert!(Result.Locked.TakeRetry(&Result.Request).is_some());
        assert_eq!(fs::read(&File).unwrap(), b"original contents");
        assert_eq!(fs::read(&Stream).unwrap(), b"alternate contents");
    }

    #[test]
    fn LockedDirectoryStreamPreservesChildren() {
        let Temp = Sandbox::New();
        let Dir = Temp.0.join("folder");
        fs::create_dir(&Dir).unwrap();
        let Child = Dir.join("child");
        fs::write(&Child, b"child contents").unwrap();
        let Stream = Temp.0.join("folder:locked");
        fs::write(&Stream, b"folder contents").unwrap();
        let Lock = fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE.0).open(&Stream).unwrap();
        let Result = Delete(&Dir);
        drop(Lock);
        assert!(!Result.Errors.is_empty());
        assert!(Result.Removed.is_empty());
        assert_eq!(fs::read(Child).unwrap(), b"child contents");
        assert_eq!(fs::read(Stream).unwrap(), b"folder contents");
    }

    #[test]
    fn VerificationRejectsWrongOrMissingBytes() {
        let Temp = Sandbox::New();
        let Path = Temp.0.join("data");
        fs::write(&Path, b"12345").unwrap();
        let Reader = fs::File::open(&Path).unwrap();
        let Handle = HANDLE(Reader.as_raw_handle());
        let mut Buffer = [0; 3];
        assert!(Verify(Handle, 2, b"345", &mut Buffer).is_ok());
        assert!(Verify(Handle, 2, b"349", &mut Buffer).is_err());
        assert!(Verify(Handle, 3, b"455", &mut Buffer).is_err());
        let Writer = fs::OpenOptions::new().write(true).open(&Path).unwrap();
        assert!(Verify(HANDLE(Writer.as_raw_handle()), 2, b"345", &mut Buffer).is_err());
    }

    #[test]
    fn ReplacedDirectoryEntryIsRefused() {
        let Temp = Sandbox::New();
        let Selected = Temp.0.join("entry");
        let Original = Temp.0.join("original");
        fs::write(&Selected, b"original").unwrap();
        let (Ancestors, Name, Volume) = Parents(&Selected).unwrap();
        let Parent = Ancestors.last().unwrap().0;
        let Held = fs::File::open(&Selected).unwrap();
        let First = Identity(HANDLE(Held.as_raw_handle())).unwrap();
        fs::rename(&Selected, &Original).unwrap();
        fs::write(&Selected, b"replacement").unwrap();
        let mut Memory = Buffers { Write: Vec::new(), Read: Vec::new(), Records: vec![0; 512] };
        assert!(Prepare(OpenBase(Parent, &Name).unwrap(), Parent, &Name, Some(First.FileId.Identifier), &Volume, &mut Memory, &mut ErrorText).is_err());
        assert_eq!(fs::read(Original).unwrap(), b"original");
        assert_eq!(fs::read(Selected).unwrap(), b"replacement");
    }

    #[test]
    fn LateHardLinkStopsFurtherWritesAndRemoval() {
        let Temp = Sandbox::New();
        let Selected = Temp.0.join("selected");
        fs::write(&Selected, b"keep intact").unwrap();
        let (Ancestors, Name, Volume) = Parents(&Selected).unwrap();
        let mut Memory = Buffers { Write: Vec::new(), Read: Vec::new(), Records: vec![0; 512] };
        let Parent = Ancestors.last().unwrap().0;
        let Guard = Prepare(OpenBase(Parent, &Name).unwrap(), Parent, &Name, None, &Volume, &mut Memory, &mut ErrorText).unwrap().unwrap();
        assert!(fs::rename(&Selected, Temp.0.join("renamed")).is_err());
        let Base = Guard.Handle.0;
        WriteBlock(Base, Base, b"12").unwrap();
        let Alias = Temp.0.join("alias");
        match fs::hard_link(&Selected, &Alias) {
            Ok(()) => {
                assert!(WriteBlock(Base, Base, b"34").is_err());
                assert!(RemoveUnchanged(&Guard, &Volume, &mut Memory).is_err());
                assert_eq!(fs::read(&Alias).unwrap(), b"12ep intact");
            }
            Err(Error) => assert_eq!(Error.raw_os_error(), Some(windows::Win32::Foundation::ERROR_SHARING_VIOLATION.0 as i32)),
        }
        drop(Guard);
        assert_eq!(fs::read(Selected).unwrap(), b"12ep intact");
    }

    #[test]
    fn UnexpectedStreamPreventsRemoval() {
        let Temp = Sandbox::New();
        let Selected = Temp.0.join("selected");
        fs::write(&Selected, []).unwrap();
        let (Ancestors, Name, Volume) = Parents(&Selected).unwrap();
        let mut Memory = Buffers { Write: Vec::new(), Read: Vec::new(), Records: vec![0; 512] };
        let Parent = Ancestors.last().unwrap().0;
        let Guard = Prepare(OpenBase(Parent, &Name).unwrap(), Parent, &Name, None, &Volume, &mut Memory, &mut ErrorText).unwrap().unwrap();
        let Added = Temp.0.join("selected:late");
        fs::write(&Added, b"new stream").unwrap();
        assert!(RemoveUnchanged(&Guard, &Volume, &mut Memory).is_err());
        drop(Guard);
        assert!(Selected.exists());
        assert_eq!(fs::read(Added).unwrap(), b"new stream");
    }

    #[test]
    fn SharedReaderDoesNotLeaveADeletedFolderVisible() {
        let Temp = Sandbox::New();
        let Dir = Temp.0.join("selected");
        fs::create_dir(&Dir).unwrap();
        let File = Dir.join("file");
        fs::write(&File, b"reader permitted deletion").unwrap();
        let Reader = fs::File::open(&File).unwrap();
        let Result = Delete(&Dir);
        assert!(Result.Errors.is_empty(), "{:?}", Result.Errors);
        assert!(fs::read_dir(&Temp.0).unwrap().next().is_none());
        drop(Reader);
    }

    #[test]
    fn HardLinkKeepsBothNamesAndContents() {
        let Temp = Sandbox::New();
        let Selected = Temp.0.join("selected");
        let Outside = Temp.0.join("outside");
        fs::create_dir(&Selected).unwrap();
        fs::write(&Outside, b"shared bytes").unwrap();
        fs::hard_link(&Outside, Selected.join("alias")).unwrap();
        let Result = Delete(&Selected);
        assert!(!Result.Errors.is_empty());
        assert!(Result.Removed.is_empty());
        assert_eq!(fs::read(Selected.join("alias")).unwrap(), b"shared bytes");
        assert_eq!(fs::read(Outside).unwrap(), b"shared bytes");
    }

    #[test]
    fn JunctionIsNeverTraversed() {
        let Temp = Sandbox::New();
        let Outside = Temp.0.join("outside");
        fs::create_dir(&Outside).unwrap();
        let Keep = Outside.join("keep");
        fs::write(&Keep, b"outside target").unwrap();
        let Junction = Temp.Junction();
        let Refused = Delete(&Junction.join("keep"));
        assert!(!Refused.Errors.is_empty());
        assert!(Refused.Removed.is_empty());
        assert_eq!(fs::read(&Keep).unwrap(), b"outside target");
        let Removed = Delete(&Junction);
        assert!(Removed.Errors.is_empty(), "{:?}", Removed.Errors);
        assert!(!Junction.exists());
        assert_eq!(fs::read(Keep).unwrap(), b"outside target");
    }
}
