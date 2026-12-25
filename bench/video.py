"""HTML to video: Scene's direct encode against headless Chromium screenshots piped to FFmpeg."""
import argparse
import base64
import contextlib
import itertools
import json
import multiprocessing
from pathlib import Path
import re
import shutil
import statistics
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
FPS, SCALE = 60, 2  # Scene always renders at 2x. Chromium matches it.
STYLE = '''*{box-sizing:border-box;font-weight:400}body{margin:0;background:#101418;color:#f2f4f7;font:16px/20px Helvetica;overflow:hidden}
h1{margin:24px 32px 4px;font-size:34px;line-height:40px}p{margin:0 32px 16px;color:#9aa4b2}
main{display:grid;grid-template-columns:repeat(6,1fr);gap:12px;padding:0 32px}
article{height:112px;border-radius:8px;padding:12px;background:linear-gradient(125deg,#24405f,#1c5a5a)}
b{display:block;font-size:24px;line-height:28px;margin-top:8px}i{display:block;height:6px;margin-top:14px;background:#f0b429;border-radius:3px}
'''
CARDS = ''.join(f'<article>Region {n}<b id=v{n}>0</b><i id=b{n} style="width:10%"></i></article>' for n in range(24))
# draw(t) is a pure function of time, so both engines and any number of parallel pages agree.
# "dashboard" repaints a few cards per frame. "motion" moves every card on every frame.
DRAW = {
    'dashboard': '''const k=Math.round(t*60/1000);for(let j=0;j<3;j++){const n=(k*3+j)%24;
        document.getElementById('v'+n).textContent=((k*37+n*91)%9973);
        document.getElementById('b'+n).style.width=(10+(k*7+n*13)%80)+'%'}''',
    'motion': '''const m=document.querySelector('main');m.style.width=(1280-120*(1-Math.cos(t/700))/2).toFixed(2)+'px';
        for(let n=0;n<24;n++){document.getElementById('v'+n).textContent=Math.round(500+400*Math.sin(t/400+n));
        document.getElementById('b'+n).style.width=(50+40*Math.sin(t/500+n)).toFixed(2)+'%'}''',
}


def page(name):
    # Every frame repeats all state up to its index, so a page can start anywhere.
    replay = 'for(let s=Math.max(0,f-8);s<=f;s++)draw(s*1000/60)' if name == 'dashboard' else 'draw(f*1000/60)'
    return f'''<!doctype html><meta charset=utf-8><title>{name}</title><style>{STYLE}</style>
<h1>Live metrics</h1><p>Updated every frame</p><main>{CARDS}</main>
<script>const draw=t=>{{{DRAW[name]}}};globalThis.show=f=>{{{replay}}};show(0);
if(globalThis.SCENE){{let f=0;const step=()=>{{show(++f);requestAnimationFrame(step)}};requestAnimationFrame(step)}}</script>'''


def elapsed(start):
    return round((time.perf_counter_ns()-start)/1e6, 3)


class Dormer:
    """One session. The clip starts from an open tab, as the Chromium pages do."""
    def __init__(self, root, name, size):
        (root/'scene.html').write_text(page(name).replace('<script>', '<script>globalThis.SCENE=1;', 1))
        self.proc = sp.Popen([ROOT/'build/dormer', 'session'], stdin=sp.PIPE, stdout=sp.PIPE)
        self.call('preview_open', backend='scene', clock='manual', root=str(root),
                  url='kit://app/scene.html', width=size[0], height=size[1])

    def call(self, name, **arguments):
        self.proc.stdin.write((json.dumps(dict(name=name, arguments=arguments))+'\n').encode())
        self.proc.stdin.flush()
        result = json.loads(self.proc.stdout.readline())
        assert 'error' not in result, result
        return result

    def render(self, frames, codec, bitrate, out):
        self.call('media_transcode', sceneTabId='default', frameCount=frames, fps=FPS, codec=codec,
                  bitrate=bitrate, output=str(out))

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=10)


class Chromium:
    """One browser and one FFmpeg per slice of the clip, all at once. The slices are then joined without encoding again."""
    # On top of the flags the shared driver sets. Metal wins from 1440p up and loses at 720p.
    METAL = ['--use-angle=metal', '--ignore-gpu-blocklist']

    def __init__(self, driver, url, size, pages, image, encoder, raster='metal'):
        self.dirs = [tempfile.TemporaryDirectory() for _ in range(pages)]
        self.image, self.encoder = image, encoder
        self.pages = [driver(url, d.name, 1, self.METAL if raster == 'metal' else ()) for d in self.dirs]
        for p in self.pages:
            p.cdp('Emulation.setDeviceMetricsOverride', width=size[0], height=size[1], deviceScaleFactor=SCALE, mobile=False)

    def slice(self, p, first, end, codec, bitrate, out):
        options = dict(format='png', optimizeForSpeed=True) if self.image == 'png' else dict(format='jpeg', quality=int(self.image))
        encode = (['-c:v', codec+'_videotoolbox', '-allow_sw', '0', '-prio_speed', '1'] if self.encoder == 'hardware' else
                  ['-c:v', dict(h264='libx264', hevc='libx265')[codec], '-preset', self.encoder])
        with sp.Popen(['ffmpeg', '-hide_banner', '-v', 'error', '-nostdin', '-y', '-f', 'image2pipe', '-framerate', str(FPS),
                       '-c:v', 'png' if self.image == 'png' else 'mjpeg', '-i', 'pipe:0',
                       '-vf', 'scale=out_color_matrix=bt709:out_range=tv,format=yuv420p', '-colorspace', 'bt709',
                       '-color_primaries', 'bt709', '-color_trc', 'bt709', *encode, '-b:v', str(bitrate), out],
                      stdin=sp.PIPE, stderr=sp.DEVNULL) as ffmpeg:
            for f in range(first, end):
                # Issue both commands together. Chromium answers the capture after the update paints.
                p.send_command('Runtime.evaluate', expression=f'show({f})')
                ffmpeg.stdin.write(base64.b64decode(p.cdp('Page.captureScreenshot', **options)['data']))
            ffmpeg.stdin.close()
            assert ffmpeg.wait(timeout=120) == 0

    def render(self, frames, codec, bitrate, out):
        # Processes, not threads: Python must not become the limit.
        n = len(self.pages)
        cuts = [round(i*frames/n) for i in range(n+1)]
        parts = [out.with_name(f'part{i}.mp4') for i in range(n)]
        context = multiprocessing.get_context('fork')
        jobs = [context.Process(target=self.slice, args=(p, cuts[i], cuts[i+1], codec, bitrate, parts[i]))
                for i, p in enumerate(self.pages)]
        for j in jobs:
            j.start()
        for j in jobs:
            j.join(timeout=300)
            assert j.exitcode == 0, j.exitcode
        if n == 1:
            parts[0].rename(out)
            return
        listing = out.with_name('parts.txt')
        listing.write_text(''.join(f"file '{p}'\n" for p in parts))
        sp.run(['ffmpeg', '-v', 'error', '-f', 'concat', '-safe', '0', '-i', listing, '-c', 'copy', out], check=True)

    def close(self):
        for p in self.pages:
            p.close()
        for d in self.dirs:
            with contextlib.suppress(OSError):
                d.cleanup()


def check(out, frames, codec, size):
    stream, = json.loads(sp.check_output(['ffprobe', '-v', 'error', '-count_frames', '-show_streams', '-of', 'json', out]))['streams']
    assert (stream['codec_name'], stream['width'], stream['height']) == (codec, size[0]*SCALE, size[1]*SCALE), stream
    assert int(stream['nb_read_frames']) == frames and stream['avg_frame_rate'] == f'{FPS}/1', stream
    return out.stat().st_size


def ssim(out, stills, frames):
    """Mean and worst SSIM of sampled video frames against the same engine's lossless stills."""
    picks = '+'.join(f'eq(n\\,{f})' for f in frames)
    graph = (f'[0:v]select={picks},settb=1/25,setpts=N,format=yuv420p[a];'
             '[1:v]scale=out_color_matrix=bt709:out_range=tv,format=yuv420p,settb=1/25,setpts=N[b];[a][b]ssim=stats_file=-')
    log = sp.run(['ffmpeg', '-hide_banner', '-v', 'error', '-i', out, '-f', 'image2pipe', '-c:v', 'png', '-i', 'pipe:0',
                  '-lavfi', graph, '-f', 'null', '-'], input=b''.join(stills), stdout=sp.PIPE, check=True).stdout.decode()
    scores = [float(v) for v in re.findall(r'All:([0-9.]+)', log)]
    assert len(scores) == len(frames), scores
    return round(statistics.mean(scores), 6), min(scores)


def stills(engine, frames):
    if isinstance(engine, Dormer):
        out, at = [], 0
        engine.call('tab_fork', newTabId='check')
        for f in frames:
            if f > at:
                engine.call('clock_step', tabId='check', mode='manual', frames=f-at)
                at = f
            out.append(base64.b64decode(engine.call('scene_render', tabId='check')['screenshot']['data']))
        engine.call('preview_close', tabId='check')
        return out
    p, out = engine.pages[0], []
    for f in frames:
        p.send_command('Runtime.evaluate', expression=f'show({f})')
        out.append(base64.b64decode(p.cdp('Page.captureScreenshot', format='png')['data']))
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--engines', default='dormer,6:95:ultrafast', help='dormer, or PAGES:JPEG_QUALITY|png:ENCODER[:cpu], where cpu turns Metal off')
    parser.add_argument('--pages', default='dashboard,motion')
    parser.add_argument('--codecs', default='h264')
    parser.add_argument('--sizes', default='1280x720', help='CSS pixels. The video is twice as wide and tall.')
    parser.add_argument('--frames', type=int, default=360)
    parser.add_argument('--trials', type=int, default=3)
    parser.add_argument('--bitrate', type=int, default=24000000)
    parser.add_argument('--keep', type=Path)
    parser.add_argument('--json', type=Path)
    args = parser.parse_args()
    from run import Chrome, serve
    rows = []
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        for name, area, label in itertools.product(args.pages.split(','), args.sizes.split(','), args.engines.split(',')):
            size = [int(v) for v in area.split('x')]
            (root/'index.html').write_text(page(name))
            with serve(str(root)) as url:
                if label == 'dormer':
                    engine = Dormer(root, name, size)
                else:
                    pages, *options = label.split(':')
                    engine = Chromium(Chrome, url+'index.html', size, int(pages), *options)
                with contextlib.closing(engine):
                    for codec in args.codecs.split(','):
                        times = []
                        for _ in range(args.trials):
                            out = root/'out.mp4'
                            out.unlink(missing_ok=True)
                            start = time.perf_counter_ns()
                            engine.render(args.frames, codec, args.bitrate, out)
                            times.append(elapsed(start))
                            length = check(out, args.frames, codec, size)
                        frames = [round(i*(args.frames-1)/7) for i in range(8)]
                        quality = ssim(out, stills(engine, frames), frames)
                        output = f'{size[0]*SCALE}x{size[1]*SCALE}'
                        if args.keep:
                            shutil.copy(out, args.keep/f'{name}-{output}-{label.replace(":", "-")}-{codec}.mp4')
                        ms = statistics.median(times)
                        rows.append(dict(page=name, output=output, engine=label, codec=codec, frames=args.frames, ms=times, median_ms=ms,
                                         ms_per_frame=round(ms/args.frames, 3), bytes=length, ssim=quality[0], worst_ssim=quality[1]))
                        print(f"{name:10} {output:9} {label:18} {codec} {ms:9.1f} ms {ms/args.frames:6.2f} ms/frame "
                              f"{length/1e6:6.2f} MB SSIM {quality[0]:.4f} worst {quality[1]:.4f}", flush=True)
    if args.json:
        args.json.write_text(json.dumps(rows, indent=2)+'\n')


if __name__ == '__main__':
    main()
