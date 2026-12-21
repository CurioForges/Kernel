"""Build and boot the diskless Linux x64 time-contract fixture (no host clock or suspend)."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import socket
import threading
import time
import subprocess
import tempfile


def install_with_libraries(source, target, root):
    def install(src, dst):
        path = root / dst.lstrip("/")
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(src, path)

    install(source, target)
    output = subprocess.run(["ldd", source], capture_output=True, text=True)
    if output.returncode:
        if not re.search(r"not a dynamic executable|statically linked", output.stdout + output.stderr):
            raise RuntimeError(output.stderr or output.stdout)
        return
    if "not found" in output.stdout:
        raise RuntimeError(output.stdout)
    for library in re.findall(r"(?:=>\s*)?(\/[^\s]+)\s+\(0x", output.stdout):
        install(library, library)


def wake_guest(path, events):
    # Wake only this disposable VM, and only after QEMU reports guest S3.
    try:
        deadline = time.monotonic() + 12
        with socket.socket(socket.AF_UNIX) as channel:
            channel.settimeout(30)
            while True:
                try:
                    channel.connect(str(path))
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(.05)
            with channel.makefile("r", encoding="utf-8") as messages:
                json.loads(messages.readline())["QMP"]
                channel.sendall(b'{"execute":"qmp_capabilities"}\n')
                for line in messages:
                    event = json.loads(line)
                    if event.get("event") == "SUSPEND":
                        events.append("SUSPEND")
                        time.sleep(5)
                        channel.sendall(b'{"execute":"system_wakeup"}\n')
                    elif event.get("event") == "WAKEUP":
                        events.append("WAKEUP")
                        return
                    elif "error" in event:
                        raise RuntimeError(event["error"])
    except (KeyError, OSError, ValueError, RuntimeError) as exc:
        events.append(f"QMP error: {exc}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--kernel", required=True, type=Path, help="x86_64 Linux guest kernel with ACPI, S3 and serial console built in")
    parser.add_argument("--accel", choices=["tcg", "kvm"], default="tcg")
    args = parser.parse_args()
    if not args.kernel.is_file() or os.uname().machine != "x86_64":
        parser.error("requires a readable x86_64 Linux kernel and Linux x86_64 build host")
    build = subprocess.run(["cargo", "test", "--locked", "--lib", "--no-run", "--message-format=json"],
                           stdout=subprocess.PIPE, text=True, check=True, timeout=180)
    binaries = [row["executable"] for line in build.stdout.splitlines()
                if (row := json.loads(line)).get("reason") == "compiler-artifact"
                and row["profile"]["test"] and row.get("executable")]
    if len(binaries) != 1:
        raise RuntimeError(f"expected one native kernel libtest binary, got {binaries}")

    with tempfile.TemporaryDirectory(prefix="atelier-ci52-time-") as temporary:
        root = Path(temporary) / "root"
        root.mkdir()
        for directory in ("proc", "sys", "dev", "tmp"):
            (root / directory).mkdir()
        busybox = shutil.which("busybox")
        if not busybox:
            raise RuntimeError("required fixture dependency missing: busybox")
        install_with_libraries(busybox, "/bin/busybox", root)
        install_with_libraries(binaries[0], "/kernel-tests", root)
        (root / ".atelier-ci52-disposable-initramfs").touch()
        (root / "init").write_text("""#!/bin/busybox sh
/bin/busybox mount -t proc proc /proc || exit 1
/bin/busybox mount -t sysfs sysfs /sys || exit 1
/bin/busybox mount -t devtmpfs devtmpfs /dev || exit 1
export PATH=/bin
/kernel-tests --ignored --test-threads=1 --nocapture disposable_guest_
result=$?
echo "ATELIER_GUEST_TEST_EXIT=$result"
/bin/busybox poweroff -f
""", encoding="ascii")
        (root / "init").chmod(0o755)
        archive = Path(temporary) / "initramfs.cpio"
        names = b"\0".join(os.fsencode(path.relative_to(root)) for path in sorted(root.rglob("*"))) + b"\0"
        with archive.open("wb") as output:
            subprocess.run(["cpio", "--null", "-o", "-H", "newc"], input=names,
                           cwd=root, stdout=output, check=True, timeout=20)
        # No disk, network, shared filesystems, monitor, or host device passthrough.
        qmp = Path(temporary) / "vm.qmp"
        events = []
        witness = threading.Thread(target=wake_guest, args=(qmp, events), daemon=True)
        witness.start()
        serial = Path(temporary) / "guest-serial.log"
        with serial.open("wb") as stream, subprocess.Popen(
            ["qemu-system-x86_64", "-machine", f"q35,accel={args.accel}", "-m", "384", "-smp", "2",
             "-display", "none", "-serial", "stdio", "-monitor", "none", "-nic", "none",
             "-qmp", f"unix:{qmp},server=on,wait=off",
             "-no-reboot", "-kernel", str(args.kernel.resolve()), "-initrd", str(archive),
             "-append", "console=ttyS0 rdinit=/init quiet panic=-1 atelier_ci52_time_guest=1"],
            stdin=subprocess.DEVNULL, stdout=stream, stderr=subprocess.STDOUT) as proc:
            deadline = time.monotonic() + 80
            output = ""
            terminal = False
            try:
                while True:
                    output = serial.read_text(encoding="utf-8", errors="replace")
                    terminal = re.search(r"^ATELIER_GUEST_TEST_EXIT=[0-9]+$", output, re.MULTILINE) is not None
                    if terminal or proc.poll() is not None or time.monotonic() >= deadline:
                        break
                    time.sleep(.1)
            finally:
                # Some minimal guests halt without an ACPI power-off after S3.
                # Tear down only the QEMU process this fixture spawned.
                if proc.poll() is None:
                    proc.terminate()
                    try:
                        proc.wait(timeout=5)
                    except subprocess.TimeoutExpired:
                        proc.kill()
                        proc.wait(timeout=5)
        print(output, end="")
        witness.join(timeout=2)
        print("QEMU power events:", events)
        return int(not terminal or events != ["SUSPEND", "WAKEUP"] or not re.search(r"^ATELIER_GUEST_TEST_EXIT=0$", output, re.MULTILINE)
                   or "A02 guest shift_s=-3600 " not in output
                   or "A02 guest shift_s=3600 " not in output
                   or "A03 guest suspend_ms=" not in output
                   or "2 passed; 0 failed" not in output)


if __name__ == "__main__":
    raise SystemExit(main())
