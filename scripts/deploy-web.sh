#!/bin/sh
# Build and deploy the site to Vercel from this machine. Vercel's build machines have no Rust
# toolchain and no game assets, so everything is built here and uploaded prebuilt.
# Needs: the Vercel CLI (`pnpm add -g vercel`), `vercel login`, and the project linked once with
# `cd web && vercel link`. Set DATSTRIKE_SERVERS in the Vercel project (see docs/DEVELOPMENT.md "Deployment").
# Usage: scripts/deploy-web.sh [--prod]
set -eu
cd "$(dirname "$0")/.."
for f in assets/baked/de_dust2.pak assets/baked/fy_snow.pak assets/baked/de_dust2_snow.pak assets/baked/de_dust2_crancy.pak assets/baked/de_dust2_magyar.pak assets/baked/de_dust2_press.pak assets/baked/common.pak; do
  [ -f "$f" ] || { echo "missing $f: bake the assets first (docs/DEVELOPMENT.md)" >&2; exit 1; }
done
scripts/build-wasm.sh
cd web
vercel build ${1:-}
vercel deploy --prebuilt ${1:-}
