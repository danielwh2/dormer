"""Exercise real background input, nested documents, file boundaries and concurrency."""
import base64
import json
from pathlib import Path
import subprocess
import threading
import time
import uuid

PAGE = '''<!doctype html><title>Actions</title>
<button id="button" onclick="window.hit=event.isTrusted" ondblclick="window.twice=true"
 oncontextmenu="window.right=true;return false" onmousemove="window.over=true">Hit</button>
<input id="field" onkeydown="window.pressed=[event.key,event.isTrusted,event.shiftKey]">
<select><option>a</option><optgroup disabled><option>blocked</option><option>b</option></optgroup><option>b</option></select>
<input id="toggle" value="initial" onfocus="this.disabled=true">
<fieldset disabled><legend><input id="allowed" aria-label="Allowed"></legend><input id="disabled" aria-label="Disabled field" value="protected"></fieldset>
<input type="file" id="file">
<a href="data.bin" download id="save">Save</a>
<a href="index.html" target="_blank" id="popup">Popup</a>
<div id="root"></div><iframe src="frame.html"></iframe>
<script>document.querySelector('#root').attachShadow({mode:'open'}).innerHTML='<button>Shadow</button>'</script>'''


def browser_v2(server, root, url):
    call = server.call
    (root/'actions.html').write_text(PAGE)
    (root/'frame.html').write_text('<button onclick="parent.frameHit=event.isTrusted">Frame</button>')
    (root/'sample.txt').write_text('sample')
    dest = root.parent/'downloads'
    dest.mkdir()
    page = url+'actions.html'
    def observe():
        return subprocess.check_output(['build/background',str(server.process.pid)])
    def evaluate(expression):
        return call('preview_evaluate',expression=expression)['value']
    def act(action, **arguments):
        return call('preview_act',action=action,**arguments)
    def event(kind):
        deadline = time.monotonic()+5
        events = []
        while time.monotonic()<deadline:
            events.extend(call('preview_events')['events'])
            for item in events:
                if item['type']==kind:
                    assert item['v']==2 and item['tabId']=='default'
                    return item['data']
            time.sleep(.03)
        raise AssertionError((kind,events))
    observe()
    opened = call('preview_open',url=page,offscreen=True,lockOrigin=True,safari=True,popups=True,
                  uploadRoot=str(root),downloadDirectory=str(dest))
    assert not opened['visible'] and opened['offscreen']
    observe()
    assert 'Safari/' in evaluate('navigator.userAgent')
    for condition,value in [('selector','#button'),('text','Hit'),('url','actions.html'),('network_idle','')]:
        assert call('preview_wait_for',condition=condition,value=value)['value']
    call('preview_wait_for',condition='selector',value='.absent',timeoutMs=120,fail=True)
    plain = call('preview_capture')['screenshot']
    marked = call('preview_snapshot',marks=True)
    elements = {item['name']:item for item in marked['interactiveElements']}
    assert {'Shadow','Frame'} <= elements.keys(),elements
    assert elements['Disabled field']['disabled'] is True
    call('preview_act',action='type',locator='#disabled',text='changed',fail=True)
    assert evaluate("document.querySelector('#disabled').value")=='protected'
    assert all(elements[k]['box']['width']>0 and elements[k]['mark']>0 for k in ['Shadow','Frame'])
    assert plain['width']==marked['screenshot']['width']
    def pixels(image):
        return subprocess.check_output(['ffmpeg','-v','error','-i','pipe:0','-pix_fmt','rgb24','-f','rawvideo','pipe:1'],
                                       input=base64.b64decode(image['data']))
    assert pixels(plain)!=pixels(marked['screenshot'])
    assert pixels(plain)==pixels(call('preview_capture')['screenshot'])
    assert not elements['Allowed']['disabled']
    act('type',locator='#allowed',text='allowed')
    call('preview_act',action='type',locator='#toggle',text='blocked',fail=True)
    assert evaluate("[document.querySelector('#allowed').value,document.querySelector('#toggle').value]")==['allowed','initial']
    # Scrolling the iframe into view changes its offset after the snapshot.
    evaluate("document.querySelector('iframe').style.marginTop='1300px'")
    frame = next(n for n in call('preview_snapshot')['interactiveElements'] if n['name']=='Frame')
    act('click', locator=frame['locator'])
    assert evaluate('window.frameHit') is True
    evaluate("(document.querySelector('iframe').style.marginTop='',scrollTo(0,0),true)")
    evaluate("""(window.frameHit=false,document.querySelector('iframe').style.cssText=
        'padding-left:80px;transform:scale(0.5);transform-origin:top left',true)""")
    scaled = next(n for n in call('preview_snapshot')['interactiveElements'] if n['name']=='Frame')
    assert abs(scaled['box']['width']*2-frame['box']['width']) < 0.1
    act('click', locator=scaled['locator'])
    assert evaluate('window.frameHit') is True
    evaluate("document.querySelector('iframe').style.cssText=''")
    # A native click must not activate an unrelated control on top of the target.
    evaluate('''document.body.insertAdjacentHTML('beforeend',
        '<button id="cover" style="position:fixed;inset:0;z-index:10" onclick="window.wrong=true">Cover</button>')''')
    call('preview_act',action='click',locator='#button',fail=True)
    assert evaluate('!window.wrong && !window.hit')
    evaluate('document.querySelector("#cover").remove()')
    act('hover',locator='#button')
    # The Mac may be in use. Require a stable sample across both actual actions.
    for _ in range(20):
        start = observe()
        act('click',locator='#button')
        act('press_key',locator='#field',key='Enter',modifiers='Shift')
        end = observe()
        if start==end:
            break
    else:
        raise AssertionError('Pointer moved during every action pair')
    assert evaluate('[hit,pressed]')==[True,['Enter',True,True]]
    act('double_click',locator='#button')
    act('right_click',locator='#button')
    flags = evaluate('[window.twice,window.right,window.over]')
    assert flags==[True,True,True],flags
    call('preview_act',action='select_option',locator='select',value='blocked',fail=True)
    assert evaluate('document.querySelector("select").selectedIndex')==0
    act('select_option',locator='select',value='b')
    assert evaluate('document.querySelector("select").selectedIndex')==3
    assert evaluate('document.querySelector("select").value')=='b'
    # The user can switch apps during the preceding checks. The sampler
    # independently rejects an active Dormer or a visible background window.
    observe()
    for name in ['../outside.txt','outside.txt']:
        call('preview_act',action='upload_file',locator='#file',path=name,fail=True)
    act('upload_file',locator='#file',path='sample.txt')
    assert evaluate('''new Promise(resolve=>{
        const input = document.querySelector('#file');
        const read = () => resolve(input.files[0].text());
        if (input.files.length) read();
        else input.addEventListener('change',read,{once:true});
    })''')=='sample'
    act('click',locator='#save')
    path = Path(event('download.finished')['path'])
    assert path.parent==dest and path.read_bytes()==(root/'data.bin').read_bytes()
    act('click',locator='#popup')
    popup = event('popup.opened')
    assert popup['url']==url+'index.html' and not popup['visible']
    call('preview_close',tabId=popup['tabId'])
    call('preview_set_cookies',cookies={'dormer_test_theme':'dark'})
    assert evaluate('document.cookie')=='dormer_test_theme=dark'
    call('preview_set_cookies',cookies={'other':'light'},fail=True)
    evaluate('(document.body.style.height="4000px",addEventListener("wheel",e=>window.wheel=e.isTrusted),true)')
    assert act('scroll',deltaY=120)['dispatch']=='responder'
    # Delivery and compositor scrolling are asynchronous. Observe both for one wheel.
    wheel = evaluate("""new Promise(resolve=>{
        const end=performance.now()+1500;
        function check(){
            if ((window.wheel && scrollY>0) || performance.now()>=end) resolve([window.wheel,scrollY]);
            else setTimeout(check,16);
        }
        check();
    })""")
    assert wheel[0] is True and wheel[1]>0, wheel
    call('preview_navigate',url=url+'index.html')
    assert call('preview_back')['url']==page
    assert call('preview_forward')['url']==url+'index.html'
    assert call('preview_reload')['url']==url+'index.html'
    call('preview_handoff',show=True,fail=True)
    call('preview_close')
    call('preview_open',url=url,profile=str(uuid.uuid4()),blockAssets=True)
    assert not evaluate('fetch("/tracker/data").then(()=>true,()=>false)')
    evaluate('window.preserved=42')
    assert call('preview_handoff',show=True)['visible']
    subprocess.check_output(['build/background',str(server.process.pid),'visible'])
    assert not call('preview_handoff',show=False)['visible']
    observe()
    assert [e['type'] for e in call('preview_events')['events']][-2:]==['handoff.shown','handoff.hidden']
    assert evaluate('window.preserved')==42
    call('preview_close')
    print('Background focus, trusted input, marked DOM, scoped files, preferences and handoff passed')


def concurrent(url, barrier):
    # The HTTP handler releases each response only after all five requests arrive.
    for mode in ('session','mcp'):
        requests = []
        for i in range(5):
            args = dict(name='preview_open',arguments=dict(url=url+'gate',tabId=str(i)))
            request = dict(id=i,v=2,**args) if mode=='session' else dict(jsonrpc='2.0',method='tools/call',id=i,params=args)
            requests.append(json.dumps(request))
        replies = subprocess.check_output(['build/dormer',mode],text=True,input='\n'.join(requests)+'\n',timeout=20)
        assert not barrier.broken
        results = [json.loads(line) for line in replies.splitlines()]
        assert sorted(r['id'] for r in results)==list(range(5))
        for reply in results:
            body = reply['result']
            if mode=='mcp':
                body = body['structuredContent']
            assert body['tabId']==str(reply['id']) and body['url']==url+'gate'
    print('Five simultaneous WebKit loads passed in both session and MCP')


def ordering():
    requests = [dict(name='preview_open',arguments=dict(url='about:blank')),
                dict(name='unknown'),
                dict(name='preview_evaluate',arguments=dict(expression='21*2')),
                dict(name='preview_close')]
    def run(commands, mode='session'):
        lines = ''.join(json.dumps(r)+'\n' for r in commands)
        output = subprocess.check_output(['build/dormer',mode],text=True,input=lines,timeout=15)
        return [json.loads(line) for line in output.splitlines()]
    def check(results):
        opened, rejected, value, closed = results
        assert opened['url']=='about:blank' and rejected['code']=='invalid_arguments'
        assert value['value']==42 and closed['closed']=='default'
    from properties import response_order
    response_order(run)
    check(run(requests))
    tagged = run([dict(v=2,id=i,**request) for i,request in enumerate(requests)])
    assert all(item['v']==2 for item in tagged)
    check([item['result'] for item in sorted(tagged,key=lambda item:item['id'])])
    wrong, = run([dict(v=3,id='version',name='preview_open')])
    assert wrong['id']=='version' and wrong['result']['code']=='invalid_arguments'
