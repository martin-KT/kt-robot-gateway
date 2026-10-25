"""Restore exact admitted TeamCity artifacts for native compilation and KTM.

No registry resolution or installed-state fabrication is allowed here. The
original Pack archives also feed Test/Pack through KTM's canonical catalogue.
"""
import hashlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import tarfile
import tomllib


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def write(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, sort_keys=True, indent=2) + '\n')


def path_name(name):
    name = name.removeprefix('./').rstrip('/')
    path = PurePosixPath(name)
    if not name or path.is_absolute() or '..' in path.parts or str(path) != name or any(c in name for c in ('\\', ':', '\x00')):
        raise ValueError('unsafe archive path')
    return name


def extract_native(archive, inventory, destination, exports):
    """Verify every member; extract only compiler inputs with safe link targets."""
    rows = json.loads(inventory)['files']
    expected = {path_name(row['path']): row for row in rows}
    if len(expected) != len(rows):
        raise ValueError('duplicate inventory path')
    library_dirs = [path_name(p) for p in exports.get('libraryPaths', [])]
    def keep(name):
        return (name.endswith('.crate') or name == 'package.ktm.json' or
                (any(name.startswith(p + '/') for p in library_dirs) and
                 (not name.endswith('.a') or name.endswith('.dll.a'))))
    seen, links = set(), []
    with tarfile.open(archive) as stream:
        for member in stream:
            if member.isdir() and member.name in ('.', './'):
                continue
            name = path_name(member.name)
            if name in seen or name not in expected:
                raise ValueError('duplicate or unlisted archive member')
            seen.add(name)
            row = expected[name]
            if member.isfile():
                raw = stream.extractfile(member).read()
                if row['type'] != 'file' or len(raw) != row['size'] or 'sha256:' + sha(raw) != row['sha256']:
                    raise ValueError('archive member differs from inventory')
                if keep(name):
                    path = destination / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    if path.exists() or path.is_symlink():
                        raise ValueError('duplicate extracted file')
                    path.write_bytes(raw)
                    path.chmod(member.mode & 0o777)
            elif member.issym():
                if row['type'] != 'symlink' or row['target'] != member.linkname:
                    raise ValueError('symlink differs from inventory')
                if keep(name):
                    links.append((name, member.linkname))
            elif not member.isdir() or row['type'] != 'directory':
                raise ValueError('unsupported archive member')
    if seen != set(expected):
        raise ValueError('incomplete archive inventory')
    # All regular files are written before links, so archive symlinks cannot be
    # used to redirect extraction. Reject link chains escaping the package too.
    for name, link in links:
        path = destination / name
        target = PurePosixPath(link)
        if target.is_absolute() or '\\' in link or '\x00' in link or ':' in link:
            raise ValueError('unsafe symlink target')
        if path.exists() or path.is_symlink() or not (path.parent / link).resolve().is_relative_to(destination.resolve()):
            raise ValueError('escaping or colliding symlink')
        path.parent.mkdir(parents=True, exist_ok=True)
        path.symlink_to(link)
    for name, _ in links:
        path = destination / name
        if not path.resolve().is_relative_to(destination.resolve()) or not path.is_file():
            raise ValueError('broken or escaping runtime link')


def extract_crates(packages, destination):
    patches, archives = {}, {}
    destination.mkdir()
    for archive in sorted(packages.rglob('*.crate')):
        prefix = archive.name[:-6]
        if path_name(prefix) != prefix or '/' in prefix:
            raise ValueError('invalid crate archive')
        digest = sha(archive.read_bytes())
        if prefix in archives:
            if archives[prefix] != digest:
                raise ValueError('conflicting crate bytes across target archives')
            continue
        if (destination / prefix).exists():
            raise ValueError('colliding crate directory')
        archives[prefix] = digest
        seen = set()
        with tarfile.open(archive) as stream:
            for member in stream:
                name = path_name(member.name)
                if name in seen or not (name.startswith(prefix + '/') or (member.isdir() and name == prefix)) or not (member.isfile() or member.isdir()):
                    raise ValueError('unsafe or duplicate crate member')
                seen.add(name)
                path = destination / name
                if member.isdir():
                    path.mkdir(parents=True, exist_ok=True)
                else:
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(stream.extractfile(member).read())
                    path.chmod(member.mode & 0o777)
        meta = tomllib.loads((destination / prefix / 'Cargo.toml').read_text())['package']
        if prefix != meta['name'] + '-' + meta['version'] or meta['name'] in patches:
            raise ValueError('ambiguous crate identity')
        patches[meta['name']] = prefix
    if not patches:
        raise ValueError('missing source dependency crates')
    return patches


def stage(source, targets, output):
    helper = Path(os.environ['KT_CI_ARTIFACT_HELPER'])
    spec = importlib.util.spec_from_file_location('ci_package_artifacts', helper)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    store = module.Store(os.environ['KT_CI_PACKAGE_INPUTS'])
    output = Path(output)
    if output.is_symlink() or (output.exists() and any(output.iterdir())):
        raise ValueError('input stage must be fresh')
    output.mkdir(parents=True, exist_ok=True)
    source = json.loads(Path(source).read_text())
    targets = set(json.loads(Path(targets).read_text()))
    if {e['name'] for e in source['runEnvironments']} != targets:
        raise ValueError('source and compiler target matrix differ')
    declarations = source['dependencies']['packages']
    if {(d['owner'], d['name']) for d in declarations} != {('kinematic-trees', n) for n in ('libkt', 'kt-rust-sdk', 'kt-messages')} or len(declarations) != 3:
        raise ValueError('review native source dependency closure')
    selected = {}
    for declaration in declarations:
        matches = [node['coordinate'] for _, node in store.nodes.values()
                   if (node['coordinate']['owner'], node['coordinate']['name']) == (declaration['owner'], declaration['name'])]
        if len(matches) != 1:
            raise ValueError('missing or ambiguous exact source dependency')
        coordinate = matches[0]
        required = declaration['version']
        if required != (coordinate['version'] if '+build.' in required else coordinate['version'].split('+build.', 1)[0]):
            raise ValueError('source dependency version mismatch')
        manifest = store.package(coordinate)
        if declaration['name'] in ('libkt', 'kt-rust-sdk') and {e['name'] for e in manifest['runEnvironments']} != targets:
            raise ValueError('native dependency target matrix differs')
        for target in sorted(targets):
            environment = target if declaration.get('environmentSelector') == 'target' else declaration.get('environments', {}).get(target)
            if not environment:
                raise ValueError('missing source target binding')
            for child, child_target, doc in store.closure(coordinate, environment):
                slot = (child['owner'], child['name'])
                if child['owner'] != 'kinematic-trees':
                    raise ValueError('unexpected artifact authority')
                if slot in selected and selected[slot]['coordinate'] != child:
                    raise ValueError('conflicting exact closure versions')
                row = selected.setdefault(slot, {'coordinate': child, 'manifest': doc, 'targets': set()})
                row['targets'].add(child_target)
    if {tuple(row['coordinate'][k] for k in ('owner', 'name', 'version')) for row in selected.values()} != set(store.nodes):
        raise ValueError('unconsumed artifact dependency')
    selection = {}
    for (_, name), row in sorted(selected.items()):
        coordinate, manifest = row['coordinate'], row['manifest']
        root, node = store.nodes[tuple(coordinate[k] for k in ('owner', 'name', 'version'))]
        receipt = {'coordinate': coordinate, 'version': coordinate['version'], 'manifestSha256': node['manifest']['sha256'],
                   'targets': sorted(row['targets']), 'candidateProducer': node['candidateProducer'],
                   'transport': {'indexSha256': module.digest(root / 'index.json'), 'admissionSha256': module.digest(root / 'admitted.json')},
                   'consumer': manifest}
        write(output / 'receipts' / (name + '.json'), receipt)
        selection[name] = {k: v for k, v in receipt.items() if k != 'consumer'}
        for environment in sorted(row['targets']):
            _, binding = store.artifact(coordinate, environment)
            archive = output / 'archives' / name / (environment + '.tar.gz')
            store.copy_archive(coordinate, environment, archive)
            inventory = store.inventory(coordinate, environment)
            exports = next(e for e in manifest['runEnvironments'] if e['name'] == environment).get('runtimeExports', {})
            extract_native(archive, inventory, output / 'packages' / name / environment, exports)
            write(output / 'receipts' / (name + '__' + environment + '__common.json'),
                  {'coordinate': coordinate, 'environment': environment, 'archive': binding['archive'], 'inventory': binding['inventory']})
    write(output / 'patches.json', extract_crates(output / 'packages', output / 'crates'))
    # Genuine unchanged Pack output, not hand-authored installed-state receipts.
    store.pack_catalog(output / 'catalog')
    write(output / 'selection.json', selection)
