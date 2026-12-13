use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateRoundRectRgn, DeleteObject, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MapWindowPoints,
    MonitorFromPoint, SetWindowRgn, ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Error, Result, w};

pub const MouseMove: u32 = WM_APP + 2;

pub fn WorkArea(Owner: HWND, X: i32, Y: i32) -> Option<RECT> {
    if !unsafe { IsWindowVisible(Owner) }.as_bool() || unsafe { IsIconic(Owner) }.as_bool() {
        return None;
    }
    let mut Origin = POINT::default();
    if !unsafe { ClientToScreen(Owner, &mut Origin) }.as_bool() {
        return None;
    }
    let Point = POINT { x: Origin.x + X, y: Origin.y + Y };
    let Monitor = unsafe { MonitorFromPoint(Point, MONITOR_DEFAULTTONEAREST) };
    let mut Info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if !unsafe { GetMonitorInfoW(Monitor, &mut Info) }.as_bool() {
        return None;
    }
    Some(RECT {
        left: Info.rcWork.left - Origin.x,
        top: Info.rcWork.top - Origin.y,
        right: Info.rcWork.right - Origin.x,
        bottom: Info.rcWork.bottom - Origin.y,
    })
}

pub struct Popup {
    Owner: HWND,
    Window: HWND,
    Area: RECT,
    Radius: i32,
    Shown: bool,
}

impl Popup {
    pub fn New(Owner: HWND) -> Result<Self> {
        Self::Create(Owner, WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
    }

    pub fn Tip(Owner: HWND) -> Result<Self> {
        Self::Create(Owner, WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT)
    }

    fn Create(Owner: HWND, Style: WINDOW_EX_STYLE) -> Result<Self> {
        let Instance = unsafe { GetModuleHandleW(None)? }.into();
        let Name = w!("FluxMenuPopup");
        let mut Class = WNDCLASSW::default();
        if unsafe { GetClassInfoW(Some(Instance), Name, &mut Class) }.is_err() {
            Class = WNDCLASSW {
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(WindowProcedure),
                hInstance: Instance,
                hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
                lpszClassName: Name,
                ..Default::default()
            };
            if unsafe { RegisterClassW(&Class) } == 0 {
                return Err(Error::from_thread());
            }
        }
        let Window = unsafe { CreateWindowExW(Style, Name, w!(""), WS_POPUP, 0, 0, 0, 0, Some(Owner), None, Some(Instance), None)? };
        Ok(Self { Owner, Window, Area: RECT::default(), Radius: 0, Shown: false })
    }

    pub fn Window(&self) -> HWND {
        self.Window
    }

    pub fn Place(&mut self, Area: RECT, Radius: i32) -> Result<()> {
        if self.Area == Area && self.Radius == Radius {
            return Ok(());
        }
        let Width = Area.right - Area.left;
        let Height = Area.bottom - Area.top;
        let Flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER;
        unsafe { SetWindowPos(self.Window, None, Area.left, Area.top, Width, Height, Flags)? };
        if self.Radius != Radius || self.Area.right - self.Area.left != Width || self.Area.bottom - self.Area.top != Height {
            let Diameter = Radius * 2;
            let Region = unsafe { CreateRoundRectRgn(0, 0, Width + 1, Height + 1, Diameter, Diameter) };
            if Region.is_invalid() {
                return Err(Error::from_thread());
            }
            if unsafe { SetWindowRgn(self.Window, Some(Region), false) } == 0 {
                let Failure = Error::from_thread();
                let _ = unsafe { DeleteObject(Region.into()) };
                return Err(Failure);
            }
        }
        self.Area = Area;
        self.Radius = Radius;
        Ok(())
    }

    pub fn Show(&mut self) -> Result<()> {
        if !self.Shown {
            let Flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
            unsafe { SetWindowPos(self.Window, Some(HWND_TOP), 0, 0, 0, 0, Flags)? };
            self.Shown = true;
        }
        Ok(())
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        if unsafe { GetWindow(self.Window, GW_OWNER) }.ok() == Some(self.Owner) {
            let _ = unsafe { DestroyWindow(self.Window) };
        }
    }
}

fn Forward(Window: HWND, Message: u32, WParameter: WPARAM, LParameter: LPARAM) -> LRESULT {
    let Ok(Owner) = (unsafe { GetWindow(Window, GW_OWNER) }) else { return LRESULT(0) };
    let Message = if Message == WM_MOUSEMOVE {
        let mut Track = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: Window, dwHoverTime: 0 };
        let _ = unsafe { TrackMouseEvent(&mut Track) };
        MouseMove
    } else {
        Message
    };
    let Parameter = if matches!(Message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL | WM_MOUSELEAVE) {
        LParameter
    } else {
        let mut Point = POINT { x: LParameter.0 as i16 as i32, y: (LParameter.0 >> 16) as i16 as i32 };
        unsafe { MapWindowPoints(Some(Window), Some(Owner), std::slice::from_mut(&mut Point)) };
        LPARAM(Point.x as u16 as isize | ((Point.y as u16 as isize) << 16))
    };
    unsafe { SendMessageW(Owner, Message, Some(WParameter), Some(Parameter)) }
}

unsafe extern "system" fn WindowProcedure(Window: HWND, Message: u32, WParameter: WPARAM, LParameter: LPARAM) -> LRESULT {
    match Message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST if unsafe { GetWindowLongW(Window, GWL_EXSTYLE) } as u32 & WS_EX_TRANSPARENT.0 != 0 => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEFIRST..=WM_MOUSELAST | WM_MOUSELEAVE => Forward(Window, Message, WParameter, LParameter),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let _ = unsafe { ValidateRect(Some(Window), None) };
            if let Ok(Owner) = unsafe { GetWindow(Window, GW_OWNER) } {
                crate::Platform::Invalidate(Owner);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(Window, Message, WParameter, LParameter) },
    }
}
