"""Scene-only checks via the release C ABI. No WebKit, server or browser driver."""
import argparse
import atexit
import base64
import ctypes as c
import hashlib
import json
from pathlib import Path
import re
import statistics
import struct
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
PAGE = '''<!doctype html><meta charset=utf-8><title>Dashboard</title>
<style>body{background:#16263a;color:white;font:18px system-ui}main{display:grid;grid-template-columns:repeat(5,1fr);gap:12px}
article{border-radius:8px;padding:12px;background:linear-gradient(125deg,#4573ac,#25536b)}</style>
<h1>Runtime metrics</h1><main>''' + ''.join(f'<article>Sample {i}<br>{i*31%100}%</article>' for i in range(60)) + '</main>'


def binding(library=ROOT/'build/libdormer.dylib'):
    kit = c.CDLL(str(library))
    assert kit.blood_thread_enter() == 0
    kit.blood_thread_leave.restype = None
    atexit.register(kit.blood_thread_leave)
    kit.dormer_call.argtypes = [c.c_char_p, c.c_size_t, c.c_char_p, c.c_size_t, c.c_void_p, c.c_size_t]
    kit.dormer_read.argtypes = [c.c_void_p, c.c_size_t]
    kit.dormer_call.restype = kit.dormer_read.restype = c.c_uint64
    buf = c.create_string_buffer(65536)

    def call(name, *, fail=False, **args):
        op, body = name.encode(), json.dumps(args).encode()
        n = kit.dormer_call(op, len(op), body, len(body), buf, len(buf))
        assert n, name
        out = buf
        if n > len(buf):
            out = c.create_string_buffer(n)
            assert kit.dormer_read(out, n) == n
        result = json.loads(out[:n])
        assert ('error' in result) == fail, (name, result)
        return result
    return call


def elapsed(start):
    return round((time.perf_counter_ns()-start)/1e6, 3)


def dashboard(call, root, output=None):
    (root/'index.html').write_text(PAGE)
    start = time.perf_counter_ns()
    status = call('preview_open', backend='scene', clock='manual', root=str(root),
                  url='kit://app/index.html', width=800, height=450)
    assert status['backend'] == 'scene'
    frame = call('scene_query', selector='article')
    query = elapsed(start)
    assert not frame['rasterized'] and len(frame['nodes']) == 60, len(frame['nodes'])
    boxes = [n['box'] for n in frame['nodes']]
    assert boxes[0]['x'] == 8 and boxes[4]['x'] + boxes[4]['w'] == 792, boxes[:5]
    assert len({b['x'] for b in boxes}) == 5 and len({b['y'] for b in boxes}) == 12, boxes[:6]
    samples = []
    for i in range(9):
        start = time.perf_counter_ns()
        data = call('scene_render')['screenshot']['data']
        samples.append(elapsed(start))
        if not i:
            first = data
        assert first == data, 'Static PNG changed'
    png = base64.b64decode(first, validate=True)
    assert struct.unpack('>II', png[16:24]) == (1600,900) and len(png) > 10000
    if output:
        with output.open('xb') as file:
            file.write(png)
    fresh = []
    for _ in range(8):
        tick = call('clock_step', mode='manual', frames=1)
        start = time.perf_counter_ns()
        shot = call('scene_render')
        fresh.append(elapsed(start))
        assert shot['sceneId'] == tick['sceneId'] and shot['screenshot']['data'] == first
    frame = call('scene_query', selector='article')
    fork = []
    for _ in range(8):
        start = time.perf_counter_ns()
        call('tab_fork', newTabId='branch')
        call('preview_evaluate', tabId='branch', expression="document.querySelector('main').style.width='600px'")
        after = call('scene_query', tabId='branch', maxNodes=1)
        diff = call('scene_diff', fromSceneId=frame['sceneId'], toSceneId=after['sceneId'])
        fork.append(elapsed(start))
        assert diff['changed'] and diff['resized'], diff
        call('preview_close', tabId='branch')
    assert frame == call('scene_query', selector='article')
    call('preview_close')
    return dict(transport='in-process C ABI', fixture_sha256=hashlib.sha256(PAGE.encode()).hexdigest(),
                dylib_sha256=hashlib.sha256((ROOT/'build/libdormer.dylib').read_bytes()).hexdigest(),
                open_query_ms=query, first_render_ms=samples[0], repeat_ms=samples[1:],
                repeat_median_ms=round(statistics.median(samples[1:]),3),
                fresh_frame_ms=fresh, fresh_median_ms=round(statistics.median(fresh),3),
                fork_edit_query_diff_ms=fork, fork_median_ms=round(statistics.median(fork),3),
                png_sha256=hashlib.sha256(png).hexdigest(), png_bytes=len(png))


def encode(call, root, output, codec):
    """Check the native surface path against independent PNG renders of each tick."""
    (root/'index.html').write_text(PAGE + """<script>
        let counter = 0;
        setInterval(() => {
            document.querySelector('h1').textContent = 'Frame ' + (++counter);
            document.querySelector('main').style.width = (780 - counter * 25) + 'px';
        }, 32);
    </script>""")
    call('preview_open', backend='scene', clock='manual', root=str(root),
         url='kit://app/index.html', width=800, height=450)
    ids, reference = [], []
    for i in range(8):
        tick = call('clock_step', mode='manual', deltaMs=1000/30)
        assert tick['timersFired'] == 1, tick
        surface = call('scene_render', format='iosurface')
        assert surface['sceneId'] == tick['sceneId']
        ids.append(surface['iosurfaceId'])
        reference.append(base64.b64decode(call('scene_render')['screenshot']['data']))
    assert len(set(reference)) == len(set(ids)) == 8
    encoded = call('media_transcode', iosurfaceIds=ids, output=str(output.resolve()), codec=codec, fps=30)
    assert encoded['hardware'] and encoded['frames'] == len(ids)
    call('preview_close')
    stream, = json.loads(subprocess.check_output(['ffprobe','-v','error','-count_frames','-show_streams',
                                                  '-of','json',output],timeout=15))['streams']
    assert stream['codec_name']==codec and int(stream['nb_read_frames'])==len(ids), stream
    assert (stream['width'],stream['height'],stream['avg_frame_rate']) == (1600,900,'30/1'), stream
    assert abs(float(stream['duration']) - len(ids)/30) < 0.001, stream
    result = subprocess.run(['ffmpeg','-hide_banner','-nostats','-xerror','-threads','2','-i',output,
        '-threads','2','-f','image2pipe','-framerate','30','-vcodec','png','-i','pipe:0',
        '-filter_complex_threads','2','-lavfi','[0:v]format=yuv420p[out];[1:v]format=yuv420p[ref];[out][ref]ssim=stats_file=-',
        '-f','null','-'], input=b''.join(reference), check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=30)
    score = float(re.search(rb'SSIM .* All:([0-9.]+)',result.stderr)[1])
    by_frame = [float(s) for s in re.findall(rb'All:([0-9.]+)', result.stdout)]
    assert len(by_frame)==len(ids) and min(by_frame) >= 0.95, by_frame
    return dict(codec=codec, frames=len(ids), fps=30, ssim=score, frame_ssim=by_frame, hardware=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--png', type=Path, help='save the dashboard to a new file')
    parser.add_argument('--media', type=Path, help='check H.264 and HEVC in a temporary folder here')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory).resolve()
        call = binding()
        result = dashboard(call, root, args.png)
        if args.media:
            with tempfile.TemporaryDirectory(dir=args.media) as scratch:
                result['media'] = [encode(call, root, Path(scratch)/(codec+'.mp4'), codec)
                                   for codec in ('h264','hevc')]
        print(json.dumps(result, indent=2))
