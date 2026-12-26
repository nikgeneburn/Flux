use super::*;
use crate::Control::Commands::Command;
use crate::Control::Panes::LoadState;
use crate::Interface::Overlays::{Menu, OverlayButton, OverlayChar, OverlayKey, PaletteAction, PromptPurpose};
use Menu::MenuAction;
use windows::core::w;

struct Sandbox(HWND, PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        unsafe { let _ = DestroyWindow(self.0); }
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

fn Until(App: &mut App, Done: impl Fn(&App) -> bool) {
    const Timeout: usize = 0x713;
    assert_ne!(unsafe { SetTimer(Some(App.Window), Timeout, 12000, None) }, 0);
    while !Done(App) {
        let mut Message = MSG::default();
        assert!(unsafe { GetMessageW(&mut Message, Some(App.Window), 0, 0) }.0 > 0);
        assert!(!(Message.message == WM_TIMER && Message.wParam.0 == Timeout), "archive dialog timed out: {:?}", App.Notice.as_ref().map(|Notice| &Notice.Text));
        App.OnMessage(Message.message, Message.wParam, Message.lParam);
    }
    Platform::StopTimer(App.Window, Timeout);
}

fn Button(App: &mut App, Label: &str) {
    let Some(Overlay::Prompt(Prompt)) = &App.Overlay else { panic!("expected a prompt") };
    let Index = Prompt.Buttons.iter().position(|Text| Text == Label).unwrap();
    OverlayButton(App, Hit::PromptButton(Index as u8));
}

fn Type(App: &mut App, Text: &str) {
    for Unit in Text.encode_utf16() { OverlayChar(App, Unit); }
}

fn MenuRow(App: &App, Item: Command) -> Option<usize> {
    let Some(Overlay::Menu(Menu)) = &App.Overlay else { panic!("expected a menu") };
    Menu.Entries.iter().position(|Entry| Entry.Enabled && matches!(&Entry.Action, Some(MenuAction::Run(Actual)) if *Actual == Item))
}

fn Unlock(App: &App) -> bool {
    matches!(&App.Overlay, Some(Overlay::Prompt(Prompt)) if matches!(Prompt.Purpose, PromptPurpose::ArchivePassword(_)))
}

fn Extract(App: &mut App, Item: Command, Destination: &std::path::Path, Password: &str) -> bool {
    let Row = MenuRow(App, Item).unwrap();
    Menu::Activate(App, 0, Row, false);
    let Some(Deferred::ExtractFolder(Owner, Request)) = App.Deferred.pop() else { panic!("no destination picker requested") };
    App.ExtractInto(Owner, Request.into(), Destination.to_owned());
    Until(App, |App| Unlock(App) || !App.Archives.Busy());
    let Challenged = Unlock(App);
    if Challenged {
        Type(App, Password);
        Button(App, "Unlock");
        Until(App, |App| !App.Archives.Busy());
    }
    Challenged
}

#[test]
fn ArchiveMenuAndPaletteCreateEncryptedSelectionAndExtractRequestedScope() {
    let Root = std::env::temp_dir().join(format!("FluxArchiveDialogWindow-{:032x}", unsafe { windows::Win32::System::Com::CoCreateGuid() }.unwrap().to_u128()));
    std::fs::create_dir(&Root).unwrap();
    let Window = unsafe { CreateWindowExW(WS_EX_NOACTIVATE, w!("STATIC"), w!("Archive commands"), WS_POPUP, 0, 0, 1100, 720, None, None, None, None) }.unwrap();
    let Guard = Sandbox(Window, Root);
    let Source = Guard.1.join("files");
    let All = Guard.1.join("all");
    let Selected = Guard.1.join("selected");
    for Dir in [&Source, &All, &Selected] { std::fs::create_dir(Dir).unwrap(); }
    for Name in ["a.txt", "b.txt", "ignored.txt"] { std::fs::write(Source.join(Name), Name).unwrap(); }
    let Paths = AppPaths::Isolated(&Guard.1);
    std::fs::write(Paths.SessionFile(), "[Window]\nActivePane=0\n").unwrap();
    let Session = Session::Load(Paths.SessionFile());
    let Settings = Settings { Animations: false, AutoUpdate: false, FolderSizes: false, ShowSidebar: false, ..Settings::default() };
    let mut App = App::New(Window, Paths, Settings, Session, &[]).unwrap();
    App.Navigate(0, Location::Directory(Source.clone()));
    Until(&mut App, |App| App.Tab(0).State == LoadState::Ready && App.Tab(0).Order.len() == 3);
    assert!(App.TabMut(0).FocusName(&"a.txt".encode_utf16().collect::<Vec<_>>(), false));
    assert!(App.TabMut(0).FocusName(&"b.txt".encode_utf16().collect::<Vec<_>>(), true));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert!(MenuRow(&App, Command::ExtractAll).is_none());
    let Row = MenuRow(&App, Command::Compress).unwrap();
    assert!(App.TabMut(0).FocusName(&"ignored.txt".encode_utf16().collect::<Vec<_>>(), false));
    Menu::Activate(&mut App, 0, Row, false);
    assert!(App.Overlay.is_none());
    assert!(App.TabMut(0).FocusName(&"a.txt".encode_utf16().collect::<Vec<_>>(), false));
    assert!(App.TabMut(0).FocusName(&"b.txt".encode_utf16().collect::<Vec<_>>(), true));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    let Row = MenuRow(&App, Command::Compress).unwrap();
    Menu::Activate(&mut App, 0, Row, false);
    OverlayKey(&mut App, 0x20, true, false);
    Button(&mut App, "TAR");
    OverlayKey(&mut App, 13, false, false);
    assert!(App.Overlay.is_none() && !App.Archives.Busy());
    App.Execute(Command::Palette);
    let Some(Overlay::Palette(Palette)) = &App.Overlay else { panic!("expected command palette") };
    let Row = Palette.Items.iter().position(|Item| matches!(Item.Action, PaletteAction::Run(Command::Compress))).unwrap();
    OverlayButton(&mut App, Hit::PaletteRow(Row as u32));
    OverlayButton(&mut App, Hit::PromptToggle);
    Button(&mut App, "TAR.GZ");
    Button(&mut App, "Use encrypted 7z");
    Type(&mut App, "protected.7z");
    Button(&mut App, "Set password…");
    App.ShowCrumbMenu(0, Source.clone(), vec!["late result".into()], 10.0, 10.0);
    let Password = "archive-dialog-test-key";
    App.Focus = Focus::Filter;
    for Unit in Password.encode_utf16() { App.OnChar(Unit); }
    assert!(App.Tab(0).Filter.IsEmpty());
    App.OnMessage(WM_PAINT, WPARAM(0), LPARAM(0));
    let Some(Overlay::Prompt(Prompt)) = &App.Overlay else { panic!("expected password prompt") };
    assert_eq!(Prompt.Input.as_ref().unwrap().View.Text.len(), Password.len());
    assert!(Prompt.Input.as_ref().unwrap().View.Text.iter().all(|&Unit| Unit == 0x2022));
    Button(&mut App, "Create encrypted archive");
    Until(&mut App, |App| !App.Archives.Busy());
    let Output = Source.join("protected.7z");
    assert!(Output.is_file(), "Missing archive: {:?}", App.Notice.as_ref().map(|Notice| (&Notice.Text, &Notice.Detail)));
    App.Execute(Command::Refresh);
    Until(&mut App, |App| App.Tab(0).State == LoadState::Ready && App.Tab(0).Order.len() == 4);
    assert!(App.TabMut(0).FocusName(&"protected.7z".encode_utf16().collect::<Vec<_>>(), false));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert!(MenuRow(&App, Command::ExtractSelected).is_none());
    let Row = MenuRow(&App, Command::ExtractAll).unwrap();
    Menu::Activate(&mut App, 0, Row, false);
    let Some(Deferred::ExtractFolder(Owner, Request)) = App.Deferred.pop() else { panic!("no destination picker requested") };
    App.ExtractInto(Owner, Request.into(), All.clone());
    Until(&mut App, |App| Unlock(App) || !App.Archives.Busy());
    assert!(Unlock(&App));
    Type(&mut App, "discarded-test-entry");
    OverlayKey(&mut App, 0x1B, false, false);
    assert!(App.Overlay.is_none() && !App.Archives.Busy());
    assert!(std::fs::read_dir(&All).unwrap().next().is_none());
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert!(Extract(&mut App, Command::ExtractAll, &All, Password));
    assert_eq!(std::fs::read(All.join("a.txt")).unwrap(), b"a.txt");
    assert_eq!(std::fs::read(All.join("b.txt")).unwrap(), b"b.txt");
    assert!(!All.join("ignored.txt").exists());
    App.Navigate(0, Location::Directory(Output));
    Until(&mut App, |App| Unlock(App) || (App.Tab(0).NativeArchive() && App.Tab(0).State == LoadState::Ready));
    if Unlock(&App) {
        Type(&mut App, Password);
        Button(&mut App, "Unlock");
        Until(&mut App, |App| App.Tab(0).State == LoadState::Ready);
    }
    App.TabMut(0).ClearSelection();
    App.ShowContextMenu(0, 40.0, 40.0, false);
    let Row = MenuRow(&App, Command::ExtractAll).unwrap();
    Menu::Activate(&mut App, 0, Row, false);
    assert!(matches!(App.Deferred.pop(), Some(Deferred::ExtractFolder(..))));
    App.ShowContextMenu(0, 40.0, 40.0, false);
    assert!(MenuRow(&App, Command::ExtractAll).is_some());
    assert!(MenuRow(&App, Command::ExtractSelected).is_none());
    App.CloseOverlay();
    assert!(App.TabMut(0).FocusName(&"b.txt".encode_utf16().collect::<Vec<_>>(), false));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    for Item in [Command::ExtractAll, Command::ExtractSelected] { assert!(MenuRow(&App, Item).is_some()); }
    for Item in [Command::Open, Command::OpenWith, Command::RunAsAdministrator, Command::OpenTerminal, Command::Cut, Command::Delete] { assert!(MenuRow(&App, Item).is_none()); }
    Extract(&mut App, Command::ExtractSelected, &Selected, Password);
    assert_eq!(std::fs::read(Selected.join("b.txt")).unwrap(), b"b.txt");
    assert!(!Selected.join("a.txt").exists());
    App.SaveState();
    assert!(!std::fs::read_to_string(App.Paths.SessionFile()).unwrap().contains(Password));
    let Other = Guard.1.join("unrecognized.flux-member");
    std::fs::write(&Other, b"unknown type").unwrap();
    let Plain = Guard.1.join("normal.zip");
    use crate::FileSystem::Operations::Archives::{Create, Format};
    let mut Inputs = vec![Source.join("a.txt"), Source.join("b.txt"), Other];
    for Index in 0..31 {
        let Document = Guard.1.join(format!("note-{Index}.txt"));
        std::fs::write(&Document, b"ordinary document").unwrap();
        Inputs.push(Document);
    }
    Create(&Inputs, &Plain, Format::Zip, None, &std::sync::atomic::AtomicBool::new(false), &|_, _| {}).unwrap();
    App.Navigate(0, Location::Directory(Plain));
    Until(&mut App, |App| App.Tab(0).State == LoadState::Ready && App.Tab(0).Order.len() == 34);
    assert!(App.TabMut(0).FocusName(&"a.txt".encode_utf16().collect::<Vec<_>>(), false));
    assert!(App.TabMut(0).FocusName(&"b.txt".encode_utf16().collect::<Vec<_>>(), true));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert_eq!(MenuRow(&App, Command::Open).is_some(), !Platform::Integration::Elevated());
    App.CloseOverlay();
    assert!(App.TabMut(0).FocusName(&"unrecognized.flux-member".encode_utf16().collect::<Vec<_>>(), true));
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert!(MenuRow(&App, Command::Open).is_none());
    App.CloseOverlay();
    let Unknown = App.Tab(0).Cursor.unwrap();
    App.TabMut(0).SelectAll();
    App.TabMut(0).SetSelected(Unknown, false);
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert!(MenuRow(&App, Command::Open).is_none());
    App.CloseOverlay();
    let Document = App.Tab(0).Listing.Find(&"a.txt".encode_utf16().collect::<Vec<_>>()).unwrap();
    App.TabMut(0).SetSelected(Document, false);
    App.ShowContextMenu(0, 40.0, 40.0, true);
    assert_eq!(MenuRow(&App, Command::Open).is_some(), !Platform::Integration::Elevated());
}
