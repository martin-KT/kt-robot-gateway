#!/usr/bin/env python3
"""Resolve public SDK/native inputs once, verify release bindings, and export inert build inputs."""
import argparse,base64,hashlib,json,pathlib,shutil,tarfile,urllib.request,concurrent.futures
P=argparse.ArgumentParser();P.add_argument('--output',type=pathlib.Path,required=True);P.add_argument('--cache',type=pathlib.Path,required=True);a=P.parse_args()
BASE='https://app.kinematictrees.com/api/v2/registry/packages/kinematic-trees/'
def fetch(url):
 with urllib.request.urlopen(url) as r:return r.read()
def sha(b):return hashlib.sha256(b).hexdigest()
def digest(p):
 h=hashlib.sha512()
 with p.open('rb') as f:
  for b in iter(lambda:f.read(1024*1024),b''):h.update(b)
 return 'sha512-'+base64.b64encode(h.digest()).decode()
def write(p,j):p.parent.mkdir(parents=True,exist_ok=True);p.write_text(json.dumps(j,indent=2)+'\n')
assert not a.output.exists() or not any(a.output.iterdir()),'input stage must be fresh'
a.output.mkdir(parents=True,exist_ok=True);a.cache.mkdir(parents=True,exist_ok=True)
selected={};jobs=[]
queue=['libkt','kt-rust-sdk','kt-messages']
source=json.loads((pathlib.Path(__file__).resolve().parents[1]/'package.ktm.json').read_text())
requirements={d['name']:{d['version']} for d in source['dependencies']['packages']}
assert set(requirements)==set(queue),'review the source dependency closure'
for name in queue:
 if name in selected:continue
 latest=json.loads(fetch(BASE+name+'/latest'));version=latest['version'];url=BASE+name+'/'+version
 consumer=fetch(url+'/manifest');release=fetch(url+'/release-manifest');binding=json.loads(fetch(url+'/release-binding'))
 assert binding['consumerManifestDigest']==sha(consumer) and binding['releaseManifestDigest']==sha(release) and binding['releaseVersion']==version
 c=json.loads(consumer);r=json.loads(release)
 if name in requirements:assert version.split('+')[0] in requirements[name], 'dependency version mismatch: '+name
 for dep in c.get('dependencies',{}).get('packages',[]):
  assert dep['owner']=='kinematic-trees','unexpected dependency authority'
  requirements.setdefault(dep['name'],set()).add(dep['version']);queue.append(dep['name'])
 selected[name]={'version':version,'consumerDigest':sha(consumer),'releaseDigest':sha(release),'consumer':c}
 write(a.output/'receipts'/(name+'.json'),selected[name])
 if name=='libkt':assert {e['name'] for e in c['runEnvironments']}==set(json.loads(pathlib.Path(__file__).with_name('targets.json').read_text())),'libkt target list changed: review targets.json'
 for artifact in r['distribution']['packages']:jobs.append((name,version,url,consumer,artifact))
def download(job):
 name,version,url,consumer,x=job;label=name+'/'+x['environment']+'/'+x['component'];prefix=url+'/artifacts/'+x['component']+'/'+x['environment']
 invraw=fetch(prefix+'/inventory');assert sha(invraw)==x['inventory']['sha256'] and x['consumerManifestDigest']==sha(consumer)
 inv=json.loads(invraw);archive=a.cache/(sha(x['integrity'].encode())+'.tar.gz')
 if not archive.is_file() or archive.stat().st_size!=x['size'] or digest(archive)!=x['integrity']:
  d=json.loads(fetch(prefix+'/download'))
  assert d['integrity']==x['integrity'] and d['size']==x['size'] and d['inventorySha256']==sha(invraw) and d['consumerManifestDigest']==sha(consumer)
  partial=archive.with_suffix('.partial')
  with urllib.request.urlopen(d['url']) as src,partial.open('wb') as dst:shutil.copyfileobj(src,dst,1024*1024)
  assert partial.stat().st_size==x['size'] and digest(partial)==x['integrity'];partial.replace(archive)
 # Native build only needs target library exports and Cargo crate archives.
 dest=a.output/'packages'/name/x['environment'];dest.mkdir(parents=True,exist_ok=True)
 exports=next(e for e in selected[name]['consumer']['runEnvironments'] if e['name']==x['environment']).get('runtimeExports',{})
 libdirs=exports.get('libraryPaths',[]);expected={e['path']:e for e in inv['files']};seen=set()
 with tarfile.open(archive) as t:
  members=t.getmembers()
  for m in members:
   n=m.name.removeprefix('./').rstrip('/');p=pathlib.PurePosixPath(n)
   if not n:continue
   assert not p.is_absolute() and '..' not in p.parts and n not in seen;seen.add(n)
   e=expected[n]
   if m.isfile():
    raw=t.extractfile(m).read();assert len(raw)==e['size'] and 'sha256:'+sha(raw)==e['sha256']
    keep=n.endswith('.crate') or (any(n.startswith(d+'/') for d in libdirs) and (not n.endswith('.a') or n.endswith('.dll.a'))) or n=='package.ktm.json'
    if keep:f=dest/n;f.parent.mkdir(parents=True,exist_ok=True);f.write_bytes(raw);f.chmod(m.mode)
   elif m.issym():
    assert e['type']=='symlink' and e['target']==m.linkname
   else:assert m.isdir() and e['type']=='directory'
  assert seen==set(expected),'archive/inventory mismatch'
  for m in members:
   n=m.name.removeprefix('./').rstrip('/')
   if m.issym() and any(n.startswith(d+'/') for d in libdirs):
    f=dest/n;target=pathlib.PurePosixPath(m.linkname);assert not target.is_absolute() and (f.parent/target).resolve().is_relative_to(dest.resolve())
    if not f.exists() and not f.is_symlink():f.parent.mkdir(parents=True,exist_ok=True);f.symlink_to(m.linkname)
 write(a.output/'receipts'/(label.replace('/','__')+'.json'),{'package':name,'version':version,'artifact':x,'archiveSha256':sha(archive.read_bytes()),'inventorySha256':sha(invraw)})
 print('verified '+label,flush=True)
with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:list(pool.map(download,jobs))
crates=a.output/'crates';crates.mkdir(exist_ok=True);patches={}
for file in sorted((a.output/'packages').rglob('*.crate')):
 with tarfile.open(file) as t:
  for m in t.getmembers():
   p=pathlib.PurePosixPath(m.name);assert not p.is_absolute() and '..' not in p.parts and (m.isfile() or m.isdir())
  t.extractall(crates)
 import tomllib
 prefix=file.name[:-6];meta=tomllib.loads((crates/prefix/'Cargo.toml').read_text())['package'];patches[meta['name']]=prefix
write(a.output/'patches.json',patches)
write(a.output/'selection.json',{n:{k:v for k,v in j.items() if k!='consumer'} for n,j in selected.items()})
print('Verified complete matrix inputs',flush=True)
