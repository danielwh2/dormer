"""Process-cold starts, warm PNG captures and matched native/FFmpeg jobs on macOS."""
import base64
import contextlib
import functools
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import statistics
import struct
import subprocess as sp
import sys
import tempfile
import threading
import time
import zipfile

import layout
import scene
from scene import PAGE

ROOT = Path(__file__).resolve().parents[1]
os.chdir(ROOT)
KIT = Path('build/dormer').resolve()
FF = Path(shutil.which('ffmpeg')).resolve()
CACHE = Path.home()/'Library/Caches'
WORK = ROOT/'build/bench'
WORK.mkdir(exist_ok=True)
CHROME = Path(os.getenv('CHROME') or sorted(CACHE.glob('ms-playwright/chromium_headless_shell-*/chrome-headless-shell-mac-arm64/chrome-headless-shell'))[-1])
ELECTRON = Path(os.getenv('ELECTRON') or WORK/'Electron.app/Contents/MacOS/Electron')
TRIALS = 12  # A multiple of the four engines, so each runs in every position equally often.
MEDIA_TRIALS = 9
CAPTURES = 8
SCALE = 2  # Scene always renders at 2x. The others match it.


def output(*cmd):
    return sp.check_output(cmd,text=True).strip()


def digest(file):
    h = hashlib.sha256()
    with open(file,'rb') as f:
        for block in iter(functools.partial(f.read,1048576), b''):
            h.update(block)
    return h.hexdigest()


def elapsed(start):
    return round((time.perf_counter_ns()-start)/1e6,3)


def process_table():
    rows = output('ps','-axo','pid=,ppid=,comm=').splitlines()
    return {int(pid):(int(parent),Path(cmd).name) for pid,parent,cmd in (r.split(None,2) for r in rows if len(r.split(None,2))==3)}


def footprint(pid):
    data = output('/usr/bin/footprint','--noCategories','-f','bytes','-p',str(pid))
    return {key:int(re.search(r'^\s*'+key+r':\s*(\d+) B',data,re.M).group(1))
            for key in ('phys_footprint','phys_footprint_peak')}


def group(pid, before, webkit):
    table = process_table()
    ids = {pid}
    if webkit:
        extra = {i for i,(_,name) in table.items() if i not in before and name.startswith('com.apple.WebKit.')}
        assert any('WebContent' in table[i][1] for i in extra), 'Missing WebKit content process'
        ids |= extra
    while True:
        children = {i for i,(parent,_) in table.items() if parent in ids}
        if children <= ids:
            break
        ids |= children
    rows = [dict(process=table[i][1],**footprint(i)) for i in sorted(ids)]
    assert len(rows)>1, rows
    return {'processes':rows,'bytes':sum(p['phys_footprint'] for p in rows)}


class Lines:
    def __init__(self, command, **kwargs):
        self.proc = sp.Popen(command,stdin=sp.PIPE,stdout=sp.PIPE,**kwargs)

    def request(self, line):
        self.proc.stdin.write((line+'\n').encode())
        self.proc.stdin.flush()
        return json.loads(self.proc.stdout.readline())

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=10)


class Native(Lines):
    OPTIONS = {}

    def __init__(self,url,root,scale):
        super().__init__([KIT,'session'])
        result = self.request(json.dumps(dict(name='preview_open',arguments=dict(
            self.OPTIONS,url=url,root=root,width=800,height=450))))
        assert 'error' not in result and result.get('backend') == self.OPTIONS.get('backend',result.get('backend')), result

    def navigate(self, url):
        result = self.request(json.dumps(dict(name='preview_navigate',arguments=dict(url=url))))
        assert 'error' not in result and result['url'] == url, result

    def capture(self):
        return self.request('{"name":"preview_capture"}')['screenshot']['data']


class Scene(Native):
    OPTIONS = dict(backend='scene', clock='manual')

    def fresh(self):
        # A clock step makes a new frame, so the last PNG cannot be reused. Callers time both requests.
        step = self.request('{"name":"clock_step","arguments":{"mode":"manual","frames":1}}')
        shot = self.request('{"name":"preview_capture"}')
        assert shot['sceneId'] == step['sceneId'] != getattr(self,'last',None), step
        self.last = step['sceneId']
        return shot['screenshot']['data']


class Electron(Lines):
    def __init__(self,url,profile,scale):
        super().__init__([ELECTRON,'--mute-audio','--force-device-scale-factor='+str(scale),str(ROOT/'bench/electron.cjs')],
            env=dict(os.environ,DORMER_BENCH_PROFILE=profile,DORMER_BENCH_URL=url,DORMER_BENCH_SCALE=str(scale)))

    def navigate(self, url):
        result = self.request(json.dumps(dict(url=url)))
        assert result['url'] == url, result

    def capture(self):
        result = self.request('capture')
        self.version = result['version']
        return result['data']


class Chrome:
    # The fastest settings found for these pages. BENCHMARKS.md lists the variants tried.
    FLAGS = ('--disable-gpu-vsync','--disable-frame-rate-limit')

    # Chromium reads CDP on fd 3 and writes NUL-framed responses on fd 4.
    def __init__(self,url,profile,scale,flags=()):
        read_in, self.send = os.pipe()
        self.receive, write_out = os.pipe()
        def pipes():
            os.dup2(read_in,3,inheritable=True)
            os.dup2(write_out,4,inheritable=True)
        self.proc = sp.Popen([CHROME,*self.FLAGS,*flags,'--mute-audio','--remote-debugging-pipe','--user-data-dir='+profile,'--no-first-run',
            '--hide-scrollbars','--window-size=800,450','--force-device-scale-factor='+str(scale),url],
            close_fds=False,preexec_fn=pipes,stderr=sp.DEVNULL)
        os.close(read_in)
        os.close(write_out)
        self.buffer = bytearray()
        self.sequence = 0
        self.session = None
        targets = self.cdp('Target.getTargets')['targetInfos']
        target = next(t['targetId'] for t in targets if t['type']=='page')
        self.session = self.cdp('Target.attachToTarget',targetId=target,flatten=True)['sessionId']
        self.cdp('Page.enable')
        # Opening the page directly beats loading a blank one first.
        while self.cdp('Runtime.evaluate',expression='[location.href,document.readyState]',returnByValue=True)['result']['value'] != [url,'complete']:
            time.sleep(.0005)

    def navigate(self, url):
        self.cdp('Page.navigate',url=url)
        while self.read().get('method') != 'Page.loadEventFired':
            pass

    def read(self):
        # Search only new bytes. Rescanning would charge Chromium for large screenshots.
        end = self.buffer.find(0)
        while end < 0:
            chunk = os.read(self.receive,1048576)
            if not chunk:
                raise RuntimeError('CDP disconnected')
            found = chunk.find(0)
            end = len(self.buffer)+found if found >= 0 else -1
            self.buffer.extend(chunk)
        line = bytes(self.buffer[:end])
        del self.buffer[:end+1]
        return json.loads(line)

    def send_command(self,method,**params):
        self.sequence += 1
        req = dict(id=self.sequence,method=method,params=params)
        if self.session:
            req['sessionId'] = self.session
        os.write(self.send,json.dumps(req).encode()+b'\0')
        return self.sequence

    def cdp(self,method,**params):
        expected = self.send_command(method,**params)
        while True:
            msg = self.read()
            if msg.get('id') == expected:
                assert 'result' in msg, msg
                return msg['result']

    def capture(self):
        return self.cdp('Page.captureScreenshot',format='png',optimizeForSpeed=True)['data']

    def close(self):
        os.close(self.send)
        os.close(self.receive)
        self.proc.wait(timeout=10)


def source(driver, public, page):
    # Every engine reads the same local file.
    return 'kit://app/'+page if issubclass(driver,Native) else (Path(public)/page).as_uri()


def rgba_digest(png):
    pixels = sp.check_output([FF,'-v','error','-xerror','-i','pipe:0','-pix_fmt','rgba','-f','rawvideo','pipe:1'],input=png)
    return hashlib.sha256(pixels).hexdigest()


def prepared_runs(records, public):
    # Start each engine separately from the cold trials. The dashboard URL
    # reaches the driver only after one blank-page capture has returned.
    drivers = {driver.__name__:driver for driver in (Native,Chrome,Electron,Scene)}
    for row in records:
        driver = drivers[row['engine']]
        with tempfile.TemporaryDirectory() as profile:
            launch = time.perf_counter_ns()
            home = public if issubclass(driver,Native) else profile
            with contextlib.closing(driver(source(driver,public,'blank.html'),home,SCALE)) as browser:
                blank = browser.capture()
                start = time.perf_counter_ns()
                browser.navigate(source(driver,public,'index.html'))
                png = browser.capture()
                end = time.perf_counter_ns()
                first = base64.b64decode(png)
                assert png != blank and list(struct.unpack('>II',first[16:24])) == row['pixels']
                pixels = rgba_digest(first)
                assert pixels == row['rgba_sha256'], (driver,'Prepared view pixels differ')
                row['prepared'] = dict(setup_ms=round((start-launch)/1e6,3),
                    navigation_to_png_ms=round((end-start)/1e6,3),total_ms=round((end-launch)/1e6,3),
                    rgba_sha256=pixels)
                print(driver.__name__, 'prepared', row['prepared']['navigation_to_png_ms'], flush=True)


def zero_raster(public):
    samples = []
    for _ in range(TRIALS):
        start = time.perf_counter_ns()
        with contextlib.closing(Scene('kit://app/index.html', public, SCALE)) as browser:
            frame = browser.request('{"name":"scene_query","arguments":{"selector":"article"}}')
            query_ms = elapsed(start)
            assert len(frame['nodes']) == 60 and not frame['rasterized']
            one = footprint(browser.proc.pid)
            for i in range(4):
                args = dict(backend='scene', clock='manual', width=800, height=450,
                            root=public, tabId=str(i), url='kit://app/index.html')
                browser.proc.stdin.write((json.dumps(dict(v=2,id=i,name='preview_open',arguments=args))+'\n').encode())
            browser.proc.stdin.flush()
            replies = [json.loads(browser.proc.stdout.readline()) for _ in range(4)]
            assert sorted(r['id'] for r in replies)==list(range(4))
            for r in replies:
                assert r['result']['backend']=='scene' and r['result']['tabId']==str(r['id'])
            five = footprint(browser.proc.pid)
            samples.append(dict(launch_to_query_ms=query_ms, one_tab=one, five_tabs=five))
    return samples


def browsers(public):
    records = []
    order = [Native,Chrome,Electron,Scene]
    for trial in range(TRIALS):
        turn = trial%len(order)
        for driver in order[turn:]+order[:turn]:
            with tempfile.TemporaryDirectory() as profile:
                before = process_table()
                start = time.perf_counter_ns()
                home = public if issubclass(driver,Native) else profile
                with contextlib.closing(driver(source(driver,public,'index.html'),home,SCALE)) as browser:
                    png = browser.capture()
                    cold = elapsed(start)
                    first = base64.b64decode(png)
                    width,height = struct.unpack('>II',first[16:24])
                    assert (width,height) == (800*SCALE,450*SCALE) and len(first)>10000, (driver,width,height,len(first))
                    warm = []
                    for _ in range(CAPTURES):
                        start = time.perf_counter_ns()
                        png = browser.capture()
                        warm.append(elapsed(start))
                        assert len(png)>10000
                    fresh = []
                    for _ in range(CAPTURES if driver is Scene else 0):
                        start = time.perf_counter_ns()
                        shot = browser.fresh()
                        fresh.append(elapsed(start))
                        assert shot == png, 'Static page changed'
                    time.sleep(.25)
                    if driver is Scene:
                        usage = footprint(browser.proc.pid)
                        ram = dict(processes=[dict(process='dormer', **usage)], bytes=usage['phys_footprint'])
                    else:
                        ram = group(browser.proc.pid,before,driver is Native)
                    first_hash = rgba_digest(first)
                    last_hash = rgba_digest(base64.b64decode(png))
                    assert first_hash == last_hash, (driver, 'Static page pixels changed')
                    records.append(dict(engine=driver.__name__,cold_ms=cold,captures_ms=warm,**(dict(fresh_captures_ms=fresh) if fresh else {}),
                        pixels=[width,height],png_bytes=len(first),rgba_sha256=first_hash,
                        memory=ram,version=getattr(browser,'version',None)))
                    print(driver.__name__,cold,statistics.median(warm),ram['bytes'],flush=True)
    prepared_runs(records,public)
    return records


AGENT_PAGE = PAGE.replace('<h1>', '<button onclick="this.textContent=event.isTrusted?\'Done\':\'Untrusted\'">Run</button><h1>')


CHECK_CLICK = """new Promise(resolve=>{
    const button = document.querySelector('button');
    if (button.textContent !== 'Run') return resolve(button.textContent);
    const observer = new MutationObserver(()=>{
        observer.disconnect();
        resolve(button.textContent);
    });
    observer.observe(button,{childList:true});
    setTimeout(()=>resolve('timeout'),2000);
})"""


def agent_workflow(driver, public):
    url = source(driver,public,'agent.html')
    with tempfile.TemporaryDirectory() as profile:
        start = time.perf_counter_ns()
        if driver is Native:
            with contextlib.closing(Lines([KIT,'session'])) as browser:
                def call(name, **args):
                    response = browser.request(json.dumps(dict(v=2,id=name,name='preview_'+name,arguments=args)))
                    assert response['id']==name and 'error' not in response['result'], response
                    return response['result']
                call('open',url=url,root=public,width=800,height=450,offscreen=True)
                snapshot = call('snapshot')
                button = next(el for el in snapshot['interactiveElements'] if el['name']=='Run')
                call('act',action='click',locator=button['locator'])
                assert call('evaluate',expression=CHECK_CLICK)['value']=='Done'
                png = call('capture')['screenshot']['data']
                duration = elapsed(start)
        else:
            with contextlib.closing(Chrome(url,profile,SCALE)) as browser:
                def evaluate(expression):
                    return browser.cdp('Runtime.evaluate',expression=expression,returnByValue=True,awaitPromise=True)['result']['value']
                snapshot = evaluate('''({dom:document.documentElement.outerHTML,
                    visibleText:document.body.innerText,buttons:[...document.querySelectorAll('button')].map(el=>({
                    name:el.innerText,box:el.getBoundingClientRect().toJSON()}))})''')
                rect = next(el['box'] for el in snapshot['buttons'] if el['name']=='Run')
                for kind in ('mousePressed','mouseReleased'):
                    browser.cdp('Input.dispatchMouseEvent',type=kind,button='left',clickCount=1,
                                x=rect['x']+rect['width']/2,y=rect['y']+rect['height']/2)
                assert evaluate(CHECK_CLICK)=='Done'
                png = browser.capture()
                duration = elapsed(start)
        data = base64.b64decode(png,validate=True)
        assert struct.unpack('>II',data[16:24])==(800*SCALE,450*SCALE) and len(data)>10000
        return dict(ms=duration,png_bytes=len(data),rgba_sha256=rgba_digest(data))


def five_tabs(driver, url):
    with tempfile.TemporaryDirectory() as profile:
        before = process_table()
        if driver is Native:
            browser = Lines([KIT,'session'])
        else:
            # Per-tab scaling. The launch flag makes hidden tabs paint at 2x, which costs Chromium 100 MB.
            browser = Chrome('about:blank',profile,1)
        with contextlib.closing(browser):
            if driver is Native:
                for i in range(5):
                    args = dict(url=url+str(i),tabId=str(i),width=800,height=450)
                    request = dict(v=2,id=i,name='preview_open',arguments=args)
                    browser.proc.stdin.write((json.dumps(request)+'\n').encode())
                browser.proc.stdin.flush()
                replies = [json.loads(browser.proc.stdout.readline()) for _ in range(5)]
                assert sorted(item['id'] for item in replies)==list(range(5))
                for reply in replies:
                    tab = str(reply['id'])
                    assert reply['result']['url']==url+tab
                    request = dict(v=2,id=tab,name='preview_evaluate',arguments=dict(tabId=tab,expression='document.title'))
                    assert browser.request(json.dumps(request))['result']['value']=='Dashboard'
            else:
                sessions = [browser.session]
                for _ in range(4):
                    browser.session = None
                    target = browser.cdp('Target.createTarget',url='about:blank')['targetId']
                    browser.session = browser.cdp('Target.attachToTarget',targetId=target,flatten=True)['sessionId']
                    sessions.append(browser.session)
                for session in sessions:
                    browser.session = session
                    browser.cdp('Emulation.setDeviceMetricsOverride',width=800,height=450,deviceScaleFactor=SCALE,mobile=False)
                pending = set()
                for i, session in enumerate(sessions):
                    browser.session = session
                    pending.add(browser.send_command('Page.navigate',url=url+str(i)))
                while pending:
                    message = browser.read()
                    if message.get('id') in pending:
                        assert 'result' in message and 'errorText' not in message['result'], message
                        pending.remove(message['id'])
                # All five must reach the server before it returns a document.
                for i, session in enumerate(sessions):
                    browser.session = session
                    deadline = time.monotonic()+10
                    while True:
                        state = browser.cdp('Runtime.evaluate',expression='[location.href,document.readyState,document.title,innerWidth*devicePixelRatio]',returnByValue=True)
                        if state['result'].get('value') == [url+str(i),'complete','Dashboard',800*SCALE]:
                            break
                        assert time.monotonic()<deadline, state
                        time.sleep(.01)
            time.sleep(.25)
            return group(browser.proc.pid,before,driver is Native)


def agent_runs(url, public):
    records = []
    for trial in range(TRIALS):
        for driver in ([Native,Chrome] if trial%2==0 else [Chrome,Native]):
            workflow = agent_workflow(driver,public)
            ram = five_tabs(driver,url+'parallel/')
            assert not Quiet.barrier.broken
            records.append(dict(engine=driver.__name__,workflow=workflow,five_tabs=ram))
            print(driver.__name__,'workflow',workflow['ms'],'five tabs',ram['bytes'],flush=True)
    return records


class Quiet(http.server.SimpleHTTPRequestHandler):
    barrier = threading.Barrier(5,timeout=10)

    def do_GET(self):
        if self.path.startswith('/parallel/'):
            self.barrier.wait()
            self.path='/index.html'
        super().do_GET()

    def log_message(self,*args):
        pass


@contextlib.contextmanager
def serve(public):
    handler = functools.partial(Quiet,directory=public)
    with http.server.ThreadingHTTPServer(('127.0.0.1',0),handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f'http://127.0.0.1:{server.server_port}/'
        finally:
            server.shutdown()
            thread.join()


def web_runs():
    with tempfile.TemporaryDirectory() as public:
        (Path(public)/'index.html').write_text(PAGE)
        (Path(public)/'blank.html').write_text('<!doctype html><body></body>')
        (Path(public)/'agent.html').write_text(AGENT_PAGE)
        with serve(public) as url:
            root = str(Path(public).resolve())
            return browsers(root),agent_runs(url,root)


def video_ssim(dest, video, *, match_matrix):
    # Both streams are 30 fps. The HD test fixture lacks a matrix tag, while
    # AVFoundation tags its output BT.709. Report both decoder interpretations.
    tags = ',setparams=colorspace=bt709' if match_matrix else ''
    graph = f'[0:v]settb=1/30{tags}[out];[1:v]settb=1/30{tags}[ref];[out][ref]ssim'
    result = sp.run([FF,'-hide_banner','-nostats','-xerror','-i',dest,'-i',video,'-lavfi',graph,
                     '-f','null','-'],check=True,stderr=sp.PIPE,text=True,timeout=120)
    return float(re.search(r'SSIM .* All:([0-9.]+)',result.stderr).group(1))


def exact_frames(image, video, sheet):
    # testsrc2 moves on every frame, so a neighbour scores clearly lower than the frame asked for.
    # Absolute scores differ by engine because the untagged fixture leaves the colour matrix open.
    for i,n in enumerate(range(15,360,30) if sheet else [195]):
        crop = f',crop=320:180:{i%4*320}:{i//4*202}' if sheet else ''
        size = '320:180' if sheet else '1280:720'
        scores = []
        for k in (n-1,n,n+1):
            graph = (f'[0:v]format=gray{crop}[a];[1:v]select=eq(n\\,{k}),scale={size},format=gray[b];[a][b]ssim')
            log = sp.run([FF,'-hide_banner','-nostats','-i',image,'-i',video,'-lavfi',graph,'-frames:v','1','-f','null','-'],
                         check=True,stderr=sp.PIPE,text=True,timeout=60).stderr
            scores.append(float(re.search(r'SSIM .*All:([0-9.]+)',log).group(1)))
        assert scores[1]>max(scores[0],scores[2])+.01 and scores[1]>.9, (image,n,scores)


def media_command(engine, job, video, dest):
    transcode = job in ('h264','hevc')
    if engine == 'Native':
        args = dict(path=str(video),output=str(dest))
        args.update(dict(codec=job,bitrate=6000000) if transcode else
                    dict(seconds=[6.5]) if job=='frame' else dict(count=12,maxSize=320,columns=4))
        return [KIT,'media_transcode' if transcode else 'film_frames',json.dumps(args)]
    # The fastest exact settings found on this fixture. CPU decode beats -hwaccel here:
    # a VideoToolbox session costs more to start than these short decodes take. PNG level 1
    # with the Up filter matches the kit's own encoder. BENCHMARKS.md lists the variants tried.
    ff = [FF,'-hide_banner','-v','error','-nostdin']
    if transcode:
        return ff+['-i',video,'-an','-pix_fmt','nv12','-c:v',job+'_videotoolbox',
                   '-prio_speed','1','-allow_sw','0','-b:v','6000000',dest]
    if job == 'frame':
        return ff+['-ss','6.5','-i',video,'-frames:v','1','-compression_level','1','-pred','up',dest]
    return ff+['-i',video,'-vf',r'select=eq(mod(n\,30)\,15),scale=320:180,pad=320:202:0:0,tile=4x3',
               '-frames:v','1','-compression_level','1','-pred','up',dest]


def media_runs(work):
    video = work/'source.mp4'
    sp.run([FF,'-hide_banner','-v','error','-nostdin','-y','-f','lavfi','-i','testsrc2=s=1280x720:r=30:d=12',
            '-c:v','libx264','-threads','4','-preset','fast','-g','60','-pix_fmt','yuv420p',video],check=True)
    records = []
    for job in ('frame','sheet','h264','hevc'):
        transcode = job in ('h264','hevc')
        for trial in range(MEDIA_TRIALS):
            for engine in (['Native','FFmpeg'] if trial%2==0 else ['FFmpeg','Native']):
                dest = work/('output.mp4' if transcode else 'output.png')
                dest.unlink(missing_ok=True)
                cmd = media_command(engine,job,video,dest)
                start = time.perf_counter_ns()
                # Waiting on a pipe wakes on EOF. A timed wait with DEVNULL alone
                # polls process exit in Python and can add up to 50 ms per job.
                sp.run(cmd,check=True,stdout=sp.PIPE,timeout=120)
                ms = elapsed(start)
                output_bytes = dest.stat().st_size
                stream = json.loads(output('ffprobe','-v','error','-show_streams','-of','json',dest))['streams'][0]
                assert (stream['width'],stream['height']) == ((1280,606) if job=='sheet' else (1280,720))
                memory = None
                if transcode:
                    assert int(stream['nb_frames'])==360 and stream['codec_name']==job
                    assert stream['avg_frame_rate']=='30/1' and float(stream['duration'])==12.0
                    quality = dict(ssim=video_ssim(dest,video,match_matrix=True),
                                   ssim_as_tagged=video_ssim(dest,video,match_matrix=False),
                                   color_space=stream.get('color_space','unknown'))
                    # Separate run to keep footprint itself out of the timing samples.
                    dest.unlink()
                    with sp.Popen(cmd,stdout=sp.DEVNULL) as proc:
                        time.sleep(min(.20,ms/3000))
                        memory = footprint(proc.pid)
                        assert proc.wait(timeout=120)==0
                else:
                    quality = dict(rgba_sha256=rgba_digest(dest.read_bytes()))
                    same = [r['rgba_sha256'] for r in records if (r['job'],r['engine'])==(job,engine)]
                    if not same:
                        exact_frames(dest,video,job=='sheet')
                    assert set(same) <= {quality['rgba_sha256']}, (job,engine,'Pixels changed between trials')
                records.append(dict(job=job,engine=engine,ms=ms,output_bytes=output_bytes,memory=memory,**quality,
                                    units_per_second=round((360 if transcode else 12 if job=='sheet' else 1)*1000/ms,3)))
                print(job,engine,ms,flush=True)
    commands = {job:shlex.join(['ffmpeg']+[str(a) for a in media_command('FFmpeg',job,Path('source.mp4'),Path('output'))[1:]])
                for job in ('frame','sheet','h264','hevc')}
    return dict(sha256=digest(video),bytes=video.stat().st_size,ffmpeg_commands=commands),records


def file_info(binary, bundle=None):
    result = dict(bytes=binary.stat().st_size,sha256=digest(binary))
    if bundle:
        result['distribution_bytes'] = sum(p.stat().st_size for p in bundle.rglob('*') if not p.is_symlink() and p.is_file())
    return result


def summary(web,media,agents):
    med = statistics.median
    result = {}
    for engine in ('Native','Chrome','Electron','Scene'):
        rows = [r for r in web if r['engine']==engine]
        result[engine] = dict(cold_ms=med(r['cold_ms'] for r in rows),
            prepared={key:med(r['prepared'][key] for r in rows)
                      for key in ('setup_ms','navigation_to_png_ms','total_ms')},
            warm_ms=round(med(x for r in rows for x in r['captures_ms']),3),
            footprint_bytes=med(r['memory']['bytes'] for r in rows))
    for engine in ('Native','Chrome'):
        rows = [r for r in agents if r['engine']==engine]
        result[engine]['workflow_ms'] = med(r['workflow']['ms'] for r in rows)
        result[engine]['five_tab_bytes'] = med(r['five_tabs']['bytes'] for r in rows)
    result.update(media_summary(media))
    return result


def media_summary(media):
    med = statistics.median
    result = {}
    for job in ('frame','sheet','h264','hevc'):
        result[job] = {}
        for engine in ('Native','FFmpeg'):
            rows = [r for r in media if r['job']==job and r['engine']==engine]
            result[job][engine] = dict(ms=med(r['ms'] for r in rows),throughput=med(r['units_per_second'] for r in rows))
            if rows[0]['memory']:
                for field in ('ssim','ssim_as_tagged'):
                    result[job][engine][field] = med(r[field] for r in rows)
                result[job][engine]['footprint_bytes'] = med(r['memory']['phys_footprint'] for r in rows)
    return result


def media_only():
    """Replace just the media section, on the exact build the other receipts used."""
    path = Path('bench/receipts.json')
    result = json.loads(path.read_text())
    assert result['files']['dormer']['sha256'] == digest(KIT), 'Rebuild or run the whole suite'
    with tempfile.TemporaryDirectory() as scratch:
        result['video'],result['media'] = media_runs(Path(scratch).resolve())
    result['summary'].update(media_summary(result['media']))
    result['media_utc'] = time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime())
    path.write_text(json.dumps(result,indent=2,sort_keys=True)+'\n')
    print(json.dumps(media_summary(result['media']),indent=2))


def main():
    if not ELECTRON.exists():
        archive = sorted(CACHE.glob('electron/*/electron-*-darwin-arm64.zip'))[-1]
        sp.run(['ditto','-x','-k',archive,WORK],check=True)
    web,agents = web_runs()
    geometry = layout.run(Chrome)
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        (root/'index.html').write_text(PAGE)
        headless = zero_raster(str(root))
        call = scene.binding()
        local = scene.dashboard(call, root)
        with tempfile.TemporaryDirectory(dir=os.getenv('DORMER_RENDER_DIR')) as scratch:
            work = Path(scratch).resolve()
            local['media'] = [scene.encode(call, root, work/(codec+'.mp4'), codec)
                              for codec in ('h264','hevc')]
            fixture,media = media_runs(work)
    stamp = time.strftime('%Y-%m-%dT%H:%M:%SZ',time.gmtime())
    result = dict(python=output('python3','--version'),system_drawing='DORMER_SYSTEM_DRAWING' in os.environ,
        hardware=output('sysctl','-n','machdep.cpu.brand_string'),system=output('sw_vers','-productVersion'),
        build=output('sw_vers','-buildVersion'),sdk=output('xcrun','--show-sdk-version'),
        compiler=output(os.getenv('BLOOD',str(Path.home()/'.local/bin/blood')),'--version'),
        chromium=output(CHROME,'--version'),ffmpeg=output(FF,'-version').splitlines()[0],
        utc=stamp,media_utc=stamp,video=fixture,page_sha256=hashlib.sha256(PAGE.encode()).hexdigest(),
        files=dict(dormer=file_info(KIT),dylib=file_info(Path('build/libdormer.dylib')),chrome=file_info(CHROME,CHROME.parent),
                   electron=file_info(ELECTRON,ELECTRON.parents[2]),ffmpeg=file_info(FF)),
        summary=summary(web,media,agents),web=web,media=media,agents=agents,
        layout_max_css_px=geometry, zero_raster=headless, scene=local,
        agent_sha256=hashlib.sha256(AGENT_PAGE.encode()).hexdigest())
    result['summary']['Scene'].update(
        launch_to_query_ms=statistics.median(r['launch_to_query_ms'] for r in headless),
        one_tab_no_raster_bytes=statistics.median(r['one_tab']['phys_footprint'] for r in headless),
        five_tabs_no_raster_bytes=statistics.median(r['five_tabs']['phys_footprint'] for r in headless),
        fresh_png_ms=local['fresh_median_ms'], fork_edit_query_diff_ms=local['fork_median_ms'])
    result['summary']['Scene']['fresh_repeat_ms'] = round(statistics.median(x for r in web for x in r.get('fresh_captures_ms',[])),3)
    result['settings'] = dict(chromium=[*Chrome.FLAGS,'Page.captureScreenshot optimizeForSpeed'],
        electron=['disableHardwareAcceleration','offscreen deviceScaleFactor','disable-gpu-vsync','disable-frame-rate-limit','Page.captureScreenshot optimizeForSpeed'],
        web_trials=TRIALS,captures_per_trial=CAPTURES,page_source='the same local file for every engine')
    result['renderer'] = os.getenv('DORMER_SCENE_RENDERER','default')
    for sdk_zip in (ROOT/'dist').glob('Dormer*-macos-arm64.zip'):
        with zipfile.ZipFile(sdk_zip) as archive:
            if all(hashlib.sha256(archive.read('Dormer/'+member)).hexdigest()==result['files'][key]['sha256']
                   for key,member in [('dormer','bin/dormer'),('dylib','lib/libdormer.dylib')]):
                result['files']['sdk_zip'] = file_info(sdk_zip)
                break
    path = Path('bench/receipts.json')
    data = json.dumps(result,indent=2,sort_keys=True)+'\n'
    assert str(Path.home()) not in data
    path.write_text(data)
    Path('bench/scene-receipts.json').write_text(json.dumps(local,indent=2)+'\n')
    print(json.dumps(result['summary'],indent=2))


if __name__ == '__main__':
    media_only() if sys.argv[1:] == ['media'] else main()
