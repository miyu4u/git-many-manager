# Daemon Shutdown and Restart

## Shutdown Behavior

When the scheduler observes `SIGINT` or `SIGTERM`, it stops assigning new repository tasks. All running workers share a 30-second grace period starting at that point. The scheduler and subprocess polling intervals affect how quickly the shutdown request is observed. Each Git or agent invocation and each wait for a fetch slot checks the same deadline. The grace period stays fixed across recursive operations.

The daemon exits with code `0` if all work finishes within the grace period. At the deadline, it sends `SIGKILL` to running Git, agent, and webhook subprocess groups and reaps its direct children. Waits for fetch slots return an error. Workers exit with their recorded recovery state intact, and the daemon reports the timeout with a nonzero exit code. Workers and the daemon close their lock handles as they exit. Check lock ownership separately from the presence of the lock file.

## Service Manager Settings

The systemd example uses `TimeoutStopSec=45s` and `KillMode=mixed`. systemd sends `SIGTERM` to the daemon first. After 45 seconds, it kills any remaining processes in the service cgroup.

The OpenRC example uses `TERM/45/KILL/5` and `rc_cgroup_cleanup=yes`. Enable per-service cgroup support on the host to clean up remaining child processes. OpenRC 0.63 misses the service path on cgroup v2 during cleanup. When `cgroup.kill` is available, the example uses it after stopping the service to kill the remaining processes in that group.

The launchd example sets `ExitTimeOut` to 45 seconds. The time after the 30-second grace period gives workers time to clean up and the service manager time to terminate remaining processes. The service manager issues the final termination signal if a filesystem or kernel call stalls.

## Forced Termination and Automatic Recovery

When `SIGKILL` terminates the daemon, the operating system releases its file locks. The service manager's settings determine how it cleans up remaining service processes. State files and local commits persist across restarts.

The daemon uses the recorded operation on the next sync after a restart. It checks in-progress merges and pushes, then retries conflict resolution or transmission as needed. It records failed webhook deliveries as events and retries them on the next run.

## Verification

- The runtime shutdown tests send `SIGTERM` during a stalled HTTP fetch and while a worker waits for a same-host fetch slot. They check for a nonzero exit within 40 seconds, closed connections, no new work, and lock reacquisition on restart.
- The `agent_shutdown` end-to-end tests cover normal completion of a long-running agent and termination of the agent and its children at the deadline. A separate test sends `SIGKILL` to the daemon while an agent is running, terminates the remaining process group, then runs sync and restarts the daemon again.
- The service configuration tests check that service manager timeouts exceed the shared grace period and that the examples configure cleanup for remaining processes. These tests cover the configuration files. Actual process cleanup during forced termination depends on the service manager at runtime.
