#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --locked --release
platform=$(python3 -c 'import platform,sys
system = {"linux":"linux", "darwin":"darwin", "win32":"windows"}[sys.platform]
arch = {"x86_64":"x86_64","amd64":"x86_64","arm64":"aarch64","aarch64":"aarch64"}[platform.machine().lower()]
print(system+"-"+("arm64" if system=="darwin" and arch=="aarch64" else arch))')
python3 ci/github_distribution.py bundle "$platform"
binary=atelier-kernel
if [[ "$platform" == windows-* ]]; then binary=atelier-kernel.exe; fi
python3 scripts/smoke_runtime.py "dist/kernel-runtime-$platform/$binary"
