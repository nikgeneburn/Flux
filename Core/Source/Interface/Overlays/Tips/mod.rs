use super::Menu::{MenuAction, MenuEntry, MenuPurpose};
use super::Overlay;
use crate::Application::App;
use crate::Control::Commands::Command;
use crate::FileSystem::Sorting::SortKey;
use crate::Interface::FileView::Columns::CountText;
use crate::Interface::{Hit, Rect};
use crate::Platform;
use std::borrow::Cow;

const Delay: u32 = 550;
const Chained: u32 = 60;
const MaxWidth: f32 = 320.0;
const Padding: f32 = 9.0;

pub struct TipState {
    pub Target: Hit,
    pub Shown: bool,
}

impl Default for TipState {
    fn default() -> TipState {
        TipState { Target: Hit::Nothing, Shown: false }
    }
}

impl TipState {
    fn AtPointer(&self, Hover: Hit, Hits: &crate::Interface::HitList, X: f32, Y: f32) -> bool {
        let Target = self.Target.PointerTarget();
        Target != Hit::Nothing && Target == Hover && Hits.Find(X, Y).0 == Target
    }
}

pub fn ForCommand(Item: Command) -> &'static str {
    match Item {
        Command::Back => "Go back to the previous folder in this tab.",
        Command::Forward => "Go forward again after going back.",
        Command::Up => "Go to the folder that contains this one.",
        Command::Refresh => "Read this folder from disk again. Flux also refreshes on its own when files change.",
        Command::FocusAddress => "Type a path, or a location such as shell:Downloads, into the address bar.",
        Command::FocusFilter => "Show only items whose names match what you type. Press Enter to also search every subfolder.",
        Command::GoTo => "Jump to a folder by typing part of its name. Searches favorites, recent folders, Windows folders such as Downloads, and the folders here. A typed path works too.",
        Command::Palette => "Search every Flux command and folder by name. Each result shows its keyboard shortcut.",
        Command::ViewMenu => "Layout, panels, theme, density and other view options.",
        Command::NewTab => "Open a new tab showing the current folder.",
        Command::CloseTab => "Close this tab. Reopen closed tab brings it back.",
        Command::ReopenTab => "Open the tab you closed most recently again.",
        Command::NextTab => "Switch to the next tab.",
        Command::PreviousTab => "Switch to the previous tab.",
        Command::DuplicateTab => "Open a second tab showing the same folder.",
        Command::ToggleDualPane => "Show two independent file panes side by side, handy for copying or moving between folders.",
        Command::SwitchPane => "Move the keyboard focus to the other pane.",
        Command::SyncPanes => "Make the other pane show the same folder as this one.",
        Command::SwapPanes => "Swap the left and right panes.",
        Command::ViewDetails => "Show items in rows, with columns for size, dates and type.",
        Command::ViewList => "Show items as a compact list of names.",
        Command::ViewGrid => "Show items as icons in a grid.",
        Command::ViewThumbnails => "Show large previews of pictures and videos.",
        Command::ToggleHidden => "Show or hide items that Windows marks as hidden.",
        Command::ToggleSidebar => "Show or hide the sidebar with favorites, recent folders, drives and the folder tree.",
        Command::ToggleInspector => "Show or hide the inspector, a panel with a preview and details of the selected item.",
        Command::ToggleFolderTree => "Show or hide the expandable folder tree in the sidebar.",
        Command::CycleTheme => "Switch to the next theme: Dark, Light, System, then any custom themes from the Themes folder.",
        Command::CycleDensity => "Switch between Compact, Normal and Comfortable spacing.",
        Command::ToggleFoldersFirst => "Keep folders above files, whatever the sort order.",
        Command::ToggleSmoothScrolling => "Glide when scrolling instead of jumping.",
        Command::ToggleAnimations => "Turn panel slides, fades and hover transitions on or off.",
        Command::SortName => "Sort by name. Choose it again to reverse the order.",
        Command::SortSize => "Sort by size, largest first. Choose it again to reverse the order.",
        Command::SortModified => "Sort by when items were last changed, newest first. Choose it again to reverse the order.",
        Command::SortType => "Sort by type, so files of the same kind are grouped. Choose it again to reverse the order.",
        Command::SortCreated => "Sort by when items were created, newest first. Choose it again to reverse the order.",
        Command::ZoomIn => "Make icons and thumbnails larger. Switches to Thumbnails view if needed.",
        Command::ZoomOut => "Make icons and thumbnails smaller.",
        Command::IncreaseScale => "Make text, controls and content larger throughout Flux.",
        Command::DecreaseScale => "Make text, controls and content smaller throughout Flux.",
        Command::ResetScale => "Return the Flux interface to 100% of the Windows display scale.",
        Command::Open => "Open the selected item. Folders open in this tab, files open in their default app.",
        Command::OpenInNewTab => "Open the selected folder in a new tab.",
        Command::OpenInOtherPane => "Open the selected folder in the other pane.",
        Command::OpenWith => "Choose which app opens this file.",
        Command::RunAsAdministrator => "Run the selected program with administrator rights. Windows asks for permission first.",
        Command::Properties => "Open the Windows Properties window: size, attributes, security, previous versions and more.",
        Command::InspectFileLocks => "Ask Windows which processes use the selected files. Shows each name, PID and available executable path without closing anything. Some holders may not be reported.",
        Command::Rename => "Rename the selected item right in the list. Enter confirms, Escape cancels, Ctrl+Z undoes it.",
        Command::Delete => "Ask Windows to move the selected items to the Recycle Bin. Items in the bin can be restored.",
        Command::DeletePermanently => {
            "Delete the selected items without using the Recycle Bin or overwriting their contents. Flux asks first. You cannot undo this in Flux."
        }
        Command::SecureDelete => {
            "Overwrite file data three times: zeros, ones, then random data that Flux reads back before deleting. This includes files inside selected folders. Flux removes links without following them and skips files with other hard links or unsupported storage, including cloud placeholders. You cannot undo this. SSDs, snapshots and backups may retain copies."
        }
        Command::Compress => "Create a ZIP, 7z, TAR or TAR.GZ archive from the selected files and folders. Choose the destination and whether to use a password.",
        Command::ExtractAll => "Choose a destination for every item in the open archive or the selected archive file, including all subfolders.",
        Command::ExtractSelected => "Choose a destination for just the selected archive items. Selecting a folder includes its contents.",
        Command::NewFolder => "Create a new folder here and start naming it.",
        Command::NewFile => "Create a new empty text file here and start naming it.",
        Command::Copy => "Copy the selected items to the clipboard, ready to paste in Flux, File Explorer or other apps.",
        Command::Cut => "Mark the selected items to be moved where you paste them next.",
        Command::Paste => "Paste copied or cut items into this folder. If a name already exists, Flux asks before replacing anything.",
        Command::CopyToOtherPane => "Copy the selected items into the folder shown in the other pane.",
        Command::MoveToOtherPane => "Move the selected items into the folder shown in the other pane.",
        Command::CopyPath => "Copy the full path of each selected item, one per line. With nothing selected, copies the current folder's path.",
        Command::CopyName => "Copy the name of each selected item, one per line.",
        Command::SelectAll => "Select every item in this folder.",
        Command::InvertSelection => "Select everything that is not selected, and deselect the rest.",
        Command::ClearSelection => "Deselect everything.",
        Command::Undo => "Undo the last recorded rename, move, copy or new item. To restore deleted items, use the Recycle Bin.",
        Command::Redo => "Do again what you just undid.",
        Command::ContextMenu => "Open the right-click menu for the selected items.",
        Command::OpenTerminal => "Open a terminal in this folder. Pick which terminal in Settings.",
        Command::CalculateSize => "Count the total size, files and folders inside. The result appears in the inspector.",
        Command::PinFavorite => "Add this folder to Favorites at the top of the sidebar.",
        Command::UnpinFavorite => "Remove this folder from Favorites. The folder itself is not touched.",
        Command::ManageModules => "Enable, approve, disable and inspect Flux modules, which are optional plugins.",
        Command::InstallModule => "Install a module from a folder that contains a Module.ini file.",
        Command::ReloadModules => "Look for new or changed modules in the Modules folder.",
        Command::OpenSettings => "Open all of Flux's settings.",
        Command::OpenKeybindings => "Open Keybindings.ini to change keyboard shortcuts. Apply changes with Ctrl+Shift+R.",
        Command::OpenThemesFolder => "Open the folder for custom themes. Each theme is an .ini file.",
        Command::ReloadConfiguration => "Load Settings.ini, the current theme and Keybindings.ini again after editing them by hand.",
        Command::TogglePerformance => "Show frame time, memory and CPU use in the status bar.",
        Command::OpenCrashFolder => "Open the folder where Flux keeps crash reports.",
        Command::TestCrash => "Crash Flux on purpose to check that crash reports work. Flux closes.",
        Command::RestartAsAdministrator => {
            "Restart Flux with administrator rights so it can open protected folders. Your tabs carry over. Windows asks for permission first."
        }
        Command::Exit => "Close Flux. Your tabs are saved for next time.",
        Command::Module(_) => "A command added by an installed module.",
    }
}

fn ForSort(Key: SortKey) -> &'static str {
    match Key {
        SortKey::Name => "Order items by name.",
        SortKey::Size => "Order items by size.",
        SortKey::Modified => "Order items by when they were last changed.",
        SortKey::Type => "Group files of the same type together.",
        SortKey::Created => "Order items by when they were created.",
        SortKey::Folder => "Order search results by their containing folder.",
    }
}

fn ForChoice(Purpose: &MenuPurpose, Label: &str) -> Option<String> {
    let Text = match (Purpose, Label) {
        (MenuPurpose::Columns, "Name") => "The Name column is always visible in Details view.",
        (MenuPurpose::Columns, Name) => return Some(format!("Show or hide the {Name} column in Details view.")),
        (MenuPurpose::Crumb { .. }, Name) => return Some(format!("Open the folder {Name}.")),
        (_, "Close tab") => "Close this tab. Reopen closed tab brings it back.",
        (_, "Close other tabs") => "Close every tab in this pane except this one.",
        (_, "Duplicate tab") => "Open a second tab showing the same folder.",
        (_, "Move to other pane") => "Move this tab to the other pane.",
        (_, "Open in new tab") => "Open this folder in a new tab.",
        (_, "Open in other pane") => "Open this folder in the other pane.",
        (_, "Pin to Favorites") => "Add this folder to Favorites at the top of the sidebar.",
        (_, "Unpin from Favorites") => "Remove this folder from Favorites. The folder itself is not touched.",
        (_, "Move up") => "Move this favorite one place up.",
        (_, "Move down") => "Move this favorite one place down.",
        (_, "Copy path") => "Copy the full path of this folder.",
        (_, "Properties") => "Open the Windows Properties window for this folder.",
        _ => return None,
    };
    Some(Text.to_string())
}

fn ForGroup(Label: &str) -> Option<&'static str> {
    Some(match Label {
        "App actions" => "Show right-click commands provided by Windows and installed apps.",
        "More" => "Show the app commands that did not fit in the main right-click menu.",
        "Current folder" => "Actions for the folder you are in, rather than the selected items.",
        "Layout" => "Choose how items are shown: Details, List, Grid or Thumbnails.",
        "Modules" => "Commands added by installed modules.",
        "Open in terminal" => "Open a terminal in the selected folder. Lists every terminal installed on this PC.",
        "Other pane" => "Copy or move the selected items into the folder shown in the other pane.",
        "Sort by" => "Choose how items are ordered.",
        "View" => "Choose how items are shown.",
        _ => return None,
    })
}

fn ForMenu(App: &App, Level: usize, Index: usize) -> Option<String> {
    let Some(Overlay::Menu(State)) = &App.Overlay else { return None };
    let Entry = State.Level(Level).get(Index)?;
    EntryTip(&State.Purpose, Entry)
}

fn EntryTip(Purpose: &MenuPurpose, Entry: &MenuEntry) -> Option<String> {
    let mut Text = EntryText(Purpose, Entry)?;
    if !Entry.Enabled {
        Text.insert_str(0, "Unavailable here. ");
    }
    Some(Text)
}

fn EntryText(Purpose: &MenuPurpose, Entry: &MenuEntry) -> Option<String> {
    let Text = match Entry.Action.as_ref() {
        None if Entry.Label.is_empty() => return None,
        None => return Some(ForGroup(&Entry.Label).map(str::to_string).unwrap_or_else(|| format!("Show commands in the {} submenu.", Entry.Label.replace('\u{2014}', "-")))),
        Some(MenuAction::Run(Item)) => ForCommand(*Item),
        Some(MenuAction::Terminal(Kind)) => return Some(format!("Open {} in the selected folder.", Kind.Label())),
        Some(MenuAction::CurrentTerminal(Kind)) => return Some(format!("Open {} in the folder you are in.", Kind.Label())),
        Some(MenuAction::MoreOptions) => "Show the full Windows right-click menu, including every option installed apps add.",
        Some(MenuAction::SystemProperties) => "Open the About page in Windows Settings to view device and Windows specifications.",
        Some(MenuAction::CopyDirectory) => "Copy the full path of the folder you are in.",
        Some(MenuAction::ExplorerHere) => "Open this folder in File Explorer.",
        Some(MenuAction::RevealInExplorer) => "Open File Explorer with this item selected.",
        Some(MenuAction::OpenContainingFolder) => "Open the folder that holds this item, with the item selected.",
        Some(MenuAction::Sort(Key)) => ForSort(*Key),
        Some(MenuAction::Settings) => ForCommand(Command::OpenSettings),
        Some(MenuAction::Choice(_)) => return ForChoice(Purpose, &Entry.Label),
        Some(MenuAction::Shell { Help, .. }) if Help.trim().is_empty() => return Some(format!("Run the Windows shell command \"{}\".", Entry.Label.replace('\u{2014}', "-"))),
        Some(MenuAction::Shell { Help, .. }) => return Some(Help.trim().replace('\u{2014}', "-")),
    };
    Some(Text.to_string())
}

enum TipText<'a> {
    FileName(&'a [u16]),
    Message(String),
}

fn Text(App: &App, Target: Hit) -> Option<TipText<'_>> {
    if let Hit::FileName { Pane, Index, .. } = Target {
        if crate::Interface::FileView::NameTip(App, Pane) != Some(Target) {
            return None;
        }
        return Some(TipText::FileName(App.Tab(Pane as usize).Listing.Name(Index)));
    }
    Message(App, Target).map(TipText::Message)
}

fn Message(App: &App, Target: Hit) -> Option<String> {
    let Fixed = match Target {
        Hit::Run(Item) => ForCommand(Item),
        Hit::Minimize => "Minimize Flux to the taskbar.",
        Hit::Maximize => "Maximize Flux, or restore it to its previous size.",
        Hit::Close => "Close Flux. Your tabs are saved for next time.",
        Hit::Tab { Pane, Index } => {
            let Tab = App.Panes.get(Pane as usize)?.Tabs.get(Index as usize)?;
            return Some(match &Tab.Location {
                crate::FileSystem::Location::Directory(Folder) => Folder.display().to_string(),
                Other => Other.Title(),
            });
        }
        Hit::TabClose { .. } => "Close this tab. Middle-clicking a tab also closes it.",
        Hit::TabNew { .. } => "Open a new tab showing the current folder.",
        Hit::TabOverflow { Pane, Index, Right } => {
            let Tabs = &App.Panes.get(Pane as usize)?.Tabs;
            let Index = Index as usize;
            let Tab = Tabs.get(Index)?;
            let (Hidden, Side) = if Right { (Tabs.len() - Index, "right") } else { (Index + 1, "left") };
            return Some(format!("{} hidden to the {Side}. Click to switch to {}.", CountText(Hidden, "tab"), Tab.Header.Title));
        }
        Hit::Crumb { .. } => "Open this folder. Drop files here to move them into it.",
        Hit::CrumbMenu { .. } => "Show the folders inside, to jump straight to one.",
        Hit::Address { .. } => "Click to type a path. Also accepts locations such as shell:Downloads.",
        Hit::Filter { Pane } if App.Tab(Pane as usize).NativeArchive() => "Filter the entries in this archive folder.",
        Hit::Filter { .. } => ForCommand(Command::FocusFilter),
        Hit::FilterClear { .. } => "Clear the filter and show every item again.",
        Hit::Header { .. } => "Sort by this column. Click again to reverse. Right-click to choose which columns are shown.",
        Hit::HeaderResize { .. } => "Drag to change the width of this column.",
        Hit::SidebarRow(Row) => return crate::Interface::Chrome::Sidebar::RowPath(App, Row as usize).map(|Item| Item.display().to_string()),
        Hit::SidebarToggle(_) => "Collapse or expand this section.",
        Hit::InspectorAction(0) => ForCommand(Command::CalculateSize),
        Hit::InspectorAction(1) if App.Tab(App.ActivePane).Cursor.is_some_and(|Index| App.Tab(App.ActivePane).CanOpenZipDocument(Index)) => "Open this ZIP document with its usual Windows app.",
        Hit::InspectorAction(1) if App.Tab(App.ActivePane).NativeArchive() => "Browse the selected folder or choose where to extract the file.",
        Hit::InspectorAction(1) => "Open this file in its default app.",
        Hit::InspectorAction(2) => "Copy the full path of this item.",
        Hit::InspectorAction(3) => "Open the Windows Properties window for this item.",
        Hit::InspectorAction(4) => ForCommand(Command::ExtractSelected),
        Hit::OperationCancel(_) => "Stop this operation. Items already finished stay where they are.",
        Hit::Split(_) => "Drag to resize.",
        Hit::MenuRow { Level, Index } => return ForMenu(App, Level as usize, Index as usize),
        Hit::SettingsRow(Row) if matches!(App.Overlay, Some(Overlay::Settings(_))) => return super::Menu::Settings::RowTip(Row).map(str::to_string),
        _ => return None,
    };
    Some(Fixed.to_string())
}

impl App {
    pub fn TrackTip(&mut self, Target: Hit) {
        let Target = match Target {
            Hit::List { Pane } => crate::Interface::FileView::NameTip(self, Pane).unwrap_or(Hit::Nothing),
            Other => Other,
        };
        if self.Tip.Target == Target {
            return;
        }
        let WasShown = self.Tip.Shown;
        if let Some(Overlay::Menu(State)) = &mut self.Overlay {
            State.HideTip();
        }
        self.Tip = TipState { Target, Shown: false };
        Platform::StopTimer(self.Window, Platform::TimerTooltip);
        if matches!(Target, Hit::FileName { .. }) || Text(self, Target).is_some() {
            Platform::StartTimer(self.Window, Platform::TimerTooltip, if WasShown { Chained } else { Delay });
        }
        if WasShown {
            self.Invalidate();
        }
    }

    pub fn ShowTip(&mut self) {
        Platform::StopTimer(self.Window, Platform::TimerTooltip);
        if self.Tip.AtPointer(self.Pointer.Hover, &self.Hits, self.Pointer.X, self.Pointer.Y) && Text(self, self.Tip.Target).is_some() {
            self.Tip.Shown = true;
            self.Invalidate();
        } else {
            self.Tip = TipState::default();
        }
    }

    pub fn HideTip(&mut self) {
        if self.Tip.Target == Hit::Nothing {
            return;
        }
        self.Tip.Target = Hit::Nothing;
        if let Some(Overlay::Menu(State)) = &mut self.Overlay {
            State.HideTip();
        }
        Platform::StopTimer(self.Window, Platform::TimerTooltip);
        if self.Tip.Shown {
            self.Tip.Shown = false;
            self.Invalidate();
        }
    }
}

pub fn Draw(App: &mut App) {
    if !App.Tip.Shown {
        return;
    }
    if !App.Tip.AtPointer(App.Pointer.Hover, &App.Hits, App.Pointer.X, App.Pointer.Y) {
        App.HideTip();
        return;
    }
    let Some(Content) = Text(App, App.Tip.Target) else {
        App.HideTip();
        return;
    };
    let Colors = App.Theme.Colors.clone();
    let (Wide, Preferred, Name) = match Content {
        TipText::FileName(Text) => {
            let mut Cached = App.Draw.HoveredName.borrow_mut();
            let Preferred = Cached.Measure(&App.Draw, Text).min(MaxWidth) + 2.0;
            let Margin = Padding * 2.0 + 8.0;
            let Layout = Cached.Layout(&App.Draw, Preferred, App.Width - Margin, App.Height - Margin, false);
            (Cow::Borrowed(Text), Preferred, Layout)
        }
        TipText::Message(Text) => {
            let Buffer: Vec<u16> = Text.encode_utf16().collect();
            let Preferred = App.Draw.Measure(&Buffer, crate::Interface::Style::Body).min(MaxWidth) + 2.0;
            (Cow::Owned(Buffer), Preferred, None)
        }
    };
    let (Width, Height) = match &Name {
        Some(Layout) => (Layout.Width, Layout.Height),
        None => (Preferred, App.Draw.WrappedHeight(&Wide, Preferred, false)),
    };
    let BoxWidth = Width + Padding * 2.0;
    let BoxHeight = Height + Padding * 2.0;
    let WorkArea = match &App.Overlay {
        Some(Overlay::Menu(State)) => State.TipBounds(),
        _ => None,
    };
    let Bounds = WorkArea.unwrap_or_else(|| Rect::New(0.0, 0.0, App.Width, App.Height)).Inset(4.0, 4.0);
    let Left = (App.Pointer.X + 14.0).min(Bounds.Right - BoxWidth).max(Bounds.Left);
    let Below = App.Pointer.Y + 22.0;
    let Top = if Below + BoxHeight <= Bounds.Bottom { Below } else { (App.Pointer.Y - 8.0 - BoxHeight).max(Bounds.Top) };
    let Box = Rect::New(Left, Top, BoxWidth, BoxHeight);
    if WorkArea.is_some() {
        let Wide = Wide.into_owned();
        let mut Overlay = App.Overlay.take();
        if let Some(Overlay::Menu(State)) = &mut Overlay {
            if let Err(Error) = State.DrawTip(App, Box, &Wide, Padding) {
                State.HideTip();
                App.HideTip();
                App.Fail("Could not display the menu tooltip", &Error.message());
            }
        }
        App.Overlay = Overlay;
        return;
    }
    App.Draw.FillRounded(Rect::New(Box.Left + 1.0, Box.Top + 2.0, Box.Width(), Box.Height()), 6.0, Colors.Scrim);
    App.Draw.FillRounded(Box, 6.0, Colors.Raised);
    App.Draw.StrokeRounded(Box, 6.0, Colors.BorderStrong, 1.0);
    if let Some(Layout) = Name {
        App.Draw.DrawName(&Layout, Box.Left + Padding, Box.Top + Padding, Colors.Text);
    } else {
        App.Draw.Wrapped(&Wide, Rect::New(Box.Left + Padding, Box.Top + Padding, Width, Height + 4.0), Colors.Text, false);
    }
}

#[cfg(test)]
mod Tests {
    use super::*;
    use crate::Interface::Overlays::Menu::MenuState;

    #[test]
    fn ShellTipUsesProviderHelpAndNamesCommandsWithoutHelp() {
        let Item = |Help: &str| MenuEntry::Item("Extract here", 0, MenuAction::Shell { Token: 1, Command: 2, Usage: String::new(), Help: Help.into() });
        let Tip = EntryTip(&MenuPurpose::Columns, &Item(" Unpack\u{2014}keep paths ")).unwrap();
        assert_eq!(Tip, "Unpack-keep paths");
        let Disabled = EntryTip(&MenuPurpose::Columns, &Item(" ").Enable(false)).unwrap();
        assert!(Disabled.contains("Unavailable"));
        assert!(Disabled.contains("Extract here"));
        assert!(EntryTip(&MenuPurpose::Columns, &MenuEntry::Separator()).is_none());
    }

    #[test]
    fn ClosedSubmenuDoesNotResolveAgainstItsParent() {
        let Command = MenuEntry::Item("Extract here", 0, MenuAction::Choice(3));
        let Group = MenuEntry::Group("Archive tools", 0, vec![Command]);
        assert!(EntryTip(&MenuPurpose::Columns, &Group).unwrap().contains("Archive tools"));
        let Menu = MenuState { Purpose: MenuPurpose::Columns, Entries: vec![Group], X: 0.0, Y: 0.0, Open: Vec::new(), Selected: Vec::new(), Token: 0 };
        assert!(Menu.Level(1).is_empty());
    }

    #[test]
    fn StationaryPointerStopsMatchingWhenOverlayCoversControl() {
        let Area = Rect::New(5.0, 5.0, 40.0, 20.0);
        let Muted = Hit::MenuRow { Level: 0, Index: 1 };
        let Tip = TipState { Target: Muted, Shown: true };
        let mut Hits = crate::Interface::HitList::default();
        Hits.Push(Area, Muted);
        assert!(Tip.AtPointer(Muted, &Hits, 15.0, 15.0));
        Hits.Push(Area, Hit::Overlay);
        assert!(!Tip.AtPointer(Muted, &Hits, 15.0, 15.0));
    }
}
