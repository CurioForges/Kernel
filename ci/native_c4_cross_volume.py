"""Run the C4 native cross-volume fixture without modifying any existing mount."""
import argparse
import contextlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile

CASE = "objects::native_cross_volume_put_refuses_without_publishing_or_replacing"


@contextlib.contextmanager
def mac_volume():
    with tempfile.TemporaryDirectory(prefix="atelier-c4-volume-") as directory:
        base = Path(directory)
        image = base / "fixture.dmg"
        mount = base / "volume"
        mount.mkdir()
        subprocess.run(["hdiutil", "create", "-size", "32m", "-fs", "HFS+",
                        "-format", "UDRW", "-volname", "AtelierC4Test", image],
                       check=True, timeout=40)
        subprocess.run(["hdiutil", "attach", "-nobrowse", "-mountpoint", mount, image],
                       check=True, timeout=40)
        try:
            yield mount
        finally:
            subprocess.run(["hdiutil", "detach", mount], check=True, timeout=40)


@contextlib.contextmanager
def second_volume(explicit):
    if explicit:
        yield explicit.resolve(strict=True)
        return
    if sys.platform == "darwin":
        with mac_volume() as mount:
            yield mount
        return
    if os.name == "nt":
        first = Path(tempfile.gettempdir()).resolve()
        # Use a writable, existing volume. A different drive letter alone
        # does not prove native identity; the Rust fixture requires EXDEV.
        for letter in "DEFGHIJKLMNOPQRSTUVWXYZC":
            candidate = Path(f"{letter}:\\")
            if candidate.drive.casefold() == first.drive.casefold() or not candidate.is_dir():
                continue
            try:
                directory = tempfile.TemporaryDirectory(prefix="atelier-c4-volume-", dir=candidate)
            except OSError:
                continue
            with directory:
                yield Path(directory)
                return
        raise OSError("Cross-volume test needs a second writable Windows volume")
    yield Path("/dev/shm").resolve(strict=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--second-volume", type=Path)
    opts = parser.parse_args()
    with second_volume(opts.second_volume) as volume:
        env = dict(os.environ, ATELIER_C4_SECOND_VOLUME=str(volume))
        subprocess.run(["cargo", "test", "--locked", "--test", "c4", "--",
                        "--exact", CASE, "--ignored"], env=env, check=True, timeout=180)


if __name__ == "__main__":
    main()
