# Git Many Manager

English · [한국어](README.ko.md)

Git Many Manager is a Rust CLI daemon that synchronizes multiple Git working trees with their upstream branches on a per-repository schedule. It commits local changes, integrates upstream changes, and pushes local commits without force-pushing.

## Use Cases

- Keep multiple working trees in sync with their upstream branches at different intervals.
- Capture changes in working trees where automatic commits are allowed, while reviewing conflict-resolution commits before pushing them.
- Sync initialized submodules before updating their parent repositories to reference commits already published upstream.

## Features

- Use `daemon` for scheduled syncs or `sync PATH` for an immediate, one-off sync. Run `status --json` to see registered repositories and pending approvals.
- Commit a snapshot when there are local changes, then fast-forward or merge with upstream. Automatic snapshot and merge commits record `Sync-Time` and `Sync-Trigger`.
- Use `hermes` or `omp` to resolve text conflicts. With `--auto-push false`, conflict-resolution commits wait for `approve PATH` before being pushed. Routine syncs still push normally.
- Process initialized submodules deepest first. Before pushing a parent's gitlink update, verify that the child commit is on the designated remote branch.
- Spread out first runs, add jitter, back off after failures, and limit fetches per host to avoid bursts of requests.
- Record operations in JSONL logs and rotate them by size. Optionally send Discord webhook notifications for sync failures, blocked syncs, pending approvals, and resolved conflicts.

## Installation

Prebuilt binaries are not distributed. Install Rust and Cargo, then build from source:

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
git-many-manager status
git-many-manager daemon
```

`daemon` runs in the foreground. To start it automatically at login or boot, see the [macOS LaunchAgent](contrib/launchd/org.example.git-many-manager.plist.example), [systemd](contrib/systemd/git-many-manager.service), and [OpenRC](contrib/openrc/git-many-manager) examples.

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

Use `add` options to set the sync interval and policies for each repository: `--interval SECONDS` sets the interval, `--agent hermes|omp` selects the conflict-resolution agent, and `--auto-push true|false` controls whether conflict-resolution commits are pushed automatically. Registration settings are stored in `registry.json`.

For Discord notifications, add `DISCORD_WEBHOOK_URL=YOUR_WEBHOOK_URL` to `.env` in the state directory and set the file permissions to `0600`. To use different channels for different repositories, select the variable name with `add --webhook-env NAME`. A variable set in the process environment takes precedence over one with the same name in `.env`.

## Removal and Limitations

### Unregistering and Uninstalling

- Run `git-many-manager remove PATH` to unregister a repository. This leaves the working tree and any commits already created or pushed intact. If you used `--state-dir` when registering the repository, use the same directory when unregistering it.
- To uninstall, stop the foreground daemon with `Ctrl-C` or stop the installed service and disable automatic startup. Then delete the installed binary. Delete the state directory if you no longer need the registration data or logs.

### Operational Limitations

- macOS is the primary target. Linux service examples are also provided.
- Automatic commits are unsigned. They use `git add -A` to include non-ignored new files and modifications or deletions of tracked files. Before registering a working tree, check compatibility with any signing requirements and review tracked files and ignore rules.
- Conflict-resolution agents receive a copy of the conflicting text. Agent file-tool restrictions do not provide an OS sandbox. Use agents you trust and register only working trees whose conflict contents you can share with the agent and model provider.
- Submodules that need write access require a local branch with an upstream. Detached submodules are read-only. Resolve gitlink conflicts and apply `.gitmodules` changes manually. Automatic processing is limited to 32 levels of recursion, 1,024 submodules, and 256 unpublished commits per repository that contains submodules.
- Network fetch limits apply to CLI and daemon processes sharing the same state directory. There is no aggregate fetch limit across devices.

## License

[MIT License](LICENSE)
