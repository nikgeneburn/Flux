use crate::FileSystem::Operations::{Request, Summary};
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct UndoRecord {
    pub Title: String,
    pub Forward: Request,
    pub Reverse: Request,
    pub ArchiveRoots: Vec<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum Purpose {
    Normal,
    Undo(UndoRecord),
    Redo(UndoRecord),
}

#[derive(Default)]
pub struct UndoStack {
    Done: Vec<UndoRecord>,
    Undone: Vec<UndoRecord>,
}

const Limit: usize = 100;

impl UndoStack {
    pub fn Finish(&mut self, Reason: Purpose, Result: &Summary) {
        let Undoing = matches!(Reason, Purpose::Undo(_));
        match Reason {
            Purpose::Normal => {
                if let Some(Record) = RecordFor(Result) {
                    self.Done.push(Record);
                    self.Undone.clear();
                }
            }
            Purpose::Undo(Record) | Purpose::Redo(Record) if matches!(Result.Request, Request::MovePairs(_)) => {
                self.FinishMoves(Record, Result, Undoing);
            }
            Purpose::Undo(Record) => {
                if Result.Errors.is_empty() && !Result.Cancelled {
                    self.Undone.push(Record);
                }
            }
            Purpose::Redo(_) => {
                if let Some(Record) = RecordFor(Result) {
                    self.Done.push(Record);
                }
            }
        }
        if self.Done.len() > Limit {
            self.Done.remove(0);
        }
        if self.Undone.len() > Limit {
            self.Undone.remove(0);
        }
    }

    fn FinishMoves(&mut self, mut Record: UndoRecord, Result: &Summary, Undoing: bool) {
        let (Pending, Completed) = if Undoing { (&mut self.Done, &mut self.Undone) } else { (&mut self.Undone, &mut self.Done) };
        let Request::MovePairs(Pairs) = &mut Record.Forward else { return };
        if Result.Moved.len() == Pairs.len() {
            Completed.push(Record);
            return;
        }
        if Result.Moved.is_empty() {
            if Result.Cancelled {
                Pending.push(Record);
            }
            return;
        }
        let mut Moved = Result.Moved.iter().map(|(From, To)| if Undoing { (To, From) } else { (From, To) }).peekable();
        let (Applied, Remaining) = Pairs.drain(..).partition(|(From, To)| Moved.next_if(|Pair| *Pair == (From, To)).is_some());
        if let Some(Record) = MoveRecord(Applied, Record.ArchiveRoots.clone()) {
            Completed.push(Record);
        }
        if Result.Cancelled && let Some(Record) = MoveRecord(Remaining, Record.ArchiveRoots) {
            Pending.push(Record);
        }
    }

    pub fn TakeUndo(&mut self) -> Option<UndoRecord> {
        self.Done.pop()
    }

    pub fn TakeRedo(&mut self) -> Option<UndoRecord> {
        self.Undone.pop()
    }
}

fn MoveRecord(Forward: Vec<(PathBuf, PathBuf)>, ArchiveRoots: Vec<PathBuf>) -> Option<UndoRecord> {
    let Count = Forward.len();
    let (From, To) = Forward.first()?;
    let IsRename = Count == 1 && From.parent() == To.parent();
    let Reverse = Forward.iter().map(|(From, To)| (To.clone(), From.clone())).collect();
    Some(UndoRecord {
        Title: if IsRename { "Rename".to_string() } else { format!("Move of {Count} item{}", if Count == 1 { "" } else { "s" }) },
        Forward: Request::MovePairs(Forward),
        Reverse: Request::MovePairs(Reverse),
        ArchiveRoots,
    })
}

fn RecordFor(Result: &Summary) -> Option<UndoRecord> {
    match &Result.Request {
        Request::CopyInto { .. } => {
            if Result.Created.is_empty() {
                return None;
            }
            Some(UndoRecord {
                Title: format!("Copy of {} item{}", Result.Created.len(), if Result.Created.len() == 1 { "" } else { "s" }),
                Forward: Result.Request.clone(),
                Reverse: Request::Recycle(Result.Created.clone()),
                ArchiveRoots: Result.ArchiveRoots.clone(),
            })
        }
        Request::MoveInto { .. } | Request::MovePairs(_) => MoveRecord(Result.Moved.clone(), Result.ArchiveRoots.clone()),
        Request::CreateFolder(Item) | Request::CreateFile(Item) => {
            if Result.Created.is_empty() {
                return None;
            }
            Some(UndoRecord { Title: "New item".to_string(), Forward: Result.Request.clone(), Reverse: Request::Recycle(vec![Item.clone()]), ArchiveRoots: Result.ArchiveRoots.clone() })
        }
        Request::Recycle(_) | Request::DeletePermanently(_) | Request::SecureDelete(_) => None,
    }
}
