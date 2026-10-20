#!/usr/bin/env python3
"""Seed only verified immutable public archives; never copy installed state or credentials.

Uses KTM's v4 archive-cache layout. KTM still resolves and verifies normal graphs.
An unsupported future layout merely misses this cache; it cannot select a package.
"""
import argparse,base64,hashlib,json,os,pathlib,shutil
p=argparse.ArgumentParser();p.add_argument('--inputs',required=True,type=pathlib.Path);p.add_argument('--cache',required=True,type=pathlib.Path);p.add_argument('--output',required=True,type=pathlib.Path);a=p.parse_args()
count=0
for receipt in sorted((a.inputs/'receipts').glob('*__*.json')):
 r=json.loads(receipt.read_text());artifact=r['artifact'];integrity=artifact['integrity'];assert integrity.startswith('sha512-')
 digest=base64.b64decode(integrity[7:],validate=True);assert len(digest)==64
 archive=a.cache/(hashlib.sha256(integrity.encode()).hexdigest()+'.tar.gz')
 assert archive.is_file() and archive.stat().st_size==artifact['size']
 h=hashlib.sha512()
 with archive.open('rb') as f:
  for block in iter(lambda:f.read(1024*1024),b''):h.update(block)
 assert h.digest()==digest,receipt
 parts=['kinematic-trees',r['package'],r['version'],artifact['component'],artifact['environment']]
 assert all(x and x not in ('.','..') and '/' not in x and '\\' not in x for x in parts)
 dest=a.output/'v4/archives'
 for part in parts:dest/=part
 dest/=digest.hex()+'.tar.gz';dest.parent.mkdir(parents=True,exist_ok=True)
 if not dest.exists():
  try:os.link(archive,dest)
  except OSError:shutil.copyfile(archive,dest)
 else:assert dest.read_bytes()==archive.read_bytes()
 count+=1
print(str(count)+' verified archives staged; no installed records, credentials, or selectors copied')
