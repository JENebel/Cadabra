#!/bin/bash
# Release binaries: Linux (static, musl) and Windows, for x86-64-v3 CPUs (AVX2, BMI2: Intel Haswell
# and later, AMD Zen and later; Zen 1 and 2 run pext slowly). Overrides target-cpu=native from
# .cargo/config.toml so the binaries run on any such CPU.
# Needs: rustup targets x86_64-unknown-linux-musl and x86_64-pc-windows-gnu, and mingw-w64 (the
# x86_64-w64-mingw32-gcc linker) for Windows.
# Usage: tools/release.sh   -> release/cadabra_<version>_{linux64,win64}_x86-64-v3[.exe]
set -euo pipefail
cd "$(dirname "$0")/.."
VERSION=$(grep -m1 '^version' engine/Cargo.toml | cut -d'"' -f2)
mkdir -p release
export RUSTFLAGS="-Ctarget-cpu=x86-64-v3 -Ctarget-feature=+crt-static"
for target in x86_64-unknown-linux-musl x86_64-pc-windows-gnu; do
    cargo build --release -p cadabra --target $target
done
cp target/x86_64-unknown-linux-musl/release/cadabra "release/cadabra_${VERSION}_linux64_x86-64-v3"
cp target/x86_64-pc-windows-gnu/release/cadabra.exe "release/cadabra_${VERSION}_win64_x86-64-v3.exe"
ls -l release/
