"""Run the PID/PGID recycling contract in its own Linux PID and mount namespaces."""

import json
import os
import subprocess
from pathlib import Path

CASE = ("supervisor::linux_guard::native_pid_reuse_tests"
        "::released_domain_guard_cannot_signal_a_reused_process_group")


def main():
    namespace = os.readlink("/proc/self/ns/pid")
    build = subprocess.run(
        ["cargo", "test", "--locked", "--lib", "--no-run", "--message-format=json"],
        text=True, stdout=subprocess.PIPE, check=True, timeout=180)
    executables = [row["executable"] for line in build.stdout.splitlines()
                   if (row := json.loads(line)).get("reason") == "compiler-artifact"
                   and row["profile"]["test"] and row.get("executable")]
    if len(executables) != 1:
        raise RuntimeError(f"expected one kernel libtest executable, got {executables}")
    privilege = [] if os.geteuid() == 0 else ["sudo", "-n"]
    return subprocess.run(
        [*privilege, "unshare", "--pid", "--fork", "--kill-child", "--mount-proc",
         "env", "ATELIER_TEST_PARENT_PID_NAMESPACE=" + namespace,
         str(Path(executables[0]).resolve()), "--ignored", "--exact", CASE, "--test-threads=1", "--show-output"],
        timeout=25).returncode


if __name__ == "__main__":
    raise SystemExit(main())
