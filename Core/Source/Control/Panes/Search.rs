use super::Tab;
use crate::Application::{App, Focus};
use crate::FileSystem::Sorting::{ContainsFolded, FoldString};
use crate::Interface::Hit;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_ESCAPE, VK_RETURN, VK_TAB, VK_UP};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Suggestion {
    Recent(usize),
    Entry(u32),
}

#[derive(Default)]
pub struct Suggestions {
    Owner: Option<u64>,
    History: Vec<Vec<u16>>,
    Matches: Vec<usize>,
    pub Selected: Option<Suggestion>,
    pub First: usize,
}

impl Suggestions {
    pub fn Close(&mut self) {
        self.Owner = None;
        self.History.clear();
        self.Matches.clear();
        self.Selected = None;
        self.First = 0;
    }

    pub fn Update(&mut self, Tab: &Tab, Text: &str, History: &[String]) {
        if self.Owner != Some(Tab.Identifier) {
            self.History.clear();
            self.History.extend(History.iter().map(|Text| Text.encode_utf16().collect()));
            self.Owner = Some(Tab.Identifier);
        }
        let Query = FoldString(Text.trim());
        self.Matches.clear();
        for (Index, Item) in self.History.iter().enumerate() {
            if ContainsFolded(Item, &Query) {
                self.Matches.push(Index);
            }
        }
        self.Selected = None;
        self.First = 0;
    }

    pub fn Rows(&self, Tab: &Tab) -> impl Iterator<Item = Suggestion> {
        let Open = self.Owner == Some(Tab.Identifier);
        let Names = if Open && Tab.FilterQuery.is_some() { Tab.Order.len().min(6) } else { 0 };
        let Recent = if !Open { 0 } else if Names > 0 { 4 } else { self.Matches.len() };
        self.Matches.iter().take(Recent).copied().map(Suggestion::Recent)
            .chain(Tab.Order.iter().take(Names).copied().map(Suggestion::Entry))
    }

    pub fn Text<'a>(&'a self, Tab: &'a Tab, Item: Suggestion) -> &'a [u16] {
        match Item {
            Suggestion::Recent(Index) => &self.History[Index],
            Suggestion::Entry(Index) => Tab.Listing.Name(Index),
        }
    }
}

impl App {
    pub fn ShowSearchSuggestions(&mut self) {
        let Tab = self.Panes[self.ActivePane].Current();
        self.Suggestions.Close();
        self.Suggestions.Update(Tab, &Tab.Filter.Value(), self.Settings.SearchHistory.Items());
    }

    pub fn SuggestionKey(&mut self, Key: u16) -> bool {
        let Pane = self.ActivePane;
        if Key == VK_UP.0 && self.Suggestions.Owner != Some(self.Tab(Pane).Identifier) {
            self.ShowSearchSuggestions();
        }
        let Tab = self.Tab(Pane);
        let Count = self.Suggestions.Rows(Tab).count();
        if Count == 0 {
            return false;
        }
        if Key == VK_ESCAPE.0 {
            self.Suggestions.Close();
        } else if Key == VK_DOWN.0 || Key == VK_UP.0 {
            let Current = self.Suggestions.Rows(Tab).position(|Item| Some(Item) == self.Suggestions.Selected);
            let Next = if Key == VK_DOWN.0 {
                Current.map_or(self.Suggestions.First.min(Count - 1), |Index| (Index + 1) % Count)
            } else {
                Current.map_or(Count - 1, |Index| (Index + Count - 1) % Count)
            };
            let Selected = self.Suggestions.Rows(Tab).nth(Next);
            self.Suggestions.Selected = Selected;
        } else if Key == VK_TAB.0 || Key == VK_RETURN.0 {
            let Choice = self.Suggestions.Selected.or_else(|| {
                if Key == VK_TAB.0 { self.Suggestions.Rows(Tab).nth(self.Suggestions.First) } else { None }
            });
            let Some(Item) = Choice else { return false };
            self.AcceptSuggestion(Item, Key == VK_TAB.0);
        } else {
            return false;
        }
        true
    }

    pub fn ClickSuggestion(&mut self, Target: Hit) {
        if self.Focus != Focus::Filter || self.Overlay.is_some() {
            return;
        }
        match Target {
            Hit::ClearSearchHistory => {
                self.Settings.SearchHistory.Clear();
                self.ShowSearchSuggestions();
            }
            Hit::SearchSuggestion(Item) => self.AcceptSuggestion(Item, false),
            _ => {}
        }
    }

    fn AcceptSuggestion(&mut self, Item: Suggestion, Complete: bool) {
        let Pane = self.ActivePane;
        let Tab = self.Tab(Pane);
        if !self.Suggestions.Rows(Tab).any(|Row| Row == Item) {
            return;
        }
        if let (Suggestion::Entry(Index), false) = (Item, Complete) {
            self.Suggestions.Close();
            let Tab = self.TabMut(Pane);
            Tab.ClearSelection();
            Tab.SetSelected(Index, true);
            Tab.Cursor = Some(Index);
            Tab.Anchor = Some(Index);
            self.Focus = Focus::List;
            self.RevealIndex(Pane, Index);
            self.RefreshInspector();
            return;
        }
        let mut Text = String::from_utf16_lossy(self.Suggestions.Text(Tab, Item));
        if matches!(Item, Suggestion::Entry(_)) && Text.split_whitespace().any(|Word| Word.starts_with(['-', '~'])) {
            Text = Text.split_whitespace().map(|Word| format!("\"{Word}\"")).collect::<Vec<_>>().join(" ");
        }
        self.TabMut(Pane).Filter.SetText(&Text);
        if Complete || self.Tab(Pane).Location.DirectoryPath().is_none() {
            self.ApplyFilter(Pane, false);
        } else {
            self.Suggestions.Close();
            self.StartSearch(Pane);
        }
    }
}
