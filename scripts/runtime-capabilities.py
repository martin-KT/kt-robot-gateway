#!/usr/bin/env python3
"""Build-stage capability evidence; never used for installation/admission.

The selected native runtime's frozen ABI supplies transport bits. Only native
host builds can be observed; cross-builds remain packaged but claim no new
runtime capability until qualified on that target. No process/runtime is opened.
"""
import argparse
import ctypes
import hashlib
import json
import platform
from pathlib import Path
import subprocess

TRANSPORTS = ((1, 'http'), (2, 'kt_lan'), (4, 'kt_shm'), (8, 'webrtc'))
MACHINES = {'x64': 62, 'arm64': 183}

class Capabilities(ctypes.Structure):
    _fields_ = [('struct_size', ctypes.c_uint32), ('abi_version', ctypes.c_uint32),
                ('bits', ctypes.c_uint64), ('reserved', ctypes.c_uint64 * 6)]

def native_target(os_name, arch):
    host_arch = {'x86_64': 'x64', 'aarch64': 'arm64'}.get(platform.machine())
    return os_name == 'linux' and platform.system() == 'Linux' and arch == host_arch

def elf(path, arch, executable=False):
    if path.is_symlink() or not path.is_file():
        raise ValueError('expected regular build artifact')
    raw = path.read_bytes()
    if (arch not in MACHINES or len(raw) < 64 or raw[:7] != b'\x7fELF\x02\x01\x01'
            or int.from_bytes(raw[18:20], 'little') != MACHINES[arch]
            or executable and not path.stat().st_mode & 0o111):
        raise ValueError('native artifact target or executable mode differs')
    return hashlib.sha256(raw).hexdigest()

def observe(binary, library, os_name, arch):
    if not native_target(os_name, arch):
        return None
    binary_sha = elf(binary, arch, executable=True)
    library_sha = elf(library, arch)
    dynamic = subprocess.check_output(['readelf', '-d', str(binary)], text=True)
    if 'Shared library: [libkt.so.1]' not in dynamic:
        raise ValueError('application is not linked to the selected libkt ABI')
    runtime = ctypes.CDLL(str(library.resolve()))
    query = runtime.kt_runtime_capabilities_v1
    query.argtypes = [ctypes.POINTER(Capabilities)]
    query.restype = ctypes.c_int32
    result = Capabilities()
    result.struct_size = ctypes.sizeof(Capabilities)
    result.abi_version = 1
    if query(ctypes.byref(result)) != 0 or result.abi_version != 1 or result.struct_size != ctypes.sizeof(Capabilities) or any(result.reserved):
        raise ValueError('native capability query failed or changed ABI')
    if elf(binary, arch, executable=True) != binary_sha or elf(library, arch) != library_sha:
        raise ValueError('build artifacts changed during observation')
    descriptor = {'schemaVersion': 'kt.runtime-capabilities.v1', 'runtimeProfile': 'kt-node.v1',
                  'executable': {'path': 'bin/' + binary.name, 'sha256': binary_sha},
                  'target': {'os': os_name, 'arch': arch},
                  'transports': [name for bit, name in TRANSPORTS if result.bits & bit],
                  'codecs': []}
    return descriptor, {'librarySha256': library_sha, 'binarySha256': binary_sha,
                        'capabilityBits': result.bits, 'scope': 'native build ABI observation only; no camera or process startup'}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--binary', type=Path, required=True)
    parser.add_argument('--library', type=Path, required=True)
    parser.add_argument('--os', required=True)
    parser.add_argument('--arch', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    result = observe(args.binary, args.library, args.os, args.arch)
    if result is None:
        print('cross-target build: no native capability declaration')
        return
    descriptor, observation = result
    with args.output.open('x') as out:
        out.write(json.dumps(descriptor, indent=2) + '\n')
    with args.output.with_name('runtime-capability-observation.json').open('x') as out:
        out.write(json.dumps(observation, indent=2) + '\n')
    print('native build capability observation recorded; runtime qualification remains required')

if __name__ == '__main__':
    main()
