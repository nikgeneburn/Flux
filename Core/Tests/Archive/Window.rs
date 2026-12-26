use super::*;
use crate::Interface::Overlays::{Overlay, PromptPurpose};
use windows::core::w;

struct Sandbox(HWND, PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn Until(App: &mut App, Ready: impl Fn(&App) -> bool) {
    let Timeout = 0x712;
    assert_ne!(unsafe { SetTimer(Some(App.Window), Timeout, 15000, None) }, 0);
    while !Ready(App) {
        let mut Message = MSG::default();
        assert!(unsafe { GetMessageW(&mut Message, Some(App.Window), 0, 0) }.0 > 0);
        assert!(!(Message.message == WM_TIMER && Message.wParam.0 == Timeout), "archive worker did not complete: {:?}", App.Tab(0).State);
        App.OnMessage(Message.message, Message.wParam, Message.lParam);
    }
    Platform::StopTimer(App.Window, Timeout);
}

fn AwaitingPassword(App: &App) -> bool {
    matches!(&App.Overlay, Some(Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, PromptPurpose::ArchivePassword(_)))
}

fn Submit(App: &mut App, Value: &str) {
    for Unit in Value.encode_utf16() {
        crate::Interface::Overlays::OverlayChar(App, Unit);
    }
    crate::Interface::Overlays::OverlayKey(App, 13, false, false);
}

#[test]
fn OpeningEncryptedRarRetriesThenFiltersRealMembers() {
    let Root = std::env::temp_dir().join(format!("FluxArchiveWindow-{:032x}", unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap().to_u128()));
    std::fs::create_dir(&Root).unwrap();
    let Window = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("Flux archive test"), WS_POPUP, 0, 0, 1280, 800, None, None, None, None) }.unwrap();
    let Guard = Sandbox(Window, Root);
    let Paths = AppPaths::Isolated(&Guard.1);
    std::fs::write(Paths.SessionFile(), "[Window]\nActivePane=0\n").unwrap();
    let Session = Session::Load(Paths.SessionFile());
    let Settings = Settings { Animations: false, AutoUpdate: false, FolderSizes: false, ShowSidebar: false, ..Settings::default() };
    let mut App = App::New(Window, Paths, Settings, Session, &[]).unwrap();
    let Source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Tests/Fixtures/Rar/test_read_format_rar5_encrypted_filenames.rar");
    App.OpenExternal(Source.to_str().unwrap());
    Until(&mut App, AwaitingPassword);
    assert!(App.Tab(0).Order.is_empty());
    Submit(&mut App, "fixture-wrong-secret");
    Until(&mut App, AwaitingPassword);
    assert!(App.Tab(0).Order.is_empty());
    Submit(&mut App, "password");
    Until(&mut App, |App| App.Tab(0).Order.len() == 4);
    assert!(App.Overlay.is_none());
    App.Execute(crate::Control::Commands::Command::FocusFilter);
    for Unit in "b.txt".encode_utf16() { App.OnChar(Unit); }
    let Tab = App.Tab(0);
    assert_eq!(Tab.Order.len(), 1);
    assert_eq!(Tab.Listing.NameString(Tab.Order[0]), "b.txt");
    App.SaveState();
    let Saved = std::fs::read_to_string(App.Paths.SessionFile()).unwrap();
    assert!(!Saved.contains("fixture-wrong-secret"));
    assert!(!Saved.contains("password"));
}
