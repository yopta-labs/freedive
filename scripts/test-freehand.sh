#!/bin/sh
set -eu

root=$(CDPATH='' cd "$(dirname "$0")/.." && pwd -P)
cd "$root"
FREEHAND_BIN=${FREEHAND_BIN:-$(command -v freehand || true)}
[ -x "$FREEHAND_BIN" ] || { echo 'Укажите путь к CLI Freehand 0.0.5 через FREEHAND_BIN.' >&2; exit 1; }
export FREEHAND_BIN
export FREEDIVE_BRIDGE_STEPS=${FREEDIVE_BRIDGE_STEPS:-51}
export FREEDIVE_BRIDGE_POST_ACTION=${FREEDIVE_BRIDGE_POST_ACTION:-automatic}
for mode in split inline; do
    FREEDIVE_BRIDGE_MODE=$mode cargo test --release --locked --test freehand_bridge -- --nocapture
done
