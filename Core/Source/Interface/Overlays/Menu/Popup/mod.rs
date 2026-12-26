use super::MenuState;
use crate::Application::App;
use crate::Interface::{Rect, Renderer};
use crate::Platform::{self, Menus::Popup::{Popup, WorkArea}};
use windows::Win32::Foundation::{E_FAIL, RECT};
use windows::core::{Error, Result};

impl MenuState {
    pub fn TipBounds(&self) -> Option<Rect> {
        self.Selected.first()?.WorkArea
    }

    pub fn HideTip(&mut self) {
        if let Some(Root) = self.Selected.first_mut() {
            Root.Tip = None;
        }
    }

    pub fn DrawTip(&mut self, App: &App, Area: Rect, Text: &[u16], Padding: f32) -> Result<()> {
        let Some(Root) = self.Selected.first_mut() else { return Ok(()) };
        if Root.Tip.is_none() {
            Root.Tip = Some(Surface::New(App, true)?);
        }
        if let Some(Tip) = &mut Root.Tip {
            let Draw = Tip.Begin(App, Area, 6.0)?;
            Draw.StrokeRounded(Area.Inset(0.5, 0.5), 6.0, App.Theme.Colors.BorderStrong, 1.0);
            Draw.Wrapped(Text, Area.Inset(Padding, Padding), App.Theme.Colors.Text, false);
            Tip.Present()?;
        }
        Ok(())
    }
}

pub fn Bounds(App: &App, X: f32, Y: f32) -> Option<Rect> {
    let Scale = App.Scale();
    let Area = WorkArea(App.Window, (X * Scale).round() as i32, (Y * Scale).round() as i32)?;
    Some(Rect {
        Left: Area.left as f32 / Scale,
        Top: Area.top as f32 / Scale,
        Right: Area.right as f32 / Scale,
        Bottom: Area.bottom as f32 / Scale,
    })
}

pub struct Surface {
    Draw: Renderer,
    Window: Popup,
}

impl Surface {
    pub fn New(App: &App, Tip: bool) -> Result<Box<Self>> {
        let Window = if Tip { Popup::Tip(App.Window)? } else { Popup::New(App.Window)? };
        let Draw = App.Draw.ForPopup(Window.Window());
        Ok(Box::new(Self { Draw, Window }))
    }

    pub fn Begin(&mut self, App: &App, Area: Rect, Radius: f32) -> Result<&mut Renderer> {
        let Scale = App.Scale();
        let Pixels = |Value: f32| (Value * Scale).round() as i32;
        let (X, Y) = Platform::ScreenPoint(App.Window, 0, 0);
        let Bounds = RECT {
            left: X + Pixels(Area.Left),
            top: Y + Pixels(Area.Top),
            right: X + Pixels(Area.Right),
            bottom: Y + Pixels(Area.Bottom),
        };
        self.Window.Place(Bounds, Pixels(Radius))?;
        let Width = (Bounds.right - Bounds.left).max(1) as u32;
        let Height = (Bounds.bottom - Bounds.top).max(1) as u32;
        if self.Draw.PixelSize() != (Width, Height) {
            self.Draw.Resize(Width, Height);
        }
        if !self.Draw.Begin(App.Theme.Colors.Raised) {
            return Err(Error::new(E_FAIL, "Could not initialize the menu drawing surface."));
        }
        self.Draw.SetOrigin(Area.Left, Area.Top);
        Ok(&mut self.Draw)
    }

    pub fn Present(&mut self) -> Result<()> {
        if !self.Draw.End() {
            return Err(Error::new(E_FAIL, "Could not draw the menu window."));
        }
        self.Window.Show()
    }
}
