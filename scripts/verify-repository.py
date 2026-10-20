import json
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
