#!/usr/bin/env bash
set -euo pipefail
exec python3 -B scripts/ci-delivery.py ecosystem-qualification
