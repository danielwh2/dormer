"""Focused static Web Platform Tests. Requires the pinned checkout and a built macOS Dormer."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

from scene import ROOT, binding

REVISION = '9d0d0984abf180c02278efbafcf68a5be0b24a98'
# Numeric, script-free tests using the two standard green-square references.
CASES = {
    'css/css-flexbox/align-self': [1,2,3,4,5,7,8,9,11,12,13],
    'css/css-grid/alignment/grid-content-distribution': [26,27,28,29],
    'css/css-position/position-relative': [1,2,3],
}


def run(checkout):
    def git(*args):
        return subprocess.check_output(['git', '--no-replace-objects', '-C', checkout, *args])
    if not __debug__ or git('rev-parse','HEAD').decode().strip() != REVISION:
        raise SystemExit(f'Use normal Python with wpt checked out at {REVISION}')
    call = binding()
    results = {}
    references = {}
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()

        def render(html):
            assert not re.search(r'<(?:script|iframe|object|img|svg)\b|\son\w+\s*=',html,re.I)
            (root/'index.html').write_text(html)
            opened = call('preview_open', url='kit://app/', root=str(root), backend='scene',
                          clock='manual', width=800, height=450)
            try:
                assert opened['backend'] == 'scene'
                png = base64.b64decode(call('scene_render')['screenshot']['data'], validate=True)
            finally:
                call('preview_close')
            rgba = subprocess.check_output(['ffmpeg','-v','error','-threads','1','-i','pipe:0','-pix_fmt','rgba',
                                            '-f','rawvideo','pipe:1'],input=png,timeout=10)
            assert len(rgba) == 1600*900*4
            return rgba

        for stem, numbers in CASES.items():
            for number in numbers:
                path = f'{stem}-{number:03}.html'
                html = git('show',f'{REVISION}:{path}').decode()
                ref = re.search(r'<link rel="match" href="([^"]+)"',html)[1]
                filename = Path(ref).name
                assert filename in ('ref-filled-green-100px-square.xht','ref-filled-green-100px-square-only.html')
                if filename not in references:
                    source = git('show',f'{REVISION}:css/reference/{filename}').decode()
                    # XHTML style CDATA delimiters have no meaning to the HTML parser.
                    target = render(source.replace('<![CDATA[','').replace(']]>',''))
                    assert target.count(bytes((0,128,0,255))) == 200*200
                    references[filename] = target
                results[path] = render(html) == references[filename]
    return dict(revision=REVISION, renderer=os.environ.get('DORMER_SCENE_RENDERER','default'),
                dylib_sha256=hashlib.sha256((ROOT/'build/libdormer.dylib').read_bytes()).hexdigest(),
                reference_rgba_sha256={k:hashlib.sha256(v).hexdigest() for k,v in references.items()},
                passed=sum(results.values()), total=len(results), matches=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('checkout', help=f'wpt checkout at {REVISION}')
    checkout = parser.parse_args().checkout
    if not checkout:
        parser.error('set WPT_ROOT to the path of a local wpt checkout')
    report = run(Path(checkout).resolve())
    print(json.dumps(report, indent=2))
    sys.exit(report['passed'] != report['total'])
