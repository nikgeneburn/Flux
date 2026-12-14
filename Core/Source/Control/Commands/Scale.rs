use super::{Chord, Command};
use crate::Application::{App, DragState};
use crate::Interface::Hit;
use crate::Interface::Overlays::Overlay;
use crate::Platform::Modifiers;
use crate::Services::Config::{MaximumInterfaceScale, MinimumInterfaceScale};

const Step: u16 = 10;

fn ScaleLimit(MonitorDpi: u32, Width: u32, Height: u32) -> u16 {
    let Fit = (Width as f32 / 480.0).min(Height as f32 / 320.0);
    let Percent = (Fit * 96.0 * 100.0 / MonitorDpi as f32) as u16;
    Percent.clamp(100, MaximumInterfaceScale) / Step * Step
}

impl App {
    pub fn InterfaceDpi(MonitorDpi: u32, Width: u32, Height: u32, Percent: u16) -> f32 {
        let Scale = Percent.min(ScaleLimit(MonitorDpi, Width, Height));
        MonitorDpi as f32 * Scale as f32 / 100.0
    }

    pub fn UpdateInterfaceScale(&mut self, Width: u32, Height: u32) {
        let Dpi = Self::InterfaceDpi(self.MonitorDpi, Width, Height, self.Settings.InterfaceScale);
        if self.Draw.Dpi == Dpi {
            return;
        }
        let Ratio = self.Draw.Dpi / Dpi;
        self.Draw.SetDpi(Dpi);
        self.HideTip();
        self.Hits.Clear();
        self.Pointer.X *= Ratio;
        self.Pointer.Y *= Ratio;
        self.Pointer.Hover = Hit::Nothing;
        if let Some(Overlay::Menu(Menu)) = &mut self.Overlay {
            Menu.X *= Ratio;
            Menu.Y *= Ratio;
        }
    }

    pub fn HandleScaleShortcut(&mut self, Key: u16) -> bool {
        let (Control, Shift, Alt) = Modifiers();
        let Some(Item) = self.Keys.Resolve(Chord { Key, Control, Shift, Alt }) else { return false };
        if !matches!(Item, Command::IncreaseScale | Command::DecreaseScale | Command::ResetScale) {
            return false;
        }
        self.Execute(Item);
        true
    }

    pub fn ChangeInterfaceScale(&mut self, Item: Command) {
        if !matches!(self.Pointer.Drag, DragState::Idle) {
            return;
        }
        let (Width, Height) = self.Draw.PixelSize();
        let Limit = ScaleLimit(self.MonitorDpi, Width, Height);
        let Current = self.Settings.InterfaceScale.min(Limit);
        let Scale = match Item {
            Command::IncreaseScale if Current == Limit && Limit < MaximumInterfaceScale => {
                self.Inform(&format!("Interface scale {Current}% · Enlarge the window to zoom in"));
                return;
            }
            Command::IncreaseScale => (Current + Step).min(Limit),
            Command::DecreaseScale => (Current - Step).max(MinimumInterfaceScale),
            Command::ResetScale => 100,
            _ => return,
        };
        self.Settings.InterfaceScale = Scale;
        self.Inform(&format!("Interface scale {Scale}%"));
    }
}
