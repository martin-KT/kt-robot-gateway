#!/usr/bin/env bash
set -euo pipefail
mkdir -p /checkout/work /Projects/tmp/compile /Projects/tmp/cache/cargo
export TMPDIR=/Projects/tmp/compile PYTHONPYCACHEPREFIX=/Projects/tmp/compile/pycache
export CARGO_HOME=/Projects/tmp/cache/cargo CARGO_TARGET_DIR=/Projects/tmp/compile/cargo-target
chmod 0755 /usr/local/bin/ktm
# One immutable catalogue is admitted by the canonical lifecycle materializer.
test -f /dependency-catalog/dependencies.json
python3 -B scripts/verify-repository.py
rustc --version > work/rust-version.txt
ktm --version > work/ktm-version.txt
ktm validate --contract-info --json > work/contract-info.json
ktm validate --strict package.ktm.json
ktm test --platform linux_20 --dependency-catalog /dependency-catalog/dependencies.json
ktm validate --strict work/pack-input/package.ktm.json
# One Pack invocation seals the complete target list. Native audits remain enabled.
ktm pack --dependency-catalog /dependency-catalog/dependencies.json --verbose --manifest work/pack-input/package.ktm.json --mode runtime --output /checkout/work/process-pack
python3 -B scripts/check-matrix-pack.py
