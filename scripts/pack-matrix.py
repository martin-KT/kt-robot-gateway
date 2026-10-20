#!/usr/bin/env python3
"""Project verified native builds into a single immutable multi-target process Pack."""
import argparse,hashlib,json,pathlib,shutil,subprocess,tomllib
p=argparse.ArgumentParser();p.add_argument('--builds',required=True,type=pathlib.Path);p.add_argument('--output',required=True,type=pathlib.Path);a=p.parse_args()
root=pathlib.Path(__file__).resolve().parent.parent;targets=json.loads((root/'scripts/targets.json').read_text());name=tomllib.loads((root/'Cargo.toml').read_text())['package']['name']
doc=json.loads((root/'package.ktm.json').read_text());doc['distribution']={'components':[{'id':'common','default':True,'required':True,'requires':[]}]}
assert not a.output.exists(),'refusing to overwrite Pack input';receipts={};revisions=set();selections=[]
for target in targets:
 b=a.builds/target;r=json.loads((b/'receipt.json').read_text());assert r['exitCode']==0 and r['target']==target
 for path,digest in r['files'].items():assert hashlib.sha256((b/path).read_bytes()).hexdigest()==digest,(target,path)
 for path,digest in r['sourceFiles'].items():assert hashlib.sha256((root/path).read_bytes()).hexdigest()==digest,('source changed since compilation',path)
 revisions.add(r['sourceRevision']);selections.append(r['inputs']);receipts[target]=r
assert len(revisions)==1 and all(x==selections[0] for x in selections),'mixed source or dependencies'
a.output.mkdir(parents=True);artifacts=[];lists={}
for target,cfg in targets.items():
 payload=a.output/'payload'/target;payload.mkdir(parents=True)
 shutil.copytree(a.builds/target/'bin',payload/'bin')
 for path in ['runtime.json','README.md','MIGRATION.md','PLATFORMS.md','Cargo.lock']:
  shutil.copy2(root/path,payload/path)
 env=next(e for e in doc['runEnvironments'] if e['name']==target)
 binary=name+('.exe' if cfg['environment']['os']=='windows' else '')
 env['recipes']=[{'action':'run','command':{'program':'bin/'+binary,'args':['--package','${KTM_PACKAGE_MANIFEST}','--runtime','${KTM_RUNTIME_DOCUMENT}']}}]
 lists[target]={'include':['bin','runtime.json','README.md','MIGRATION.md','PLATFORMS.md','Cargo.lock']}
 artifacts.append({'component':'common','environment':target,'sourceRoot':'payload/'+target,'lists':[target]})
# Strict source validation checks entrypoint existence before artifact projection.
# Use actual qualified binaries here; these root copies are NOT selected by any
# artifact policy. Every released binary comes from payload/<target>/bin and is
# compared to that target's build receipt after native auditing.
(a.output/'bin').mkdir()
for target in ('linux_20','windows'):
 for binary in (a.builds/target/'bin').iterdir():shutil.copy2(binary,a.output/'bin'/binary.name)
shutil.copy2(root/'README.md',a.output/'README.md')
(a.output/'package.ktm.json').write_text(json.dumps(doc,indent=2)+'\n')
(a.output/'ktm-pack.json').write_text(json.dumps({'schemaVersion':'ktm.pack.v3','minimumKTMVersion':'1.2.20','defaultMode':'runtime','lists':lists,'modes':{'runtime':{'artifacts':artifacts}},'assertions':{'required':['runtime.json','README.md'],'forbidden':['**/*.crate','target/**','**/.git/**']}},indent=2)+'\n')
(a.output/'matrix-receipt.json').write_text(json.dumps(receipts,indent=2)+'\n')
print(a.output/'package.ktm.json')
