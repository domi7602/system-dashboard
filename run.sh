#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"

BIN="./target/release/system-dashboard"
if [[ ! -x "$BIN" ]]; then
    export PATH="$HOME/.cargo/bin:$PATH"
    cargo build --release
fi

exec "$BIN"
