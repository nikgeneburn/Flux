use crate::Application::App;
use crate::Platform;
use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;

impl App {
    pub fn SaveSettings(&mut self) {
        if let Err(Error) = self.Settings.Save(&self.Paths.SettingsFile()) {
            self.Fail("Settings could not be saved", &Error.to_string());
        }
    }

    pub fn Shutdown(&mut self) {
        self.SaveState();
        self.CloseWindow();
    }

    pub fn CloseWindow(&mut self) {
        if !self.StopArchiveWrites() {
            return;
        }
        if let Some(Service) = &self.FolderSizes {
            Service.Shutdown();
        }
        for Pane in &mut self.Panes {
            for Tab in &mut Pane.Tabs {
                if let Some(Cancel) = &Tab.Cancel {
                    Cancel.Cancel();
                }
            }
        }
        for Running in &self.Operations {
            Running.Cancel();
        }
        Platform::Clipboard::DragDrop::Revoke(self.Window);
        unsafe {
            let _ = DestroyWindow(self.Window);
        }
    }

    pub fn SaveState(&mut self) {
        let _ = self.StoreState();
    }

    pub fn StoreState(&mut self) -> std::io::Result<()> {
        if self.Bench.is_some() {
            return Ok(());
        }
        self.StoreSession()?;
        self.Settings.Save(&self.Paths.SettingsFile())
    }

    pub fn StoreSession(&mut self) -> std::io::Result<()> {
        for Pane in 0..2 {
            self.Session.Tabs[Pane] = self.Panes[Pane].Tabs.iter().map(|Tab| Tab.SessionLocation().into_owned()).collect();
            self.Session.ActiveTabs[Pane] = self.Panes[Pane].Active;
        }
        self.Session.ActivePane = self.ActivePane;
        self.Session.DualPane = Some(self.Settings.DualPane);
        self.Session.Window = Platform::CurrentPlacement(self.Window);
        self.Session.Save(self.Paths.SessionFile())
    }
}
