"""Record the actual GNU/Linux release binary's loader and resolved libraries."""
import argparse
import hashlib
import json
import os
import re
import subprocess
from pathlib import Path


def dynamic_requirements(headers, dynamic):
    interpreters = re.findall(r"\[Requesting program interpreter: ([^\]]+)\]", headers)
    needed = re.findall(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", dynamic)
    if len(interpreters) != 1 or not Path(interpreters[0]).is_absolute() or not needed:
        raise ValueError("Expected one absolute ELF interpreter and at least one DT_NEEDED library")
    return interpreters[0], needed


def loaded_paths(output, is_file):
    paths = {}
    for line in output.splitlines():
        name, arrow, target = line.strip().partition(" => ")
        if not arrow:
            # A loader can itself occur in DT_NEEDED and is listed as an
            # absolute path without an arrow, unlike the synthetic vDSO.
            if not name.startswith("/"):
                continue
            target = name
            name = Path(name.rsplit(" (", 1)[0]).name
        match = re.fullmatch(r"(/.+) \(0x[0-9a-fA-F]+\)", target)
        if not match or not is_file(match[1]):
            raise ValueError(f"Native dependency did not resolve to a file: {name} => {target}")
        if name in paths:
            raise ValueError(f"Native loader listed {name} twice")
        paths[name] = match[1]
    return paths


def check(exe):
    exe = exe.resolve(strict=True)
    env = {key: value for key, value in os.environ.items() if not key.startswith("LD_")}
    env["LC_ALL"] = "C"

    def read(*args):
        p = subprocess.run(args, env=env, timeout=10, encoding="utf-8",
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        if p.returncode:
            raise ValueError(f"{args[0]} failed ({p.returncode}): {p.stdout.strip()}")
        return p.stdout

    interpreter, needed = dynamic_requirements(
        read("readelf", "-lW", exe), read("readelf", "-dW", exe))
    if not Path(interpreter).is_file():
        raise ValueError(f"ELF interpreter is absent: {interpreter}")
    # Only inspect the trusted binary produced by this run. The loader's list
    # mode shows actual resolutions without entering its application main.
    paths = loaded_paths(read(interpreter, "--list", exe), lambda path: Path(path).is_file())
    missing = set(needed) - paths.keys()
    if missing:
        raise ValueError(f"Native loader omitted required libraries: {sorted(missing)}")
    with exe.open("rb") as f:
        digest = hashlib.file_digest(f, "sha256").hexdigest()
    print(json.dumps({"binary_sha256": digest, "interpreter": interpreter,
                      "direct": needed, "resolved": paths}, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("exe", type=Path)
    check(parser.parse_args().exe)
