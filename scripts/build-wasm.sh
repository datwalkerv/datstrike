#!/bin/sh
# Build the Rust client to WebAssembly and generate JS bindings into web/src/wasm.
# Usage: scripts/build-wasm.sh [--dev]
# Release builds are optimized with wasm-opt (binaryen) when it is installed.
set -eu
cd "$(dirname "$0")/.."
profile=release; flag=--release
[ "${1:-}" = "--dev" ] && profile=debug && flag=
cargo build -p client --target wasm32-unknown-unknown $flag
wasm-bindgen --target web --out-dir web/src/wasm "target/wasm32-unknown-unknown/$profile/client.wasm"
out=web/src/wasm/client_bg.wasm
if [ "$profile" = release ]; then
  if command -v wasm-opt >/dev/null; then
    wasm-opt -O3 --enable-bulk-memory --enable-nontrapping-float-to-int --enable-sign-ext --enable-mutable-globals "$out" -o "$out"
  else
    echo "warning: wasm-opt not found (brew install binaryen); the wasm is about 27% larger" >&2
  fi
fi
ls -l "$out"
