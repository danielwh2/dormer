"""Exercise release entry points only. Every program, fixture and assertion is mandatory."""
import base64
import contextlib
import functools
import http.server
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import threading
import uuid

from browser_v2 import browser_v2, concurrent, ordering


def run(*args):
    return subprocess.check_output(args, text=True, timeout=90)


def cli(tool, **arguments):
    return json.loads(run('build/bnk', tool, json.dumps(arguments)))


def center_gray(image):
    # Decode independently so a stale screenshot or incorrect seek cannot pass on dimensions alone.
    pixel = subprocess.check_output(['ffmpeg','-v','error','-i','pipe:0','-vf','format=gray,crop=1:1',
                                     '-f','rawvideo','pipe:1'],input=base64.b64decode(image['data']),timeout=10)
    assert len(pixel) == 1
    return pixel[0]


class Server:
    def __enter__(self):
        self.process = subprocess.Popen(['build/bnk', 'mcp'], text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.count = 0
        self.process.stdin.write('bad\n')
        self.process.stdin.flush()
        assert json.loads(self.process.stdout.readline())['error']['code'] == -32700
        assert self.rpc('initialize', {'protocolVersion':'2025-06-18'})['protocolVersion'] == '2025-06-18'
        self.process.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        assert self.rpc('ping') == {}
        self.tools = {t['name'] for t in self.rpc('tools/list')['tools']}
        assert self.tools == {t['name'] for t in json.loads(run('build/bnk', 'list'))}
        self.used = set()
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        assert self.process.wait(timeout=10) == 0

    def rpc(self, method, params=None):
        self.count += 1
        request = dict(jsonrpc='2.0', id=str(self.count), method=method, params=params or {})
        print(json.dumps(request), file=self.process.stdin, flush=True)
        reply = json.loads(self.process.stdout.readline())
        assert reply['id'] == request['id'] and 'result' in reply, reply
        return reply['result']

    def call(self, name, fail=False, **arguments):
        result = self.rpc('tools/call', dict(name=name, arguments=arguments))
        assert result.get('isError',False) == fail, (name, str(result)[:350])
        if fail:
            return result['content'][0]['text']
        self.used.add(name)
        obj = result['structuredContent']
        if 'screenshot' in obj:
            image = obj['screenshot']
            assert result['content'][1]['type'] == 'image' and result['content'][1]['data'] == image['data']
            png = base64.b64decode(image['data'], validate=True)
            assert png.startswith(b'\x89PNG\r\n\x1a\n')
            assert struct.unpack('>II',png[16:24]) == (image['width'],image['height'])
        return obj


class Handler(http.server.SimpleHTTPRequestHandler):
    gate = threading.Barrier(5,timeout=8)

    def do_GET(self):
        if self.path=='/gate':
            self.gate.wait()
            self.path='/index.html'
        super().do_GET()

    def log_message(self, *_):
        pass


@contextlib.contextmanager
def site(directory):
    handler = functools.partial(Handler, directory=str(directory))
    with http.server.ThreadingHTTPServer(('127.0.0.1', 0),handler) as server:
        thread = threading.Thread(target=server.serve_forever,daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}/'
        finally:
            server.shutdown()
            thread.join()


def browser(call, directory, url):
    root = str(directory)
    call('preview_open', url='file:///etc/', fail=True)
    call('preview_open', url='about:blank', lockOrigin=True, fail=True)
    call('preview_open', url='about:blank', root=root, fail=True)
    call('preview_open', url='about:config', fail=True)
    call('preview_open', url='about:blank', width=635, height=447)
    blank = call('preview_capture')['screenshot']
    assert call('preview_navigate', url=url)['url'] == url
    # Odd dimensions exercise row padding and unequal strip lengths at 1x and 2x.
    call('preview_evaluate', expression="document.documentElement.innerHTML='<body style=\"background:#ff0000\"></body>'")
    image = call('preview_capture')['screenshot']
    assert image['data'] != blank['data']
    pixels = subprocess.check_output(['ffmpeg','-v','error','-xerror','-err_detect','crccheck+explode',
                                      '-i','pipe:0','-pix_fmt','rgba','-f','rawvideo','pipe:1'],
                                     input=base64.b64decode(image['data']),timeout=10)
    assert pixels == b'\xff\x00\x00\xff' * (image['width'] * image['height'])
    call('preview_close')
    call('preview_open', url='kit://app/', root=root, width=400, height=300)
    assert call('preview_status')['url'] == 'kit://app/'
    call('preview_navigate', url=url, fail=True)
    snapshot = call('preview_snapshot', includeImage=True)
    assert 'Push' in snapshot['dom'] and snapshot['accessibilityTree'][0]['name'] == 'Name'
    ref = snapshot['interactiveElements'][0]['locator']
    call('preview_act', action='type', locator=ref, text='café', clear=True)
    call('preview_act', action='click', locator='button')
    call('preview_act', action='scroll', deltaY=120)
    def evaluate(expression):
        return call('preview_evaluate',expression=expression)['value']
    assert evaluate('document.querySelector("input").value') == 'café'
    assert evaluate('scrollY') == 120
    call('preview_snapshot')
    call('preview_act', action='click', locator=ref, fail=True)
    call('preview_send',message={'hello':42})
    assert call('preview_receive')['messages'] == [{'hello':42}]
    assert call('preview_receive')['messages'] == []
    for header, status, length in [('bytes=3-6',206,4),('bytes=-9',206,9),('bytes=1-',206,131071),
                                   ('bytes=999999-',416,0),('bytes=2-1',416,0),('bytes=0-3,5-6',416,0)]:
        result = evaluate("fetch('/data.bin',{headers:{Range:'"+header+"'}}).then(async r=>[r.status,(await r.arrayBuffer()).byteLength])")
        assert result == [status,length], (header,result)
    assert evaluate("fetch('/outside.txt').then(r=>r.status)") == 404
    trace = call('preview_trace', clear=True)
    assert trace['networkEntries'] and any(e['text']=='pressed' for e in trace['consoleEntries'])
    assert call('preview_resize',width=512,height=256)['viewport']['width']==512
    for color, expected in [('black',0), ('white',255)]:
        evaluate(f'document.body.style.background="{color}"')
        shot = call('preview_capture')['screenshot']
        assert shot['width'] >= 512 and center_gray(shot) == expected
    call('preview_close')
    profile = str(uuid.uuid4())
    call('preview_open',url=url,profile=profile,lockOrigin=True)
    call('preview_navigate',url='about:blank',fail=True)
    call('preview_navigate',url=url+'index.html')
    evaluate("document.cookie='kit=yes; max-age=300; path=/'")
    assert any(c['name']=='kit' for c in call('preview_cookies')['cookies'])
    call('preview_navigate',url=url.replace('127.0.0.1','localhost'),fail=True)
    call('preview_send',message=True,fail=True)
    call('preview_close')
    call('preview_open',url=url,profile=profile)
    assert evaluate('document.cookie') == 'kit=yes'
    evaluate("document.cookie='kit=; max-age=0; path=/'")
    call('preview_close')
    call('preview_open',url=url,open=True)
    assert call('preview_status')['visible'] and not call('preview_cookies')['cookies']
    call('preview_close')
    print('WebKit automation, window, profile, IPC and range tests passed')


def media(call, tmp, clip):
    path = str(clip)
    info = call('media_probe',path=path)
    assert (info['width'],info['height'],info['fps'],info['audioTracks']) == (640,360,30,1),info
    assert cli('media_probe',path=path) == info
    assert json.loads(run('node','examples/embed.mts','media_probe',json.dumps({'path':path}))) == info
    call('film_frames',path=path,seconds=[8],fail=True)
    call('film_frames',path=path,count=2,frames=[1],fail=True)
    image = call('film_frames',path=path,frames=[15])
    assert image['screenshot']['width']==640 and '0.500' in image['text']
    # Frame 15 alone has a white center marker. The clip uses reordered H.264 frames.
    assert center_gray(image['screenshot']) > 250
    assert center_gray(call('film_frames',path=path,seconds=[0.5],maxSize=320)['screenshot']) > 250
    assert center_gray(call('film_frames',path=path,frames=[14])['screenshot']) < 10
    sheet = call('film_frames',path=path,seconds=[1,0,1],columns=3,maxSize=160)
    assert sheet['screenshot']['width']==480 and sheet['text'].startswith('1.000 s, 0.000 s')
    out = str(tmp/'sheet.png')
    call('film_frames',path=path,count=4,output=out)
    assert cli('media_probe',path=out)['type']=='image'
    call('film_frames',path=path,count=4,output=out,fail=True)
    call('image_thumbnails',paths=[out,path],directory=str(tmp),fail=True)
    assert not (tmp/'0000.jpg').exists()
    batch = call('image_thumbnails',paths=[out,out],directory=str(tmp),maxSize=100)
    assert len(batch['paths']) == 2 and all(cli('media_probe',path=p)['width']==100 for p in batch['paths'])
    for codec, options in [('h264',{}), ('hevc',{}), ('hevc',{'preferSpeed':False})]:
        output = str(tmp/(codec+('-quality' if options else '')+'.mp4'))
        assert call('media_transcode',path=path,output=output,codec=codec,**options)['hardware']
        meta = json.loads(run('ffprobe','-v','error','-show_streams','-of','json',output))['streams']
        assert {s['codec_name'] for s in meta} == {codec,'aac'}
        video = next(s for s in meta if s['codec_type']=='video')
        assert int(video['nb_frames'])==60 and video['width']==640
        run('ffmpeg','-v','error','-xerror','-i',output,'-f','null','-')
        call('media_transcode',path=path,output=output,codec=codec,fail=True)
    print('Media, codecs, CLI and Node-API passed')


def main():
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory).resolve()
        root = tmp/'site'
        root.mkdir()
        (root/'index.html').write_text('''<!doctype html><title>Fixture</title><body style="height:3000px">
            <input aria-label="Name"><button onclick="console.log('pressed')">Push</button>
            <script>addEventListener('native-message', e=>webkit.messageHandlers.native.postMessage(e.detail))</script>''')
        (root/'data.bin').write_bytes(bytes(range(256))*512)
        (tmp/'outside.txt').write_text('private fixture')
        (root/'outside.txt').symlink_to(tmp/'outside.txt')
        clip = tmp/'clip.mp4'
        run('ffmpeg','-v','error','-f','lavfi','-i','testsrc2=size=640x360:rate=30',
            '-f','lavfi','-i','sine=frequency=440','-t','2',
            '-vf',r'drawbox=288:148:64:64:black:fill,drawbox=288:148:64:64:white:fill:enable=eq(n\,15)',
            '-c:v','libx264','-bf','3','-c:a','aac',str(clip))
        with site(root) as url, Server() as server:
            print(run('build/abi',json.dumps(dict(path=str(clip))),json.dumps(dict(url=url))).strip())
            assert 'closed' in run('build/embed',url)
            browser(server.call,root,url)
            browser_v2(server,root,url)
            concurrent(url,Handler.gate)
            ordering()
            media(server.call,tmp,clip)
            assert server.used == server.tools, server.tools-server.used
            print(f'All {len(server.tools)} MCP tools passed')


if __name__ == '__main__':
    main()
