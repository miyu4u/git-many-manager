# Git Many Manager

English · [한국어](README.ko.md)

Git Many Manager is a Rust CLI daemon that synchronizes multiple Git working trees with their upstream branches on a per-repository schedule. It commits local changes, integrates upstream changes, and pushes local commits without force-pushing.

## Use Cases

- Keep multiple working trees in sync with their upstream branches at different intervals.
- Capture local changes in scheduled snapshots and keep working trees in sync when upstream and local edits diverge.
- Sync initialized submodules before updating their parent repositories to reference commits already published upstream.

## Features

- Use `daemon` for scheduled syncs or `sync PATH` for an immediate, one-off sync. Run `status --json` to inspect registrations and recovery progress.
- Commit a snapshot when there are local changes, then fast-forward or merge with upstream. Automatic snapshot and merge commits record `Sync-Time` and `Sync-Trigger`.
- Resolve supported text conflicts with Hermes or Oh My Pi (OMP) and push the verified result.
- Process initialized submodules deepest first. Before pushing a parent's gitlink update, verify that the child commit is on the designated remote branch.
- Spread out first runs, add jitter, back off after failures, and limit fetches per host to avoid bursts of requests.
- Record operations in JSONL logs and rotate them by size. Optionally send Discord webhook notifications for sync failures, integration retries, and resolved conflicts.

## Automatic Recovery

`daemon` and `sync ROOT` share the same recovery path. The next run reads the recorded operation, checks its target and commit history, and picks up where it stopped. Text conflicts are sent to the resolver; the manager checks its result before committing and pushing. If upstream moves, the manager reconciles the new tip and retries. Scheduled attempts use backoff after a failure.

For registered submodules that detach, sync can restore the tracked branch or attach an eligible detached checkout to its verified upstream. The child is published before the parent records its gitlink. A clean detached checkout pinned to its parent can continue in read-only mode. `status --json` identifies recovery in progress and its module. The operation log records the cause of each failed attempt.

Run the daemon under an account with access to the registered upstreams and a configured `hermes` or `omp` installation. Use `--agent` to select the resolver and `--agent-bin` to set its absolute path. Keep credentials for Git and the selected resolver available to the service account.

## Installation

Install Rust and Cargo, then build from source:

```sh
git clone https://github.com/miyu4u/git-many-manager.git
cd git-many-manager
cargo build --release
./dist/release/git-many-manager --version
```

To run `git-many-manager` by name, add the `dist/release` directory to `PATH` or copy the binary to a directory already on `PATH`. Make `git` available to the account that runs the daemon. Install `curl` if you use Discord notifications. Put the conflict-resolution agent on `PATH` or pass its absolute path with `--agent-bin` when registering a working tree.

Set an upstream branch for the working tree you want to register. Configure the daemon account's Git commit identity and non-interactive authentication for the remote.

Replace `/path/to/work-tree` with the actual working tree path:

```sh
git-many-manager add /path/to/work-tree --interval 300
git-many-manager status --json
git-many-manager sync /path/to/work-tree
git-many-manager daemon
```

`daemon` runs in the foreground. To start it automatically at login or boot, see the [macOS LaunchAgent](contrib/launchd/org.example.git-many-manager.plist.example) ([operation and restart checks](docs/launchd.md)), [systemd](contrib/systemd/git-many-manager.service), and [OpenRC](contrib/openrc/git-many-manager) examples.

## Configuration

The default state directory is `~/.local/state/git-many-manager`. To override it, use `--state-dir DIR` and specify the same directory for both the CLI and the daemon. The account that runs the daemon must own the directory. The recommended permissions are `0700`.

Put runtime settings in `config.json` in the state directory. If the file or any field is omitted, the corresponding defaults apply. Restart the daemon after changing the file.

| Configuration key | Default | Description |
| --- | --- | --- |
| `schema_version` | `1` | Configuration format version. Set this to the integer `1` in new files. |
| `log.path` | `operations.jsonl` | Log path ending in `.jsonl`. Relative paths are resolved from the state directory. |
| `log.max_bytes` | `10485760` | Rotate the log if adding the next record would exceed this size in bytes. |
| `log.keep_files` | `5` | Number of rotated log files to keep. Set to `0` to keep none. |
| `scheduler.initial_spread_secs` | `300` | Spread first runs over a window bounded by the smaller of this value and the repository's sync interval. Set to `0` to make first runs eligible immediately. |
| `scheduler.jitter_enabled` | `true` | Add a random delay to regular syncs and retries. |
| `scheduler.jitter_max_secs` | `30` | Maximum random delay, in seconds. |
| `scheduler.backoff_initial_secs` | `30` | Initial backoff after a scheduled sync fails, in seconds. |
| `scheduler.backoff_max_secs` | `900` | Maximum backoff in seconds. Backoff doubles after consecutive failures up to this limit. |
| `fetch.min_interval_ms` | `4000` | Minimum time between the starts of network fetches to the same host, in milliseconds. Set to `0` to disable the interval limit. |
| `fetch.max_concurrent` | `2` | Maximum number of concurrent fetches to the same host. Accepts values from `1` to `8`. |

### Optional Hermes commit messages

Add `commit_message` to generate messages for new snapshot, merge, and reconciliation commits:

```json
{
  "commit_message": {
    "harness": "hermes",
    "provider": "openai-codex",
    "model": "your-model-id:low",
    "python": "/opt/hermes/venv/bin/python",
    "hermes_install": "/opt/hermes",
    "hermes_home": "/var/lib/git-many-manager/hermes-message",
    "timeout_secs": 20,
    "public_paths": {"1": ["docs/guide.md"]}
  }
}
```

Use a Hermes installation with its Python dependencies ready and a dedicated Hermes data directory with provider credentials. Replace `your-model-id` with an ID available to your provider account. The `:low` suffix sets the reasoning effort. Omit the `:effort` suffix to use the provider default. The optional timeout is 1–120 seconds and defaults to 20. `public_paths` uses exact worktree paths relative to the registered root, keyed by the numeric registration ID. For attached submodules, include the submodule prefix. By default the provider receives only change kinds, counts, and line statistics. Configured paths must meet the path format and name filters. The request carries up to 16 paths and 8 KiB in total.

The Hermes driver uses the installation's auxiliary text client. It builds the request from the change summary and the configured paths. Git Many Manager uses built-in commit messages when the setting is omitted or generation fails. The operation log records the fallback reason. Generation runs only when Git Many Manager prepares a new commit for one of the operations above.

### Default configuration

This `config.json` example shows the defaults:

```json
{
  "schema_version": 1,
  "log": {
    "path": "operations.jsonl",
    "max_bytes": 10485760,
    "keep_files": 5
  },
  "scheduler": {
    "initial_spread_secs": 300,
    "jitter_enabled": true,
    "jitter_max_secs": 30,
    "backoff_initial_secs": 30,
    "backoff_max_secs": 900
  },
  "fetch": {
    "min_interval_ms": 4000,
    "max_concurrent": 2
  }
}
```

Set the repository interval with `add --interval SECONDS`. Set `--agent hermes` or `--agent omp` to select the conflict resolver. Registration settings are stored in `registry.json`.

For Discord notifications, add `DISCORD_WEBHOOK_URL=YOUR_WEBHOOK_URL` to `.env` in the state directory and set the file permissions to `0600`. To use different channels for different repositories, select the variable name with `add --webhook-env NAME`. A variable set in the process environment takes precedence over one with the same name in `.env`.

## Operations Guides

- [Upstream tracking refs](docs/tracking-refs.md): refspec mapping and ref updates after fetch and push. If a `pre-push` hook distinguishes remotes, use its second argument, the push URL. Git Many Manager supplies a temporary name as the first argument.
- [Daemon shutdown and restart](docs/shutdown.ko.md): `SIGINT` and `SIGTERM` stop new work and give running workers a shared 30-second grace period.

## Removal and Limitations

### Unregistering and Uninstalling

- Run `git-many-manager remove PATH` to unregister a repository. This leaves the working tree and any commits already created or pushed intact. If you used `--state-dir` when registering the repository, use the same directory when unregistering it.
- To uninstall, stop the foreground daemon with `Ctrl-C` or stop the installed service and disable automatic startup. Then delete the installed binary. Delete the state directory if you no longer need the registration data or logs.

### Operational Limitations

- macOS is the primary target. Linux service examples are also provided.
- Automatic commits are unsigned. They use `git add -A` to include non-ignored new files and modifications or deletions of tracked files. Before registering a working tree, check compatibility with any signing requirements and review tracked files and ignore rules.
- Conflict resolution sends the conflicting text to the configured agent. Commit-message generation uses the separate change summary described above.
- Submodule publishing uses a local branch with an upstream. Automatic processing covers registered topology, up to 32 levels of recursion, 1,024 submodules, and 256 unpublished commits per repository that contains submodules.
- Network fetch limits apply to CLI and daemon processes sharing the same state directory. There is no aggregate fetch limit across devices.

## License

[MIT License](LICENSE)
