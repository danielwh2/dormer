"""Phase 1 geometry and seeded design defects. Run from the checkout after make all."""
from contextlib import closing
import argparse
import json
from pathlib import Path
import re
import tempfile

from scene import PAGE, binding

# Geometry extracts from Hexi's DraftWorkspaceSkeleton and ComposerSurface.
# The component styles are resolved here so the test needs no app or Tailwind build.
CASES = {
    'sizing': ('''section{width:120px;height:40px;padding:8px 10px;border:2px solid #000}
        #inner{box-sizing:content-box}#outer{box-sizing:border-box}''',
        '<section id=inner></section><section id=outer></section>'),
    'utilities': (r'''@layer theme { :root{--spacing:.25rem;--rail:220px} }
        @layer utilities {
          .w-full{width:100%}.mx-auto{margin-inline:auto}
          .p-3{padding:calc(var(--spacing)*3)} .gap-2{gap:calc(var(--spacing)*2)}
          .grid{display:grid} .h-7{height:calc(var(--spacing)*7)}
          @media (width >= 40rem) { .sm\:columns{grid-template-columns:var(--rail) 1fr} }
        }
        #workspace{max-width:720px}''',
        '<main id=workspace class="w-full mx-auto grid p-3 gap-2 sm:columns"><aside id=rail class=h-7></aside>'
        '<section id=content class=h-7></section></main>'),
    'pointer': ('''#veil,#button{position:absolute;left:8px;top:8px;width:104px;height:44px}
        #veil{pointer-events:none;z-index:4;background:#fff}''',
        '<button id=button>Open</button><div id=veil></div>'),
    'flex': ("""main{display:flex;gap:12px;padding:16px;align-items:center;height:96px}
        #lead{width:92px;height:28px}#fill{flex:1;height:42px}#tail{width:70px;height:26px}""",
        '<main id=row><div id=lead></div><div id=fill></div><div id=tail></div></main>'),
    'alignment': ("""main{display:flex;height:80px}main div{width:40px;height:20px}
        #end{align-self:flex-end}#middle{align-self:center}
        section{display:grid;width:180px;aspect-ratio:3 / 2;align-content:center;
        grid-template-columns:60px;grid-template-rows:20px;justify-content:end}
        #chip{width:24px;height:10px;align-self:end;justify-self:center}""",
        '<main><div id=end></div><div id=middle></div></main>'
        '<section id=grid><div id=chip></div></section>'),
    'containing-block': ("""body{margin:12px}section{height:80px;width:140px}
        span{position:relative;top:40px;left:70px}
        #child{width:20px;height:20px;position:relative;top:-50%;left:-50%}
        #fixed,#absolute{width:10px;height:10px;top:2px;left:5px}
        #fixed{position:fixed}#absolute{position:absolute}""",
        '<section><span><div id=child></div></span></section>'
        '<div id=fixed></div><div id=absolute></div>'),
    'grid': ("""main{display:grid;width:620px;grid-template-columns:120px 1fr 2fr;gap:8px 10px}
        section{height:32px}""", '<main id=grid>'+''.join(f'<section id=g{i}></section>' for i in range(6))+'</main>'),
    'wrap': ("""#copy{width:164px;font-family:monospace;font-size:16px;line-height:22px}""",
        '<div id=copy>One two three four five six seven eight nine ten</div><div id=next>After</div>'),
    'overflow': ("""#clip{width:128px;height:28px;overflow:hidden}#wide{width:180px;height:42px}""",
        '<div id=clip><div id=wide>Overflow</div></div>'),
    'scroll': ("""#scroll{height:1200px}#bar{position:sticky;top:8px;height:48px}
        #pin{position:fixed;bottom:14px;right:22px;width:60px;height:26px}#flow{height:50px}""",
        '<div id=scroll><div id=bar></div><div id=flow></div><div id=pin></div></div>'),
    'stack': ("""button{position:absolute;left:18px;top:12px;width:100px;height:42px}
        #top{background:#333;z-index:2}#below{z-index:1}""",
        '<button id=top>Save</button><button id=below>Cancel</button>'),
    'hexi-loading': ("""main{height:450px;padding:0 24px 64px;display:flex;flex-direction:column;
        align-items:center;justify-content:center}#group{width:100%;max-width:640px;display:flex;
        flex-direction:column;gap:12px}#pill{margin-left:12px;width:112px;height:8px}#tray{width:100%;height:40px}""",
        '<main id=workspace><div id=group><div id=pill></div><div id=tray></div></div></main>'),
    'hexi-composer': ("""#shell{width:100%;max-width:640px;margin:0 auto;border:1px solid #aaa;
        border-radius:20px;padding:5px}#prompt{padding:12px;line-height:20px}footer{display:flex;
        gap:4px;justify-content:space-between;align-items:center}button{width:28px;height:28px;padding:0}""",
        '<main id=shell><div id=prompt>Ask anything</div><footer id=actions><button id=add>+</button><button id=send>↑</button></footer></main>'),
    'seeded': ("""button{position:absolute;top:20px;width:100px;height:40px}
        #first{left:10px}#second{left:86px}#blocked{left:280px}
        #cover{position:absolute;left:280px;top:20px;width:100px;height:40px;background:#111;z-index:9}
        #cut{width:48px;height:10px;line-height:20px;overflow:hidden}
        #dim{margin-top:80px;color:#aaa;background:white}""",
        '<button id=first>A</button><button id=second>B</button><button id=blocked>C</button>'
        '<div id=cover></div><div id=cut>Clipped text</div><div id=dim>Low contrast</div>'),
}

MEASURE = """(() => {
    scrollTo(0, SCROLL);
    const boxes = {};
    for (const el of document.querySelectorAll('[id]')) {
        if (!el.getClientRects().length) continue;  // display:none, such as a template
        const {x,y,width:w,height:h} = el.getBoundingClientRect();
        boxes[el.id] = {x,y,w,h};
    }
    return {boxes, top:document.elementFromPoint(50,30)?.id};
})()"""


def fixtures():
    for name, (css, body) in CASES.items():
        yield name, ('<!doctype html><meta charset=utf-8><style>*{box-sizing:border-box}body{margin:0;'
                     'font:16px/20px system-ui}' + css + '</style>' + body)
    ids = iter(range(60))
    yield 'dashboard', re.sub('<article>', lambda _: f'<article id=card{next(ids)}>', PAGE)


def pages():
    """Ordinary hand-written pages: indented source, a normal head, and scripts that build part of the page."""
    for path in sorted((Path(__file__).parent/'pages').glob('*.html')):
        yield 'page-'+path.stem, path.read_text()


def compare(call, chrome, root, name, html, width, height):
    page = root/(name+'.html')
    page.write_text(html)
    args = dict(url='kit://app/'+page.name, root=str(root), width=width, height=height)
    scroll = 110 if name == 'scroll' else 0
    expression = MEASURE.replace('SCROLL', str(scroll))
    assert call('preview_open', backend='scene', clock='manual', **args)['backend']=='scene'
    try:
        if scroll:
            call('preview_act', action='scroll', deltaY=scroll)
        frame = call('scene_query')
        assert frame['capability']=='scene' and not frame['rasterized']
        nodes = {n['nodeKey'][1:]:n for n in frame['nodes'] if n['nodeKey'].startswith('#')}
        if name == 'pointer':
            assert nodes['veil']['pointerEvents'] is False
            assert call('preview_act',action='click',x=50,y=30)['value']
        if name == 'stack':
            assert nodes['below']['occludedBy']==nodes['top']['id']
        if name in ('seeded','overflow'):
            audit = call('scene_audit', checks=['overlap','clip','contrast','occluded'], minWcag=1, minApca=60)
            assert not audit['skippedChecks'] and not audit['truncated']
            expected = {('clip','#wide')} if name=='overflow' else {
                ('overlap','#first'), ('clip','#cut'), ('contrast','#dim'), ('occluded','#blocked')}
            found = {(i['check'],i['nodeKey']) for i in audit['issues']}
            assert expected <= found, (name, expected-found, found)
            if name == 'seeded':
                assert nodes['blocked']['occludedBy']==nodes['cover']['id']
                assert any(i['check']=='overlap' and i['otherId']==nodes['second']['id'] for i in audit['issues'])
    finally:
        call('preview_close')
    assert call('preview_open', backend='wk', **args)['backend']=='wk'
    try:
        wk = call('preview_evaluate', expression=expression)['value']
    finally:
        call('preview_close')
    chrome.navigate(page.as_uri())
    chromium = chrome.cdp('Runtime.evaluate', expression=expression, returnByValue=True)['result']['value']
    return check_boxes(name, nodes, wk, chromium)


def check_boxes(name, nodes, wk, chromium):
    report = {'nodes':len(nodes)}
    for engine, oracle in [('wk',wk),('chromium',chromium)]:
        if name=='pointer':
            assert oracle['top']=='button'
        if name=='stack':
            assert oracle['top']=='top'
        assert nodes and nodes.keys()==oracle['boxes'].keys(), (name,engine,nodes.keys() ^ oracle['boxes'].keys())
        errors = [(abs(n['box'][k]-oracle['boxes'][key][k]), key, k)
                  for key,n in nodes.items() for k in ('x','y','w','h')]
        delta,key,k = max(errors)
        report[engine] = round(delta,4)
        if delta > 1:
            print(name, engine, key, k, nodes[key]['box'], oracle['boxes'][key], flush=True)
    return report


def react(root):
    from run import Chrome, digest, serve
    call = binding()
    results = {}
    measure = MEASURE.replace('SCROLL', '0')
    with tempfile.TemporaryDirectory() as profile, serve(str(root)) as url, closing(Chrome(url, profile, 1)) as chrome:
        for width in (800, 390):
            chrome.cdp('Emulation.setDeviceMetricsOverride', width=width, height=450, deviceScaleFactor=2, mobile=False)
            chrome.navigate(url)
            args = dict(width=width, height=450)
            call('preview_open', tabId='wk', backend='wk', url=url, **args)
            try:
                call('preview_open', backend='scene', clock='manual', root=str(root), url='kit://app/', **args)
                try:
                    for stage in ('mount', 'click'):
                        action = ''
                        if stage == 'click':
                            call('preview_act', action='click', locator='#inc')
                            call('clock_step', mode='manual', frames=1)
                            action = 'document.getElementById("inc").click(); await Promise.resolve();'
                        expr = f'(async()=>{{ {action} await document.fonts.ready; return {measure}; }})()'
                        wk = call('preview_evaluate', tabId='wk', expression=expr)['value']
                        chromium = chrome.cdp('Runtime.evaluate', expression=expr, returnByValue=True,
                                              awaitPromise=True)['result']['value']
                        frame = call('scene_query')
                        assert frame['capability'] == 'scene' and not frame['rasterized']
                        nodes = {n['nodeKey'][1:]:n for n in frame['nodes'] if n['nodeKey'].startswith('#')}
                        assert ('status' in nodes) == (stage == 'click')
                        name = f'{width}-{stage}'
                        results[name] = check_boxes(name, nodes, wk, chromium)
                finally:
                    call('preview_close')
            finally:
                call('preview_close',tabId='wk')
    assert all(max(r['wk'],r['chromium']) <= 1 for r in results.values()), results
    return dict(css_sha256=digest(root/'app.css'), bundle_sha256=digest(root/'counter.js'),
                dylib_sha256=digest('build/libdormer.dylib'), max_css_px=results)


def run(chrome_type, width=800, height=450):
    with tempfile.TemporaryDirectory() as directory, tempfile.TemporaryDirectory() as profile:
        with closing(chrome_type('about:blank', profile, 1)) as chrome:
            # Emulated 2x keeps text rows on CSS pixels. A real 2x scale rounds them to device pixels.
            chrome.cdp('Emulation.setDeviceMetricsOverride', width=width, height=height, deviceScaleFactor=2, mobile=False)
            call = binding()
            results = {name:compare(call, chrome, Path(directory).resolve(), name, html, width, height)
                       for name,html in [*fixtures(), *pages()]}
            assert all(max(r['wk'],r['chromium'])<=1 for r in results.values()), results
            return results


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--responsive', action='store_true', help='check phone, tablet and desktop widths')
    parser.add_argument('--react', type=Path, help='temporary fixture from tests/react.mjs')
    args = parser.parse_args()
    root = args.react.resolve() if args.react else None
    from run import Chrome
    if args.responsive:
        for w,h in [(320,568),(390,844),(768,1024),(800,450),(1024,768),(1440,900)]:
            results = run(Chrome,w,h)
            print(w,h,len(results),sum(r['nodes'] for r in results.values()),
                  max(r['wk'] for r in results.values()),max(r['chromium'] for r in results.values()))
    else:
        print(json.dumps(react(root) if root else run(Chrome),indent=2))
