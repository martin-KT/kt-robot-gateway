import json
import subprocess
import sys
from pathlib import Path
root=Path(__file__).resolve().parents[1]
p=json.loads((root/'package.ktm.json').read_text())
assert p['schemaVersion']=='4' and p['runtime']['sdk']=='rust'
assert not (root/'vendor').exists()
for f in (root/'src').rglob('*.rs'):
    s=f.read_text()
    assert all(x not in s for x in ['kt_node::','kt_transport::','kt_common::','kt_robotics::','unsafe impl'])
assert {d['name'] for d in p['dependencies']['packages']}=={'kt-rust-sdk','kt-messages','libkt'}
print('SDK-only source boundary passed; this is not runtime qualification')
subprocess.check_call([sys.executable, '-B', str(root/'scripts'/'check-generated-routes.py')], cwd=root)

# Daniel's approved camera testing/release scope (2026-12-10).
targets=json.loads((root/'scripts/targets.json').read_text())
assert set(targets)=={e['name'] for e in p['runEnvironments']}=={'linux_20','linux_arm64'}
for e in p['runEnvironments']:
    assert e['os']=='linux' and e['arch']==targets[e['name']]['environment']['arch']
for d in p['dependencies']['packages']:
    if 'environments' in d: assert set(d['environments'])==set(targets)
