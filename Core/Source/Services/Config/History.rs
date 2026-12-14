use super::Ini;
use crate::FileSystem::Sorting::Fold;

const Section: &str = "SearchHistory";
const EntryLimit: usize = 20;
const QueryLimit: usize = 512;

#[derive(Clone, Default)]
pub struct SearchHistory {
    Entries: Vec<String>,
    PendingCount: usize,
    Cleared: bool,
}

impl SearchHistory {
    pub fn Items(&self) -> &[String] {
        &self.Entries
    }

    pub fn Record(&mut self, Text: &str) {
        let Query = Text.trim();
        if Query.is_empty() || Query.encode_utf16().nth(QueryLimit).is_some() || Query.chars().any(char::is_control) {
            return;
        }
        let Existing = self.Entries.iter().position(|Entry| Entry.encode_utf16().map(Fold).eq(Query.encode_utf16().map(Fold)));
        if let Some(Index) = Existing {
            self.Entries.remove(Index);
            if Index < self.PendingCount {
                self.PendingCount -= 1;
            }
        }
        self.Entries.insert(0, Query.to_string());
        self.Entries.truncate(EntryLimit);
        self.PendingCount = (self.PendingCount + 1).min(EntryLimit);
    }

    pub fn Clear(&mut self) {
        self.Entries.clear();
        self.PendingCount = 0;
        self.Cleared = true;
    }

    pub(super) fn Load(Data: &Ini) -> Self {
        let mut History = Self::default();
        for Index in (0..EntryLimit).rev() {
            if let Some(Text) = Data.Get(Section, &format!("Item{Index}")) {
                History.Record(Text);
            }
        }
        History.PendingCount = 0;
        History
    }

    pub(super) fn ApplyPending(&self, History: &mut Self) {
        if self.Cleared {
            History.Clear();
        }
        for Text in self.Entries[..self.PendingCount].iter().rev() {
            History.Record(Text);
        }
    }

    pub(super) fn Update(&self, Data: &mut Ini) -> Option<Self> {
        if !self.Cleared && self.PendingCount == 0 {
            return None;
        }
        let mut History = Self::Load(Data);
        self.ApplyPending(&mut History);
        for Index in 0..EntryLimit {
            let Key = format!("Item{Index}");
            if let Some(Text) = History.Entries.get(Index) {
                Data.Set(Section, &Key, Text);
            } else if Data.Get(Section, &Key).is_some() {
                Data.Set(Section, &Key, "");
            }
        }
        History.PendingCount = 0;
        History.Cleared = false;
        Some(History)
    }
}
