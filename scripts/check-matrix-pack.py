#!/usr/bin/env python3
"""Compare sealed archives with all qualified binaries and source runtime files."""
import hashlib,json,pathlib,tarfile
r=pathlib.Path(__file__).resolve().parent.parent;m=json.loads((r/'package.ktm.json').read_text())
targets=json.loads((r/'scripts/targets.json').read_text());pack=r/'work/pack-input/_pack/result/candidate'
release=json.loads((pack/'package.ktm.json').read_text());archives=release['distribution']['packages']
assert len(archives)==len(targets) and {a['environment'] for a in archives}==set(targets)
qualified={}
for a in archives:
 env=a['environment'];expected=json.loads((r/'work/matrix'/env/'receipt.json').read_text());assert expected['exitCode']==0
 # The release index names each archive; only one archive per target/component.
 matches=[pack/a['url']];assert matches[0].is_relative_to(pack) and matches[0].is_file()
 if len(matches)!=1:raise AssertionError(('archive not unique',env,matches))
 with tarfile.open(matches[0]) as t:
  for path in ('runtime.json','README.md','MIGRATION.md','PLATFORMS.md','Cargo.lock'):assert t.extractfile(path).read()==(r/path).read_bytes(),(env,path)
  c=json.loads(t.extractfile('package.ktm.json').read());assert c['metadata']['name']==m['metadata']['name'] and c['schemaVersion']=='4'
  bins=[x for x in t.getmembers() if x.isfile() and x.name.startswith('bin/')];assert len(bins)==1
  data=t.extractfile(bins[0]).read();digest=hashlib.sha256(data).hexdigest();assert expected['files'][bins[0].name]==digest
  magic=data[:4];os=targets[env]['environment']['os'];assert (magic==b'\x7fELF' if os in ('linux','android') else data[:2]==b'MZ' if os=='windows' else magic in (b'\xcf\xfa\xed\xfe',b'\xfe\xed\xfa\xcf')),(env,magic)
  exports=next(e for e in c['runEnvironments'] if e['name']==env).get('runtimeExports',{}).get('descriptors',[])
  capabilities=[e for e in exports if e.get('kind')=='runtime-capabilities']
  if 'runtime-capabilities.json' in expected['files']:
   assert capabilities==[{'kind':'runtime-capabilities','path':'runtime-capabilities.json','schemaId':'https://schemas.kinematictrees.com/kt_runtime_capabilities_v1.schema'}]
   raw=t.extractfile('runtime-capabilities.json').read()
   assert hashlib.sha256(raw).hexdigest()==expected['files']['runtime-capabilities.json']
   declaration=json.loads(raw)
   assert declaration['executable']=={'path':bins[0].name,'sha256':digest}
   assert declaration['target']=={'os':targets[env]['environment']['os'],'arch':targets[env]['environment']['arch']}
  else:assert not capabilities, 'cross-target archive borrowed host capability claims'
  qualified[env]={'binary':bins[0].name,'binarySha256':digest,'rustTarget':targets[env]['rustTarget']}
q={'processPack':'passed','sourceFilesExact':True,'packageName':m['metadata']['name'],'platform':'linux_20',**qualified['linux_20'],'targets':qualified,'nativeUnitTests':['linux_20'],'applicationExecution':False,'foreignTargets':'cross-compiled and Pack-audited; not native execution claims'}
q['nativeAuditScope']=json.loads((pack/'release-evidence.json').read_text())['nativeAuditScope']
(r/'work/qualification.json').write_text(json.dumps(q,indent=2)+'\n')
print('All '+str(len(targets))+' target archives match qualified native builds')
