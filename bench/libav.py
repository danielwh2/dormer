"""The warm rival for bench/frames.py: FFmpeg's libraries kept running in one process, through PyAV.

Reads one JSON request per line: path, output, seconds, width (0 for one full-size frame), threads (0 for VideoToolbox).
Each time gets its own demuxer and decoder, all at once. Pictures nothing refers to are skipped.
"""
from concurrent.futures import ThreadPoolExecutor
from fractions import Fraction
import json
import sys

import av
from av.codec.hwaccel import HWAccel
import numpy as np

GAP, COLUMNS = 22, 4
pool = ThreadPoolExecutor(24)


def decode(path, second, width, threads):
    hardware = None if threads else HWAccel('videotoolbox', allow_software_fallback=False)
    with av.open(path, hwaccel=hardware) as file:
        stream = file.streams.video[0]
        codec = stream.codec_context
        codec.thread_count = threads or 1
        codec.thread_type = 'AUTO'
        target = (stream.start_time or 0) + round(Fraction(second).limit_denominator(600000)/stream.time_base)
        file.seek(target, stream=stream)
        step = round(1/stream.average_rate/stream.time_base)  # Hardware frames arrive without a duration.
        for packet in file.demux(stream):
            # With frame threads the skip setting applies late, so only one-thread decoders use it.
            if threads < 2 and packet.pts is not None:
                codec.skip_frame = 'DEFAULT' if packet.pts <= target < packet.pts+packet.duration else 'NONREF'
            for frame in codec.decode(packet):
                if frame.pts <= target < frame.pts+(frame.duration or step):
                    size = (width, width*frame.height//frame.width) if width else (frame.width, frame.height)
                    return frame.reformat(*size, format='rgb24', interpolation='BICUBIC')
    raise ValueError('no frame')


def png(frame, path):
    encoder = av.CodecContext.create('png', 'w')
    encoder.width, encoder.height, encoder.pix_fmt, encoder.time_base = frame.width, frame.height, 'rgb24', Fraction(1, 25)
    encoder.options = {'compression_level': '1', 'pred': 'up'}
    with open(path, 'xb') as file:
        for packet in [*encoder.encode(frame), *encoder.encode(None)]:
            file.write(bytes(packet))


for line in sys.stdin:
    request = json.loads(line)
    width, seconds = request['width'], request['seconds']
    frames = list(pool.map(lambda s: decode(request['path'], s, width, request['threads']), seconds))
    if width:
        height = frames[0].height
        sheet = np.full(((height+GAP)*-(-len(frames)//COLUMNS), width*COLUMNS, 3), 16, np.uint8)
        for i, frame in enumerate(frames):
            y, x = i//COLUMNS*(height+GAP), i % COLUMNS*width
            sheet[y:y+height, x:x+width] = frame.to_ndarray()
        png(av.VideoFrame.from_ndarray(sheet, format='rgb24'), request['output'])
    else:
        png(frames[0], request['output'])
    print('ok', flush=True)
