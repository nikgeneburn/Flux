use crate::FileSystem::Operations::Archives::{self, Error, Format};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use windows::Win32::System::Com::CoCreateGuid;

struct Fixture(PathBuf);

impl Fixture {
    fn New() -> Self {
        let Root = std::env::temp_dir().join(format!("FluxArchiveInterop-{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128()));
        fs::create_dir(&Root).unwrap();
        Fixture(Root)
    }

    fn Directory(&self, Name: &str) -> PathBuf {
        let Result = self.0.join(Name);
        fs::create_dir(&Result).unwrap();
        Result
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn Sample(Name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("Tests/Fixtures/Rar").join(Name)
}

#[test]
fn EncryptedRarHeadersRevealNamesOnlyAfterUnlock() {
    let Area = Fixture::New();
    let Archive = Sample("test_read_format_rar5_encrypted_filenames.rar");
    let Cancel = AtomicBool::new(false);
    for Password in [None, Some("incorrect")] {
        assert!(matches!(Archives::List(&Archive, Password, &Cancel, &|_, _| {}), Err(Error::NeedPassword)));
    }
    let View = Archives::List(&Archive, Some("password"), &Cancel, &|_, _| {}).unwrap();
    let mut Names: Vec<_> = View.Children("").map(|Entry| Entry.Path.clone()).collect();
    Names.sort();
    assert_eq!(Names, ["a.txt", "b.txt", "c.txt", "d.txt"]);
    let Dest = Area.Directory("selected");
    Archives::Extract(&Archive, "", &["c.txt".to_string()], &Dest, Some("password"), &Cancel, &|_, _| {}).unwrap();
    assert_eq!(fs::read(Dest.join("c.txt")).unwrap(), b"This is from c.txt");
    assert_eq!(fs::read_dir(Dest).unwrap().count(), 1);
}

#[test]
fn RarMixedPasswordsDoNotPublishPartiallyDecryptedFiles() {
    let Area = Fixture::New();
    let Archive = Sample("test_read_format_rar4_encrypted.rar");
    let Cancel = AtomicBool::new(false);
    let View = Archives::List(&Archive, None, &Cancel, &|_, _| {}).unwrap();
    assert_eq!(View.Children("").count(), 4);
    let Dest = Area.Directory("output");
    fs::write(Dest.join("neighbor"), b"unchanged").unwrap();
    let Failed = Archives::Extract(&Archive, "", &[], &Dest, Some("password"), &Cancel, &|_, _| {});
    assert!(matches!(Failed, Err(Error::NeedPassword)), "{Failed:?}");
    assert_eq!(fs::read_dir(&Dest).unwrap().count(), 1);
    Archives::Extract(&Archive, "", &["d.txt".to_string()], &Dest, Some("password2"), &Cancel, &|_, _| {}).unwrap();
    assert_eq!(fs::read(Dest.join("d.txt")).unwrap(), b"This is from d.txt");
    assert_eq!(fs::read(Dest.join("neighbor")).unwrap(), b"unchanged");
}

#[test]
fn StandardDotPrefixedTarGzAndTgzOpenAsOneFolderTree() {
    let Area = Fixture::New();
    let Original = Path::new(env!("CARGO_MANIFEST_DIR")).join("Tests/Fixtures/Tar/manual.tar.gz");
    let Cancel = AtomicBool::new(false);
    for Name in ["manual.tar.gz", "manual.tgz"] {
        let Archive = Area.0.join(Name);
        fs::copy(&Original, &Archive).unwrap();
        let Listing = Archives::List(&Archive, None, &Cancel, &|_, _| {}).unwrap();
        let Roots: Vec<_> = Listing.Children("").map(|Entry| Entry.Path.as_str()).collect();
        assert_eq!(Roots, ["manual"]);
        let Dest = Area.Directory(&format!("extracted-{Name}"));
        Archives::Extract(&Archive, "", &[], &Dest, None, &Cancel, &|_, _| {}).unwrap();
        assert_eq!(fs::read(Dest.join("manual/guide.txt")).unwrap(), b"a small tar fixture\n");
        assert!(Dest.join("manual/empty").is_dir());
    }
}

#[test]
fn WritableFormatsPreserveSelectedUnicodeFileAndEmptyFolder() {
    let Area = Fixture::New();
    let Input = Area.Directory("source files");
    fs::create_dir(Input.join("empty")).unwrap();
    fs::write(Input.join("café.txt"), b"byte-for-byte\0\n").unwrap();
    fs::write(Input.join("other"), b"not selected").unwrap();
    let Cancel = AtomicBool::new(false);
    let Unsupported = Area.0.join("unsupported.zip");
    assert!(matches!(Archives::Create(std::slice::from_ref(&Input), &Unsupported, Format::Zip, Some("héllo"), &Cancel, &|_, _| {}), Err(Error::Message(_))));
    assert!(!Unsupported.exists());
    for (Name, Kind, Password) in [("test.zip", Format::Zip, Some("zip test")), ("test.7z", Format::SevenZip, Some("héllo")), ("test.tar", Format::Tar, None), ("test.tgz", Format::TarGz, None)] {
        let Archive = Area.0.join(Name);
        Archives::Create(std::slice::from_ref(&Input), &Archive, Kind, Password, &Cancel, &|_, _| {}).unwrap();
        let View = Archives::List(&Archive, Password, &Cancel, &|_, _| {}).unwrap();
        assert!(View.Children("source files").any(|Entry| Entry.Directory && Entry.Path == "source files/empty"), "{Name}");
        let Dest = Area.Directory(&format!("{Name}-contents"));
        let Selection = ["source files/café.txt".to_string()];
        if Password.is_some() {
            let Failed = Archives::Extract(&Archive, "source files", &Selection, &Dest, Some("incorrect"), &Cancel, &|_, _| {});
            assert!(matches!(Failed, Err(Error::NeedPassword)), "{Name}: {Failed:?}");
            assert_eq!(fs::read_dir(&Dest).unwrap().count(), 0);
        }
        Archives::Extract(&Archive, "source files", &Selection, &Dest, Password, &Cancel, &|_, _| {}).unwrap();
        assert_eq!(fs::read_dir(&Dest).unwrap().count(), 1);
        assert_eq!(fs::read(Dest.join("café.txt")).unwrap(), b"byte-for-byte\0\n");
    }
}
