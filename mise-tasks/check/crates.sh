#!/usr/bin/env bash
#MISE description="Each workspace crate compiles alone and lanpad-protocol has zero dependencies"
#MISE tags=["check"]
set -euo pipefail

cargo check --locked -p lanpad-protocol --all-targets
cargo check --locked -p lanpad-session --all-targets
cargo check --locked -p lanpad --all-targets

deps=$(cargo tree --locked -p lanpad-protocol --edges normal --depth 1 | tail -n +2)
if [ -n "$deps" ]; then
  echo "lanpad-protocol must stay dependency-free, found:" >&2
  echo "$deps" >&2
  exit 1
fi
