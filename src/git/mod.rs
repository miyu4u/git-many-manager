mod command;
mod commit_summary;
pub(crate) use commit_summary::{safe_path as safe_commit_path, summarize_commit};
mod conflict;
pub(crate) use conflict::resolve_conflicts;
mod remote;
mod sync;
mod worktree;

pub(crate) use command::{git, line, run};
pub(crate) use conflict::resolve_rebase_conflicts;
pub(crate) use remote::{
    endpoint, fetch, fetch_target, local_endpoint, pin_endpoints, push, tracking_destination,
};
pub(crate) use sync::sync_node;
pub use worktree::{Target, inspect};
pub(crate) use worktree::{ancestor, check_merge, head, idle, oid, validate};
