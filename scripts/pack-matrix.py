#!/usr/bin/env python3
"""Project verified native builds into a single immutable multi-target process Pack."""
import argparse,hashlib,json,pathlib,re,shutil,subprocess,tomllib
p=argparse.ArgumentParser();p.add_argument('--build-id',required=True);p.add_argument('--builds',required=True,type=pathlib.Path);p.add_argument('--output',required=True,type=pathlib.Path);p.add_argument('--target',action='append',help='Bounded local qualification; CI defaults to the complete matrix');a=p.parse_args()
root=pathlib.Path(__file__).resolve().parent.parent;targets=json.loads((root/'scripts/targets.json').read_text());name=tomllib.loads((root/'Cargo.toml').read_text())['package']['name']
selected=a.target or list(targets);assert selected and len(set(selected))==len(selected) and set(selected)<=set(targets)
targets={name:targets[name] for name in selected}
doc=json.loads((root/'package.ktm.json').read_text())
assert re.fullmatch(r'[1-9][0-9]*',a.build_id), 'positive publishing build identity required'
doc['metadata']['version']=doc['metadata']['version'].split('+',1)[0]+'+build.'+a.build_id
doc['runEnvironments']=[e for e in doc['runEnvironments'] if e['name'] in targets]
# The artifact is a compiled executable, not Rust source for an SDK adapter.
# Source SDK crates are statically linked; preserve their provenance in the
# matrix receipt without installing a compiler or invoking an adapter at run.
doc['runtime']={'sdk':'native'}
doc['dependencies']['packages']=[d for d in doc['dependencies']['packages'] if d['name']!='kt-rust-sdk']
for dependency in doc['dependencies']['packages']:
 if 'environments' in dependency:dependency['environments']={k:v for k,v in dependency['environments'].items() if k in targets}
doc['distribution']={'components':[{'id':'common','default':True,'required':True,'requires':[]}]}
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
 capability=a.builds/target/'runtime-capabilities.json'
 if capability.exists():
  assert 'runtime-capabilities.json' in receipts[target]['files'] and 'runtime-capability-observation.json' in receipts[target]['files'], 'capability evidence not bound by build receipt'
  observed=json.loads((a.builds/target/'runtime-capability-observation.json').read_text())
  claims=json.loads(capability.read_text())
  assert observed['binarySha256']==claims['executable']['sha256']
  assert claims['transports']==[name for bit,name in [(1,'http'),(2,'kt_lan'),(4,'kt_shm'),(8,'webrtc')] if observed['capabilityBits'] & bit]

  assert claims['executable']=={'path':'bin/'+binary,'sha256':hashlib.sha256((payload/'bin'/binary).read_bytes()).hexdigest()}
  assert claims['target']=={'os':cfg['environment']['os'],'arch':cfg['environment']['arch']}
  shutil.copy2(capability,payload/capability.name)
  env.setdefault('runtimeExports',{}).setdefault('descriptors',[]).append({'kind':'runtime-capabilities','path':capability.name,'schemaId':'https://schemas.kinematictrees.com/kt_runtime_capabilities_v1.schema'})
  lists[target]['include'].append(capability.name)

 artifacts.append({'component':'common','environment':target,'sourceRoot':'payload/'+target,'lists':[target]})
# Strict source validation checks entrypoint existence before artifact projection.
# Use actual qualified binaries here; these root copies are NOT selected by any
# artifact policy. Every released binary comes from payload/<target>/bin and is
# compared to that target's build receipt after native auditing.
(a.output/'bin').mkdir()
for target in targets:
 for binary in (a.builds/target/'bin').iterdir():shutil.copy2(binary,a.output/'bin'/binary.name)
shutil.copy2(root/'README.md',a.output/'README.md')
(a.output/'package.ktm.json').write_text(json.dumps(doc,indent=2)+'\n')
(a.output/'ktm-pack.json').write_text(json.dumps({'schemaVersion':'ktm.pack.v3','minimumKTMVersion':'1.2.20','defaultMode':'runtime','lists':lists,'modes':{'runtime':{'artifacts':artifacts}},'assertions':{'required':['runtime.json','README.md'],'forbidden':['**/*.crate','target/**','**/.git/**']}},indent=2)+'\n')
(a.output/'matrix-receipt.json').write_text(json.dumps(receipts,indent=2)+'\n')
print(a.output/'package.ktm.json')
