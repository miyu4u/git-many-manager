#!/usr/bin/env python3
"""Verify isolated LaunchAgent restarts, shutdown, and state in a GUI login domain."""
import argparse
import os
import plistlib
import re
import signal
import subprocess
import tempfile
import time
import uuid
from pathlib import Path


def run(*args, check=True):
    return subprocess.run(args, text=True, capture_output=True, check=check, timeout=60)


def wait_for(probe, timeout=75):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        result = probe()
        if result:
            return result
        time.sleep(0.25)
    raise AssertionError("Timed out waiting for the expected state")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="path to the git-many-manager binary under test")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    domain = f"gui/{os.getuid()}"
    run("launchctl", "print", domain)
    template = Path(__file__).with_name("org.example.git-many-manager.plist.example")
    run("plutil", "-lint", str(template))
    definition = plistlib.loads(template.read_bytes())
    assert definition["KeepAlive"] == {"SuccessfulExit": False}
    assert definition["ThrottleInterval"] == 30
    assert definition["ExitTimeOut"] == 45
    label = "org.example.git-many-manager.verify." + uuid.uuid4().hex
    target = f"{domain}/{label}"
    loaded = False
    with tempfile.TemporaryDirectory(prefix="gmm-launchd-") as directory:
        root = Path(directory)
        state = root / "state"
        remote = root / "remote.git"
        checkout = root / "checkout"
        run("git", "init", "--bare", str(remote))
        run("git", "clone", str(remote), str(checkout))
        run("git", "-C", str(checkout), "-c", "user.name=LaunchAgent test", "-c", "user.email=launchd@example.invalid", "commit", "--allow-empty", "-m", "initial")
        run("git", "-C", str(checkout), "push", "-u", "origin", "HEAD")
        run(str(binary), "--state-dir", str(state), "add", str(checkout), "--interval", "3600")
        # Compare status output before and after restart to verify registrations.
        status_before = run(str(binary), "--state-dir", str(state), "status").stdout
        definition.update(Label=label, ProgramArguments=[str(binary), "--state-dir", str(state), "daemon"], StandardOutPath=str(root / "stdout.log"), StandardErrorPath=str(root / "stderr.log"))
        plist = root / "agent.plist"
        plist.write_bytes(plistlib.dumps(definition))

        def info():
            return run("launchctl", "print", target, check=False).stdout

        def pid():
            match = re.search(r"^\s*pid = (\d+)$", info(), re.M)
            return int(match.group(1)) if match else None

        def runs():
            match = re.search(r"^\s*runs = (\d+)$", info(), re.M)
            return int(match.group(1)) if match else 0

        try:
            run("launchctl", "bootstrap", domain, str(plist))
            loaded = True
            first = wait_for(pid)
            time.sleep(1)
            duplicate = run(str(binary), "--state-dir", str(state), "daemon", check=False)
            assert duplicate.returncode != 0 and "already running" in duplicate.stderr + duplicate.stdout
            assert pid() == first
            print("PASS duplicate daemon refused", flush=True)
            before = runs()
            started = time.monotonic()
            os.kill(first, signal.SIGKILL)
            second = wait_for(lambda: (current if (current := pid()) and current != first else None))
            assert runs() > before
            print(f"PASS restart after failure ({time.monotonic() - started:.1f}s)", flush=True)
            # Check launchd throttling across consecutive failures.
            started = time.monotonic()
            os.kill(second, signal.SIGKILL)
            third = wait_for(lambda: (current if (current := pid()) and current != second else None))
            elapsed = time.monotonic() - started
            assert elapsed >= 25, f"restart interval after consecutive failures: {elapsed}"
            print(f"PASS consecutive failure throttling ({elapsed:.1f}s)", flush=True)
            time.sleep(1)
            os.kill(third, signal.SIGTERM)
            wait_for(lambda: pid() is None)
            count = runs()
            time.sleep(33)
            assert pid() is None and runs() == count
            assert "last exit code = 0" in info()
            print("PASS service stayed stopped after clean SIGTERM exit", flush=True)
            run("launchctl", "kickstart", target)
            wait_for(pid)
            assert run(str(binary), "--state-dir", str(state), "status").stdout == status_before
            print("PASS repository registrations preserved", flush=True)
            run("launchctl", "bootout", target)
            loaded = False
            time.sleep(33)
            assert run("launchctl", "print", target, check=False).returncode != 0
            print("PASS service stayed unregistered after bootout", flush=True)
        except BaseException:
            print(info())
            for log in (root / "stdout.log", root / "stderr.log"):
                if log.exists():
                    print(log.read_text())
            raise
        finally:
            if loaded:
                run("launchctl", "bootout", target, check=False)


if __name__ == "__main__":
    main()
