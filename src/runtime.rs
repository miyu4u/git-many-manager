pub(crate) mod shutdown;
mod timing;

use crate::{
    Hold, Repo,
    config::{
        CONFLICT_RESOLVED, DAEMON_LOCK, MAX_ACTIVE_SYNC_JOBS, SCHEDULER_POLL_INTERVAL,
        SYNC_PENDING, SYNC_READY,
    },
    logger::Logger,
    state::{self, Store},
    sync_commit::{CommitNote, Trigger},
    tree, webhook,
};
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Instant,
};
use timing::{Schedule, Timing};

/// 저장소 `id`의 배타 잠금을 얻고, 잠금이 유지되는 파일 핸들을 반환한다.
///
/// # Errors
/// 다른 작업이 잠금을 보유했거나 잠금 파일을 열거나 잠글 수 없으면 실패한다.
pub(super) fn lock_repo(store: &Store, id: u64) -> Result<std::fs::File, String> {
    store
        .repo_lock(id)?
        .ok_or_else(|| "repository is busy".into())
}

/// 내부 복구 상태를 조회와 기록에 사용하는 고정 상태 이름으로 변환한다.
pub(super) fn state_name(hold: &Option<Hold>) -> &'static str {
    match hold {
        Some(Hold::Detach { .. }) => "recovering_detached",
        Some(Hold::Pending { .. } | Hold::Approved { .. }) => SYNC_PENDING,
        Some(Hold::Active { operation }) => {
            if operation.blocked {
                "blocked"
            } else {
                "interrupted_integration"
            }
        }
        Some(Hold::Blocked) => "blocked",
        Some(Hold::Integrating) => "interrupted_integration",
        None => SYNC_READY,
    }
}

/// 등록된 저장소를 잠그고 한 번 동기화한 뒤 결과를 저장한다.
/// 복구 대기 중인 저장소는 Git 작업 없이 알림을 재시도하고 현재 상태를 반환한다.
///
/// # Errors
/// 잠금, 등록 조회, Git 작업 또는 상태 저장에 실패하면 오류를 반환한다.
/// 웹훅 전송 실패 자체는 로그에 기록하고 대기 이벤트를 보존한다.
pub(super) fn sync_one(store: &Store, id: u64, trigger: Trigger) -> Result<&'static str, String> {
    let _guard = lock_repo(store, id)?;
    let repo = store
        .registry()?
        .repos
        .into_iter()
        .find(|r| r.id == id)
        .ok_or("repository was removed")?;
    sync_locked(store, repo, trigger, false)
}

/// 저장소 잠금을 이미 보유한 호출자의 동기화 사이클을 실행한다.
pub(crate) fn sync_locked(
    store: &Store,
    mut repo: Repo,
    trigger: Trigger,
    publish_this_cycle: bool,
) -> Result<&'static str, String> {
    let id = repo.id;
    let log = store.logger();
    log.info(format_args!("repo-{id}: sync started"));
    repo.auto_push |= publish_this_cycle;
    let mut entry = store.entry(id)?;
    if entry.hold.is_some() {
        let target = prepare_delivery(store, &repo, &mut entry, None);
        deliver_event(store, &repo, &mut entry, target)?;
        let outcome = state_name(&entry.hold);
        log.info(format_args!("repo-{id}: sync held ({outcome})"));
        return Ok(outcome);
    }
    let prior = entry.last.clone();
    let note = CommitNote::new(trigger, &repo, store.scheduler_config());
    let mut state_write_failed = false;
    let mut attempt = 0;
    let result = loop {
        let result = tree::sync(store, &repo, &note, |hold| {
            entry.hold = hold;
            let saved = store.save_entry(id, &entry);
            state_write_failed |= saved.is_err();
            saved
        });
        if !publish_this_cycle
            || state_write_failed
            || entry.hold.is_some()
            || attempt >= 2
            || !result.as_ref().is_err_and(|error| error.contains("push:"))
        {
            break result;
        }
        attempt += 1;
        log.info(format_args!(
            "repo-{id}: refreshing refs after unsuccessful push ({attempt}/2)"
        ));
    };
    // A failed atomic replacement may already have reached disk. Never overwrite
    // that uncertain state with a later error/status update.
    if state_write_failed {
        return result;
    }
    let (event, last) = match &result {
        Ok(outcome) => {
            let event = match *outcome {
                CONFLICT_RESOLVED => Some(CONFLICT_RESOLVED),
                SYNC_PENDING => Some("approval_required"),
                _ => None,
            };
            (event, (*outcome).to_owned())
        }
        Err(error) => {
            if matches!(entry.hold, Some(Hold::Integrating)) {
                entry.hold = Some(Hold::Blocked);
            }
            if let Some(Hold::Active { operation }) = &mut entry.hold {
                operation.blocked = true;
            }
            let event = if matches!(entry.hold, Some(Hold::Blocked | Hold::Active { .. })) {
                "sync_blocked"
            } else {
                "sync_failed"
            };
            (Some(event), format!("{event}: {error}"))
        }
    };
    let event = event.filter(|_| result.is_ok() || prior.as_deref() != Some(last.as_str()));
    let target = prepare_delivery(store, &repo, &mut entry, event);
    entry.last = Some(last);
    store.save_entry(id, &entry)?;
    deliver_event(store, &repo, &mut entry, target)?;
    if let Ok(outcome) = result {
        log.info(format_args!("repo-{id}: sync completed ({outcome})"));
    }
    result
}

/// 전송할 이벤트가 있을 때 웹훅 설정을 조회하고, 알림이 꺼져 있지 않으면 최신 이벤트를 대기 상태에 반영한다.
fn prepare_delivery(
    store: &Store,
    repo: &Repo,
    entry: &mut state::Entry,
    new_event: Option<&str>,
) -> Result<Option<String>, String> {
    if new_event.is_none() && entry.pending_event.is_none() {
        return Ok(None);
    }
    let target = webhook::secret(store.root(), repo.webhook_env.as_deref());
    if let Some(event) = new_event
        && !matches!(target, Ok(None))
    {
        entry.pending_event = Some(event.into());
    }
    target
}

/// 대기 이벤트 전송이 성공하면 상태에서 제거해 저장하고, 전송 실패는 기록한 뒤 이벤트를 보존한다.
fn deliver_event(
    store: &Store,
    repo: &Repo,
    entry: &mut state::Entry,
    target: Result<Option<String>, String>,
) -> Result<(), String> {
    let Some(event) = &entry.pending_event else {
        return Ok(());
    };
    let id = repo.id;
    let log = store.logger();
    let outcome = match target {
        Ok(Some(url)) => webhook::notify(
            &url,
            webhook::variable_name(repo.webhook_env.as_deref()),
            &format!("repo-{id}"),
            event,
        ),
        Ok(None) => return Ok(()),
        Err(err) => Err(err),
    };
    match outcome {
        Ok(()) => {
            log.info(format_args!("repo-{id}: webhook delivered ({event})"));
            entry.pending_event = None;
            store.save_entry(id, entry)
        }
        Err(err) => {
            log.error(format_args!("repo-{id}: webhook delivery failed: {err}"));
            Ok(())
        }
    }
}

/// 상태 디렉터리당 데몬을 하나만 실행하며, 스케줄러가 멈추면 진행 중인 작업을 기다린다.
///
/// # Errors
/// 데몬 잠금, 종료 신호 등록, 레지스트리 읽기 또는 작업 스레드 생성에 실패하면 오류를 반환한다.
pub(super) fn run(store: &Store) -> Result<(), String> {
    let _daemon = store
        .lock(DAEMON_LOCK)?
        .ok_or("scheduler is already running")?;
    install_shutdown_handlers()?;
    let log = store.logger();
    log.info(format_args!("daemon started"));
    let mut active = HashMap::<u64, Worker>::new();
    let result = schedule(store, &mut active);
    shutdown::begin();
    for (id, job) in active {
        if job.handle.join().is_err() {
            log.error(format_args!("repo-{id}: worker panicked"));
        }
    }
    log.info(format_args!("daemon stopped"));
    result.and_then(|()| shutdown::check())
}

struct Worker {
    started: Instant,
    handle: thread::JoinHandle<bool>,
}

/// 종료 요청까지 등록 목록을 다시 읽고, 실행 시각이 되었으며 작업 중이 아닌 저장소를 최대 동시 실행 수 안에서 배정한다.
fn schedule(store: &Store, active: &mut HashMap<u64, Worker>) -> Result<(), String> {
    let log = store.logger();
    let mut timing = Timing::new(store.scheduler_config());
    let mut schedule = HashMap::<u64, Schedule>::new();
    while !STOP.load(Ordering::Relaxed) {
        let repos = store.registry()?.repos;
        let now = Instant::now();
        schedule.retain(|id, _| repos.iter().any(|r| r.id == *id));
        for repo in &repos {
            schedule
                .entry(repo.id)
                .or_insert_with(|| timing.initial(repo, now));
        }
        let finished: Vec<_> = active
            .iter()
            .filter_map(|(&id, job)| job.handle.is_finished().then_some(id))
            .collect();
        for id in finished {
            let job = active.remove(&id).expect("finished worker is active");
            let success = job.handle.join().unwrap_or_else(|_| {
                log.error(format_args!("repo-{id}: worker panicked"));
                false
            });
            if let Some(plan) = schedule.get_mut(&id) {
                let finished_at = Instant::now();
                timing.completed(plan, job.started, finished_at, success);
                if !success {
                    let delay = plan.due.duration_since(finished_at).as_secs();
                    log.info(format_args!("repo-{id}: retry scheduled in {delay}s"));
                }
            }
        }
        let now = Instant::now();
        let mut ready: Vec<_> = repos
            .into_iter()
            .filter(|r| !active.contains_key(&r.id) && schedule[&r.id].due <= now)
            .collect();
        ready.sort_by_key(|r| (schedule[&r.id].due, r.id));
        for repo in ready
            .into_iter()
            .take(MAX_ACTIVE_SYNC_JOBS.saturating_sub(active.len()))
        {
            if STOP.load(Ordering::Relaxed) {
                break;
            }
            let id = repo.id;
            let trigger = schedule[&id].trigger;
            let store = store.clone();
            let started = Instant::now();
            let worker = thread::Builder::new()
                .name(format!("repo-{id}"))
                .spawn(move || {
                    if let Err(err) = sync_one(&store, id, trigger) {
                        store.logger().error(format_args!("repo-{id}: {err}"));
                        false
                    } else {
                        true
                    }
                })
                .map_err(|e| format!("worker: {e}"))?;
            active.insert(
                id,
                Worker {
                    started,
                    handle: worker,
                },
            );
        }
        thread::sleep(SCHEDULER_POLL_INTERVAL);
    }
    Ok(())
}

/// 종료 신호 처리기와 스케줄러 사이에서 공유하는 신규 작업 중단 플래그다.
static STOP: AtomicBool = AtomicBool::new(false);

/// 데몬에 종료 요청이 접수됐는지 반환한다.
pub(crate) fn shutdown_requested() -> bool {
    STOP.load(Ordering::Relaxed)
}

/// 신호 처리기에서는 원자 플래그만 설정하여 스케줄러에 중단을 요청한다.
extern "C" fn request_stop(_: libc::c_int) {
    STOP.store(true, Ordering::Relaxed);
}

/// `SIGINT`와 `SIGTERM`을 중단 요청으로 처리하도록 등록하고, 시스템 호출 실패를 반환한다.
fn install_shutdown_handlers() -> Result<(), String> {
    // SAFETY: sigaction is initialized with a valid handler and empty signal mask.
    // The handler only sets a lock-free atomic flag.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = request_stop as *const () as libc::sighandler_t;
        action.sa_flags = libc::SA_RESTART;
        libc::sigemptyset(&mut action.sa_mask);
        for signal in [libc::SIGINT, libc::SIGTERM] {
            if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
                return Err(format!(
                    "signal handler: {}",
                    std::io::Error::last_os_error()
                ));
            }
        }
    }
    Ok(())
}
