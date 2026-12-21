import importlib.metadata
import json
import os
import sys
import sysconfig
from pathlib import Path

environment, expected, mode, symbol = sys.argv[1:]
configuration = Path(environment, "pyvenv.cfg")
if not configuration.is_file():
    raise SystemExit("Expected a project virtual environment: " + environment)
variables = {"base": environment, "platbase": environment}
paths = (sysconfig.get_paths("venv", vars=variables) if "venv" in sysconfig.get_scheme_names()
         else sysconfig.get_paths(vars=variables))
site_dir = Path(paths["purelib"]).resolve()
if environment != os.path.commonpath([environment, str(site_dir)]):
    raise SystemExit("Python site-packages escapes the selected virtual environment")

result = {"runtime_version": ".".join(map(str, sys.version_info[:3]))}
for dist in importlib.metadata.distributions(path=[str(site_dir)]):
    if dist.metadata["Name"].lower().replace("_", "-") != "atelier-sdk":
        continue
    package = (site_dir / "atelier_sdk").resolve()
    if site_dir != package.parent:
        raise SystemExit("Atelier SDK resolves outside Python site-packages")
    result.update(version=dist.version, location=str(package))
    if dist.version == expected:
        sys.path.insert(0, str(site_dir))
        import atelier_sdk

        describe = getattr(atelier_sdk, "describe", None)
        result["help_available"] = callable(describe)
        if mode == "help" and result["help_available"]:
            try:
                result["description"] = describe(symbol or None)
            except KeyError:
                result["unknown_symbol"] = True
    break
print(json.dumps(result))
