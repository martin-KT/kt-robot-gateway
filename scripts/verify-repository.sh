#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

python3 scripts/verify-source-provenance.py
python3 scripts/verify-package.py --source-only

legacy_identity='video_gateway''_glob'
if git grep -n -F "$legacy_identity" -- . \
  ':(exclude)MIGRATION.md' \
  ':(exclude)SOURCE_PROVENANCE.md' \
  ':(exclude)provenance/source-copy-manifest.json'; then
  echo "legacy package identity remains outside migration/provenance records" >&2
  exit 1
fi

private_pattern='(/''home/|/''Users/|/''agent-root/|@''womble|@''chimera|BEGIN (RSA |OPENSSH |EC )?PRIVATE KEY|AKIA[0-9A-Z]{16})'
if git grep -n -E "$private_pattern" -- .; then
  echo "private path, host, or credential-like content detected" >&2
  exit 1
fi

if find vendor -name .git -o -name target -o -name dist | grep -q .; then
  echo "nested Git metadata or generated output found in vendored sources" >&2
  exit 1
fi

for forbidden in target dist work _pack; do
  if git ls-files --error-unmatch "$forbidden" >/dev/null 2>&1 || git ls-files "$forbidden/**" | grep -q .; then
    echo "generated output is tracked under $forbidden" >&2
    exit 1
  fi
done

while IFS= read -r -d '' path; do
  kind="$(file -b "$path")"
  case "$kind" in
    *ELF*|*executable*PE32*|*shared\ object*)
      echo "tracked binary payload: $path ($kind)" >&2
      exit 1
      ;;
  esac
done < <(git ls-files -z)

python3 -m json.tool package.ktm.json >/dev/null
python3 -m json.tool node.ktm.json >/dev/null
for template in runtime.template.json runtime.live.template.json runtime.playback.template.json; do
  sed "s/\${PORT}/8080/g" "$template" | python3 -m json.tool >/dev/null
done

printf 'repository_policy=PASS\n'
