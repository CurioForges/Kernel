"""Install the production Python SDK wheel in a clean, offline native venv."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]


def main():
    with (ROOT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    env = {key: value for key, value in os.environ.items()
           if not key.upper().startswith(("PYTHON", "PIP_"))}
    env["PIP_CONFIG_FILE"] = os.devnull
    with tempfile.TemporaryDirectory(prefix="atelier-wheel-") as directory:
        work = Path(directory)
        venv = work / "consumer"

        def run(*command, timeout=40):
            subprocess.run(command, cwd=work, env=env, timeout=timeout, check=True)

        run(sys.executable, "-I", ROOT / "sdk/python/build_wheel.py", work)
        wheel = work / f"atelier_sdk-{version}-py3-none-any.whl"
        run(sys.executable, "-I", "-m", "venv", venv)
        python = venv / ("Scripts/python.exe" if os.name == "nt" else "bin/python")
        run(python, "-I", "-c", "from importlib.util import find_spec; assert find_spec('atelier_sdk') is None")
        run(python, "-I", "-m", "pip", "--disable-pip-version-check", "install",
            "--no-index", "--no-deps", "--no-cache-dir", wheel)
        run(python, "-I", "-c", """
from importlib import metadata
from pathlib import Path
import json
import sys
import zipfile
import atelier_sdk

venv, wheel, version = sys.argv[1:]
assert Path(sys.prefix).resolve() == Path(venv).resolve()
dist = metadata.distribution('atelier-sdk')
installed = Path(dist.locate_file('')).resolve()
assert installed.is_relative_to(Path(venv).resolve()), installed
assert Path(atelier_sdk.__file__).resolve() == installed / 'atelier_sdk/__init__.py'
assert dist.metadata['Name'] == 'atelier-sdk'
assert dist.version == atelier_sdk.__version__ == version
assert callable(atelier_sdk.AtelierDomain)
with zipfile.ZipFile(wheel) as archive:
    modules = [name for name in archive.namelist() if name.startswith('atelier_sdk/') and name.endswith('.py')]
    assert 'atelier_sdk/__init__.py' in modules
    for name in modules:
        assert (installed / name).read_bytes() == archive.read(name), name
print(json.dumps({'version': version, 'venv_import': True, 'modules_verified': len(modules)}))
""", venv, wheel, version)
        print(json.dumps({"wheel": wheel.name, "sha256": hashlib.sha256(wheel.read_bytes()).hexdigest()}))


if __name__ == "__main__":
    main()
