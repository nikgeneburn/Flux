use super::GlyphClose;
use crate::Application::{App, DragState};
use crate::Control::Panes::{LoadState, Tab};
use crate::FileSystem::Location;
use crate::Interface::Widgets::Motion::Channel;
use crate::Interface::{Align, Hit, Rect, Style};

const GlyphAdd: u16 = 0xE710;
const Spacing: f32 = 2.0;
const MinimumWidth: f32 = 56.0;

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

#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    Identifier: u64,
    Cell: Rect,
    StartX: f32,
    StartY: f32,
    Moving: bool,
}

impl TabDrag {
    pub fn New(Identifier: u64, Cell: Rect, X: f32, Y: f32) -> Self {
        Self { Identifier, Cell, StartX: X, StartY: Y, Moving: false }
    }

    pub fn Update(&mut self, X: f32, Y: f32) -> bool {
        self.Moving |= (X - self.StartX).abs() > 5.0 || (Y - self.StartY).abs() > 5.0;
        self.Moving
    }

    fn Bounds(&self, App: &App) -> Rect {
        let Width = self.Cell.Width();
        let Height = self.Cell.Height();
        let X = self.Cell.Left + App.Pointer.X - self.StartX;
        let Y = self.Cell.Top + App.Pointer.Y - self.StartY;
        Rect::New(X.clamp(0.0, (App.Width - Width).max(0.0)), Y.clamp(0.0, (App.Height - Height).max(0.0)), Width, Height)
    }

    pub fn Destination(&self, App: &App, X: f32, Y: f32) -> Option<TabSlot> {
        let Source = App.ActivePane;
        let Item = App.Tab(Source);
        if !self.Moving || Item.Identifier != self.Identifier || App.Overlay.is_some() {
            return None;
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
                let Grab = (self.StartX - self.Cell.Left) / self.Cell.Width();
                let Left = X - Grab * Layout.Width(Item.Header.Natural);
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
    Start: f32,
    Scale: f32,
    First: usize,
    Last: usize,
}

impl StripLayout {
    fn New(Area: Rect, Tabs: &[Tab], Skip: Option<u64>, Insert: f32, First: usize, Focus: usize) -> Self {
        let mut Count = usize::from(Insert > 0.0);
        let mut Total = Insert;
        for Tab in Tabs {
            if Some(Tab.Identifier) != Skip {
                Count += 1;
                Total += Tab.Header.Natural;
            }
        }
        let Available = Area.Width() - 44.0 - Spacing * Count as f32;
        let Minimum = MinimumWidth * Count as f32;
        let Scale = ((Available - Minimum) / (Total - Minimum).max(1.0)).clamp(0.0, 1.0);
        let Capacity = ((Area.Width() - 44.0) / (MinimumWidth + Spacing)).floor().max(1.0) as usize;
        let First = First.min(Focus).max((Focus + 1).saturating_sub(Capacity)).min(Count.saturating_sub(Capacity));
        let Last = (First + Capacity).min(Count).saturating_sub(1);
        let Start = Area.Left + 6.0 - First as f32 * (MinimumWidth + Spacing);
        Self { Start, Scale, First, Last }
    }

    fn Width(&self, Natural: f32) -> f32 {
        MinimumWidth + (Natural - MinimumWidth) * self.Scale
    }
}

#[derive(Default)]
pub struct TabAnimation {
    Floating: Option<u64>,
    Gap: Option<TabSlot>,
    Revision: u64,
    Progress: f32,
    Plus: [Slide; 2],
    First: [usize; 2],
}

pub fn BeginFrame(App: &mut App) {
    let Gap = match App.Pointer.Drag {
        DragState::TabMove(Drag) => Drag.Destination(App, App.Pointer.X, App.Pointer.Y),
        _ => None,
    };
    let State = &mut App.TabAnimation;
    if Gap.is_none() && State.Floating.is_none() {
        return;
    }
    let Identifier = App.Panes[App.ActivePane].Current().Identifier;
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

fn TabClip(Area: Rect) -> Rect {
    Rect { Right: (Area.Right - 36.0).max(Area.Left), ..Area }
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
            Header.Natural = (App.Draw.MeasureString(&Header.Title, Style::Small) + 46.0).clamp(96.0, 220.0);
        }
    }
    let Insert = Gap.map_or(0.0, |_| App.Panes[App.ActivePane].Current().Header.Natural);
    let Focus = Gap.map_or(App.Panes[Pane].Active, |Slot| Slot.Index);
    let Layout = StripLayout::New(Area, &App.Panes[Pane].Tabs, Skip, Insert, State.First[Pane], Focus);
    App.TabAnimation.First[Pane] = Layout.First;
    let Key = App.Panes[Pane].Current().Identifier;
    let Reveal = App.Motion.Watch(Channel::Tab(Pane), Key, 180, false);
    let CellAt = |X, Width| Rect::New(X, Area.Top + 4.0, Width, Area.Height() - 4.0);
    let mut X = Layout.Start;
    let mut Slot = 0;
    let Count = App.Panes[Pane].Tabs.len();
    let Clip = TabClip(Area);
    App.Draw.PushClip(Clip);
    for Index in 0..=Count {
        if Index < Count && Some(App.Panes[Pane].Tabs[Index].Identifier) == Skip {
            continue;
        }
        if Gap.is_some_and(|Target| Target.Index == Slot) {
            let Space = CellAt(X, Layout.Width(Insert));
            App.Draw.FillRounded(Space.Inset(1.0, 2.0), App.Theme.Sizes.Radius, App.Theme.Colors.Selection);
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
    let Goal = Rect::New(X.min(Area.Right - 34.0).max(Area.Left), Area.Top + 5.0, 28.0, Area.Height() - 8.0);
    let Plus = App.TabAnimation.Plus[Pane].Place(Goal, Progress);
    let PlusTarget = Hit::TabNew { Pane: Pane as u8 };
    if App.Pointer.Hover == PlusTarget {
        App.Draw.FillRounded(Plus, App.Theme.Sizes.Radius, App.Theme.Colors.Hover);
    }
    App.Draw.Glyph(GlyphAdd, Style::IconSmall, Plus, App.Theme.Colors.TextMuted);
    App.Hits.Push(Plus, PlusTarget);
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
    let Clip = if State.Gap.is_none() {
        App.Hits.AreaOf(Hit::TabStrip { Pane: Pane as u8 }).map(TabClip).unwrap_or_default()
    } else {
        Rect::default()
    };
    DrawTab(App, Pane, Index, Cell, 1.0, Some(Lift), Clip);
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
        App.Draw.FillRounded(Cell, Radius, Colors.Surface.Mix(Colors.Raised, Amount));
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
    let Label = Rect { Left: Cell.Left + 12.0, Right: Cell.Right - 26.0, ..Cell };
    let Color = if Active { Colors.Text } else { Colors.TextMuted };
    App.Draw.Label(&Tab.Header.Title, Style::Small, Label, Color, Align::Left);
    if Tab.State == LoadState::Loading {
        App.Draw.Fill(Rect::New(Cell.Left + 6.0, Cell.Bottom - 3.0, Cell.Width() - 12.0, 1.0), Colors.Accent.WithAlpha(0.6));
    }
    App.Hits.Push(Clipped(Cell, Clip), Target);
    if Active || Hovered {
        let Close = Rect::New(Cell.Right - 24.0, Cell.Top + (Cell.Height() - 18.0) / 2.0, 18.0, 18.0);
        if App.Pointer.Hover == CloseTarget {
            App.Draw.FillRounded(Close, 2.0, Colors.Pressed);
        }
        App.Hits.Push(Clipped(Close, Clip), CloseTarget);
        App.Draw.Glyph(GlyphClose, Style::IconSmall, Close, Colors.TextMuted);
    }
}
