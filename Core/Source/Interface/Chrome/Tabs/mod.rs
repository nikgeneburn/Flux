use super::{GlyphChevron, GlyphClose};
use crate::Application::{App, DragState};
use crate::Control::Panes::{LoadState, Tab};
use crate::FileSystem::Location;
use crate::Interface::Theme::Color;
use crate::Interface::Widgets::Motion::Channel;
use crate::Interface::{Align, Hit, Rect, Renderer, Style};
use windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
use windows::Win32::Graphics::DirectWrite::{DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_METRICS, DWRITE_TRIMMING, DWRITE_WORD_WRAPPING_EMERGENCY_BREAK, IDWriteTextLayout};
use windows_numerics::Vector2;

const GlyphAdd: u16 = 0xE710;
const GlyphChevronLeft: u16 = 0xE76B;
const Spacing: f32 = 2.0;
const MinimumWidth: f32 = 56.0;
const CompactWidth: f32 = 96.0;
const OverflowWidth: f32 = 24.0;
const TitlePadding: f32 = 46.0;
const WheelStep: f32 = 120.0;

#[derive(Default)]
struct Slide {
    From: Rect,
    Shown: Rect,
}

impl Slide {
    fn Place(&mut self, Goal: Rect, Progress: f32) -> Rect {
        self.Shown = if Progress >= 1.0 || self.From.Width() == 0.0 {
            Goal
        } else {
            let Blend = |Start, End| Start + (End - Start) * Progress;
            Rect {
                Left: Blend(self.From.Left, Goal.Left),
                Top: Blend(self.From.Top, Goal.Top),
                Right: Blend(self.From.Right, Goal.Right),
                Bottom: Blend(self.From.Bottom, Goal.Bottom),
            }
        };
        self.Shown
    }
}

pub struct TabHeader {
    pub Title: String,
    Natural: f32,
    Position: Slide,
}

impl TabHeader {
    pub fn New(Location: &Location) -> Self {
        Self { Title: Location.Title(), Natural: 0.0, Position: Slide::default() }
    }

    pub fn ResetWidth(&mut self) {
        self.Natural = 0.0;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TabSlot {
    pub Pane: usize,
    pub Index: usize,
}

impl TabSlot {
    fn LastIndex(App: &App, Pane: usize) -> usize {
        App.Panes[Pane].Tabs.len().saturating_sub(usize::from(Pane == App.ActivePane))
    }

    fn Shift(&mut self, App: &App, Steps: isize) {
        if App.CanTransferTab(App.ActivePane) {
            let RightStart = Self::LastIndex(App, 0) + 1;
            let Current = if self.Pane == 0 { self.Index } else { RightStart + self.Index };
            let Next = Current.saturating_add_signed(Steps);
            if Next < RightStart {
                self.Pane = 0;
                self.Index = Next;
            } else {
                self.Pane = 1;
                self.Index = Next - RightStart;
            }
        } else {
            self.Index = self.Index.saturating_add_signed(Steps);
        }
        self.Index = self.Index.min(Self::LastIndex(App, self.Pane));
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    Identifier: u64,
    Width: f32,
    Height: f32,
    Grab: f32,
    AnchorX: f32,
    AnchorY: f32,
    Moving: bool,
    WheelDelta: f32,
    WheelSlot: Option<TabSlot>,
}

impl TabDrag {
    pub fn New(Tab: &Tab, X: f32, Y: f32) -> Option<Self> {
        let Cell = Tab.Header.Position.Shown;
        if !Cell.Contains(X, Y) {
            return None;
        }
        Some(Self {
            Identifier: Tab.Identifier,
            Width: Cell.Width(),
            Height: Cell.Height(),
            Grab: (X - Cell.Left) / Cell.Width(),
            AnchorX: X,
            AnchorY: Y,
            Moving: false,
            WheelDelta: 0.0,
            WheelSlot: None,
        })
    }

    pub fn Update(&mut self, X: f32, Y: f32) -> bool {
        if (X - self.AnchorX).abs() > 5.0 || (Y - self.AnchorY).abs() > 5.0 {
            self.Moving = true;
            self.WheelSlot = None;
        }
        self.Moving
    }

    pub fn Scroll(&mut self, App: &App, Delta: f32, X: f32, Y: f32) -> bool {
        self.WheelDelta += Delta;
        let Steps = (self.WheelDelta / WheelStep) as isize;
        if Steps == 0 {
            return false;
        }
        self.WheelDelta %= WheelStep;
        self.Update(X, Y);
        self.Moving = true;
        let Some(mut Slot) = self.Destination(App, X, Y) else { return false };
        Slot.Shift(App, Steps);
        self.WheelSlot = Some(Slot);
        self.AnchorX = X;
        self.AnchorY = Y;
        true
    }

    fn LeftAt(&self, X: f32, Width: f32) -> f32 {
        X - self.Grab * Width
    }

    fn Bounds(&self, App: &App) -> Rect {
        let State = &App.TabAnimation;
        let Title = State.Title.as_ref();
        let Width = self.Width.max(Title.map_or(0.0, |Title| Title.Width + TitlePadding)).min(App.Width);
        let Height = self.Height.max(Title.map_or(0.0, |Title| Title.Height + 6.0)).min(App.Height);
        let BelowStrip = State.GapBounds.map_or(0.0, |Space| Space.Bottom + 4.0);
        let (X, Y) = if let Some(Space) = State.GapBounds && self.WheelSlot.is_some() {
            let From = App.Tab(App.ActivePane).Header.Position.From;
            let Start = (From.Left + From.Right - Width) * 0.5;
            let End = (Space.Left + Space.Right - Width) * 0.5;
            (Start + (End - Start) * State.Progress, BelowStrip)
        } else {
            (self.LeftAt(App.Pointer.X, Width), (App.Pointer.Y + 12.0).max(BelowStrip))
        };
        Rect::New(X.clamp(0.0, (App.Width - Width).max(0.0)), Y.clamp(0.0, (App.Height - Height).max(0.0)), Width, Height)
    }

    pub fn Destination(&self, App: &App, X: f32, Y: f32) -> Option<TabSlot> {
        let Source = App.ActivePane;
        let Item = App.Tab(Source);
        if !self.Moving || Item.Identifier != self.Identifier || App.Overlay.is_some() {
            return None;
        }
        if let Some(mut Slot) = self.WheelSlot {
            if Slot.Pane != Source && !App.CanTransferTab(Source) {
                return None;
            }
            Slot.Index = Slot.Index.min(TabSlot::LastIndex(App, Slot.Pane));
            return Some(Slot);
        }
        for Pane in 0..App.Panes.len() {
            if Pane != Source && !App.CanTransferTab(Source) {
                continue;
            }
            let Some(Area) = App.Hits.AreaOf(Hit::TabStrip { Pane: Pane as u8 }) else { continue };
            let Tabs = &App.Panes[Pane].Tabs;
            if Area.Contains(X, Y) {
                let First = App.TabAnimation.First[Pane];
                let Layout = StripLayout::New(Area, Tabs, Some(self.Identifier), Item.Header.Natural, First, First);
                let Left = self.LeftAt(X, Layout.Width(Item.Header.Natural));
                let mut Edge = Layout.Start;
                let mut Index = 0;
                for Tab in Tabs.iter().filter(|Tab| Tab.Identifier != self.Identifier) {
                    let Width = Layout.Width(Tab.Header.Natural);
                    if Left < Edge + Width * 0.5 {
                        break;
                    }
                    Edge += Width + Spacing;
                    Index += 1;
                }
                return Some(TabSlot { Pane, Index: Index.clamp(Layout.First, Layout.Last) });
            }
            if Pane != Source && App.ViewAreas[Pane].Contains(X, Y) {
                return Some(TabSlot { Pane, Index: Tabs.len() });
            }
        }
        Some(TabSlot { Pane: Source, Index: App.Panes[Source].Active })
    }
}

struct StripLayout {
    Clip: Rect,
    Plus: Rect,
    Before: Option<Rect>,
    After: Option<Rect>,
    Start: f32,
    Base: f32,
    Scale: f32,
    First: usize,
    Last: usize,
}

impl StripLayout {
    fn Areas(Area: Rect) -> (Rect, Rect) {
        let mut Clip = Area.Inset(6.0, 0.0);
        let Button = Clip.TakeRight(28.0);
        Clip.TakeRight(Spacing);
        let Plus = Rect::New(Button.Left, Area.Top + 5.0, Button.Width(), Area.Height() - 8.0);
        (Clip, Plus)
    }

    fn New(Area: Rect, Tabs: &[Tab], Skip: Option<u64>, Insert: f32, First: usize, Focus: usize) -> Self {
        let mut Count = usize::from(Insert > 0.0);
        let mut Total = Insert;
        for Tab in Tabs {
            if Some(Tab.Identifier) != Skip {
                Count += 1;
                Total += Tab.Header.Natural;
            }
        }
        let (mut Clip, mut Plus) = Self::Areas(Area);
        let Available = Clip.Width() + Spacing;
        let SlotWidth = MinimumWidth + Spacing;
        let Overflow = Count > 1 && Count as f32 * SlotWidth > Available;
        let Arrow = if Overflow { OverflowWidth.min(Clip.Width() * 0.25) } else { 0.0 };
        let Capacity = ((Available - 2.0 * Arrow) / SlotWidth).floor() as usize;
        let Visible = Count.min(Capacity).max(1);
        let First = First.min(Focus).max((Focus + 1).saturating_sub(Visible)).min(Count.saturating_sub(Visible));
        let Last = First + Visible - 1;
        let Before = (First > 0).then(|| Clip.TakeLeft(Arrow));
        let After = (Last + 1 < Count).then(|| Clip.TakeRight(Arrow));
        let Space = Clip.Width() - Spacing * (Visible - 1) as f32;
        let (Base, Scale) = if Count > Capacity {
            (Space / Visible as f32, 0.0)
        } else {
            let Minimum = MinimumWidth * Count as f32;
            let Scale = ((Space - Minimum) / (Total - Minimum).max(1.0)).clamp(0.0, 1.0);
            (MinimumWidth, Scale)
        };
        let Start = Clip.Left - First as f32 * (Base + Spacing);
        let Free = (Space - Total).max(0.0);
        Plus.Left -= Free;
        Plus.Right -= Free;
        Self { Clip, Plus, Before, After, Start, Base, Scale, First, Last }
    }

    fn Width(&self, Natural: f32) -> f32 {
        self.Base + (Natural - self.Base) * self.Scale
    }
}

struct DragTitle {
    Layout: IDWriteTextLayout,
    Limit: f32,
    Width: f32,
    Height: f32,
}

impl DragTitle {
    fn New(Draw: &Renderer, Title: &str, Limit: f32) -> Option<Self> {
        let Text: Vec<u16> = Title.encode_utf16().collect();
        let Layout = Draw.Layout(&Text, Draw.Format(Style::Small, Align::Left)?, Limit)?;
        let mut Metrics = DWRITE_TEXT_METRICS::default();
        unsafe {
            Layout.SetTrimming(&DWRITE_TRIMMING::default(), None).ok()?;
            Layout.SetWordWrapping(DWRITE_WORD_WRAPPING_EMERGENCY_BREAK).ok()?;
            Layout.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_NEAR).ok()?;
            Layout.GetMetrics(&mut Metrics).ok()?;
        }
        Some(Self { Layout, Limit, Width: Metrics.widthIncludingTrailingWhitespace.ceil(), Height: Metrics.height.ceil() })
    }

    fn Draw(&self, Draw: &Renderer, Area: Rect, Color: Color) {
        if let Some((Target, Brush)) = Draw.Paint(Color) {
            let Origin = Vector2 { X: Area.Left, Y: Area.Top + ((Area.Height() - self.Height) * 0.5).max(0.0) };
            unsafe { Target.DrawTextLayout(Origin, &self.Layout, Brush, D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) };
        }
    }
}

#[derive(Default)]
pub struct TabAnimation {
    Floating: Option<u64>,
    Title: Option<DragTitle>,
    Gap: Option<TabSlot>,
    GapBounds: Option<Rect>,
    Revision: u64,
    Progress: f32,
    Plus: [Slide; 2],
    First: [usize; 2],
    Clip: [Rect; 2],
}

pub fn BeginFrame(App: &mut App) {
    let Gap = match App.Pointer.Drag {
        DragState::TabMove(Drag) => Drag.Destination(App, App.Pointer.X, App.Pointer.Y),
        _ => None,
    };
    let State = &mut App.TabAnimation;
    State.GapBounds = None;
    if Gap.is_none() && State.Floating.is_none() {
        return;
    }
    let Tab = App.Panes[App.ActivePane].Current();
    let Identifier = Tab.Identifier;
    if Gap.is_none() {
        State.Title = None;
    } else {
        let Limit = (App.Width - TitlePadding).max(1.0);
        if State.Floating != Some(Identifier) || Tab.Header.Natural == 0.0 || State.Title.as_ref().is_none_or(|Title| Title.Limit != Limit) {
            State.Title = DragTitle::New(&App.Draw, &Tab.Header.Title, Limit);
        }
    }
    if Gap.is_none() && State.Floating != Some(Identifier) {
        State.Gap = None;
        State.Floating = None;
        return;
    }
    if Gap != State.Gap || State.Floating != Some(Identifier) {
        State.Gap = Gap;
        State.Floating = Some(Identifier);
        State.Revision = State.Revision.wrapping_add(1);
        for Pane in &mut App.Panes {
            for Tab in &mut Pane.Tabs {
                Tab.Header.Position.From = Tab.Header.Position.Shown;
            }
        }
        for Plus in &mut State.Plus {
            Plus.From = Plus.Shown;
        }
    }
    State.Progress = App.Motion.Watch(Channel::TabSlide, State.Revision, 145, true);
    if State.Progress >= 1.0 && Gap.is_none() {
        State.Floating = None;
    }
}

fn Clipped(Cell: Rect, Clip: Rect) -> Rect {
    Rect {
        Left: Cell.Left.max(Clip.Left),
        Top: Cell.Top.max(Clip.Top),
        Right: Cell.Right.min(Clip.Right),
        Bottom: Cell.Bottom.min(Clip.Bottom),
    }
}

pub fn DrawStrip(App: &mut App, Pane: usize, Area: Rect) {
    let Colors = &App.Theme.Colors;
    App.Draw.Fill(Area, Colors.Chrome);
    App.Hits.Push(Area, Hit::TabStrip { Pane: Pane as u8 });
    let State = &App.TabAnimation;
    let Progress = if State.Floating.is_some() { State.Progress } else { 1.0 };
    let Skip = State.Gap.and(State.Floating);
    let Gap = State.Gap.filter(|Slot| Slot.Pane == Pane);
    for Tab in &mut App.Panes[Pane].Tabs {
        let Header = &mut Tab.Header;
        if Header.Natural == 0.0 {
            Header.Natural = (App.Draw.MeasureString(&Header.Title, Style::Small) + TitlePadding).clamp(CompactWidth, 220.0);
        }
    }
    let Insert = Gap.map_or(0.0, |_| App.Panes[App.ActivePane].Current().Header.Natural);
    let Focus = Gap.map_or(App.Panes[Pane].Active, |Slot| Slot.Index);
    let Layout = StripLayout::New(Area, &App.Panes[Pane].Tabs, Skip, Insert, State.First[Pane], Focus);
    App.TabAnimation.First[Pane] = Layout.First;
    App.TabAnimation.Clip[Pane] = Layout.Clip;
    let Key = App.Panes[Pane].Current().Identifier;
    let Reveal = App.Motion.Watch(Channel::Tab(Pane), Key, 180, false);
    let CellAt = |X, Width| Rect::New(X, Area.Top + 4.0, Width, Area.Height() - 4.0);
    let mut X = Layout.Start;
    let mut Slot = 0;
    let Count = App.Panes[Pane].Tabs.len();
    let Clip = Layout.Clip;
    App.Draw.PushClip(Clip);
    for Index in 0..=Count {
        if Index < Count && Some(App.Panes[Pane].Tabs[Index].Identifier) == Skip {
            continue;
        }
        if Gap.is_some_and(|Target| Target.Index == Slot) {
            let Space = CellAt(X, Layout.Width(Insert));
            App.TabAnimation.GapBounds = Some(Clipped(Space, Clip));
            X = Space.Right + Spacing;
        }
        if Index == Count {
            break;
        }
        let Tab = &mut App.Panes[Pane].Tabs[Index];
        let Goal = CellAt(X, Layout.Width(Tab.Header.Natural));
        X = Goal.Right + Spacing;
        Slot += 1;
        let Cell = Tab.Header.Position.Place(Goal, Progress);
        if Some(Tab.Identifier) != App.TabAnimation.Floating && Cell.Intersects(&Clip) {
            DrawTab(App, Pane, Index, Cell, Reveal, None, Clip);
        }
    }
    App.Draw.PopClip();
    if let Some(Area) = Layout.Before {
        DrawOverflow(App, Pane, Area, Layout.First - 1, false);
    }
    if let Some(Area) = Layout.After {
        DrawOverflow(App, Pane, Area, Layout.Last + 1, true);
    }
    let Plus = App.TabAnimation.Plus[Pane].Place(Layout.Plus, Progress);
    let PlusTarget = Hit::TabNew { Pane: Pane as u8 };
    if App.Pointer.Hover == PlusTarget {
        App.Draw.FillRounded(Plus, App.Theme.Sizes.Radius, App.Theme.Colors.Hover);
    }
    App.Draw.Glyph(GlyphAdd, Style::IconSmall, Plus, App.Theme.Colors.TextMuted);
    App.Hits.Push(Plus, PlusTarget);
}

fn DrawOverflow(App: &mut App, Pane: usize, Area: Rect, Index: usize, Right: bool) {
    let Target = Hit::TabOverflow { Pane: Pane as u8, Index: Index as u32, Right };
    let Colors = &App.Theme.Colors;
    let Glyph = if Right { GlyphChevron } else { GlyphChevronLeft };
    let Hovered = App.Pointer.Hover == Target;
    let Cell = Area.Inset(2.0, 4.0);
    App.Draw.FillRounded(Cell, App.Theme.Sizes.Radius, if Hovered { Colors.Accent } else { Colors.Selection });
    App.Draw.Glyph(Glyph, Style::IconSmall, Cell, if Hovered { Colors.AccentText } else { Colors.AccentStrong });
    App.Hits.Push(Area, Target);
}

pub fn DrawFloating(App: &mut App) {
    let State = &App.TabAnimation;
    let Some(Identifier) = State.Floating else { return };
    let Pane = App.ActivePane;
    let Index = App.Panes[Pane].Active;
    if App.Panes[Pane].Current().Identifier != Identifier {
        return;
    }
    let Lift = if let DragState::TabMove(Drag) = App.Pointer.Drag && State.Gap.is_some() {
        App.Panes[Pane].Tabs[Index].Header.Position.Shown = Drag.Bounds(App);
        1.0
    } else {
        1.0 - State.Progress
    };
    let Cell = App.Panes[Pane].Tabs[Index].Header.Position.Shown;
    let Clip = if State.Gap.is_none() { State.Clip[Pane] } else { Rect::default() };
    DrawTab(App, Pane, Index, Cell, 1.0, Some(Lift), Clip);
    let Some(Space) = App.TabAnimation.GapBounds else { return };
    let Marker = Space.Inset(1.0, 2.0);
    if Marker.Width() > 2.0 && Marker.Height() > 2.0 {
        App.Draw.FillRounded(Marker, App.Theme.Sizes.Radius, App.Theme.Colors.Selection);
        App.Draw.StrokeRounded(Marker, App.Theme.Sizes.Radius, App.Theme.Colors.AccentStrong, 2.0);
    }
}

fn DrawTab(App: &mut App, Pane: usize, Index: usize, Cell: Rect, Reveal: f32, Lift: Option<f32>, Clip: Rect) {
    let Colors = &App.Theme.Colors;
    let Radius = App.Theme.Sizes.Radius;
    let Tab = &App.Panes[Pane].Tabs[Index];
    let Active = App.Panes[Pane].Active == Index;
    let Target = Hit::Tab { Pane: Pane as u8, Index: Index as u16 };
    let CloseTarget = Hit::TabClose { Pane: Pane as u8, Index: Index as u16 };
    let Hovered = App.Pointer.Hover == Target || App.Pointer.Hover == CloseTarget;
    if let Some(Amount) = Lift {
        App.Draw.FillRounded(Cell.Inset(-4.0, -4.0), Radius + 4.0, Colors.Scrim.WithAlpha(0.08 * Amount));
        App.Draw.FillRounded(Cell.Inset(-1.5, -1.5), Radius + 1.5, Colors.Scrim.WithAlpha(0.14 * Amount));
        App.Draw.FillRounded(Cell, Radius, Colors.Surface.Mix(Colors.Raised.WithAlpha(0.82), Amount));
        App.Draw.StrokeRounded(Cell, Radius, Colors.BorderStrong.WithAlpha(Amount), 1.0);
    } else if Active {
        App.Draw.FillRounded(Rect { Bottom: Cell.Bottom + 4.0, ..Cell }, Radius, Colors.Surface.Mix(Colors.Chrome, 1.0 - Reveal));
    } else if Hovered {
        App.Draw.FillRounded(Cell.Inset(0.0, 2.0), Radius, Colors.Hover);
    }
    if Active && App.ActivePane == Pane {
        let Line = (Cell.Width() - 2.0) * Reveal;
        App.Draw.Fill(Rect::New(Cell.Left + (Cell.Width() - Line) / 2.0, Cell.Top, Line, 2.0), Colors.Accent);
    }
    let ShowClose = Active || Hovered;
    let Padding = (Cell.Width() / 8.0).clamp(6.0, 12.0);
    let EndPadding = if ShowClose { 26.0 } else { Padding };
    let Label = Rect { Left: Cell.Left + Padding, Right: Cell.Right - EndPadding, ..Cell };
    let Color = if Active { Colors.Text } else { Colors.TextMuted };
    if Lift.is_some() && let Some(Title) = &App.TabAnimation.Title {
        Title.Draw(&App.Draw, Label, Color);
    } else {
        App.Draw.Label(&Tab.Header.Title, Style::Small, Label, Color, Align::Left);
    }
    if Tab.State == LoadState::Loading {
        App.Draw.Fill(Rect::New(Cell.Left + 6.0, Cell.Bottom - 3.0, Cell.Width() - 12.0, 1.0), Colors.Accent.WithAlpha(0.6));
    }
    App.Hits.Push(Clipped(Cell, Clip), Target);
    if ShowClose {
        let Close = Rect::New(Cell.Right - 24.0, Cell.Top + (Cell.Height() - 18.0) / 2.0, 18.0, 18.0);
        if App.Pointer.Hover == CloseTarget {
            App.Draw.FillRounded(Close, 2.0, Colors.Pressed);
        }
        App.Hits.Push(Clipped(Close, Clip), CloseTarget);
        App.Draw.Glyph(GlyphClose, Style::IconSmall, Close, Colors.TextMuted);
    }
}
