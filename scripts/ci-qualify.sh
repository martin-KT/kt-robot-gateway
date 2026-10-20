#!/usr/bin/env bash
set -euo pipefail
mkdir -p /checkout/work /Projects/tmp/compile /Projects/tmp/cache/cargo
# Keep downloads and compiler intermediates outside source; never reassign HOME.
export TMPDIR=/Projects/tmp/compile PYTHONPYCACHEPREFIX=/Projects/tmp/compile/pycache
export CARGO_HOME=/Projects/tmp/cache/cargo CARGO_TARGET_DIR=/Projects/tmp/compile/cargo-target
chmod 0755 /usr/local/bin/ktm
python3 -B scripts/verify-repository.py
rustc --version > work/rust-version.txt
ktm --version > work/ktm-version.txt
ktm validate --contract-info --json > work/contract-info.json
ktm validate --strict package.ktm.json
ktm test --platform linux_20
ktm pack --platform linux_20 --mode runtime --output /checkout/work/process-pack
python3 - <<'CHECK'
import json,pathlib,tarfile,hashlib
r=pathlib.Path.cwd();m=json.loads((r/'package.ktm.json').read_text());p=r/'work/process-pack'/m['metadata']['version'];archives=list(p.rglob('*.tar.gz'));assert len(archives)==1
with tarfile.open(archives[0]) as t:
 for path in ('runtime.json','README.md','MIGRATION.md','scripts/run.sh'):
  assert t.extractfile(path).read()==(r/path).read_bytes(),path
 manifest=t.extractfile('package.ktm.json').read();consumer=json.loads(manifest)
 assert consumer['metadata']['name']==m['metadata']['name'] and consumer['metadata']['namespace']=='kinematic-trees'
 assert consumer['schemaVersion']=='4' and consumer['metadata']['packageType']=='process'
 binary=[x for x in t.getmembers() if x.isfile() and x.name.startswith('bin/')];assert len(binary)==1
 data=t.extractfile(binary[0]).read();assert data[:4]==b'\x7fELF'
 (r/'work/archive-consumer').mkdir()
 assert all(not pathlib.PurePosixPath(x.name).is_absolute() and '..' not in pathlib.PurePosixPath(x.name).parts and (x.isfile() or x.isdir()) for x in t.getmembers())
 t.extractall(r/'work/archive-consumer')
 (r/'work/qualification.json').write_text(json.dumps({'processPack':'passed','sourceFilesExact':True,'packageName':m['metadata']['name'],'platform':'linux_20','binary':binary[0].name,'binarySha256':hashlib.sha256(data).hexdigest()})+'\n')
CHECK
ktm validate --strict work/archive-consumer/package.ktm.json
rm -rf work/archive-consumer
