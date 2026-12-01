use crate::git::Target;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Snapshot,
    Merge,
    CleanMerge(CommitEvidence),
    Conflict,
    ConflictMessage(CommitEvidence),
    FastForward,
    Reconcile,
    ReconcileMessage(CommitEvidence),
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Operation {
    pub target: Target,
    pub module: Option<PathBuf>,
    pub initial_head: String,
    pub current: String,
    pub incoming: String,
    pub auto_push: bool,
    pub stage: Stage,
    pub blocked: bool,
    #[serde(default)]
    pub snapshot: Option<CommitEvidence>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct CommitEvidence {
    pub tree: String,
    pub message: String,
}
