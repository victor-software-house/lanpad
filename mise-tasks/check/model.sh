#!/usr/bin/env bash
#MISE description="Check the focus model with TLC"
#MISE tags=["check"]
set -euo pipefail
jar="$(mise where http:tla2tools)/tla2tools.jar"
meta="$(mktemp -d)"
trap 'rm -rf "$meta"' EXIT
cd model
for cfg in Keys Contacts; do
  java -XX:+UseParallelGC -cp "$jar" tlc2.TLC -workers auto -metadir "$meta/$cfg" -config "$cfg.cfg" Focus.tla
done
