use super::*;
use crate::Control::Commands::Command;
use crate::Interface::Overlays::Menu::{MenuAction, MenuEntry, MenuPurpose};
use windows::Win32::System::Com::CoCreateGuid;
use windows::core::w;

thread_local! {
    pub(crate) static Painted: std::cell::Cell<Option<String>> = const { std::cell::Cell::new(None) };
}

struct Fixture(HWND, PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
        let Removed = std::fs::remove_dir_all(&self.1);
        if !std::thread::panicking() {
            Removed.unwrap();
        }
    }
}

fn Paint(App: &mut App) -> Option<String> {
    Painted.set(None);
    App.OnMessage(WM_PAINT, WPARAM(0), LPARAM(0));
    Painted.take()
}

fn Hover(App: &mut App, Target: Hit, Expected: &str) {
    let Area = App.Hits.AreaOf(Target).unwrap();
    let X = ((Area.Left + Area.Right) * 0.5 * App.Scale()).round() as isize;
    let Y = ((Area.Top + Area.Bottom) * 0.5 * App.Scale()).round() as isize;
    App.OnMessage(WM_MOUSEMOVE, WPARAM(0), LPARAM((Y << 16) | X));
    assert_eq!(App.Tip.Target, Target);
    assert!(!Paint(App).iter().any(|Text| Text.contains(Expected)));
    const Timeout: usize = 0x711;
    assert_ne!(unsafe { SetTimer(Some(App.Window), Timeout, 2000, None) }, 0);
    loop {
        let mut Message = MSG::default();
        assert!(unsafe { GetMessageW(&mut Message, Some(App.Window), WM_TIMER, WM_TIMER) }.0 > 0);
        assert_ne!(Message.wParam.0, Timeout, "No tooltip timer for {Target:?}");
        if Message.wParam.0 == Platform::TimerTooltip {
            App.OnMessage(Message.message, Message.wParam, Message.lParam);
            break;
        }
    }
    Platform::StopTimer(App.Window, Timeout);
    assert!(Paint(App).iter().any(|Text| Text.contains(Expected)), "Missing painted tip for {Target:?}");
    App.OnMessage(WM_MOUSELEAVE, WPARAM(0), LPARAM(0));
    assert!(!Paint(App).iter().any(|Text| Text.contains(Expected)), "Tip remained after leaving {Target:?}");
}

#[test]
fn HiddenWindowPaintsAndDismissesDelayedTips() {
    let Root = std::env::temp_dir().join(format!("FluxTipTest-{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128()));
    let Window = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("Tooltip test"), WS_POPUP, 0, 0, 1280, 800, None, None, None, None) }.unwrap();
    std::fs::create_dir(&Root).unwrap();
    let Sandbox = Fixture(Window, Root);
    assert!(!unsafe { IsWindowVisible(Window) }.as_bool());
    let Paths = AppPaths::Isolated(&Sandbox.1);
    std::fs::write(Paths.SessionFile(), "[Window]\nActivePane=0\n").unwrap();
    let Session = Session::Load(Paths.SessionFile());
    let Settings = Settings { Animations: false, AutoUpdate: false, FolderSizes: false, ShowSidebar: false, ..Settings::default() };
    let mut App = App::New(Window, Paths, Settings, Session, &[]).unwrap();
    Paint(&mut App);
    Hover(&mut App, Hit::Run(Command::Refresh), "Read this folder from disk again");
    let Entries = [("Delete", Command::Delete), ("Delete permanently", Command::DeletePermanently), ("Secure delete", Command::SecureDelete)]
        .into_iter().map(|(Label, Item)| MenuEntry::Item(Label, 0, MenuAction::Run(Item))).collect();
    App.OpenMenu(MenuPurpose::Context { Pane: 0, Items: Vec::new(), Background: None, ScreenX: 0, ScreenY: 0 }, Entries, 50.0, 50.0);
    Paint(&mut App);
    for (Index, Expected) in ["move the selected items to the Recycle Bin", "without using the Recycle Bin", "SSDs, snapshots and backups"].into_iter().enumerate() {
        Hover(&mut App, Hit::MenuRow { Level: 0, Index: Index as u16 }, Expected);
    }
    App.Overlay = Some(Overlay::Settings(Default::default()));
    Paint(&mut App);
    Hover(&mut App, Hit::SettingsRow(0), "System follows the Windows setting");
}
