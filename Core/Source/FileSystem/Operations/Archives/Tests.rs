use super::*;
use std::fs;
use std::sync::atomic::Ordering;

struct Sandbox(PathBuf);

impl Sandbox {
    fn New() -> Self {
        let Root = std::env::temp_dir().join(format!("Flux-Archive-Test-{:032x}", Staging::Nonce().unwrap()));
        fs::create_dir(&Root).unwrap();
        Self(Root)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn Member(Index: u32, Name: &str, IsDir: bool) -> Codec::Entry {
    Codec::Entry { Index, Name: Name.into(), IsDir, Size: Some(0), Modified: 0, Encrypted: false, Special: false }
}

#[test]
fn RefusesTraversalAliasesStreamsLinksAndConflicts() {
    let Cancel = AtomicBool::new(false);
    for Name in ["../outside", "x\\..\\outside", "C:outside", "/absolute", "\\\\server\\share", "a:b", "a/child.", "a /child", "a//b", "NUL.txt", "COM¹.dat", "CON .txt", "CONOUT$", "one\0two"] {
        assert!(Snapshot::Build(vec![Member(0, Name, false)], false, &Cancel).is_err(), "{Name:?}");
    }
    for (First, Folder, Second) in [("name", false, "name"), ("name", false, "NAME"), ("dir", true, "dir/"), ("file", false, "file/child"), ("dir/child", false, "dir"), ("dir/child", false, "Dir/other")] {
        assert!(Snapshot::Build(vec![Member(0, First, Folder), Member(1, Second, false)], false, &Cancel).is_err(), "{First:?} {Second:?}");
    }
    assert!(Snapshot::Build(vec![Member(0, "dir", true), Member(1, "dir/", true)], false, &Cancel).is_err());
    let mut Link = Member(1, "link", false);
    Link.Special = true;
    assert!(Snapshot::Build(vec![Member(0, "ordinary", false), Link], false, &Cancel).is_err());
}

#[test]
fn ResolvesImplicitDirectoriesAndNestedSelections() {
    let Cancel = AtomicBool::new(false);
    let mut Secret = Member(0, "./one/deep/file.txt", false);
    Secret.Encrypted = true;
    let Tree = Snapshot::Build(vec![Secret, Member(1, "one/", true), Member(2, "two", false)], false, &Cancel).unwrap();
    assert!(Tree.Encrypted);
    assert!(Tree.Find("ONE/deep").unwrap().Directory);
    assert_eq!(Tree.Children("").map(|Child| Child.Path.as_str()).collect::<Vec<_>>(), ["one", "two"]);
    assert_eq!(Tree.Children("one").map(|Child| Child.Path.as_str()).collect::<Vec<_>>(), ["one/deep"]);
    assert!(Tree.Plan("one", &["two".into()], &Cancel).is_err());
    assert!(Tree.Plan("missing", &[], &Cancel).is_err());
}

#[test]
fn ExtractsSelectedNestedFilesWithoutPublishingOnErrors() {
    let Temp = Sandbox::New();
    let Src = Temp.0.join("source");
    let Dest = Temp.0.join("out");
    fs::create_dir(&Src).unwrap();
    fs::create_dir(&Dest).unwrap();
    fs::write(Src.join("keep"), b"selected contents").unwrap();
    fs::write(Src.join("other"), b"not selected").unwrap();
    let Archive = Temp.0.join("bundle.tar.gz");
    let Cancel = AtomicBool::new(false);
    let Progress = |_: u64, _: u64| {};
    Create(std::slice::from_ref(&Src), &Archive, Format::TarGz, None, &Cancel, &Progress).unwrap();
    let Tree = List(&Archive, None, &Cancel, &Progress).unwrap();
    assert_eq!(Tree.Children("source").count(), 2);
    Extract(&Archive, "source", &["source/keep".into()], &Dest, None, &Cancel, &Progress).unwrap();
    assert_eq!(fs::read(Dest.join("keep")).unwrap(), b"selected contents");
    assert!(!Dest.join("other").exists());
    fs::write(Dest.join("keep"), b"original").unwrap();
    assert!(Extract(&Archive, "source", &[], &Dest, None, &Cancel, &Progress).is_err());
    assert_eq!(fs::read(Dest.join("keep")).unwrap(), b"original");
    assert!(!Dest.join("other").exists());
    let Before = fs::read(&Archive).unwrap();
    assert!(Create(&[Src], &Archive, Format::TarGz, None, &Cancel, &Progress).is_err());
    assert_eq!(fs::read(Archive).unwrap(), Before);
}

#[test]
fn BadPasswordAndCancellationLeaveDestinationEmpty() {
    let Temp = Sandbox::New();
    let Source = Temp.0.join("message");
    let Dest = Temp.0.join("out");
    fs::create_dir(&Dest).unwrap();
    fs::write(&Source, vec![42; 256 * 1024]).unwrap();
    let Cancel = AtomicBool::new(false);
    let Progress = |_: u64, _: u64| {};
    for Format in [Format::Zip, Format::SevenZip] {
        let Archive = Temp.0.join(format!("locked.{}", Format.Extension()));
        Create(std::slice::from_ref(&Source), &Archive, Format, Some("correct"), &Cancel, &Progress).unwrap();
        assert!(matches!(Extract(&Archive, "", &[], &Dest, Some("incorrect"), &Cancel, &Progress), Err(Error::NeedPassword)));
        assert!(fs::read_dir(&Dest).unwrap().next().is_none());
        let Stop = |Done: u64, _: u64| if Done > 0 { Cancel.store(true, Ordering::Relaxed); };
        assert!(matches!(Extract(&Archive, "", &[], &Dest, Some("correct"), &Cancel, &Stop), Err(Error::Cancelled)));
        assert!(fs::read_dir(&Dest).unwrap().next().is_none());
        Cancel.store(false, Ordering::Relaxed);
        Extract(&Archive, "", &[], &Dest, Some("correct"), &Cancel, &Progress).unwrap();
        assert_eq!(fs::read(Dest.join("message")).unwrap(), vec![42; 256 * 1024]);
        fs::remove_file(Dest.join("message")).unwrap();
    }
}

#[test]
fn RefusesDestinationThroughJunction() {
    let Temp = Sandbox::New();
    let Outside = Temp.0.join("outside");
    fs::create_dir(&Outside).unwrap();
    let Made = std::process::Command::new("cmd.exe").args(["/d", "/c", "mklink", "/j", "link", "outside"]).current_dir(&Temp.0).output().unwrap();
    assert!(Made.status.success(), "{}", String::from_utf8_lossy(&Made.stderr));
    let Source = Temp.0.join("data");
    fs::write(&Source, b"data").unwrap();
    let Cancel = AtomicBool::new(false);
    let Outcome = Create(&[Source], &Temp.0.join("link/test.zip"), Format::Zip, None, &Cancel, &|_, _| {});
    assert!(Outcome.is_err());
    assert!(fs::read_dir(Outside).unwrap().next().is_none());
}

#[test]
fn PublishesCompleteFileAndRollsBackALateFailure() {
    let Temp = Sandbox::New();
    let Cancel = AtomicBool::new(false);
    let Failure = Staging::Stage::With(&Temp.0, |Stage| {
        fs::write(Stage.Path.join("ready"), b"complete")?;
        Stage.Publish(&Stage.Path, &[("ready", "first", false), ("missing", "later", false)], &Cancel)
    });
    assert!(matches!(Failure, Err(Error::Message(Reason)) if Reason.contains("later")));
    assert!(fs::read_dir(&Temp.0).unwrap().next().is_none());
    Staging::Stage::With(&Temp.0, |Stage| {
        fs::write(Stage.Path.join("ready"), b"complete")?;
        Stage.Publish(&Stage.Path, &[("ready", "published", false)], &Cancel)
    }).unwrap();
    assert_eq!(fs::read(Temp.0.join("published")).unwrap(), b"complete");
}

#[test]
fn DownloadsKeepTheirZoneAndStrongerMarksAreNotWeakened() {
    let Temp = Sandbox::New();
    let Data = Temp.0.join("data");
    let Archive = Temp.0.join("download.tar");
    let Dest = Temp.0.join("contents");
    fs::create_dir(&Dest).unwrap();
    fs::write(&Data, b"downloaded content").unwrap();
    let Cancel = AtomicBool::new(false);
    Create(&[Data], &Archive, Format::Tar, None, &Cancel, &|_, _| {}).unwrap();
    let Internet = b"[ZoneTransfer]\r\nZoneId=3\r\n";
    fs::write(Temp.0.join("download.tar:Zone.Identifier"), Internet).unwrap();
    Extract(&Archive, "", &[], &Dest, None, &Cancel, &|_, _| {}).unwrap();
    let Stream = Dest.join("data:Zone.Identifier");
    assert_eq!(fs::read(&Stream).unwrap(), Internet);
    let Restricted = b"[ZoneTransfer]\r\nZoneId=4\r\n";
    fs::write(&Stream, Restricted).unwrap();
    Staging::Zone::Apply(&Dest.join("data"), Internet).unwrap();
    assert_eq!(fs::read(Stream).unwrap(), Restricted);
}

#[test]
fn ConflictingUnselectedTarMemberPreventsPublication() {
    let Temp = Sandbox::New();
    let Archive = Temp.0.join("conflict.tar");
    let Dest = Temp.0.join("out");
    fs::create_dir(&Dest).unwrap();
    let mut Data = [0u8; 512 * 5];
    for (Header, Name) in Data.chunks_exact_mut(512).zip(["selected", "file", "file/child"]) {
        Header[..Name.len()].copy_from_slice(Name.as_bytes());
        Header[100..108].copy_from_slice(b"0000644\0");
        Header[108..116].copy_from_slice(b"0000000\0");
        Header[116..124].copy_from_slice(b"0000000\0");
        Header[124..136].copy_from_slice(b"00000000000\0");
        Header[136..148].copy_from_slice(b"00000000000\0");
        Header[148..156].fill(b' ');
        Header[156] = b'0';
        Header[257..263].copy_from_slice(b"ustar\0");
        Header[263..265].copy_from_slice(b"00");
        let Sum = Header.iter().map(|&Byte| u32::from(Byte)).sum::<u32>();
        Header[148..156].copy_from_slice(format!("{Sum:06o}\0 ").as_bytes());
    }
    fs::write(&Archive, Data).unwrap();
    let Cancel = AtomicBool::new(false);
    let Error::Message(Reason) = Extract(&Archive, "", &["selected".into()], &Dest, None, &Cancel, &|_, _| {}).unwrap_err() else { panic!() };
    assert!(Reason.contains("conflicting archive path"), "{Reason}");
    assert!(fs::read_dir(Dest).unwrap().next().is_none());
}

fn AccessRules(Item: &Path) -> (u16, Vec<u8>) {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Security::{
        DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorControl, GetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR, SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED,
    };
    use windows::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, READ_CONTROL};
    let File = fs::OpenOptions::new().access_mode(READ_CONTROL.0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(Item).unwrap();
    let Handle = HANDLE(File.as_raw_handle());
    let mut Needed = 0;
    let _ = unsafe { GetKernelObjectSecurity(Handle, DACL_SECURITY_INFORMATION.0, None, 0, &mut Needed) };
    let mut Buffer = vec![0usize; (Needed as usize).div_ceil(size_of::<usize>())];
    let Descriptor = PSECURITY_DESCRIPTOR(Buffer.as_mut_ptr().cast());
    unsafe { GetKernelObjectSecurity(Handle, DACL_SECURITY_INFORMATION.0, Some(Descriptor), Needed, &mut Needed) }.unwrap();
    let mut Acl = std::ptr::null_mut();
    let mut Present = windows::core::BOOL::default();
    unsafe { GetSecurityDescriptorDacl(Descriptor, &mut Present, &mut Acl, &mut windows::core::BOOL::default()) }.unwrap();
    assert!(Present.as_bool() && !Acl.is_null());
    let mut Control = 0;
    unsafe { GetSecurityDescriptorControl(Descriptor, &mut Control, &mut 0u32) }.unwrap();
    let Bytes = unsafe { std::slice::from_raw_parts(Acl.cast::<u8>(), (*Acl).AclSize as usize) }.to_vec();
    (Control & (SE_DACL_AUTO_INHERITED.0 | SE_DACL_PROTECTED.0), Bytes)
}

#[test]
fn PublishedFilesAndNestedFoldersInheritNormalDestinationAccess() {
    let Temp = Sandbox::New();
    let Source = Temp.0.join("source");
    let Destination = Temp.0.join("shared");
    fs::create_dir_all(Source.join("sub")).unwrap();
    fs::write(Source.join("sub/file"), b"complete").unwrap();
    fs::create_dir(&Destination).unwrap();
    let Permissions = std::process::Command::new("icacls.exe")
        .arg(&Destination).args(["/inheritance:d", "/grant", "*S-1-5-32-546:(OI)(CI)(RX)", "/grant", "*S-1-5-32-545:(OI)(CI)(NP)(RX)", "/grant", "*S-1-3-0:(OI)(CI)(IO)(M)"]).output().unwrap();
    assert!(Permissions.status.success(), "{}", String::from_utf8_lossy(&Permissions.stderr));
    let Neighbor = Destination.join("neighbor");
    fs::create_dir_all(Neighbor.join("sub")).unwrap();
    fs::write(Neighbor.join("sub/file"), []).unwrap();
    fs::write(Destination.join("neighbor.zip"), []).unwrap();
    let Archive = Destination.join("generated.zip");
    let Cancel = AtomicBool::new(false);
    Create(&[Source], &Archive, Format::Zip, None, &Cancel, &|_, _| {}).unwrap();
    Extract(&Archive, "", &[], &Destination, None, &Cancel, &|_, _| {}).unwrap();
    for (Actual, Expected) in [("generated.zip", "neighbor.zip"), ("source", "neighbor"), ("source/sub", "neighbor/sub"), ("source/sub/file", "neighbor/sub/file")] {
        assert_eq!(AccessRules(&Destination.join(Actual)), AccessRules(&Destination.join(Expected)), "{Actual}");
    }
    Staging::Stage::With(&Temp.0, |Private| {
        let Legacy = Private.Path.join("legacy");
        fs::create_dir(&Legacy)?;
        fs::write(Legacy.join("direct"), [])?;
        let Reference = AccessRules(&Legacy.join("direct"));
        assert_eq!(Reference.0, 0);
        let Output = Legacy.join("generated.tar");
        Create(&[Archive], &Output, Format::Tar, None, &Cancel, &|_, _| {})?;
        assert_eq!(AccessRules(&Output), Reference);
        Ok(())
    }).unwrap();
}

#[test]
fn ScratchExtractionIsReadableUntilCallbackReturnsAndCleansUpOnFailure() {
    let Temp = Sandbox::New();
    let Source = Temp.0.join("source");
    let Archive = Temp.0.join("source.zip");
    fs::write(&Source, b"clipboard data").unwrap();
    let Cancel = AtomicBool::new(false);
    Create(std::slice::from_ref(&Source), &Archive, Format::Zip, None, &Cancel, &|_, _| {}).unwrap();
    let mut Scratch = PathBuf::new();
    let Attempt = WithScratchDirectory(|Folder| {
        Scratch = Folder.to_path_buf();
        Extract(&Archive, "", &["source".into()], Folder, None, &Cancel, &|_, _| {})?;
        assert_eq!(fs::read(Folder.join("source"))?, b"clipboard data");
        Err::<(), _>(Error::Cancelled)
    });
    assert!(matches!(Attempt, Err(Error::Cancelled)));
    assert!(!Scratch.parent().unwrap().exists());
    assert_eq!(fs::read(Source).unwrap(), b"clipboard data");
}
