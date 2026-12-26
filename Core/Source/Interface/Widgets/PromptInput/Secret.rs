#[derive(Default)]
pub(crate) struct Buffer {
    Units: Vec<u32>,
    Used: usize,
}

fn Wipe(Units: &mut [u32]) {
    for Unit in Units {
        unsafe { std::ptr::write_volatile(Unit, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

impl Drop for Buffer {
    fn drop(&mut self) {
        Wipe(&mut self.Units[..self.Used]);
    }
}

impl Buffer {
    pub(crate) fn Replace(&mut self, Start: usize, End: usize, Insert: impl Iterator<Item = u32> + Clone) -> usize {
        let Count = Insert.clone().count();
        let NewLength = self.Used - (End - Start) + Count;
        if NewLength > self.Units.len() {
            let mut New = vec![0; NewLength.max(self.Units.len().saturating_mul(2)).max(8)];
            New[..Start].copy_from_slice(&self.Units[..Start]);
            New[Start + Count..NewLength].copy_from_slice(&self.Units[End..self.Used]);
            Wipe(&mut self.Units[..self.Used]);
            self.Units = New;
        } else {
            self.Units.copy_within(End..self.Used, Start + Count);
            if NewLength < self.Used {
                Wipe(&mut self.Units[NewLength..self.Used]);
            }
        }
        for (Slot, Unit) in self.Units[Start..Start + Count].iter_mut().zip(Insert) {
            *Slot = Unit;
        }
        self.Used = NewLength;
        Count
    }

    pub(crate) fn CompletePair(&mut self, Caret: usize, Low: u16) -> bool {
        if Caret == 0 || !(0xDC00..=0xDFFF).contains(&Low) {
            return false;
        }
        let High = &mut self.Units[Caret - 1];
        if !(0xD800..=0xDBFF).contains(High) {
            return false;
        }
        *High = 0x10000 + ((*High - 0xD800) << 10) + (u32::from(Low) - 0xDC00);
        true
    }

    pub(crate) fn FitsAscii(&self, Limit: usize) -> bool {
        self.Used <= Limit && self.Units[..self.Used].iter().all(|Unit| (32..=126).contains(Unit))
    }

    pub(crate) fn IntoString(self) -> String {
        let Chars = self.Units[..self.Used].iter().map(|&Unit| char::from_u32(Unit).unwrap_or(char::REPLACEMENT_CHARACTER));
        let mut Value = String::with_capacity(Chars.clone().map(char::len_utf8).sum());
        for Ch in Chars {
            Value.push(Ch);
        }
        Value
    }
}

#[cfg(test)]
mod Tests {
    use super::*;

    #[test]
    fn EditingAndGrowingEraseRemovedPasswordUnits() {
        let mut Value = Buffer::default();
        Value.Replace(0, 0, "0123456789".chars().map(u32::from));
        let Length = Value.Used;
        Value.Replace(2, 8, std::iter::once('λ' as u32));
        let Vacated = &Value.Units[Value.Used..Length];
        assert!(Vacated.iter().all(|Unit| *Unit == 0));
        Value.Replace(3, 3, std::iter::repeat_n('z' as u32, 64));
        assert_eq!(Value.IntoString(), format!("01λ{}89", "z".repeat(64)));
    }

    #[test]
    fn SupplementaryCharactersOccupyOnePasswordPosition() {
        let mut Value = Buffer::default();
        Value.Replace(0, 0, [0x41, 0xD83D].into_iter());
        assert!(Value.CompletePair(2, 0xDE00));
        assert!(!Value.CompletePair(2, 0xDE01));
        Value.Replace(0, 1, std::iter::empty());
        assert_eq!(Value.IntoString(), "\u{1F600}");
    }
}
