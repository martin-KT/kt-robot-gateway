#!/usr/bin/env python3
"""Compile target processes in the same compiler images as libkt; never publish."""
import argparse,concurrent.futures,hashlib,json,os,pathlib,shutil,subprocess,tomllib,tempfile
P=argparse.ArgumentParser();P.add_argument('--inputs',type=pathlib.Path,required=True);P.add_argument('--state',type=pathlib.Path,required=True);P.add_argument('--output',type=pathlib.Path,required=True);P.add_argument('--target',action='append');P.add_argument('--jobs',type=int,default=2);a=P.parse_args()
root=pathlib.Path(__file__).resolve().parent.parent;inputs=a.inputs.resolve();state=a.state.resolve();output=a.output.resolve()
targets=json.loads((root/'scripts/targets.json').read_text());selected=a.target or list(targets);assert set(selected)<=set(targets)
patches=json.loads((inputs/'patches.json').read_text());libkt=json.loads((inputs/'receipts/libkt.json').read_text());dependencies={p.stem:json.loads(p.read_text()) for p in (inputs/'receipts').glob('*.json') if '__' not in p.name}
revision=subprocess.check_output(['git','-C',str(root),'rev-parse','HEAD'],text=True).strip()
source={str(p.relative_to(root)):hashlib.sha256(p.read_bytes()).hexdigest() for p in sorted(root.rglob('*')) if p.is_file() and '.git' not in p.parts and (p.relative_to(root).parts[0]=='src' or str(p.relative_to(root)) in ('Cargo.toml','Cargo.lock','scripts/build-target.sh','scripts/targets.json','scripts/compile-matrix.py','scripts/runtime-capabilities.py'))}
meta=tomllib.loads((root/'Cargo.toml').read_text())['package'];(state/'tmp/cache').mkdir(parents=True,exist_ok=True);(state/'toolchains').mkdir(exist_ok=True)
def build(target):
 cfg=targets[target];dest=output/target;work=state/'tmp/compile'/meta['name']/target
 if dest.exists():raise RuntimeError('refusing to overwrite retained target: '+str(dest))
 work.mkdir(parents=True,exist_ok=True);workspace=pathlib.Path(tempfile.mkdtemp(prefix='workspace-',dir=work));shutil.copytree(root/'src',workspace/'src');shutil.copy2(root/'Cargo.lock',workspace/'Cargo.lock')
 (workspace/'Cargo.toml').write_text((root/'Cargo.toml').read_text()+'\n[patch.crates-io]\n'+'\n'.join(json.dumps(k)+' = {path='+json.dumps('/inputs/crates/'+v)+'}' for k,v in patches.items())+'\n')
 env=next(e for e in libkt['consumer']['runEnvironments'] if e['name']==target)
 assert len(env['runtimeExports']['libraryPaths'])==1
 native='/inputs/packages/libkt/'+target+'/'+env['runtimeExports']['libraryPaths'][0]
 native_paths=[];package_paths=[]
 for name,receipt in dependencies.items():
  for environment in receipt['consumer']['runEnvironments']:
   if environment['name']!=target:continue
   package_paths.append((name,target))
   native_paths.extend('/inputs/packages/'+name+'/'+target+'/'+p for p in environment.get('runtimeExports',{}).get('libraryPaths',[]))
 image=cfg['builderImage']
 if subprocess.run(['docker','image','inspect',image],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL).returncode:subprocess.run(['docker','pull',image],check=True)
 imageid=json.loads(subprocess.check_output(['docker','image','inspect',image]))[0]['Id']
 dest.mkdir(parents=True);log=dest/'build.log'
 cmd=['docker','create','--ulimit','nofile=65536:65536','--entrypoint','/bin/bash']
 for k,v in {'MATRIX_TARGET':target,'MATRIX_RUST_TARGET':cfg['rustTarget'],'MATRIX_BUILDER_TARGET':cfg['builderTarget'],'MATRIX_BINARY':meta['name'],'MATRIX_NATIVE_DIR':native,'MATRIX_NATIVE_PATHS':':'.join(native_paths)}.items():cmd+=['-e',k+'='+v]
 # Copy into the container: no assumption that Docker's host can see a CI checkout.
 container=subprocess.check_output(cmd+[imageid,'/build-target.sh'],text=True).strip()
 print('BUILD '+target+' container='+container[:12],flush=True)
 def cp(src,dst):subprocess.run(['docker','cp',str(src),container+':'+dst],check=True)
 try:
  cp(workspace,'/workspace');cp(root/'scripts/build-target.sh','/build-target.sh')
  layout=work/'layout'
  for directory in ['inputs/packages/libkt','Projects/tmp/cache','Projects/tmp/compile','Projects/toolchains','output']:(layout/directory).mkdir(parents=True,exist_ok=True)
  cp(str(layout)+'/.','/')
  cp(inputs/'crates','/inputs/crates')
  for name,environment in package_paths:
   (layout/'inputs/packages'/name).mkdir(parents=True,exist_ok=True)
  cp(str(layout/'inputs')+'/.','/inputs')
  for name,environment in package_paths:cp(inputs/'packages'/name/environment,'/inputs/packages/'+name+'/'+environment)
  for directory in ['tmp/cache/cargo','toolchains/rust']:
   seed=state/directory
   if seed.is_dir():cp(seed,'/Projects/'+directory)
  with log.open('w') as f:r=subprocess.run(['docker','start','-a',container],stdout=f,stderr=subprocess.STDOUT)
  subprocess.run(['docker','cp',container+':/output/.',str(dest)],check=True)
  # Retain one successful bootstrap for later targets; tools/caches never become release payloads.
  if target=='linux_20' and r.returncode==0:
   for directory in ['tmp/cache/cargo','toolchains/rust']:
    seed=state/directory
    if not seed.exists():subprocess.run(['docker','cp',container+':/Projects/'+directory,str(seed)],check=True)
 finally:subprocess.run(['docker','rm',container],stdout=subprocess.DEVNULL,check=True)
 # Observe only the selected runtime on its native host, without opening a
 # process/node. Cross-target packages keep their matrix and claim no host bits.
 if r.returncode==0:
  import platform
  host_arch={'x86_64':'x64','aarch64':'arm64'}.get(platform.machine())
  if cfg['environment']['os']=='linux' and platform.system()=='Linux' and cfg['environment']['arch']==host_arch:
   native_dir=inputs/'packages/libkt'/target/env['runtimeExports']['libraryPaths'][0]
   library=(native_dir/'libkt.so').resolve()
   assert library.is_relative_to(inputs) and library.is_file(), 'selected runtime library missing'
   observe_env=os.environ.copy()
   observe_env['LD_LIBRARY_PATH']=':'.join(str(inputs/p.removeprefix('/inputs/')) for p in native_paths)
   subprocess.run(['python3',str(root/'scripts/runtime-capabilities.py'),'--binary',str(dest/'bin'/meta['name']),
      '--library',str(library),'--os','linux','--arch',host_arch,'--output',str(dest/'runtime-capabilities.json')],env=observe_env,check=True)
 files={str(p.relative_to(dest)):hashlib.sha256(p.read_bytes()).hexdigest() for p in dest.rglob('*') if p.is_file()}
 (dest/'receipt.json').write_text(json.dumps({'target':target,'rustTarget':cfg['rustTarget'],'builderImage':image,'builderImageId':imageid,'sourceRevision':revision,'sourceFiles':source,'inputs':json.loads((inputs/'selection.json').read_text()),'exitCode':r.returncode,'files':files},indent=2)+'\n')
 print(('PASS ' if r.returncode==0 else 'FAIL ')+target,flush=True);return r.returncode
with concurrent.futures.ThreadPoolExecutor(max_workers=a.jobs) as pool:rc=list(pool.map(build,selected))
raise SystemExit(1 if any(rc) else 0)
