"""Bind the CI-qualified process bytes, source revision and selected KTM."""
import argparse,hashlib,json,pathlib,subprocess
p=argparse.ArgumentParser();p.add_argument('action',choices=['seal','verify']);p.add_argument('--ktm',type=pathlib.Path);a=p.parse_args()
r=pathlib.Path(__file__).resolve().parent.parent
files=[]
for f in sorted((r/'work').rglob('*')):
 if f.name=='publication-binding.json':continue
 if f.is_symlink():raise SystemExit('symlink in publication inputs')
 if f.is_file():files.append({'path':f.relative_to(r).as_posix(),'sha256':hashlib.sha256(f.read_bytes()).hexdigest()})
assert json.loads((r/'work/qualification.json').read_text())['processPack']=='passed'
binding=r/'work/publication-binding.json'
if a.action=='seal':
 if a.ktm is None:p.error('--ktm required for producer sealing')
 observed=hashlib.sha256(a.ktm.read_bytes()).hexdigest()
else:
 if a.ktm is not None:p.error('verify uses sealed producer observation')
 observed=json.loads(binding.read_text())['ktmSha256']
value={'sourceRevision':subprocess.check_output(['git','-C',str(r),'rev-parse','HEAD'],text=True).strip(),'ktmSha256':observed,'files':files}
binding=r/'work/publication-binding.json'
if a.action=='seal':binding.write_text(json.dumps(value,indent=2)+'\n')
else:assert json.loads(binding.read_text())==value,'publication inputs changed after qualification'
print('Publication inputs '+a.action+' passed')
