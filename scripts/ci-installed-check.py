"""Fresh authenticated installation; no device access or process launch."""
import hashlib,json,pathlib,subprocess
root=pathlib.Path('/acceptance');out=root/'results';out.mkdir()
receipt=json.loads((root/'publish.json').read_text());expected=json.loads((root/'qualification.json').read_text())
assert receipt['visibility']=='private' and receipt['status']=='published'
assert receipt['name']==expected['packageName'] and receipt['owner']=='kinematic-trees'
ref=receipt['owner']+'/'+receipt['name']+'@'+receipt['version']
for action in ('install','verify'):
 result=subprocess.run(['/tmp/ktm',action,ref,'--environment','linux_20','--non-interactive','--json'],stdout=subprocess.PIPE,stderr=subprocess.PIPE)
 (out/(action+'.json')).write_bytes(result.stdout);(out/(action+'.stderr')).write_bytes(result.stderr)
 if result.returncode:raise SystemExit(action+' failed; see retained readback log')
records=list((pathlib.Path.home()/'.ktrees/v4/packages'/receipt['owner']/receipt['name']/receipt['version']/'linux_20').glob('*/.ktrees-state.json'))
assert len(records)==1,'installed package not unique'
record=records[0];state=json.loads(record.read_text());manifest=(record.parent/'package.ktm.json').read_bytes()
assert hashlib.sha256(manifest).hexdigest()==receipt['consumerManifestDigest']
assert state['consumerManifestDigest']==receipt['consumerManifestDigest']
assert hashlib.sha256((record.parent/expected['binary']).read_bytes()).hexdigest()==expected['binarySha256']
(out/'installed-record.json').write_text(json.dumps(state,indent=2)+'\n')
(out/'acceptance.json').write_text(json.dumps({'reference':ref,'visibility':receipt['visibility'],'freshInstall':'passed','verify':'passed','binarySha256':expected['binarySha256'],'consumerManifestDigest':receipt['consumerManifestDigest']},indent=2)+'\n')
print('Fresh private install and immutable binary readback passed: '+ref)
