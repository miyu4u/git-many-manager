# Operating the macOS LaunchAgent

Register the service in the signed-in user's GUI domain. Use the same absolute state directory for terminal commands and the LaunchAgent. The daemon lock in that directory prevents duplicate instances.

## Installation

1. Copy the [example plist](../contrib/launchd/org.example.git-many-manager.plist.example) to `~/Library/LaunchAgents/org.example.git-many-manager.plist`. Set absolute paths for the binary and state directory. Check `PATH` and noninteractive Git authentication. Check `SSH_AUTH_SOCK` in the launchd and terminal environments separately.
2. Run these commands in a terminal as the signed-in user:

```sh
plist="$HOME/Library/LaunchAgents/org.example.git-many-manager.plist"
service="gui/$(id -u)/org.example.git-many-manager"
plutil -lint "$plist"
launchctl bootstrap "gui/$(id -u)" "$plist"
launchctl print "$service"
```

## Restart and shutdown

- `RunAtLoad=true` starts the service when it is registered. `KeepAlive.SuccessfulExit=false` restarts it after a nonzero exit or abnormal termination by a signal.
- `ThrottleInterval=30` limits how often launchd starts the service in rapid succession. The actual delay depends on launchd scheduling and system conditions. If configuration errors persist, use `bootout` and then correct the configuration, authentication, or paths.
- On `SIGTERM`, the daemon gives workers up to 30 seconds to stop. `ExitTimeOut=45` sets the launchd stop timeout. A daemon shutdown timeout produces a nonzero exit code and triggers the restart policy.
- To stop the service and unregister it, run `launchctl bootout "$service"`. It remains stopped until the next `bootstrap`. To disable automatic registration at login, move the saved plist out of `~/Library/LaunchAgents/`.
- After a clean `SIGTERM` exit (code 0), the service stays registered and stopped. Run `launchctl kickstart "$service"` to start it again. Check for active synchronization before using `kickstart -k`, which terminates the running process.

## Troubleshooting

Run `launchctl print "$service"` and check `state`, `pid`, `runs`, and `last exit code`. Check the daemon's task logs and run `git-many-manager --state-dir /absolute/path/to/state status` against the same state directory. For stdout and stderr logging, set absolute `StandardOutPath` and `StandardErrorPath` values in your private plist and configure retention for your environment.

`scheduler is already running` means another daemon holds the lock for the same state directory. Identify the terminal daemon or LaunchAgent that holds the lock, stop it, and start the service. Keep the state files across restarts.

## Reproduce R-004-A01

This check requires a signed-in macOS GUI domain and a built binary. Allow about two minutes. Run it from the repository root:

```sh
python3 contrib/launchd/verify.py dist/debug/git-many-manager
```

The script creates a temporary bare Git remote, checkout, and state directory. It registers an isolated service with a UUID-based label and uses the example policy to check plist syntax, duplicate-daemon refusal, restart after `SIGKILL`, throttling across consecutive failures, the stopped state after a clean `SIGTERM` exit, preservation of repository registrations, and continued removal after `bootout`. On exit it unregisters the temporary service and removes the temporary files. Record the GUI domain check and the service verification separately from syntax checks.
