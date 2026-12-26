use super::*;
use crate::Control::Actions::FileLocks::LockPrompt;
use crate::Control::Commands::{Command, FromIdentifier};
use crate::Interface::Overlays::{Menu, OverlayButton, PromptPurpose};
use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use windows::Win32::System::Com::CoCreateGuid;
use windows::core::w;

struct Fixture(HWND, PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
        let Removed = fs::remove_dir_all(&self.1);
        if !std::thread::panicking() { Removed.unwrap(); }
    }
}

fn Until(App: &mut App, Ready: impl Fn(&App) -> bool) {
    const Timeout: usize = 0x719;
    assert_ne!(unsafe { SetTimer(Some(App.Window), Timeout, 15_000, None) }, 0);
    while !Ready(App) {
        let mut Message = MSG::default();
        assert!(unsafe { GetMessageW(&mut Message, Some(App.Window), 0, 0) }.0 > 0);
        assert!(!(Message.message == WM_TIMER && Message.wParam.0 == Timeout), "lock operation did not complete");
        App.OnMessage(Message.message, Message.wParam, Message.lParam);
    }
    Platform::StopTimer(App.Window, Timeout);
}

fn Press(App: &mut App, Button: u8) {
    OverlayButton(App, Hit::PromptButton(Button));
}

#[test]
fn FileLockWindowConfirmsOnlyTheFailedDeletion() {
    let Root = std::env::temp_dir().join(format!("Flux-LockWindow-{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128()));
    fs::create_dir(&Root).unwrap();
    let Window = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("Flux lock test"), WS_POPUP, 0, 0, 1280, 800, None, None, None, None) }.unwrap();
    let Sandbox = Fixture(Window, Root);
    assert!(!unsafe { IsWindowVisible(Window) }.as_bool());
    let Paths = AppPaths::Isolated(&Sandbox.1);
    fs::write(Paths.SessionFile(), "[Window]\nActivePane=0\n").unwrap();
    let Session = Session::Load(Paths.SessionFile());
    let Settings = Settings { Animations: false, AutoUpdate: false, FolderSizes: false, ShowSidebar: false, ShellActionsInline: false, ..Settings::default() };
    let mut App = App::New(Window, Paths, Settings, Session, &[]).unwrap();
    let Free = Sandbox.1.join("free.txt");
    let Held = Sandbox.1.join("held.txt");
    let Untouched = Sandbox.1.join("unselected.txt");
    fs::write(&Free, b"finished").unwrap();
    fs::write(&Held, b"locked").unwrap();
    fs::write(&Untouched, b"do not touch").unwrap();
    let Data = crate::Control::BuildResults(&[Free.clone(), Held.clone(), Untouched.clone()]);
    let Rules = App.Visibility();
    let Tab = App.TabMut(0);
    Tab.Location = Location::Directory(Sandbox.1.clone());
    Tab.Install(Data, vec![0, 1, 2], &Rules);
    Tab.SetSelected(0, true);
    Tab.SetSelected(1, true);
    let Lock = fs::OpenOptions::new().read(true).share_mode(0).open(&Held).unwrap();
    App.ShowContextMenu(0, 0.0, 0.0, true);
    let Some(Overlay::Menu(State)) = &App.Overlay else { panic!("Missing file menu") };
    let Command = FromIdentifier("File.WhatsUsingThisFile").unwrap();
    let Index = State.Entries.iter().position(|Entry| matches!(Entry.Action, Some(Menu::MenuAction::Run(Action)) if Action == Command)).unwrap();
    Menu::Activate(&mut App, 0, Index, false);
    Until(&mut App, |App| matches!(&App.Overlay, Some(Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, PromptPurpose::Information)));
    let Some(Overlay::Prompt(Report)) = &App.Overlay else { unreachable!() };
    assert!(Report.Message.contains(&format!("PID {}", std::process::id())), "{}", Report.Message);
    assert!(Report.Message.contains("held.txt"));
    Press(&mut App, 0);
    App.Execute(Command::DeletePermanently);
    Press(&mut App, 0);
    Until(&mut App, |App| matches!(&App.Overlay, Some(Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, PromptPurpose::FileLocks(LockPrompt::Inspect { .. }))));
    assert!(!Free.exists());
    Press(&mut App, 0);
    Until(&mut App, |App| matches!(&App.Overlay, Some(Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, PromptPurpose::FileLocks(LockPrompt::Review(_)))));
    drop(Lock);
    fs::write(&Free, b"new file at completed path").unwrap();
    App.TabMut(0).ClearSelection();
    App.TabMut(0).SetSelected(0, true);
    App.TabMut(0).SetSelected(2, true);
    Press(&mut App, 0);
    let Some(Overlay::Prompt(Confirm)) = &App.Overlay else { panic!("A destructive retry requires confirmation") };
    assert!(matches!(Confirm.Purpose, PromptPurpose::FileLocks(LockPrompt::Confirm(_))));
    assert_eq!(Confirm.Buttons[Confirm.Default], "Cancel");
    assert!(Confirm.Message.contains("held.txt"));
    assert!(!Confirm.Message.contains("free.txt"));
    assert!(!Confirm.Message.contains("unselected.txt"));
    assert_eq!(fs::read(&Held).unwrap(), b"locked");
    Press(&mut App, 0);
    Until(&mut App, |App| App.Operations.is_empty());
    assert!(!Held.exists());
    assert_eq!(fs::read(Free).unwrap(), b"new file at completed path");
    assert_eq!(fs::read(Untouched).unwrap(), b"do not touch");
}
