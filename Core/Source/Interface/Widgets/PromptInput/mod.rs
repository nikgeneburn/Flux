mod Secret;

use super::{EditOutcome, LineEdit};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DELETE, VK_INSERT};

pub struct PromptInput {
    pub View: LineEdit,
    Secret: Option<Secret::Buffer>,
}

impl PromptInput {
    pub fn Plain(Initial: &str) -> Self {
        let mut View = LineEdit::New();
        View.SetText(Initial);
        View.SelectAll();
        Self { View, Secret: None }
    }

    pub fn Masked() -> Self {
        Self { View: LineEdit::New(), Secret: Some(Secret::Buffer::default()) }
    }

    pub fn PasswordFitsAscii(&self, Limit: usize) -> bool {
        self.Secret.as_ref().is_some_and(|Value| Value.FitsAscii(Limit))
    }

    pub fn IntoPassword(self) -> Option<String> {
        self.Secret.map(Secret::Buffer::IntoString)
    }

    fn Insert(View: &mut LineEdit, Secret: &mut Secret::Buffer, Units: impl Iterator<Item = u32> + Clone) {
        let (Start, End) = View.Selection();
        let Count = Secret.Replace(Start, End, Units);
        View.Text.resize(View.Text.len() - (End - Start) + Count, 0x2022);
        View.Caret = Start + Count;
        View.Anchor = View.Caret;
    }

    pub fn HandleChar(&mut self, Unit: u16) -> EditOutcome {
        let Some(Secret) = &mut self.Secret else { return self.View.HandleChar(Unit) };
        if Unit < 32 || Unit == 127 {
            return EditOutcome::Unhandled;
        }
        if self.View.HasSelection() || !Secret.CompletePair(self.View.Caret, Unit) {
            Self::Insert(&mut self.View, Secret, std::iter::once(u32::from(Unit)));
        }
        EditOutcome::Changed
    }

    pub fn HandleKey(&mut self, Key: u16, Control: bool, Shift: bool, Window: HWND) -> EditOutcome {
        let Some(Secret) = &mut self.Secret else { return self.View.HandleKey(Key, Control, Shift, Window) };
        if (Control && (Key == b'C' as u16 || Key == b'X' as u16 || Key == VK_INSERT.0)) || (Shift && Key == VK_DELETE.0) {
            return EditOutcome::Handled;
        }
        if (Control && Key == b'V' as u16) || (Shift && Key == VK_INSERT.0) {
            return crate::Platform::Clipboard::WithTextUnits(Window, |Units| {
                let Line = Units.split(|&Unit| Unit == 10 || Unit == 13).next().unwrap_or_default();
                let Chars = char::decode_utf16(Line.iter().copied()).map(|Ch| Ch.unwrap_or(char::REPLACEMENT_CHARACTER) as u32).filter(|&Ch| Ch >= 32 && Ch != 127);
                Self::Insert(&mut self.View, Secret, Chars);
                EditOutcome::Changed
            }).unwrap_or(EditOutcome::Handled);
        }
        let Length = self.View.Text.len();
        let Outcome = self.View.HandleKey(Key, Control, Shift, Window);
        let Removed = Length - self.View.Text.len();
        if Removed != 0 {
            Secret.Replace(self.View.Caret, self.View.Caret + Removed, std::iter::empty());
        }
        Outcome
    }
}

#[cfg(test)]
mod Tests {
    use super::*;

    #[test]
    fn RenderingAndPointerSelectionOnlyReceiveBullets() {
        let mut Field = PromptInput::Masked();
        for Unit in "W\u{1F600}i".encode_utf16() {
            Field.HandleChar(Unit);
        }
        assert_eq!(Field.View.Text, [0x2022; 3]);
        Field.View.SelectRange(1, 2);
        Field.HandleChar('λ' as u16);
        assert_eq!(Field.View.Text, [0x2022; 3]);
        Field.HandleKey(0x08, false, false, HWND::default());
        assert_eq!(Field.View.Text, [0x2022; 2]);
        assert_eq!(Field.IntoPassword().as_deref(), Some("Wi"));
    }

    #[test]
    fn CutAndCopyDoNotExportOrRemoveASelectedPassword() {
        let mut Field = PromptInput::Masked();
        Field.HandleChar('k' as u16);
        Field.View.SelectAll();
        for (Key, Control, Shift) in [(b'C' as u16, true, false), (b'X' as u16, true, false), (VK_INSERT.0, true, false), (VK_DELETE.0, false, true)] {
            assert_eq!(Field.HandleKey(Key, Control, Shift, HWND::default()), EditOutcome::Handled);
        }
        assert_eq!(Field.IntoPassword().as_deref(), Some("k"));
    }
}
