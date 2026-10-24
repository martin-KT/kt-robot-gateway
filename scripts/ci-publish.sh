#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
[ "${KTM_PUBLISH_TARGETS:-}" = production ] || { echo 'Production target required' >&2; exit 2; }
workspace="$(dirname "$PWD")"
schema_root="${KTM_SCHEMA_REPO:-$workspace/contract}"
# CI supplies a captured central executable; do not select a package artifact.
: "${KTM_BIN:?job-local central KTM capture required}"
[[ "$KTM_BIN" = /* ]] && [ -f "$KTM_BIN" ] && [ -x "$KTM_BIN" ] && [ ! -L "$KTM_BIN" ] || exit 2
ktm="$KTM_BIN"
python3 -B scripts/publication-inputs.py verify
manifest="$(python3 - <<'PY'
import json,pathlib,re
m=json.loads(pathlib.Path('package.ktm.json').read_text())['metadata']
assert (m['namespace'],m['name'],m['packageType']) == ('kinematic-trees','robot-driver-gateway','process')
assert re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)',m['version'])
p=pathlib.Path('work/process-pack')/m['version']/'package.ktm.json'
assert p.is_file()
print(str(p.relative_to('work')))
PY
)"
# Offline preflight is deliberately incapable of contacting a registry or loading credentials.
if [ "${1:-}" = --verify-only ]; then exit 0; fi
[ "$#" -eq 0 ] || exit 2
: "${TEAMCITY_VERSION:?Production publishing must run in TeamCity}"
export KTM_CREDENTIALS_PATH_PRODUCTION=.ktm-ci-auth/production/default.json
export KTM_CREDENTIALS_PATH="$PWD/$KTM_CREDENTIALS_PATH_PRODUCTION"
[ ! -L .ktm-ci-auth ] && [ ! -L .ktm-ci-auth/production ] && [ ! -L "$KTM_CREDENTIALS_PATH" ] || exit 2
container=''
cleanup() {
  rc=$?
  if [ -n "$container" ]; then docker rm -f "$container" >/dev/null 2>&1 || true; fi
  rm -f "$KTM_CREDENTIALS_PATH"
  python3 - "$rc" <<'PY'
import json,pathlib,sys
pathlib.Path('work/credential-cleanup.json').write_text(json.dumps({'credentialAbsent':not pathlib.Path('.ktm-ci-auth/production/default.json').exists(),'exitCode':int(sys.argv[1])})+'\n')
PY
}
trap cleanup EXIT
trap 'exit 143' TERM
trap 'exit 130' INT
source "${KTM_CI_PROFILE:?CI publication profile helper required}"
ktm_verify_publish_target_health
# Image and pack come from this job's completed qualification; no repack here.
container="$(docker create -w /Projects/publication \
 -e KTM_CREDENTIALS_PATH=/Projects/publication/credential.json -e KTM_MANIFEST="$manifest" \
 "$(cat work/qualification-image.txt)" bash -c '
set -euo pipefail
trap "rm -f /Projects/publication/credential.json" EXIT
chmod 0755 /tmp/ktm
/tmp/ktm publish --owner kinematic-trees --visibility private --timeout 45m --json "$KTM_MANIFEST"
')"
docker cp "$ktm" "$container:/tmp/ktm"
docker cp work/process-pack "$container:/Projects/publication/process-pack"
docker cp "$KTM_CREDENTIALS_PATH" "$container:/Projects/publication/credential.json"
docker start -a "$container" > work/publish.json
python3 - <<'PY'
import json,pathlib,re
r=json.loads(pathlib.Path('work/publish.json').read_text())
assert r.get('visibility')=='private', 'Registry did not confirm private visibility'
v=json.loads(pathlib.Path('package.ktm.json').read_text())['metadata']['version']
assert re.fullmatch(re.escape(v)+r'\+build\.[0-9]+',r['version'])
print('Published assigned version: '+r['version'])
PY

# Registry-backed consumer readback is separate from the committed publication.
# If this fails, retain publish.json and repair acceptance; never republish blindly.
docker rm -f "$container" >/dev/null
container="$(docker create -w /Projects/acceptance \
 -e KTM_CREDENTIALS_PATH=/Projects/acceptance/credential.json \
 "$(cat work/qualification-image.txt)" bash -c '
set -euo pipefail
trap "rm -f /Projects/acceptance/credential.json" EXIT
chmod 0755 /tmp/ktm
python3 /Projects/acceptance/ci-installed-check.py
')"
docker cp "$ktm" "$container:/tmp/ktm"
docker cp "$KTM_CREDENTIALS_PATH" "$container:/Projects/acceptance/credential.json"
docker cp work/publish.json "$container:/Projects/acceptance/publish.json"
docker cp work/qualification.json "$container:/Projects/acceptance/qualification.json"
docker cp scripts/ci-installed-check.py "$container:/Projects/acceptance/ci-installed-check.py"
rc=0
docker start -a "$container" > work/private-install.log 2>&1 || rc=$?
mkdir -p work/readback
docker cp "$container:/Projects/acceptance/results/." work/readback/ || true
test "$rc" -eq 0
