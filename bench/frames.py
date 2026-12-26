"""Exact single frames and 12-tile contact sheets at 720p, 1080p and 4K, on 12 second and 5 minute clips.

Cold runs start a process per job. Warm runs send jobs to a process that is already up. They are never mixed.
FFmpeg's command line has no warm mode, so the warm rival is bench/libav.py (needs PyAV, see PYAV).
"""
import argparse
import json
import os
from pathlib import Path
import re
import statistics
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
KIT = ROOT/'build/dormer'
FF = ['ffmpeg', '-hide_banner', '-v', 'error', '-nostdin']
HEIGHTS, LENGTHS = (720, 1080, 2160), dict(short=12, long=300)


def elapsed(start):
    return round((time.perf_counter_ns()-start)/1e6, 3)


def clips(root):
    # Moving test card with light noise: H.264, 30 fps, keyframes at most 2 seconds apart.
    # The long clip repeats the short one without encoding again.
    for h in HEIGHTS:
        short, long = root/f'{h}-short.mp4', root/f'{h}-long.mp4'
        if not long.exists():
            sp.run([*FF, '-y', '-f', 'lavfi', '-i', f'testsrc2=s={h*16//9}x{h}:r=30:d=12,noise=alls=5:allf=t', '-c:v', 'libx264',
                    '-threads', '8', '-preset', 'fast', '-crf', '23', '-g', '60', '-pix_fmt', 'yuv420p', '-colorspace', 'bt709',
                    '-color_primaries', 'bt709', '-color_trc', 'bt709', '-movflags', '+faststart', short], check=True)
            sp.run([*FF, '-y', '-stream_loop', '24', '-i', short, '-c', 'copy', '-movflags', '+faststart', long], check=True)


def seconds(job, duration):
    return [duration/2+.5] if job == 'frame' else [duration*(i+.5)/12 for i in range(12)]


def ffmpeg(job, clip, times):
    """Every exact variant worth trying. The fastest median counts."""
    png = ['-frames:v', '1', '-compression_level', '1']
    if job == 'frame':
        seek = ['-ss', f'{times[0]:.6f}', '-i', clip]
        return dict(software=[*FF, *seek, *png], up_filter=[*FF, *seek, *png, '-pred', 'up'],
                    hardware=[*FF, '-hwaccel', 'videotoolbox', *seek, *png])
    graph = ';'.join(f'[{i}:v]scale=320:180[t{i}]' for i in range(12))+';'+''.join(f'[t{i}]' for i in range(12))
    graph += 'xstack=inputs=12:fill=black:layout='+'|'.join(f'{i%4*320}_{i//4*202}' for i in range(12))

    def seeks(*options):
        inputs = [v for t in times for v in (*options, '-ss', f'{t:.6f}', '-i', clip)]
        return [*FF, *inputs, '-filter_complex', graph+',pad=1280:606', *png]
    found = dict(seeks_2_threads=seeks('-threads', '2'), seeks_1_thread=seeks('-threads', '1'))
    if times[1]-times[0] < 2:
        found['one_pass'] = [*FF, '-i', clip, '-vf', r'select=eq(mod(n\,30)\,15),scale=320:180,pad=320:202:0:0,tile=4x3', *png]
    return found


def exact(image, clip, times):
    """Each picture must match its own source frame better than either neighbour."""
    for i in {0, len(times)//2, len(times)-1}:
        size = 'crop=320:180:%d:%d,' % (i % 4*320, i//4*202) if len(times) > 1 else ''
        scale = 'scale=320:180,' if len(times) > 1 else ''
        graph = f'[0:v]{size}format=gray,split=3[a0][a1][a2];[1:v]{scale}format=gray,split=3[b0][b1][b2];'
        # Both sides at time zero. A later clip frame only sometimes paired with the still.
        graph += ';'.join(f'[b{k}]select=eq(n\\,{k}),setpts=0[c{k}];[a{k}][c{k}]ssim=stats_file={image}.{k}[o{k}]' for k in range(3))
        sp.run([*FF, '-y', '-i', image, '-ss', f'{times[i]-1/30:.6f}', '-t', '0.1', '-i', clip, '-filter_complex', graph,
                *[v for k in range(3) for v in ('-map', f'[o{k}]', '-frames:v', '1', '-f', 'null', '-')]], check=True)
        scores = [float(re.search(r'All:([0-9.]+)', Path(f'{image}.{k}').read_text())[1]) for k in range(3)]
        assert scores[1] > max(scores[0], scores[2])+.01 and scores[1] > .8, (image, i, scores)
    return scores[1]


class Lines:
    def __init__(self, *command, **options):
        self.proc = sp.Popen(command, stdin=sp.PIPE, stdout=sp.PIPE, text=True, **options)

    def ask(self, request):
        self.proc.stdin.write(json.dumps(request)+'\n')
        self.proc.stdin.flush()
        reply = self.proc.stdout.readline()
        assert reply and '"error"' not in reply, reply

    def close(self):
        self.proc.stdin.close()
        self.proc.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--clips', type=Path, help='keep the test clips here')
    parser.add_argument('--trials', type=int, default=5)
    parser.add_argument('--json', type=Path)
    args = parser.parse_args()
    rows = []
    with tempfile.TemporaryDirectory() as directory:
        root = (args.clips or Path(directory)).resolve()
        clips(root)
        out = Path(directory)/'out.png'
        kit = Lines(KIT, 'session')
        library = Lines(sys.executable, '-B', ROOT/'bench/libav.py', env=dict(os.environ, PYTHONPATH=os.environ['PYAV']))
        for h in HEIGHTS:
            for length, duration in LENGTHS.items():
                for job in ('frame', 'sheet'):
                    clip, times = str(root/f'{h}-{length}.mp4'), seconds(job, duration)
                    ask = dict(path=clip, output=str(out), **(dict(seconds=times) if job == 'frame' else dict(count=12)))
                    rival = dict(path=clip, output=str(out), seconds=times, width=0 if job == 'frame' else 320)
                    engines = {('cold', 'dormer'): lambda: sp.run([KIT, 'film_frames', json.dumps(ask)], check=True, stdout=sp.PIPE),
                               ('warm', 'dormer'): lambda: kit.ask(dict(name='film_frames', arguments=ask))}
                    for name, command in ffmpeg(job, clip, times).items():
                        engines['cold', 'ffmpeg '+name] = lambda command=command: sp.run([*command, out], check=True, stdout=sp.PIPE)
                    for threads in (12, 0) if job == 'frame' else (1, 0):
                        name = f'libav {threads} threads' if threads else 'libav hardware'
                        engines['warm', name] = lambda threads=threads: library.ask(dict(rival, threads=threads))
                    taken = {key: [] for key in engines}
                    quality = {}
                    for trial in range(args.trials+1):
                        for key, run in engines.items():
                            out.unlink(missing_ok=True)
                            start = time.perf_counter_ns()
                            run()
                            ms = elapsed(start)
                            if trial:
                                taken[key].append(ms)  # The first round only fills the file cache.
                            else:
                                quality[key] = exact(out, clip, times)
                    for mode in ('cold', 'warm'):
                        medians = {k[1]: statistics.median(v) for k, v in taken.items() if k[0] == mode}
                        ours = medians.pop('dormer')
                        best = min(medians, key=medians.get)
                        rows.append(dict(job=job, height=h, clip=length, mode=mode, dormer_ms=ours, best=best, best_ms=medians[best],
                                         ratio=round(medians[best]/ours, 2), others=medians,
                                         samples={k[1]: v for k, v in taken.items() if k[0] == mode},
                                         ssim={k[1]: v for k, v in quality.items() if k[0] == mode}))
                        print(f'{mode} {job} {h:4}p {length:5} Dormer {ours:7.1f} ms  best rival {medians[best]:7.1f} ms '
                              f'({best})  {medians[best]/ours:.2f}x', flush=True)
        kit.close()
        library.close()
    if args.json:
        args.json.write_text(json.dumps(rows, indent=1)+'\n')


if __name__ == '__main__':
    main()
