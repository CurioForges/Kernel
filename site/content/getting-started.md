# Start with Atelier Kernel v0.0.7

Download the runtime for your platform from the [v0.0.7 release](https://github.com/CurioForges/Kernel/releases/tag/v0.0.7). The release ships Windows x86-64, Linux x86-64 and ARM64, and macOS ARM64. Match the archive with its corresponding checksum before extracting. The steps below use a Python 3 virtual environment and the separately listed Python wheel; save the wheel in the extracted runtime directory.

## Windows PowerShell

```powershell
Get-FileHash .\Atelier-Kernel-runtime-windows-x86_64-v0.0.7.zip -Algorithm SHA256
# Compare with the release checksum, then extract and enter the runtime directory.
python -m venv .venv
$env:PATH = "$PWD\.venv\Scripts;$env:PATH"
python -m pip install .\atelier_sdk-0.0.7-py3-none-any.whl
$kernel = (Resolve-Path .\atelier-kernel.exe).Path
& $kernel --version
& $kernel --init .\demo
Push-Location .\demo
& $kernel --check .\kernel_boot.json
& $kernel --config .\kernel_boot.json --smoke-test
Pop-Location
```

## Linux and macOS

```sh
# Compare the downloaded archive's SHA-256 with the release checksum.
shasum -a 256 Atelier-Kernel-runtime-*.tar.gz
# Extract and enter the runtime directory.
python3 -m venv .venv
. .venv/bin/activate
python -m pip install ./atelier_sdk-0.0.7-py3-none-any.whl
./atelier-kernel --version
./atelier-kernel --init ./demo
(cd demo && ../atelier-kernel --check kernel_boot.json &&
  ../atelier-kernel --config kernel_boot.json --smoke-test)
```

The smoke test boots the generated Python domain, issues a real request and checks the receipt. Run the configuration without `--smoke-test` to keep it up. If the Python executable cannot import the SDK, check that the virtual environment is first on PATH and that the kernel is started from the generated directory.

Next: [build your first domain](../domains/) or [try two handlers across domains](../examples/).
