use super::*;
use crate::Control::Commands::Command;
use crate::Control::Panes::LoadState;
use crate::FileSystem::Operations::Archives::{Create, Extract, Format};
use crate::Platform::Clipboard::{EffectCopy, EffectMove};
use crate::Platform::Clipboard::DragDrop::{DropPhase, DropRequest};
use std::sync::atomic::AtomicBool;
use windows::core::w;

struct Sandbox(HWND, PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn Until(App: &mut App, Condition: impl Fn(&App) -> bool) {
    const Timeout: usize = 0x719;
    assert_ne!(unsafe { SetTimer(Some(App.Window), Timeout, 10000, None) }, 0);
    while !Condition(App) {
        let mut Message = MSG::default();
        assert!(unsafe { GetMessageW(&mut Message, Some(App.Window), 0, 0) }.0 > 0);
        assert!(!(Message.message == WM_TIMER && Message.wParam.0 == Timeout), "ZIP transfer timed out: {:?}", App.Notice.as_ref().map(|Note| &Note.Text));
        App.OnMessage(Message.message, Message.wParam, Message.lParam);
    }
    Platform::StopTimer(App.Window, Timeout);
}

#[test]
fn DropOnUnopenedZipThenCopySelectedFolderFromOtherZip() {
    let Unique = unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap().to_u128();
    let Root = std::env::temp_dir().join(format!("Flux-Zip-Pane-{Unique:032x}"));
    std::fs::create_dir(&Root).unwrap();
    let Window = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("ZIP transfer test"), WS_POPUP, 0, 0, 1200, 800, None, None, None, None) }.unwrap();
    let Fixture = Sandbox(Window, Root);
    let Files = Fixture.1.join("files");
    let Folder = Files.join("docs");
    std::fs::create_dir_all(&Folder).unwrap();
    let Source = Files.join("source.zip");
    let Destination = Files.join("destination.zip");
    let Original = Files.join("original");
    let Incoming = Files.join("drop.txt");
    std::fs::write(&Original, b"untouched").unwrap();
    std::fs::write(&Incoming, b"physical drop").unwrap();
    std::fs::write(Folder.join("guide.txt"), b"from another ZIP").unwrap();
    std::fs::create_dir(Folder.join("empty")).unwrap();
    let Cancel = AtomicBool::new(false);
    let Progress = |_: u64, _: u64| {};
    Create(&[Original], &Destination, Format::Zip, None, &Cancel, &Progress).unwrap();
    Create(&[Folder], &Source, Format::Zip, None, &Cancel, &Progress).unwrap();
    let Before = std::fs::read(&Source).unwrap();
    let Paths = AppPaths::Isolated(&Fixture.1);
    std::fs::write(Paths.SessionFile(), "[Window]\nActivePane=0\n").unwrap();
    let Session = Session::Load(Paths.SessionFile());
    let Settings = Settings { DualPane: true, Animations: false, ShowSidebar: false, ShowInspector: false, FolderSizes: false, AutoUpdate: false, ..Settings::default() };
    let mut App = App::New(Window, Paths, Settings, Session, &[]).unwrap();
    App.Navigate(0, Location::Directory(Files));
    Until(&mut App, |App| App.Tab(0).State == LoadState::Ready);
    let Find = |App: &App, Name: &str| App.Tab(0).Listing.Find(&Name.encode_utf16().collect::<Vec<_>>()).unwrap();
    App.OnMessage(WM_PAINT, WPARAM(0), LPARAM(0));
    let Position = App.Tab(0).PositionOf(Find(&App, "destination.zip")).unwrap();
    let Area = crate::Interface::FileView::ItemArea(&App, 0, Position).unwrap();
    let Request = DropRequest { Phase: DropPhase::Drop, X: ((Area.Left + 12.0) * App.Scale()) as i32, Y: ((Area.Top + Area.Height() / 2.0) * App.Scale()) as i32, Keys: 0, Items: std::slice::from_ref(&Incoming), Allowed: EffectCopy | EffectMove };
    let Drop = App.OnDrop(&Request, true);
    assert_eq!(Drop.Effect, EffectCopy);
    assert!(Drop.Shell.is_none());
    Until(&mut App, |App| App.Operations.is_empty());
    assert!(Incoming.is_file());
    App.Navigate(0, Location::Directory(Source.clone()));
    App.Navigate(1, Location::Directory(Destination.clone()));
    Until(&mut App, |App| App.Tab(0).ArchiveEditable() && App.Tab(1).ArchiveEditable());
    assert!(App.TabMut(0).FocusName(&"docs".encode_utf16().collect::<Vec<_>>(), false));
    App.Execute(Command::CopyToOtherPane);
    assert!(!App.Operations.is_empty());
    Until(&mut App, |App| App.Operations.is_empty());
    let Out = Fixture.1.join("verify");
    std::fs::create_dir(&Out).unwrap();
    Extract(&Destination, "", &[], &Out, None, &Cancel, &Progress).unwrap();
    assert_eq!(std::fs::read(Out.join("original")).unwrap(), b"untouched");
    assert_eq!(std::fs::read(Out.join("drop.txt")).unwrap(), b"physical drop");
    assert_eq!(std::fs::read(Out.join("docs/guide.txt")).unwrap(), b"from another ZIP");
    assert!(Out.join("docs/empty").is_dir());
    assert_eq!(std::fs::read(Source).unwrap(), Before);
}
