use super::{DisplayLimit, PreviewContent};
use crate::Application::{App, DragState};
use crate::Interface::Theme::Color;
use crate::Interface::Widgets::DrawScrollbar;
use crate::Interface::{Align, Hit, Rect, Renderer, Style};
use std::borrow::Cow;
use windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE;
use windows::Win32::Graphics::DirectWrite::{DWRITE_LINE_METRICS, DWRITE_TEXT_METRICS, IDWriteTextFormat, IDWriteTextLayout};
use windows_numerics::Vector2;

struct Line {
    Top: f32,
    Height: f32,
}

pub(super) struct Layout {
    Token: u64,
    Width: f32,
    Format: IDWriteTextFormat,
    Body: IDWriteTextLayout,
    Height: f32,
    Gutter: f32,
    Lines: Vec<Line>,
}

fn GutterWidth(Draw: &Renderer, Text: &[u16]) -> f32 {
    let mut Count = 1usize;
    for (Index, &Unit) in Text.iter().enumerate() {
        if matches!(Unit, 10 | 0x85 | 0x2028 | 0x2029) || (Unit == 13 && Text.get(Index + 1) != Some(&10)) {
            Count += 1;
        }
    }
    let Digits = (Count.ilog10() as usize + 1).max(2);
    Draw.Measure(&vec![b'8' as u16; Digits], Style::Small).ceil() + 16.0
}

fn LineStarts(Body: &IDWriteTextLayout, Count: u32) -> Option<Vec<Line>> {
    let mut Metrics = vec![DWRITE_LINE_METRICS::default(); Count as usize];
    let mut Written = 0;
    unsafe { Body.GetLineMetrics(Some(&mut Metrics), &mut Written) }.ok()?;
    let mut Lines = Vec::new();
    let mut Start = true;
    let mut Top = 0.0;
    for Row in Metrics.iter().take(Written as usize) {
        if Start {
            Lines.push(Line { Top, Height: Row.height });
        }
        Start = Row.newlineLength > 0;
        Top += Row.height;
    }
    Some(Lines)
}

impl Layout {
    fn New(App: &App, Token: u64, Width: f32, Format: &IDWriteTextFormat) -> Option<Self> {
        let (Text, Numbered): (Cow<'_, [u16]>, bool) = if let Some(Report) = &App.Tab(App.ActivePane).Report {
            (Cow::Owned(Report.Text.encode_utf16().collect()), false)
        } else if let Some(Text) = &App.Inspector.ModuleText {
            (Cow::Owned(Text.encode_utf16().collect()), false)
        } else if let Some(PreviewContent::Text { Body, .. }) = &App.Inspector.Content {
            (Cow::Borrowed(&Body[..Body.len().min(DisplayLimit)]), true)
        } else {
            return None;
        };
        let Gutter = if Numbered { GutterWidth(&App.Draw, &Text) } else { 0.0 };
        let Body = App.Draw.Layout(&Text, Format, Width - Gutter)?;
        let mut Metrics = DWRITE_TEXT_METRICS::default();
        unsafe { Body.GetMetrics(&mut Metrics) }.ok()?;
        let Lines = if Numbered { LineStarts(&Body, Metrics.lineCount)? } else { Vec::new() };
        Some(Self { Token, Width, Format: Format.clone(), Body, Height: Metrics.height, Gutter, Lines })
    }

    fn DrawNumbers(&self, Draw: &Renderer, Area: Rect, Scroll: f32, Color: Color) {
        let First = self.Lines.partition_point(|Line| Line.Top + Line.Height <= Scroll);
        let mut Digits = [0u16; 10];
        for (Index, Line) in self.Lines.iter().enumerate().skip(First) {
            if Line.Top >= Scroll + Area.Height() {
                break;
            }
            let mut Number = Index + 1;
            let mut Start = Digits.len();
            while Number > 0 {
                Start -= 1;
                Digits[Start] = b'0' as u16 + (Number % 10) as u16;
                Number /= 10;
            }
            let Row = Rect::New(Area.Left, Area.Top + Line.Top - Scroll, self.Gutter - 16.0, Line.Height);
            Draw.Text(&Digits[Start..], Style::Small, Row, Color, Align::Right);
        }
    }
}

pub(super) fn Draw(App: &mut App, Area: Rect) {
    if Area.Height() <= 0.0 || Area.Width() <= 0.0 {
        return;
    }
    let Tab = App.Tab(App.ActivePane);
    let Report = Tab.Report.is_some();
    let Token = if Report { Tab.Identifier } else { App.Inspector.Token };
    let Some(Format) = &App.Draw.MonoWrapFormat else { return };
    let Width = Area.Width();
    if App.Inspector.Layout.as_ref().is_none_or(|Layout| Layout.Token != Token || Layout.Width != Width || Layout.Format != *Format) {
        if App.Inspector.Layout.as_ref().is_none_or(|Layout| Layout.Token != Token) {
            App.Inspector.Scroll = 0.0;
        }
        App.Inspector.Layout = Layout::New(App, Token, Width, Format);
    }
    let State = &mut App.Inspector;
    let Some(Layout) = &State.Layout else { return };
    State.ContentHeight = Layout.Height;
    State.ViewportHeight = Area.Height();
    State.Scroll = State.Scroll.min((Layout.Height - Area.Height()).max(0.0));
    let Colors = &App.Theme.Colors;
    let TextColor = if Report { Colors.TextMuted } else { Colors.Text.Mix(Colors.TextMuted, 0.3) };
    App.Draw.PushClip(Area);
    if Layout.Gutter > 0.0 {
        App.Draw.VerticalLine(Area.Left + Layout.Gutter - 8.0, Area.Top, Area.Bottom, Colors.Border);
        Layout.DrawNumbers(&App.Draw, Area, State.Scroll, Colors.TextMuted);
    }
    if let Some((Target, Brush)) = App.Draw.Paint(TextColor) {
        let Origin = Vector2 { X: Area.Left + Layout.Gutter, Y: Area.Top - State.Scroll };
        unsafe { Target.DrawTextLayout(Origin, &Layout.Body, Brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
    }
    App.Draw.PopClip();
    let Track = Rect::New(Area.Right + 2.0, Area.Top, App.Theme.Sizes.ScrollbarWidth, Area.Height());
    let Active = matches!(App.Pointer.Hover, Hit::PreviewTrack | Hit::PreviewThumb) || matches!(App.Pointer.Drag, DragState::PreviewThumb { .. });
    if let Some(Thumb) = DrawScrollbar(&App.Draw, &App.Theme, Track, State.Scroll, Layout.Height, Area.Height(), Active) {
        App.Hits.Push(Track, Hit::PreviewTrack);
        App.Hits.Push(Thumb, Hit::PreviewThumb);
    }
}
