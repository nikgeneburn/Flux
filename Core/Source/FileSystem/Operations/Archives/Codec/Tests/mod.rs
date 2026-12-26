use super::{Create, Entry, Error, Format, Reader, Source};
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::windows::fs::MetadataExt;
use std::path::PathBuf;
use windows::Win32::System::Com::CoCreateGuid;

struct Scratch(PathBuf);

impl Scratch {
    fn New() -> io::Result<Self> {
        let Id = unsafe { CoCreateGuid() }?;
        let Root = std::env::temp_dir().join(format!("Flux.Codec.{Id:?}"));
        fs::create_dir(&Root)?;
        Ok(Self(Root))
    }

    fn Source(&self, Name: &str, Data: &[u8]) -> io::Result<Source> {
        let Path = self.0.join(Name);
        fs::write(&Path, Data)?;
        let Meta = fs::metadata(&Path)?;
        Ok(Source { Path, Name: Name.to_owned(), IsDir: false, Size: Meta.len(), Modified: Meta.last_write_time() })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn Member<'a>(Entries: &'a [Entry], Name: &str) -> Result<&'a Entry, Error> {
    Entries.iter().find(|Item| Item.Name == Name).ok_or_else(|| Error::Message(format!("No member named {Name}")))
}

#[test]
fn ZipUsesAes256AndCanRetryPassword() -> Result<(), Error> {
    let Work = Scratch::New()?;
    let Item = Work.Source("résumé.txt", b"the original payload")?;
    let Path = Work.0.join("encrypted.zip");
    let Password: Vec<u16> = "codec-test-pass".encode_utf16().collect();
    Create(&mut File::create_new(&Path)?, Format::Zip, &[Item], Some(&Password), &|| false, &|_, _| {})?;
    let Zip = fs::read(&Path)?;
    assert_eq!(&Zip[..4], b"PK\x03\x04");
    assert_eq!(u16::from_le_bytes([Zip[8], Zip[9]]), 99);
    let NameLen = u16::from_le_bytes([Zip[26], Zip[27]]) as usize;
    let ExtraLen = u16::from_le_bytes([Zip[28], Zip[29]]) as usize;
    let Extra = &Zip[30 + NameLen..30 + NameLen + ExtraLen];
    assert!(Extra.windows(5).any(|Value| Value == b"\x02\x00AE\x03" || Value == b"\x01\x00AE\x03"));
    let mut Plain = Reader::Open(File::open(&Path)?, Format::Zip, None, &|| false)?;
    let Entries = Plain.Entries(&|_, _| {})?;
    let Item = Member(&Entries, "résumé.txt")?;
    assert!(Item.Encrypted && !Item.Special && !Item.IsDir);
    assert_eq!(Item.Size, Some(20));
    assert!(matches!(Plain.Extract(Item.Index, &mut Vec::new()), Err(Error::NeedPassword)));
    let mut Wrong = Reader::Open(File::open(&Path)?, Format::Zip, Some(&[120]), &|| false)?;
    assert!(matches!(Wrong.Extract(Item.Index, &mut Vec::new()), Err(Error::NeedPassword)));
    let mut Correct = Reader::Open(File::open(&Path)?, Format::Zip, Some(&Password), &|| false)?;
    let mut Payload = Vec::new();
    Correct.Extract(Item.Index, &mut Payload)?;
    assert_eq!(Payload, b"the original payload");
    Ok(())
}

#[test]
fn SevenZipHidesNamesAndWritesOnlySelectedMembers() -> Result<(), Error> {
    let Work = Scratch::New()?;
    let Sources = [Work.Source("first.txt", b"first")?, Work.Source("skip.txt", b"skipped")?, Work.Source("third.txt", b"third")?];
    let Path = Work.0.join("encrypted.7z");
    let Password: Vec<u16> = "秘密 codec test".encode_utf16().collect();
    Create(&mut File::create_new(&Path)?, Format::SevenZip, &Sources, Some(&Password), &|| false, &|_, _| {})?;
    for Candidate in [None, Some(&[120][..])] {
        assert!(matches!(Reader::Open(File::open(&Path)?, Format::SevenZip, Candidate, &|| false), Err(Error::NeedPassword)));
    }
    let mut Correct = Reader::Open(File::open(&Path)?, Format::SevenZip, Some(&Password), &|| false)?;
    let Entries = Correct.Entries(&|_, _| {})?;
    let mut Selected = [Member(&Entries, "first.txt")?.Index, Member(&Entries, "third.txt")?.Index];
    Selected.sort_unstable();
    let mut Sink = |Index| -> io::Result<Box<dyn Write + Send>> {
        Ok(Box::new(File::create_new(Work.0.join(format!("out.{Index}")))?))
    };
    Correct.ExtractMany(&Selected, &mut Sink, &|_, _| {})?;
    for (Name, Contents) in [("first.txt", &b"first"[..]), ("third.txt", &b"third"[..])] {
        let Entry = Member(&Entries, Name)?;
        assert!(Entry.Encrypted && !Entry.Special);
        assert_eq!(fs::read(Work.0.join(format!("out.{}", Entry.Index)))?, Contents);
    }
    assert!(!Work.0.join(format!("out.{}", Member(&Entries, "skip.txt")?.Index)).exists());
    Ok(())
}

#[test]
fn CodecReturnsWriteFailuresWithoutReportingSuccess() -> Result<(), Error> {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> { Err(io::Error::other("fixture disk full")) }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    let Work = Scratch::New()?;
    let Path = Work.0.join("data.tar");
    Create(&mut File::create_new(&Path)?, Format::Tar, &[Work.Source("x.txt", b"uncompressed")?], None, &|| false, &|_, _| {})?;
    let mut Reader = Reader::Open(File::open(&Path)?, Format::Tar, None, &|| false)?;
    let Entries = Reader.Entries(&|_, _| {})?;
    assert!(matches!(Reader.Extract(Member(&Entries, "x.txt")?.Index, &mut Full), Err(Error::Message(Reason)) if Reason.contains("fixture disk full")));
    Ok(())
}

#[test]
fn DamagedZipAuthenticationTagIsNotAPasswordPrompt() -> Result<(), Error> {
    let Work = Scratch::New()?;
    let Path = Work.0.join("damaged.zip");
    let Password: Vec<u16> = "fixture-pass".encode_utf16().collect();
    Create(&mut File::create_new(&Path)?, Format::Zip, &[Work.Source("record.txt", b"valid test record")?], Some(&Password), &|| false, &|_, _| {})?;
    let mut Zip = fs::read(&Path)?;
    let Name = u16::from_le_bytes([Zip[26], Zip[27]]) as usize;
    let Extra = u16::from_le_bytes([Zip[28], Zip[29]]) as usize;
    let Packed = u32::from_le_bytes([Zip[18], Zip[19], Zip[20], Zip[21]]) as usize;
    assert!(Packed >= 10);
    Zip[30 + Name + Extra + Packed - 1] ^= 1;
    fs::write(&Path, Zip)?;
    let mut Reader = Reader::Open(File::open(Path)?, Format::Zip, Some(&Password), &|| false)?;
    assert!(matches!(Reader.Extract(0, &mut Vec::new()), Err(Error::Message(_))));
    Ok(())
}

#[test]
fn TarLinkAndDeviceMetadataIsNeverReportedAsOrdinaryData() -> Result<(), Error> {
    let Work = Scratch::New()?;
    let Path = Work.0.join("types.tar");
    let mut Tar = Vec::new();
    for (Name, Type) in [("normal", b'0'), ("symbolic", b'2'), ("hard", b'1'), ("device", b'3'), ("fifo", b'6')] {
        let mut Header = [0u8; 512];
        Header[..Name.len()].copy_from_slice(Name.as_bytes());
        Header[100..108].copy_from_slice(b"0000644\0");
        Header[108..116].copy_from_slice(b"0000000\0");
        Header[116..124].copy_from_slice(b"0000000\0");
        Header[124..136].copy_from_slice(b"00000000000\0");
        Header[136..148].copy_from_slice(b"00000000000\0");
        Header[148..156].fill(b' ');
        Header[156] = Type;
        if matches!(Type, b'1' | b'2') { Header[157..163].copy_from_slice(b"normal"); }
        Header[257..265].copy_from_slice(b"ustar\x0000");
        let Sum: usize = Header.iter().map(|&Byte| Byte as usize).sum();
        Header[148..156].copy_from_slice(format!("{Sum:06o}\0 ").as_bytes());
        Tar.extend(Header);
    }
    Tar.extend([0; 1024]);
    fs::write(&Path, Tar)?;
    let Reader = Reader::Open(File::open(Path)?, Format::Tar, None, &|| false)?;
    let Reports = std::sync::Mutex::new(Vec::new());
    let Entries = Reader.Entries(&|Done, Total| Reports.lock().unwrap().push((Done, Total)))?;
    let Reports = Reports.into_inner().unwrap();
    assert_eq!(Reports.first(), Some(&(0, 5)));
    assert_eq!(Reports.last(), Some(&(5, 5)));
    assert!(!Member(&Entries, "normal")?.Special);
    for Name in ["symbolic", "hard", "device", "fifo"] { assert!(Member(&Entries, Name)?.Special); }
    Ok(())
}

#[test]
fn SourceThatGrewFromEmptyIsNotSilentlyArchivedAsEmpty() -> Result<(), Error> {
    let Work = Scratch::New()?;
    let Item = Work.Source("changed.txt", b"")?;
    fs::write(&Item.Path, b"new data")?;
    for Kind in [Format::SevenZip, Format::Zip, Format::Tar] {
        let mut Destination = File::create_new(Work.0.join(format!("{Kind:?}.tmp")))?;
        let Result = Create(&mut Destination, Kind, std::slice::from_ref(&Item), None, &|| false, &|_, _| {});
        assert!(matches!(Result, Err(Error::Message(_))), "{Kind:?} accepted a stale empty source");
    }
    Ok(())
}

#[test]
fn InterruptedAndShortWritesPreserveTheWholeMember() -> Result<(), Error> {
    struct Fragmented { Interrupt: bool, Bytes: Vec<u8> }
    impl Write for Fragmented {
        fn write(&mut self, Data: &[u8]) -> io::Result<usize> {
            if std::mem::take(&mut self.Interrupt) { return Err(io::ErrorKind::Interrupted.into()); }
            let Count = Data.len().min(3);
            self.Bytes.extend_from_slice(&Data[..Count]);
            Ok(Count)
        }
        fn flush(&mut self) -> io::Result<()> { Ok(()) }
    }
    let Work = Scratch::New()?;
    let Path = Work.0.join("short.zip");
    Create(&mut File::create_new(&Path)?, Format::Zip, &[Work.Source("x", b"0123456789")?], None, &|| false, &|_, _| {})?;
    let mut Reader = Reader::Open(File::open(Path)?, Format::Zip, None, &|| false)?;
    let mut Output = Fragmented { Interrupt: true, Bytes: Vec::new() };
    Reader.Extract(0, &mut Output)?;
    assert_eq!(Output.Bytes, b"0123456789");
    Ok(())
}
