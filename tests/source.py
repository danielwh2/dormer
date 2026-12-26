"""Local source-tree checks. An exported source archive has no Git index."""
from pathlib import Path
import re
import subprocess

if Path('.git').exists():
    tracked = subprocess.check_output(['git', 'ls-files', '-z']).decode().split('\0')
    paths = {Path(p).resolve() for p in tracked if p}
    for name in filter(None, tracked):
        path = Path(name)
        if set(path.parts) & {'.blood', 'build', 'dist', 'node_modules', 'target'}:
            raise SystemExit(f'Generated file in source control: {path}')
        if not path.is_file() or path.is_symlink():
            continue
        data = path.read_bytes()
        if re.search(rb'/(Users/[^/\s\x27"]+|private/var/folders/[^/\s\x27"]+)/', data):
            raise SystemExit(f'Personal path in {path}')
        if path.suffix == '.md':
            for link in re.findall(r'\]\(([^)]+)\)', data.decode()):
                dest = link.split('#')[0]
                target = path.parent / dest
                if dest.endswith('.md') and ':' not in dest and (target.resolve() not in paths or not target.is_file()):
                    raise SystemExit(f'Broken link in {path}: {link}')
