"""Cold CLI to all 60 dashboard labels, including process exit and JSON decoding."""
import argparse
import hashlib
import json
from pathlib import Path
import statistics
import struct
import subprocess
import tempfile
import time

from run import KIT, PAGE, digest, elapsed, serve


def labels(node):
    if node['nodeName'] == 'article':
        yield ' '.join(c['nodeValue'] for c in node['children'] if c['nodeType'] == 3)
    for child in node['children']:
        yield from labels(child)


def compare(binary):
    expected = [f'Sample {i} {i*31%100}%' for i in range(60)]
    times = {'Scene': [], 'Lightpanda': []}
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as home:
        root = Path(directory).resolve()
        (root/'index.html').write_text(PAGE)
        env = dict(HOME=home, TMPDIR=home, PATH='/usr/bin:/bin', LIGHTPANDA_DISABLE_TELEMETRY='true')
        commands = [
            dict(name='preview_open', arguments=dict(backend='scene', clock='manual', root=str(root),
                                                       url='kit://app/index.html', width=800, height=450)),
            dict(name='scene_query', arguments={}),
        ]
        request = ''.join(json.dumps(cmd)+'\n' for cmd in commands).encode()
        with serve(directory) as url:
            fetch = [binary, 'fetch', '--wait-until', 'load', '--dump']
            for trial in range(10):
                order = times if trial % 2 == 0 else reversed(times)
                for engine in order:
                    start = time.perf_counter_ns()
                    if engine == 'Scene':
                        out = subprocess.check_output([KIT,'session'], env=env, input=request, timeout=10)
                        opened, frame = map(json.loads, out.splitlines())
                        assert opened['backend'] == 'scene' and not frame['rasterized']
                        names = [n['name'] for n in frame['nodes'] if n['tag'] == 'article']
                    else:
                        out = subprocess.check_output([*fetch, 'semantic_tree', url], env=env, timeout=10)
                        names = list(labels(json.loads(out)))
                    times[engine].append(elapsed(start))
                    assert names == expected, (engine, names[:3], len(names))
            # The CLI's layout PNG uses its own viewport. Exclude it from the Retina race.
            png = subprocess.check_output([*fetch, 'png', '--png-mode', 'layout', url], env=env, timeout=15)
            assert png.startswith(b'\x89PNG\r\n\x1a\n')
        version = subprocess.check_output([binary,'version'], env=env, text=True, timeout=5).strip()
    return dict(utc=time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime()), labels=len(expected),
                fixture_sha256=hashlib.sha256(PAGE.encode()).hexdigest(), scene_sha256=digest(KIT),
                lightpanda=dict(version=version, sha256=digest(binary), bytes=binary.stat().st_size,
                                layout_png_pixels=struct.unpack('>II',png[16:24]),
                                layout_png_sha256=hashlib.sha256(png).hexdigest()),
                transport={'Scene':'kit://app/ JSONL session','Lightpanda':'loopback HTTP semantic_tree'},
                process_to_labels_ms=times, median_ms={k:statistics.median(v) for k,v in times.items()})


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('lightpanda', type=Path, help='path to a verified local Lightpanda executable')
    print(json.dumps(compare(parser.parse_args().lightpanda.resolve(strict=True)),indent=2))
