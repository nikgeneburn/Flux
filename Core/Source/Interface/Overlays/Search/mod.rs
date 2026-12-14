use crate::Application::{App, Focus};
use crate::Control::Panes::Search::Suggestion;
use crate::Interface::Widgets::DrawScrollbar;
use crate::Interface::{Align, Hit, Rect, Style};

pub fn Draw(App: &mut App) {
    if App.Focus != Focus::Filter || App.Overlay.is_some() || !App.Active {
        return;
    }
    let Pane = App.ActivePane;
    let Some(Field) = App.Hits.AreaOf(Hit::Filter { Pane: Pane as u8 }) else { return };
    let Tab = App.Panes[Pane].Current();
    let State = &mut App.Suggestions;
    let Count = State.Rows(Tab).count();
    if Count == 0 {
        return;
    }
    let RowHeight = App.Theme.Sizes.RowHeight.max(26.0);
    let Top = Field.Bottom + 3.0;
    let Room = App.Height - Top - 12.0 - RowHeight;
    let Visible = Count.min(8).min((Room / RowHeight) as usize);
    let Width = Field.Width().max(312.0).min(App.Width - 8.0);
    if Visible == 0 || Width <= 0.0 {
        return;
    }
    let Left = (Field.Right - Width).clamp(4.0, (App.Width - Width - 4.0).max(4.0));
    let Panel = Rect::New(Left, Top, Width, (Visible + 1) as f32 * RowHeight + 8.0);
    let Colors = &App.Theme.Colors;
    let Radius = App.Theme.Sizes.Radius;
    App.Draw.FillRounded(Panel.Inset(-2.0, -2.0), Radius + 2.0, Colors.Scrim.WithAlpha(0.14));
    App.Draw.FillRounded(Panel, Radius, Colors.Raised);
    App.Draw.StrokeRounded(Panel, Radius, Colors.BorderStrong, 1.0);
    App.Hits.Push(Panel, Hit::SearchPanel);

    let mut Body = Panel.Inset(4.0, 4.0);
    let mut Header = Body.TakeTop(RowHeight);
    let Action = Header.TakeRight(106.0);
    let History = Tab.FilterQuery.is_none();
    let Label = if History { "Recent searches" } else { "Suggestions" };
    App.Draw.Label(Label, Style::Small, Header.Inset(8.0, 0.0), Colors.TextMuted, Align::Left);
    if History {
        if App.Pointer.Hover == Hit::ClearSearchHistory {
            App.Draw.FillRounded(Action, 3.0, Colors.Hover);
        }
        App.Draw.Label("Clear history", Style::Small, Action.Inset(8.0, 0.0), Colors.Accent, Align::Right);
        App.Hits.Push(Action, Hit::ClearSearchHistory);
    } else {
        App.Draw.Label("Tab to complete", Style::Small, Action.Inset(8.0, 0.0), Colors.TextMuted, Align::Right);
    }

    let Position = State.Rows(Tab).position(|Item| Some(Item) == State.Selected);
    if let Some(Index) = Position {
        State.First = State.First.min(Index).max((Index + 1).saturating_sub(Visible));
    } else {
        State.Selected = None;
    }
    State.First = State.First.min(Count - Visible);
    if Count > Visible {
        let Track = Body.TakeRight(8.0);
        DrawScrollbar(&App.Draw, &App.Theme, Track, State.First as f32 * RowHeight, Count as f32 * RowHeight, Body.Height(), false);
    }
    for Item in State.Rows(Tab).skip(State.First).take(Visible) {
        let Target = Hit::SearchSuggestion(Item);
        let mut Row = Body.TakeTop(RowHeight);
        App.Hits.Push(Row, Target);
        if State.Selected == Some(Item) {
            App.Draw.FillRounded(Row, 3.0, Colors.Selection);
        } else if App.Pointer.Hover == Target {
            App.Draw.FillRounded(Row, 3.0, Colors.Hover);
        }
        let Glyph = match Item {
            Suggestion::Recent(_) => 0xE81C,
            Suggestion::Entry(Index) if Tab.Listing.IsDirectory(Index) => 0xE8B7,
            Suggestion::Entry(_) => 0xE8A5,
        };
        App.Draw.Glyph(Glyph, Style::IconSmall, Row.TakeLeft(30.0), Colors.TextMuted);
        Row.TakeRight(8.0);
        App.Draw.Text(State.Text(Tab, Item), Style::Body, Row, Colors.Text, Align::Left);
    }
}
