pub mod agents;
mod config;
mod fetch_limit;
mod git;
mod logger;
mod module_urls;
mod process;
mod recovery;
mod runtime;
mod state;
mod submodules;
mod sync_commit;
mod tree;
mod webhook;

use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use config::{APP_NAME, DEFAULT_AUTO_PUSH, REGISTRY_LOCK, SYNC_INTERVAL_SECS};
use logger::{ConsoleLogger, Logger};
use runtime::{lock_repo, run, state_name, sync_one};
use serde::{Deserialize, Serialize};
use state::Store;
use std::{
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Parser)]
#[command(
    version,
    disable_version_flag = true,
    about = "Synchronize registered Git working trees in the background"
)]
struct Cli {
    /// Print version.
    #[arg(short = 'v', long, short_alias = 'V', action = ArgAction::Version)]
    version: Option<bool>,
    /// Store the registry and recovery state here.
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    #[command(subcommand)]
    action: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Register the checked-out branch and its existing upstream.
    Add {
        path: PathBuf,
        /// Seconds between scheduled attempts.
        #[arg(long, value_parser = clap::value_parser!(u64).range(SYNC_INTERVAL_SECS))]
        interval: u64,
        /// Run this agent for eligible merge conflicts.
        #[arg(long, value_enum)]
        agent: Option<Agent>,
        /// Absolute path to the agent executable.
        #[arg(long, requires = "agent")]
        agent_bin: Option<PathBuf>,
        /// Push agent-resolved merges automatically.
        #[arg(long, default_value_t = DEFAULT_AUTO_PUSH, action = ArgAction::Set)]
        auto_push: bool,
        /// Name of the environment variable containing the webhook URL.
        #[arg(long)]
        webhook_env: Option<String>,
    },
    /// Show registered repositories and recovery state.
    Status {
        #[arg(long)]
        json: bool,
    },
    /// Synchronize one repository now.
    Sync { path: PathBuf },
    /// Push the exact resolved commit awaiting approval.
    Approve { path: PathBuf },
    /// Reintegrate a diverged pending commit without pushing; requires fresh approval.
    Reconcile { path: PathBuf },
    /// Review a registered detached submodule before attaching it to origin's main.
    /// No push or ancestor gitlink update occurs until a subsequent sync.
    /// If held, preserve local changes, resolve the reported issue and review again.
    RecoverDetached {
        /// Registered root working tree.
        path: PathBuf,
        /// Registered submodule path relative to the root (e.g. mid/leaf).
        module: PathBuf,
        /// Apply the reviewed plan locally, only if its token still matches.
        #[arg(long, value_name = "TOKEN")]
        apply: Option<String>,
    },
    /// Clear a blocked state after manually cleaning up the Git operation.
    Resume { path: PathBuf },
    /// Unregister a repository without changing its working tree.
    Remove { path: PathBuf },
    /// Run the synchronization daemon in the foreground (alias: run).
    #[command(alias = "run")]
    Daemon,
}

impl Action {
    /// 별칭으로 호출해도 오류 진단에 사용할 정식 하위 명령 이름을 반환한다.
    fn name(&self) -> &'static str {
        match self {
            Self::Add { .. } => "add",
            Self::Status { .. } => "status",
            Self::Sync { .. } => "sync",
            Self::Approve { .. } => "approve",
            Self::Reconcile { .. } => "reconcile",
            Self::RecoverDetached { .. } => "recover-detached",
            Self::Resume { .. } => "resume",
            Self::Remove { .. } => "remove",
            Self::Daemon => "daemon",
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum Agent {
    Hermes,
    Omp,
}
impl Agent {
    /// 등록 JSON과 실행기 선택에 사용하는 소문자 에이전트 이름을 반환한다.
    fn name(self) -> &'static str {
        match self {
            Self::Hermes => "hermes",
            Self::Omp => "omp",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Repo {
    id: u64,
    path: PathBuf,
    target: git::Target,
    #[serde(default)]
    modules: Vec<submodules::Module>,
    #[serde(default)]
    schemas: std::collections::BTreeMap<PathBuf, Vec<u8>>,
    interval: u64,
    agent: Option<String>,
    agent_bin: Option<PathBuf>,
    auto_push: bool,
    webhook_env: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Hold {
    Detach {
        module: PathBuf,
        plan: Box<tree::DetachPlan>,
    },
    Integrating,
    Blocked,
    Active {
        operation: recovery::Operation,
    },
    Approved {
        commit: String,
        module: Option<PathBuf>,
        target: git::Target,
    },
    Pending {
        commit: String,
        #[serde(default)]
        module: Option<PathBuf>,
        #[serde(default)]
        target: Option<git::Target>,
    },
}

/// CLI 인자를 해석하고 명령을 실행하며, 실행 오류를 진단과 실패 종료 코드로 변환한다.
fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(err) => return ConsoleLogger.cli_response(&err),
    };
    let store = match Store::open(cli.state_dir) {
        Ok(store) => store,
        Err(err) => {
            ConsoleLogger.error(format_args!("{APP_NAME}: {err}"));
            return ExitCode::FAILURE;
        }
    };
    let name = cli.action.name();
    match execute(&store, cli.action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            store
                .logger()
                .error(format_args!("{APP_NAME} {name}: {err}"));
            ExitCode::FAILURE
        }
    }
}

/// 기존 경로의 심볼릭 링크를 해석하고, 정규화할 수 없으면 입력을 절대 경로로 바꾼다.
fn resolve_path(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .map_err(|e| e.to_string())
}

/// 입력 경로가 해석된 등록 경로와 일치하는 항목을 반환하며, 미등록이면 오류를 반환한다.
fn by_path(store: &Store, path: &Path) -> Result<Repo, String> {
    let path = resolve_path(path)?;
    store
        .registry()?
        .repos
        .into_iter()
        .find(|repo| repo.path == path)
        .ok_or_else(|| "repository is not registered".into())
}

/// 두 경로가 서로 다르고 어느 쪽도 다른 쪽의 하위 경로가 아닐 때만 참을 반환한다.
fn not_nested(a: &Path, b: &Path) -> bool {
    !a.starts_with(b) && !b.starts_with(a)
}

/// 요청한 하위 명령을 실행하며, 각 명령의 검사·잠금·입출력 오류를 호출자에게 전달한다.
fn execute(store: &Store, action: Action) -> Result<(), String> {
    let log = store.logger();
    match action {
        Action::Add {
            path,
            interval,
            agent,
            agent_bin,
            auto_push,
            webhook_env,
        } => {
            let path = fs::canonicalize(path).map_err(|e| format!("repository path: {e}"))?;
            if !not_nested(store.root(), &path) {
                return Err("state directory and repository must not contain one another".into());
            }
            if agent_bin.as_ref().is_some_and(|p| !p.is_absolute()) {
                return Err("--agent-bin must be absolute".into());
            }
            if webhook_env.as_ref().is_some_and(|name| !env_name(name)) {
                return Err("invalid --webhook-env variable name".into());
            }
            let target = git::inspect(&path)?;
            let modules = submodules::discover(&path)?;
            tree::verify_urls(&path, &target, &modules)?;
            let schemas = tree::schemas(&path, &modules)?;
            let _guard = store.lock(REGISTRY_LOCK)?.ok_or("registry is busy")?;
            let mut registry = store.registry()?;
            if registry.repos.iter().any(|r| !not_nested(&path, &r.path)) {
                return Err(
                    "repository already registered or nested in another registered repository"
                        .into(),
                );
            }
            registry.next_id = registry
                .next_id
                .checked_add(1)
                .ok_or("registry id overflow")?;
            let id = registry.next_id;
            registry.repos.push(Repo {
                id,
                path,
                target,
                modules,
                schemas,
                interval,
                agent: agent.map(|a| a.name().into()),
                agent_bin,
                auto_push,
                webhook_env,
            });
            store.save_registry(&registry)?;
            log.info(format_args!("registered repo-{id}"));
            log.output(format_args!("registered repo-{id}"));
        }
        Action::Status { json } => {
            show(store, json)?;
            log.info(format_args!("status completed"));
        }
        Action::Sync { path } => {
            let id = by_path(store, &path)?.id;
            log.output(format_args!(
                "{}",
                sync_one(store, id, sync_commit::Trigger::Manual)?
            ));
        }
        Action::Approve { path } => {
            let repo = by_path(store, &path)?;
            let _guard = lock_repo(store, repo.id)?;
            let mut entry = store.entry(repo.id)?;
            tree::approve(store, &repo, &mut entry)?;
            log.info(format_args!("approved and pushed repo-{}", repo.id));
            log.output(format_args!("approved and pushed"));
        }
        Action::Reconcile { path } => {
            let repo = by_path(store, &path)?;
            let _guard = lock_repo(store, repo.id)?;
            let mut entry = store.entry(repo.id)?;
            tree::reconcile(store, &repo, &mut entry)?;
            log.info(format_args!("reconciled repo-{}", repo.id));
            log.output(format_args!("{}", state_name(&entry.hold)));
        }
        Action::RecoverDetached {
            path,
            module,
            apply,
        } => {
            let report = tree::recover_detached(store, &path, &module, apply.as_deref())?;
            log.output(format_args!("{report}"));
        }
        Action::Resume { path } => {
            let repo = by_path(store, &path)?;
            let _guard = lock_repo(store, repo.id)?;
            let mut entry = store.entry(repo.id)?;
            tree::resume(store, &repo, &mut entry)?;
            log.info(format_args!("recovery checked repo-{}", repo.id));
            log.output(format_args!("{}", state_name(&entry.hold)));
        }
        Action::Remove { path } => {
            let _registry = store.lock(REGISTRY_LOCK)?.ok_or("registry is busy")?;
            let repo = by_path(store, &path)?;
            let _guard = lock_repo(store, repo.id)?;
            if store.entry(repo.id)?.hold.is_some() {
                return Err("clear recovery state before removing the repository".into());
            }
            let mut registry = store.registry()?;
            registry.repos.retain(|r| r.id != repo.id);
            store.save_registry(&registry)?;
            log.info(format_args!("removed repo-{}", repo.id));
            log.output(format_args!("removed repo-{}", repo.id));
        }
        Action::Daemon => run(store)?,
    }
    Ok(())
}

/// 첫 문자는 ASCII 영문자 또는 밑줄, 나머지는 ASCII 영숫자 또는 밑줄인 이름만 허용한다.
fn env_name(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

/// 등록 순서대로 복구 상태를 조회해 탭 구분 행 또는 하나의 JSON 배열로 출력한다.
fn show(store: &Store, json: bool) -> Result<(), String> {
    let mut rows = Vec::new();
    for repo in store.registry()?.repos {
        let entry = store.entry(repo.id)?;
        let (pending, pending_module) = match &entry.hold {
            Some(Hold::Detach { module, .. }) => (None, Some(module.as_path())),
            Some(Hold::Pending { commit, module, .. } | Hold::Approved { commit, module, .. }) => {
                (Some(commit), module.as_deref())
            }
            Some(Hold::Active { operation })
                if matches!(operation.stage, recovery::Stage::Reconcile) =>
            {
                (Some(&operation.current), operation.module.as_deref())
            }
            _ => (None, None),
        };
        if json {
            rows.push(serde_json::json!({ "id": format!("repo-{}", repo.id), "path": repo.path, "interval": repo.interval, "agent": repo.agent, "auto_push": repo.auto_push, "state": state_name(&entry.hold), "last": entry.last, "pending_commit": pending, "pending_module": pending_module, "submodules": repo.modules.len() }));
        } else {
            store.logger().output(format_args!(
                "repo-{}\t{}\t{}s\t{}\t{}",
                repo.id,
                state_name(&entry.hold),
                repo.interval,
                repo.path.display(),
                entry.last.as_deref().unwrap_or("-")
            ));
        }
    }
    if json {
        store.logger().output(format_args!(
            "{}",
            serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
        ));
    }
    Ok(())
}
