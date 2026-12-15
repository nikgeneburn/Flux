use super::{CollisionChoice, CollisionKind, CollisionQuery, Engine, Exists, Info, Lock, Notification, Phase, Request, SameParent};
use crate::FileSystem::{LeafName, UniqueName};
use std::path::Path;
use std::sync::atomic::Ordering;

impl Engine {
    pub(super) fn AvailableName(&self, Target: &Path, IsDirectory: bool) -> Option<String> {
        let Name = UniqueName(Target.parent()?, &LeafName(Target), IsDirectory, &|Candidate| !self.State.IsCancelled() && Exists(Candidate));
        (!self.State.IsCancelled()).then_some(Name)
    }

    pub(super) fn ResolveCollision(&mut self, Source: &Path, Details: &Info, Target: &Path, Existing: &Info, MergeSubfolders: bool) -> CollisionChoice {
        if self.State.IsCancelled() {
            return CollisionChoice::Cancel;
        }
        let Kind = if matches!(&self.Result.Request, Request::MovePairs(_)) && Details.IsDirectory() {
            if SameParent(Source, Target) {
                let Some(Suggested) = self.AvailableName(Target, true) else { return CollisionChoice::Cancel };
                CollisionKind::Rename(Suggested)
            } else {
                CollisionKind::FixedDestination
            }
        } else if Details.IsPlainDirectory() && Existing.IsDirectory() {
            if MergeSubfolders && Existing.IsPlainDirectory() && self.FolderChoice.is_none() {
                return CollisionChoice::Merge;
            }
            CollisionKind::Folders
        } else {
            CollisionKind::Item
        };
        self.Ask(Source, Details, Target, Existing, Kind)
    }

    fn Ask(&mut self, Source: &Path, Details: &Info, Target: &Path, Existing: &Info, Kind: CollisionKind) -> CollisionChoice {
        let ApplyAll = match &Kind {
            CollisionKind::Item => Some(&mut self.ItemChoice),
            CollisionKind::Folders => Some(&mut self.FolderChoice),
            CollisionKind::Rename(_) | CollisionKind::FixedDestination => None,
        };
        if let Some(Some(Choice)) = ApplyAll.as_deref() {
            return Choice.clone();
        }
        let Query = CollisionQuery {
            Kind,
            Source: Source.to_path_buf(),
            Destination: Target.to_path_buf(),
            SourceSize: Details.Size,
            SourceModified: Details.Modified,
            DestinationSize: Existing.Size,
            DestinationModified: Existing.Modified,
            SourceIsDirectory: Details.IsDirectory(),
            DestinationIsDirectory: Existing.IsDirectory(),
        };
        *Lock(&self.State.Decision) = None;
        self.State.SetPhase(Phase::WaitingForUser);
        (self.State.Notify)(Notification::Collision { Identifier: self.State.Identifier, Query });
        let mut Guard = Lock(&self.State.Decision);
        let (Choice, ApplyToAll) = loop {
            if let Some(Answer) = Guard.take() {
                break Answer;
            }
            if self.State.IsCancelled() {
                break (CollisionChoice::Cancel, false);
            }
            Guard = self.State.Wake.wait(Guard).unwrap_or_else(|Poisoned| Poisoned.into_inner());
        };
        drop(Guard);
        self.State.SetPhase(Phase::Working);
        if Choice == CollisionChoice::Cancel || self.State.IsCancelled() {
            self.State.Cancelled.store(true, Ordering::Release);
            return CollisionChoice::Cancel;
        }
        if ApplyToAll && let Some(Saved) = ApplyAll {
            *Saved = Some(Choice.clone());
        }
        Choice
    }
}
