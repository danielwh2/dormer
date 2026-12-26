"""Offline Scene worker checks using the public C ABI. No WebKit or server."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'bench'))
from scene import binding
from layout import fixtures, pages

SDK = os.environ.get('DORMER_TEST_SDK')
BUILD = Path(SDK) / 'bin' if SDK else Path(__file__).resolve().parents[1] / 'build'
LIB = (Path(SDK) / 'lib' if SDK else BUILD) / 'libdormer.dylib'


def check(engine):
    call = binding(LIB)
    opts = dict(backend='scene', clock='manual', url='about:blank')
    if engine in ('missing', 'invalid'):
        assert call('preview_open', fail=True, **opts)['code'] == 'worker_lost'
        return
    opened = call('preview_open', **opts)
    assert opened.get('backend') == 'scene', opened
    assert opened['worker'] and opened['jsEngine'] == engine, opened
    assert call('preview_status')['jsEngine'] == engine
    first = call('scene_query')['sceneId']
    assert call('preview_evaluate', expression="(18420).toLocaleString('en-US')")['value'] == '18,420'
    call('preview_open', **opts, tabId='bad')
    thrown = call('preview_evaluate', fail=True, tabId='bad', expression="throw Error('x'.repeat(4096))")
    assert 0 < len(thrown['error']) < 320, len(thrown['error'])
    call('preview_close', tabId='bad')
    call('scene_render', fail=True, format='iosurface')
    call('scene_render', fail=True, output=str(Path(os.environ['DORMER_SCENE_ROOT']) / 'bad.png'))
    denied = call('preview_open', fail=True, backend='scene', url='kit://app/index.html', tabId='outside', root='/')
    assert denied['error'] == 'Root outside worker grant', denied
    assert call('preview_evaluate', expression="""document.body.innerHTML='<button>OK</button>';
        const b=document.querySelector('body > button');
        b.onclick=()=>setTimeout(()=>b.textContent='done', 10);
        return Promise.resolve([b.textContent, Date.now(), new URL('kit://app/a').pathname,
            new TextDecoder().decode(new TextEncoder().encode('café'))])""")['value'] == ['OK', 0, '/a', 'café']
    assert call('preview_evaluate', expression='new Promise(()=>{})')['value'] == {'promise':'pending'}
    assert call('preview_evaluate', expression="'x'.repeat(80000)")['value'] == 'x' * 80000
    assert call('preview_act', action='click', locator='button')['value']
    assert call('tab_fork', newTabId='copy')['forkedFrom'] == 'default'
    assert call('clock_step', tabId='copy', mode='manual', deltaMs=10)['timersFired'] == 1
    for tab, label in [('copy', 'done'), ('default', 'OK')]:
        assert call('scene_query', tabId=tab, selector='button')['nodes'][0]['name'] == label
        assert call('scene_render', tabId=tab)['screenshot']['data'].startswith('iVBOR')
        assert call('preview_close', tabId=tab)['closed'] == tab
    root = Path(os.environ['DORMER_SCENE_ROOT'])
    local = dict(backend='scene', root=str(root), clock='manual')
    hashes = {}
    for name, html in [*fixtures(), *pages()]:
        (root / 'index.html').write_text(html)
        call('preview_open', url='kit://app/index.html', width=800, height=450, **local)
        hashes[name] = call('scene_query')['contentHash']
        call('preview_close')
    (root / 'index.html').write_text('<script>document.title="local"</script>')
    (root / 'module.html').write_text('<script type="module">document.title="module"</script>')
    (root / 'alias.html').symlink_to('index.html')
    call('preview_open', fail=True, url='kit://app/alias.html', **local)
    (root / 'alias.html').unlink()
    module = call('preview_open', fail=engine == 'jsc', url='kit://app/module.html', **local)
    if engine == 'quickjs':
        assert module['title'] == 'module', module
        call('preview_close')
    else:
        assert 'classic scripts' in module['error'], module
    opened = call('preview_open', url='kit://app/index.html', **local)
    assert opened['title'] == 'local', opened
    assert call('preview_evaluate', expression="document.querySelector('script').textContent")['value'] == 'document.title="local"'
    assert call('preview_evaluate', expression='crypto.getRandomValues(new Uint8Array(8)).length')['value'] == 8
    call('tab_fork', fail=True, newTabId='random')
    failed = call('preview_evaluate', fail=True, expression='while(true){}')
    if engine == 'jsc':
        assert failed['code'] == 'worker_lost', failed
        assert call('preview_open', **opts)['backend'] == 'scene'
        assert call('scene_render', fail=True, sceneId=first)['code'] == 'unknown_scene'
    else:
        assert call('preview_status')['reloadRequired']
    assert call('preview_close')['closed'] == 'default'
    return hashes


def check_pipeline(env):
    # A second open can already be reserved on the main thread when the VM dies.
    with subprocess.Popen([BUILD / 'dormer', 'session'], env=env, text=True,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        def send(i, name, **args):
            print(json.dumps(dict(v=2, id=i, name=name, arguments=args)), file=proc.stdin, flush=True)

        opts = dict(backend='scene', clock='manual', url='about:blank')
        send(1, 'preview_open', **opts)
        assert json.loads(proc.stdout.readline())['result']['worker']
        send(2, 'preview_evaluate', expression='while(true){}')
        send(3, 'preview_open', **opts, tabId='fresh')
        replies = {r['id']: r['result'] for r in (json.loads(proc.stdout.readline()) for _ in range(2))}
        assert replies[2]['code'] == 'worker_lost' and replies[3]['worker'], replies
        send(4, 'tab_fork', tabId='fresh', newTabId='fresh')
        send(5, 'preview_close', tabId='fresh')
        tail, _ = proc.communicate(timeout=8)
        duplicate, close = (json.loads(line)['result'] for line in tail.splitlines())
        assert duplicate['error'] == 'Duplicate tab or tab limit reached', duplicate
        assert close['closed'] == 'fresh' and proc.returncode == 0


if __name__ == '__main__':
    if len(sys.argv) == 2:
        print(json.dumps(check(sys.argv[1])))
    else:
        with tempfile.TemporaryDirectory() as root:
            for engine in ('missing', 'invalid', 'quickjs', 'jsc'):
                worker = BUILD / ('missing' if engine == 'missing' else 'dormer-worker')
                env = dict(os.environ, DORMER_SCENE_WORKER=str(worker),
                           DORMER_SCENE_ROOT=os.path.realpath(root),
                           DORMER_SCENE_JS='quickjs' if engine == 'missing' else engine)
                hashes = json.loads(subprocess.check_output([sys.executable, __file__, engine], env=env, timeout=40))
                if engine == 'quickjs':
                    reference = hashes
                if engine == 'jsc':
                    assert hashes == reference, [name for name in hashes if reference[name] != hashes[name]]
                    check_pipeline(env)
                print(engine, 'worker checks passed')
