use super::*;
use crate::FileSystem::Operations::{Notification, Operation, Request, Summary};
use crate::Services::Workers::{CancelToken, NewIdentifier};
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

struct Fixture(PathBuf);

impl Fixture {
    fn New() -> Self {
        let Folder = std::env::temp_dir().join(format!("Flux-Locks-{}-{}", std::process::id(), NewIdentifier()));
        fs::create_dir(&Folder).unwrap();
        Self(Folder)
    }

    fn File(&self, Name: &str, Bytes: &[u8]) -> PathBuf {
        let Item = self.0.join(Name);
        fs::write(&Item, Bytes).unwrap();
        Item
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn Run(Work: Request, Expected: Option<Guards>) -> Summary {
    let (Sender, Receiver) = mpsc::channel();
    let Notify = Arc::new(move |Event| {
        if let Notification::Finished { Summary, .. } = Event {
            Sender.send(Summary).unwrap();
        }
    });
    let _Operation = Operation::Start(NewIdentifier(), Work, 0, Notify, Expected, Vec::new()).unwrap();
    Receiver.recv_timeout(Duration::from_secs(15)).unwrap()
}

fn Hold(Path: &Path) -> fs::File {
    OpenOptions::new().read(true).share_mode(0).open(Path).unwrap()
}

#[test]
fn ReportsLiveHolderAndRetriesOnlyFailedMove() {
    let Temp = Fixture::New();
    let Free = Temp.File("free", b"completed");
    let Held = Temp.File("held", b"locked");
    let FreeTarget = Temp.0.join("free-moved");
    let HeldTarget = Temp.0.join("held-moved");
    let Lock = Hold(&Held);
    let mut First = Run(Request::MovePairs(vec![(Free.clone(), FreeTarget.clone()), (Held.clone(), HeldTarget.clone())]), None);
    assert_eq!(First.Moved, [(Free.clone(), FreeTarget.clone())]);
    assert_eq!(First.Locked.Files, [Held.clone()]);
    let Report = InspectFiles(&First.Locked.Files, &CancelToken::New());
    let Exe = std::env::current_exe().unwrap();
    assert!(Report.contains(&format!("PID {}", std::process::id())), "{Report}");
    assert!(Report.to_lowercase().contains(&Exe.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase()), "{Report}");
    println!("{Report}");
    let Retry = First.Locked.TakeRetry(&First.Request).unwrap();
    drop(Lock);
    let Released = InspectFiles(std::slice::from_ref(&Held), &CancelToken::New());
    assert!(!Released.contains(&format!("(PID {})", std::process::id())), "{Released}");
    fs::write(&Free, b"different file at completed path").unwrap();
    let Again = Run(Retry.Work, Some(Retry.Guards));
    assert!(Again.Errors.is_empty(), "{:?}", Again.Errors);
    assert_eq!(Again.Moved, [(Held.clone(), HeldTarget.clone())]);
    assert_eq!(fs::read(Free).unwrap(), b"different file at completed path");
    assert_eq!(fs::read(FreeTarget).unwrap(), b"completed");
    assert_eq!(fs::read(HeldTarget).unwrap(), b"locked");
}

#[test]
fn RetryNeverDeletesReplacementOrCompletedFile() {
    let Temp = Fixture::New();
    let Held = Temp.File("locked", b"original");
    let Done = Temp.File("done", b"already removed");
    let Lock = Hold(&Held);
    let mut First = Run(Request::DeletePermanently(vec![Done.clone(), Held.clone()]), None);
    assert_eq!(First.Removed, [Done.clone()]);
    let Retry = First.Locked.TakeRetry(&First.Request).unwrap();
    drop(Lock);
    fs::rename(&Held, Temp.0.join("saved")).unwrap();
    fs::write(&Held, b"replacement").unwrap();
    fs::write(&Done, b"new at old path").unwrap();
    let Again = Run(Retry.Work, Some(Retry.Guards));
    assert!(Again.Removed.is_empty());
    assert!(!Again.Errors.is_empty());
    assert_eq!(fs::read(Held).unwrap(), b"replacement");
    assert_eq!(fs::read(Done).unwrap(), b"new at old path");
}

#[test]
fn PartialDirectoryDeleteOffersInspectionWithoutReplayingTheTree() {
    let Temp = Fixture::New();
    let Folder = Temp.0.join("folder");
    fs::create_dir(&Folder).unwrap();
    let Held = Folder.join("held");
    let Free = Folder.join("free");
    fs::write(&Held, b"held").unwrap();
    fs::write(&Free, b"free").unwrap();
    let Lock = Hold(&Held);
    let mut First = Run(Request::DeletePermanently(vec![Folder]), None);
    assert!(!Free.exists());
    assert!(First.Locked.Files.contains(&Held));
    assert!(First.Locked.TakeRetry(&First.Request).is_none());
    drop(Lock);
    assert_eq!(fs::read(Held).unwrap(), b"held");
}

#[test]
fn RecycleReportsTheLockedFileWithoutDeletingIt() {
    let Temp = Fixture::New();
    let Held = Temp.File("held", b"not recycled");
    let Lock = Hold(&Held);
    let mut First = Run(Request::Recycle(vec![Held.clone()]), None);
    assert!(First.Removed.is_empty());
    assert!(First.Locked.Files.contains(&Held), "{:?}", First.Errors);
    assert!(First.Locked.TakeRetry(&First.Request).is_some(), "{:?}", First.Errors);
    drop(Lock);
    assert_eq!(fs::read(Held).unwrap(), b"not recycled");
}

#[test]
fn SecureDeletePreservesLockedFilesAndRequiresTheOriginalIdentityForRetry() {
    let Temp = Fixture::New();
    let Held = Temp.File("held", b"not overwritten");
    let Lock = Hold(&Held);
    let mut First = Run(Request::SecureDelete(vec![Held.clone()]), None);
    assert!(First.Locked.Files.contains(&Held), "{:?}", First.Errors);
    let Retry = First.Locked.TakeRetry(&First.Request).unwrap();
    drop(Lock);
    assert_eq!(fs::read(&Held).unwrap(), b"not overwritten");
    fs::rename(&Held, Temp.0.join("original")).unwrap();
    fs::write(&Held, b"keep this different file").unwrap();
    let Again = Run(Retry.Work, Some(Retry.Guards));
    assert!(Again.Removed.is_empty());
    assert_eq!(fs::read(Held).unwrap(), b"keep this different file");
}

#[test]
fn InspectionFailureDoesNotClaimTheFilesAreUnlocked() {
    let Temp = Fixture::New();
    let Missing = Temp.0.join("missing.txt");
    let Report = InspectFiles(&[Missing.clone(), Temp.0.clone()], &CancelToken::New());
    assert!(Report.contains(&format!("Could not inspect {}: {}", Missing.display(), ErrorText(windows::Win32::Foundation::ERROR_FILE_NOT_FOUND.0))), "{Report}");
    assert!(Report.contains(&format!("{}: not a regular file", Temp.0.display())), "{Report}");
    assert!(!Report.contains("Windows reported no processes"), "{Report}");
}

#[test]
fn ReusedPidDoesNotRevealAnotherExecutable() {
    let Old = RM_UNIQUE_PROCESS { dwProcessId: std::process::id(), ProcessStartTime: Default::default() };
    assert!(ProcessPath(&Old).is_err());
}
