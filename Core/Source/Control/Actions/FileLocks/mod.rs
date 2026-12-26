use crate::Application::{App, Event};
use crate::Control::Session::Undo::Purpose;
use crate::FileSystem::Operations::Locks::{InspectFiles, Regular, Retry};
use crate::FileSystem::Operations::{Request, Summary};
use crate::Interface::Overlays::{Overlay, Prompt, PromptPurpose};
use crate::Services::Workers::{CancelToken, NewIdentifier, Spawn};
use std::fmt::Write;
use std::path::PathBuf;

use crate::Control::Commands::FileLockTitle as Title;

pub enum LockPrompt {
    Inspect { Files: Vec<PathBuf>, Retry: Option<Retry> },
    Searching(Search),
    Review(Retry),
    Confirm(Retry),
}

pub struct Search {
    Token: u64,
    Cancel: CancelToken,
    Retry: Option<Retry>,
}

impl Drop for Search {
    fn drop(&mut self) {
        self.Cancel.Cancel();
    }
}

fn RetryConfirmation(Plan: Retry) -> Prompt {
    let mut Text = String::new();
    let (Verb, Count) = match &Plan.Work {
        Request::MovePairs(Pairs) => {
            for (From, To) in Pairs.iter().take(40) {
                let _ = writeln!(Text, "{} → {}", From.display(), To.display());
            }
            ("Move or rename", Pairs.len())
        }
        Request::Recycle(Items) | Request::DeletePermanently(Items) | Request::SecureDelete(Items) => {
            for Item in Items.iter().take(40) {
                let _ = writeln!(Text, "{}", Item.display());
            }
            let Verb = match &Plan.Work {
                Request::Recycle(_) => "Move to Recycle Bin",
                Request::SecureDelete(_) => "Overwrite and delete",
                _ => "Delete permanently",
            };
            (Verb, Items.len())
        }
        _ => return Prompt::New(Title, "This operation cannot be retried safely.", &["Close"], PromptPurpose::Information),
    };
    if Count > 40 {
        let _ = writeln!(Text, "and {} more failed files", Count - 40);
    }
    let Warning = match &Plan.Work {
        Request::DeletePermanently(_) => " Permanent deletion cannot be undone.",
        Request::SecureDelete(_) => " Flux will overwrite and verify file data before deletion. This cannot be undone. Closing or cancelling during a wipe may leave partly overwritten data.",
        _ => "",
    };
    let Message = format!("{Verb}: {Count} failed file(s).{Warning}\n\n{Text}\nFlux will recheck each file's identity, size and modification time. Completed items will not be repeated.");
    let mut Prompt = Prompt::New("Confirm retry", &Message, &[Verb, "Cancel"], PromptPurpose::FileLocks(LockPrompt::Confirm(Plan))).Dangerous();
    Prompt.Default = 1;
    Prompt
}

impl App {
    pub fn CanInspectFileLocks(&self, Pane: usize, Targets: &[u32]) -> bool {
        let Tab = self.Tab(Pane);
        !Tab.NativeArchive() && Tab.Listing.Archive.is_none() && !Targets.is_empty() && Targets.iter().all(|&Index| Regular(Tab.Listing.Entries[Index as usize].Attributes))
    }

    pub fn InspectSelectedLocks(&mut self) {
        let Pane = self.ActivePane;
        let Tab = self.Tab(Pane);
        let Targets = Tab.Targets();
        if !self.CanInspectFileLocks(Pane, &Targets) {
            self.Inform("Select one or more regular files outside an archive to inspect their processes.");
            return;
        }
        let Files = Targets.into_iter().map(|Index| Tab.Listing.FullPath(Index)).collect();
        self.StartLockInspection(Files, None);
    }

    pub(super) fn OfferLockInspection(&mut self, OperationTitle: &str, mut Message: String, Summary: &mut Summary) {
        let Retry = Summary.Locked.TakeRetry(&Summary.Request);
        Message.push_str("\n\nInspect the files to see which processes Windows can report. Close files in those apps yourself if needed.");
        if Retry.is_none() {
            Message.push_str(" The outcome or file identity could not be confirmed for a safe retry. Check the files before trying again manually.");
        }
        let Files = std::mem::take(&mut Summary.Locked.Files);
        let Purpose = PromptPurpose::FileLocks(LockPrompt::Inspect { Files, Retry });
        self.OperationPrompts.push_back(Prompt::New(OperationTitle, &Message, &["Inspect file locks", "Close"], Purpose));
        self.NextOperationPrompt();
    }

    fn StartLockInspection(&mut self, Files: Vec<PathBuf>, Retry: Option<Retry>) {
        let Token = NewIdentifier();
        let Cancel = CancelToken::New();
        let WorkerCancel = Cancel.clone();
        let Sink = self.Sink.clone();
        let Message = match Files.as_slice() {
            [File] => format!("Checking {} with Windows Restart Manager...", File.display()),
            _ => format!("Checking {} files with Windows Restart Manager...", Files.len()),
        };
        let Started = Spawn("File lock inspection", move || {
            let Text = InspectFiles(&Files, &WorkerCancel);
            if !WorkerCancel.IsCancelled() {
                Sink.Send(Event::FileLocks { Token, Text });
            }
        });
        match Started {
            Ok(_) => self.ShowPrompt(Prompt::New(Title, &Message, &["Cancel"], PromptPurpose::FileLocks(LockPrompt::Searching(Search { Token, Cancel, Retry })))),
            Err(Error) => self.ShowPrompt(Prompt::New("Could not inspect file locks", &Error.to_string(), &["Close"], PromptPurpose::Information)),
        }
    }

    pub fn OnFileLocks(&mut self, Token: u64, mut Text: String) {
        let Some(Overlay::Prompt(Prompt { Purpose: PromptPurpose::FileLocks(LockPrompt::Searching(Search)), .. })) = &mut self.Overlay else { return };
        if Search.Token != Token {
            return;
        }
        if let Some(Plan) = Search.Retry.take() {
            Text.push_str("\n\nAfter closing the files yourself, you can review the failed operations eligible for retry. Steps with an uncertain outcome will not be repeated.");
            let mut Dialog = Prompt::New(Title, &Text, &["Review retry", "Close"], PromptPurpose::FileLocks(LockPrompt::Review(Plan)));
            Dialog.Default = 1;
            self.ShowPrompt(Dialog);
        } else {
            self.ShowPrompt(Prompt::New(Title, &Text, &["Close"], PromptPurpose::Information));
        }
    }

    pub(super) fn AnswerLockPrompt(&mut self, Choice: LockPrompt, Button: Option<usize>) {
        match (Choice, Button) {
            (LockPrompt::Inspect { Files, Retry }, Some(0)) => self.StartLockInspection(Files, Retry),
            (LockPrompt::Review(Plan), Some(0)) => self.ShowPrompt(RetryConfirmation(Plan)),
            (LockPrompt::Confirm(Plan), Some(0)) => {
                self.StartPhysicalOperation(Plan.Work, Purpose::Normal, Some(Plan.Guards), Vec::new());
                self.CloseOverlay();
            }
            _ => self.CloseOverlay(),
        }
    }
}
