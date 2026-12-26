mod Names;

use crate::Application::App;
use crate::FileSystem::Operations::Archives::Format;
use crate::FileSystem::IsSameOrInside;
use crate::Interface::Overlays::{Prompt, PromptPurpose};
use crate::Interface::Widgets::PromptInput::PromptInput;
use std::path::PathBuf;

pub struct Selection {
    Inputs: Vec<PathBuf>,
    Directory: PathBuf,
    Stem: String,
}

pub enum Step {
    Format(Selection),
    Confirm7z(Selection),
    Destination(Selection, Format, bool),
    Password(Vec<PathBuf>, PathBuf, Format),
}

enum Answer {
    Show(Prompt),
    Create(Vec<PathBuf>, PathBuf, Format, Option<String>),
    Cancel,
}

impl Selection {
    fn FormatPrompt(self) -> Prompt {
        let Count = self.Inputs.len();
        let Message = format!("Choose an archive format for {Count} selected item{}. ZIP and 7z support passwords. TAR formats do not.", if Count == 1 { "" } else { "s" });
        Prompt::New("Compress selection", &Message, &["ZIP", "7z", "TAR", "TAR.GZ", "Cancel"], PromptPurpose::ArchiveCreate(Step::Format(self)))
            .WithToggle("Protect with a password (Ctrl+Space)")
    }

    fn DestinationPrompt(self, Format: Format, Protected: bool, Retry: Option<(&str, &str)>) -> Prompt {
        let Initial = Retry.map_or_else(|| Names::Suggested(&self.Directory, &self.Stem, Format), |(Name, _)| Name.to_owned());
        let Prefix = Retry.map(|(_, Error)| format!("{Error}\n\n")).unwrap_or_default();
        let Kind = if Protected { "Encrypted archive" } else { "Archive without a password" };
        let Message = format!("{Prefix}{Kind} (.{}).\nFolder: {}\nEnter a filename or a full path to another folder. Existing items are not replaced.", Format.Extension(), self.Directory.display());
        let Buttons = [if Protected { "Set password…" } else { "Create" }, "Cancel"];
        Prompt::New("Archive destination", &Message, &Buttons, PromptPurpose::ArchiveCreate(Step::Destination(self, Format, Protected))).WithInput(&Initial)
    }
}

fn PasswordPrompt(Inputs: Vec<PathBuf>, Output: PathBuf, Format: Format, Problem: &str) -> Prompt {
    let Policy = if Format == Format::Zip { "ZIP AES accepts 1 to 99 printable ASCII characters. Choose encrypted 7z for Unicode or longer passwords." } else { "Enter a password for the new archive." };
    let Message = format!("{}\n\n{Problem}{Policy} Flux will not save the password.", Output.display());
    Prompt::New("Create encrypted archive", &Message, &["Create encrypted archive", "Cancel"], PromptPurpose::ArchiveCreate(Step::Password(Inputs, Output, Format))).WithPassword()
}

impl Step {
    fn Answer(self, Button: Option<usize>, Input: Option<PromptInput>, Protected: bool) -> Answer {
        match self {
            Self::Format(Selection) => {
                let Format = match Button {
                    Some(0) => Format::Zip,
                    Some(1) => Format::SevenZip,
                    Some(2) => Format::Tar,
                    Some(3) => Format::TarGz,
                    _ => return Answer::Cancel,
                };
                if Protected && matches!(Format, Format::Tar | Format::TarGz) {
                    let mut Confirm = Prompt::New("Create encrypted 7z instead?", "TAR and gzip do not support passwords. Switch to an encrypted .7z archive? No TAR file will be created.", &["Use encrypted 7z", "Cancel"], PromptPurpose::ArchiveCreate(Self::Confirm7z(Selection)));
                    Confirm.Default = 1;
                    return Answer::Show(Confirm);
                }
                Answer::Show(Selection.DestinationPrompt(Format, Protected, None))
            }
            Self::Confirm7z(Selection) if Button == Some(0) => Answer::Show(Selection.DestinationPrompt(Format::SevenZip, true, None)),
            Self::Destination(Selection, Format, Protected) if Button == Some(0) => {
                let Some(Field) = Input else { return Answer::Cancel };
                let Name = Field.View.Value();
                match Names::Destination(&Selection.Directory, &Name, Format, &Selection.Inputs) {
                    Err(Error) => Answer::Show(Selection.DestinationPrompt(Format, Protected, Some((&Name, Error)))),
                    Ok(Output) if Protected => Answer::Show(PasswordPrompt(Selection.Inputs, Output, Format, "")),
                    Ok(Output) => Answer::Create(Selection.Inputs, Output, Format, None),
                }
            }
            Self::Password(Inputs, Output, Format) if Button == Some(0) => {
                let Some(Field) = Input.filter(|Field| !Field.View.IsEmpty()) else {
                    return Answer::Show(PasswordPrompt(Inputs, Output, Format, "A password is required. "));
                };
                if Format == Format::Zip && !Field.PasswordFitsAscii(99) {
                    return Answer::Show(PasswordPrompt(Inputs, Output, Format, "That password is not supported by the ZIP writer. "));
                }
                match Field.IntoPassword() {
                    Some(Value) => Answer::Create(Inputs, Output, Format, Some(Value)),
                    None => Answer::Cancel,
                }
            }
            _ => Answer::Cancel,
        }
    }
}

impl App {
    pub fn CompressSelection(&mut self) {
        let Tab = self.Tab(self.ActivePane);
        if Tab.NativeArchive() || Tab.Listing.Archive.is_some() {
            self.Inform("Extract archive items to a filesystem folder before compressing them");
            return;
        }
        let Targets = Tab.Targets();
        let Folder = Targets.len() == 1 && Tab.Listing.IsDirectory(Targets[0]);
        let Inputs: Vec<_> = Targets.into_iter().map(|Index| Tab.Listing.FullPath(Index)).collect();
        if Inputs.is_empty() || Inputs.iter().any(|Path| Path.file_name().is_none()) {
            self.Inform("Select files or folders to compress, not a drive or share root");
            return;
        }
        let Some(Directory) = Inputs[0].ancestors().skip(1).find(|Path| !Inputs.iter().any(|Input| IsSameOrInside(Path, Input))).map(|Path| Path.to_owned()) else {
            self.Inform("Choose items with a destination folder outside the selection");
            return;
        };
        let Stem = match Inputs.as_slice() {
            [One] if Folder => One.file_name(),
            [One] => One.file_stem(),
            _ => None,
        }.and_then(|Name| Name.to_str()).unwrap_or("Archive").to_owned();
        self.ShowPrompt(Selection { Inputs, Directory, Stem }.FormatPrompt());
    }

    pub(super) fn AnswerArchiveCreation(&mut self, Step: Step, Button: Option<usize>, Input: Option<PromptInput>, Protected: bool) {
        match Step.Answer(Button, Input, Protected) {
            Answer::Show(Question) => self.ShowPrompt(Question),
            Answer::Create(Inputs, Output, Format, Password) => {
                self.CreateArchive(Inputs, Output, Format, Password);
                self.CloseOverlay();
            }
            Answer::Cancel => self.CloseOverlay(),
        }
    }
}

#[cfg(test)]
mod Tests {
    use super::*;
    use windows::Win32::System::Com::CoCreateGuid;

    struct Folder(PathBuf);

    impl Folder {
        fn New() -> Self {
            let Path = std::env::temp_dir().join(format!("FluxArchiveDialog-{:032x}", unsafe { CoCreateGuid() }.unwrap().to_u128()));
            std::fs::create_dir(&Path).unwrap();
            Self(Path)
        }

        fn Start(&self, Protected: bool) -> Prompt {
            let mut Prompt = Selection { Inputs: vec![self.0.join("notes.txt")], Directory: self.0.clone(), Stem: "notes".into() }.FormatPrompt();
            Prompt.Toggle.as_mut().unwrap().1 = Protected;
            Prompt
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn Select(Prompt: Prompt, Label: &str) -> Answer {
        let Button = Prompt.Buttons.iter().position(|Text| Text == Label).unwrap();
        let PromptPurpose::ArchiveCreate(Step) = Prompt.Purpose else { panic!("not a creation step") };
        Step.Answer(Some(Button), Prompt.Input, Prompt.Toggle.is_some_and(|(_, Checked)| Checked))
    }

    fn Show(Answer: Answer) -> Prompt {
        let Answer::Show(Prompt) = Answer else { panic!("another prompt was expected") };
        Prompt
    }

    #[test]
    fn ProtectedTarRequiresConsentMatchingDestinationAndNonemptySecret() {
        let Root = Folder::New();
        for Label in ["TAR", "TAR.GZ"] {
            let Question = Show(Select(Root.Start(true), Label));
            assert_eq!(Question.Buttons[Question.Default], "Cancel");
            assert!(matches!(Select(Question, "Cancel"), Answer::Cancel));
            let Question = Show(Select(Root.Start(true), Label));
            let Destination = Show(Select(Question, "Use encrypted 7z"));
            assert_eq!(Destination.Input.as_ref().unwrap().View.Value(), "notes.7z");
            let Empty = Show(Select(Destination, "Set password…"));
            let mut Password = Show(Select(Empty, "Create encrypted archive"));
            for Unit in "test key".encode_utf16() {
                Password.Input.as_mut().unwrap().HandleChar(Unit);
            }
            assert!(Password.Input.as_ref().unwrap().View.Text.iter().all(|&Unit| Unit == 0x2022));
            assert!(!Password.Message.contains("test key"));
            let Answer::Create(Inputs, Output, Kind, Key) = Select(Password, "Create encrypted archive") else { panic!("no archive request") };
            assert_eq!(Inputs, [Root.0.join("notes.txt")]);
            assert_eq!(Output, Root.0.join("notes.7z"));
            assert!(Kind == Format::SevenZip);
            assert!(Key.as_deref() == Some("test key"));
        }
    }

    #[test]
    fn ForwardSlashesCannotPlaceAnArchiveInsideItsInputFolder() {
        let Root = Folder::New();
        let Input = Root.0.join("selected");
        std::fs::create_dir(&Input).unwrap();
        let Name = Input.join("out.7z").to_str().unwrap().replace('\\', "/");
        assert!(Names::Destination(&Root.0, &Name, Format::SevenZip, &[Input]).is_err());
    }

    #[test]
    fn EachWritableFormatCreatesOnlyItsChosenTarget() {
        let Root = Folder::New();
        for (Label, Name, Expected) in [("ZIP", "custom.zip", Format::Zip), ("7z", "custom.7z", Format::SevenZip), ("TAR", "custom.tar", Format::Tar), ("TAR.GZ", "custom.tar.gz", Format::TarGz)] {
            let Start = Root.Start(false);
            assert!(!Start.Buttons.iter().any(|Name| Name.eq_ignore_ascii_case("rar")));
            let mut Destination = Show(Select(Start, Label));
            Destination.Input.as_mut().unwrap().View.SetText("custom");
            let Answer::Create(_, Output, Kind, None) = Select(Destination, "Create") else { panic!("expected a plain archive request") };
            assert!(Kind == Expected);
            assert_eq!(Output, Root.0.join(Name));
        }
    }

    #[test]
    fn ZipWriterLimitsDoNotApplyToSevenZip() {
        let Root = Folder::New();
        for (Label, Text, Accepted) in [("ZIP", "space ~".to_owned(), true), ("ZIP", "a".repeat(99), true), ("ZIP", "a".repeat(100), false), ("ZIP", "λ".to_owned(), false), ("7z", "λ".repeat(100), true)] {
            let Destination = Show(Select(Root.Start(true), Label));
            let mut Password = Show(Select(Destination, "Set password…"));
            for Unit in Text.encode_utf16() { Password.Input.as_mut().unwrap().HandleChar(Unit); }
            let Result = Select(Password, "Create encrypted archive");
            if Accepted {
                let Answer::Create(_, _, _, Some(Key)) = Result else { panic!("expected an encrypted request") };
                assert!(Key == Text);
            } else {
                let Retry = Show(Result);
                assert!(Retry.Message.contains("7z"));
                assert!(Retry.Input.unwrap().View.IsEmpty());
            }
        }
    }

    #[test]
    fn RejectOverwriteAndUnsafeDestinationWithoutLosingFormat() {
        let Root = Folder::New();
        std::fs::write(Root.0.join("notes.tar.gz"), b"original").unwrap();
        let Destination = Show(Select(Root.Start(false), "TAR.GZ"));
        assert_eq!(Destination.Input.as_ref().unwrap().View.Value(), "notes (2).tar.gz");
        let Inputs = [Root.0.join("selected")];
        for Name in ["notes.tar.gz", "notes.7z", "../escape.tar.gz", "NUL.tar.gz", "name:stream.tar.gz", "COM¹.tar.gz", "CON .tar.gz", "CONOUT$.tar.gz"] {
            assert!(Names::Destination(&Root.0, Name, Format::TarGz, &Inputs).is_err());
        }
        assert!(Names::Destination(&Root.0, Root.0.join("selected/out.tar.gz").to_str().unwrap(), Format::TarGz, &Inputs).is_err());
        assert!(matches!(Select(Destination, "Cancel"), Answer::Cancel));
        assert_eq!(std::fs::read(Root.0.join("notes.tar.gz")).unwrap(), b"original");
    }
}
