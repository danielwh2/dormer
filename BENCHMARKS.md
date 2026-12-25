# Phase 1 measurements

The [complete run](bench/receipts.json) used Apple M4 Pro, macOS 27.2.1, SDK 27.2 and Python 3.9.6. All sizes use decimal MB. The release CLI measured 5,201,395 bytes, the dylib 4,961,132 bytes and the SDK ZIP 9,996,333 bytes. The [earlier WebKit-only receipts](bench/receipts-v2.json) describe a different build.

This run includes the timer precision fix and replaces one recorded before it. Chromium and Electron launches were also 12% and 14% faster than in the previous run, so do not credit the lower times to the fix. Machine conditions are the likelier cause. The Metal, Lightpanda and other checks near the end were recorded before the fix and have not been repeated.

## Reproduce

Run `make phase1` in a logged-in Apple Silicon desktop session. It runs `make verify`, then the [benchmark suite](bench/run.py). Use `make bench` for measurements alone. The runner needs FFmpeg, FFprobe, Chromium headless shell and Electron. Set `CHROME` and `ELECTRON` or use the local Playwright and Electron caches. Set `DORMER_RENDER_DIR` to an existing directory for temporary video files. The runner replaces the current JSON receipts after the checks pass.

## Layout and design checks

[The comparison](bench/layout.py) checks 110 boxes across 15 fixtures. The largest absolute error in x, y, width or height was 0.7969 CSS px against either WebKit or Chromium. The limit is 1 CSS px. Cases cover box sizing, flex, grid, text wrapping, overflow, sticky and fixed elements after scrolling, paint order, the local dashboard and geometry extracted from Hexi’s loading skeleton and composer. The Hexi fixtures use resolved CSS without launching the app.

The seeded audit requires the specific nodes for an overlapping pair, clipped text, an occluded button, and low APCA contrast. The test sets the WCAG threshold to 1 so WCAG alone cannot trigger that contrast finding. It also checks clipping by an ancestor. This sample cannot establish general browser parity.

## Dashboard

| Engine | Launch to PNG, ms | Prepared navigation to PNG, ms | Repeat PNG, ms | After capture, MB |
| --- | ---: | ---: | ---: | ---: |
| Scene | 19.25 | 8.69 | 0.94 | 27.93 |
| WebKit | 208.10 | 23.93 | 7.00 | 61.81 |
| Chromium | 177.81 | 95.00 | 83.18 | 75.16 |
| Electron | 349.97 | 117.60 | 99.24 | 387.22 |

Four trials rotate launch order. Each uses a fresh process and the same 60-card HTML at 800×450 CSS px. Scene reads a pinned local file via `kit://app/`. The others use loopback HTTP. Timings include driver communication, JSON decoding and a 1600×900 PNG. System caches stay warm. Prepared runs capture a blank page first and time navigation through receipt of the next PNG. Each driver checks the decoded pixel hash against its own initial capture. Pixels differ across engines.

**Chromium can run faster than this table shows.** These rows use its default settings. With `optimizeForSpeed` PNGs and `--disable-gpu-vsync --disable-frame-rate-limit`, the same page took 156 ms to launch, 27 ms to navigate and 23 ms per repeat capture. The full table has not been repeated with those settings.

Repeat times pool eight additional captures per trial. Scene may reuse the last encoded PNG for the same frame and marks. A [separate C ABI test](bench/scene-receipts.json) forces eight new frame IDs by stepping manual time on the static dashboard. Median fresh raster and PNG delivery took 4.65 ms, excluding the tick. The first render after a query took 6.16 ms in that already loaded process. Fork, CSS edit, query and diff took 4.37 ms median over eight trials. The source stayed unchanged.

### Process launch and memory

The three Scene launch-to-query samples were 15.248, 13.447, 14.041 ms, median 14.04 ms. These include process creation, open and a 60-node query. One tab used 5.62 MB before drawing and five tabs used 6.83 MB. The driver submits the four additional opens together. One worker owns Scene state in each session.

Physical footprint comes from `/usr/bin/footprint`. The post-capture sample waits 250 ms and includes child processes plus newly observed WebKit helpers. Other WebKit clients can affect attribution. Standalone Dormer registers `WebKitDebugAcceleratedDrawingEnabled=false`, an undocumented preference that WebKit may ignore. Use `DORMER_SYSTEM_DRAWING=1` to test system defaults.

The five-page loopback barrier measured 102.91 MB in WebKit and 160.54 MB in Chromium. The separate launch, inspect, trusted click and capture workflow took 226.44 ms and 187.99 ms respectively. Scene input is synthetic and excluded from the trusted click comparison.

## Media

The [Scene check](bench/scene.py) changes the dashboard on every tick and hands each IOSurface to a CVPixelBuffer without a host pixel copy. VideoToolbox may convert colors internally. FFprobe verifies eight decoded frames per silent clip at 1600×900 and 30 fps. FFmpeg compares each decoded frame to its matching PNG in YUV 4:2:0. Every frame must reach 0.95 SSIM.

| Hardware codec | Mean SSIM | Lowest frame SSIM |
| --- | ---: | ---: |
| h264 | 0.992505 | 0.989872 |
| hevc | 0.990609 | 0.988488 |

The file workflow uses a separate 12-second, 1280×720 H.264 fixture with a keyframe every two seconds. Nine trials per tool alternate order. Timing includes process launch and file output, and ends when stdout closes. The [receipts](bench/receipts.json) hold every sample and the FFmpeg commands. This section was measured again on the same binary after the run above.

The first two rows predate the faster decoder. See [Video speed](#video-speed) for current results.

| File operation | Dormer, ms | FFmpeg, ms | Faster |
| --- | ---: | ---: | --- |
| One frame | 87.35 | 45.99 | FFmpeg, 1.9× |
| 12-frame sheet | 167.91 | 113.98 | FFmpeg, 1.5× |
| H.264 | 907.24 | 897.23 | Tie, within 1.1% |
| HEVC | 646.29 | 649.30 | Tie, within 0.5% |

**Correction.** Earlier versions of this page showed Dormer more than three times faster than FFmpeg on contact sheets. That comparison was unfair. It ran FFmpeg with `-hwaccel videotoolbox`, which copied all 360 decoded frames back to the CPU. Plain CPU decoding is about five times faster on this clip. The old single frame test also left FFmpeg on its slower default PNG compression.

FFmpeg now runs the fastest exact settings found:

- Contact sheet: CPU decode with `select`, 112 ms. Twelve `-ss` inputs took 199 ms at best, VideoToolbox decode with copy back 607 ms, and `scale_vt` 661 ms.
- One frame: `-ss` before the input with CPU decode, 46 ms. VideoToolbox decode took 154 ms.
- PNG: `-compression_level 1`. Dormer also compresses for speed.
- Transcodes: CPU decode to NV12, then the VideoToolbox encoder with `-prio_speed 1`. This beat VideoToolbox decode, with or without copy back, by 5 to 11%.

Those exploratory figures are medians of 5 to 7 trials. The benchmark checks that every sheet tile and single frame matches the requested source frame better than either neighbour.

The frame seek is at 6.5 s. Dormer labels sheet tiles with timestamps. FFmpeg leaves the strip blank. Transcodes target 6 Mb/s and must produce 360 frames at 30 fps. The raw measurements include SSIM with matching BT.709 matrices and as tagged, plus host memory sampled separately during encoding.

## Video speed

These results come from a later build than the tables above, with their own [receipts](bench/video-receipts.json). "Before" is commit 8deee3d in the same harness. The last column divides the best rival's time by Dormer's. **Bold** means Dormer is slower or level.

### HTML to video

[The benchmark](bench/video.py) renders 360 frames at 60 fps from two pages. `dashboard` changes three cards per frame and `motion` moves every card. Times are milliseconds per frame, medians of three clips, starting from an open page. Both engines draw the same HTML at the same size, codec and 24 Mb/s target. SSIM compares eight frames with the same engine's own PNGs and is listed as Dormer / rival.

| Codec | Output | Page | Before | Dormer | Chromium + FFmpeg | Rival / Dormer | SSIM |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| H.264 | 1280×720 | dashboard | 2.78 | 2.24 | 4.42 | 1.97× | 0.9962 / 0.9956 |
| H.264 | 1280×720 | motion | 2.65 | 2.21 | 3.33 | 1.51× | 0.9970 / 0.9965 |
| H.264 | 1920×1080 | dashboard | 4.37 | 4.38 | 5.58 | 1.27× | 0.9952 / 0.9954 |
| H.264 | 1920×1080 | motion | 4.34 | 4.34 | 5.15 | 1.19× | 0.9955 / 0.9957 |
| H.264 | 2560×1440 | dashboard | 7.48 | 7.51 | 6.60 | **0.88×** | 0.9960 / 0.9964 |
| H.264 | 2560×1440 | motion | 7.50 | 7.51 | 5.84 | **0.78×** | 0.9962 / 0.9960 |
| H.264 | 3840×2160 | dashboard | 16.17 | 16.17 | 9.55 | **0.59×** | 0.9974 / 0.9976 |
| H.264 | 3840×2160 | motion | 16.14 | 16.16 | 8.58 | **0.53×** | 0.9980 / 0.9977 |
| HEVC | 1280×720 | dashboard | 2.57 | 1.58 | 4.42 | 2.80× | 0.9960 / 0.9957 |
| HEVC | 1280×720 | motion | 2.50 | 1.56 | 4.49 | 2.89× | 0.9967 / 0.9966 |
| HEVC | 1920×1080 | dashboard | 3.62 | 2.84 | 5.10 | 1.80× | 0.9955 / 0.9956 |
| HEVC | 1920×1080 | motion | 3.16 | 2.85 | 5.26 | 1.84× | 0.9956 / 0.9961 |
| HEVC | 2560×1440 | dashboard | 4.63 | 4.63 | 6.62 | 1.43× | 0.9963 / 0.9965 |
| HEVC | 2560×1440 | motion | 4.63 | 4.65 | 6.72 | 1.45× | 0.9963 / 0.9967 |
| HEVC | 3840×2160 | dashboard | 9.93 | 9.95 | 12.05 | 1.21× | 0.9976 / 0.9978 |
| HEVC | 3840×2160 | motion | 9.96 | 9.94 | 12.40 | 1.25× | 0.9981 / 0.9983 |

**Dormer loses at H.264 above 1080p.** It uses only the hardware encoder, which needs about 7.4 ms per 1440p H.264 frame with nothing to render. Its profile, entropy, speed and reordering settings made no difference, and neither did up to four sessions. The rival uses `libx264 ultrafast` on the CPU and has no such limit. HEVC takes the same encoder about 4.4 ms.

The rival settings were chosen by trying the alternatives at 2560×1440:

- One headless Chromium and one FFmpeg per slice of the clip, all at once, joined with `-c copy`. Six and eight slices are both measured and the faster one counts. Ten and twelve were no faster.
- `--use-angle=metal --ignore-gpu-blocklist --disable-gpu-vsync --disable-frame-rate-limit`. One capture dropped from 83 to 49 ms as fast PNG and to 17 ms as JPEG at quality 95.
- H.264 uses `libx264 -preset ultrafast`. It beat `superfast`, `veryfast` and VideoToolbox. HEVC uses `hevc_videotoolbox -prio_speed 1`.
- Each capture and pipe runs in its own process, so Python is not the limit.

The page's elements use one font weight because Scene drew bold Helvetica at regular weight in the first version of this test. Scene's JavaScript also has no locale data, so `toLocaleString` adds no thousands separators there.

### Frames and sheets from video files

[The benchmark](bench/frames.py) uses H.264 test cards with light noise at 30 fps and keyframes at most two seconds apart. The 5 minute clip repeats the 12 second one. Times are milliseconds, medians of five runs. Every engine's first, middle and last picture must match its source frame better than either neighbour.

Cold, one process per job:

| Job | Clip | Before | Dormer | FFmpeg | FFmpeg / Dormer |
| --- | --- | ---: | ---: | ---: | ---: |
| One frame | 720p, 12 s | 80 | 72 | 49 (seek) | **0.68×** |
| One frame | 720p, 5 min | 81 | 72 | 50 (seek) | **0.69×** |
| One frame | 1080p, 12 s | 111 | 85 | 82 (seek) | **0.97×** |
| One frame | 1080p, 5 min | 111 | 86 | 83 (seek) | **0.96×** |
| One frame | 4K, 12 s | 220 | 129 | 218 (seek) | 1.69× |
| One frame | 4K, 5 min | 224 | 131 | 218 (seek) | 1.67× |
| 12-tile sheet | 720p, 12 s | 166 | 109 | 121 (one pass) | 1.12× |
| 12-tile sheet | 720p, 5 min | 197 | 129 | 244 (12 seeks) | 1.89× |
| 12-tile sheet | 1080p, 12 s | 228 | 129 | 190 (one pass) | 1.48× |
| 12-tile sheet | 1080p, 5 min | 261 | 157 | 403 (12 seeks) | 2.57× |
| 12-tile sheet | 4K, 12 s | 576 | 304 | 574 (one pass) | 1.89× |
| 12-tile sheet | 4K, 5 min | 668 | 353 | 1288 (12 seeks) | 3.65× |

FFmpeg runs its fastest exact command per case: a CPU seek with PNG level 1 and the Up filter, one pass with `select`, or twelve `-ss` inputs. VideoToolbox decoding took about three times as long or worse in separate trials.

Already running. FFmpeg's command line has no such mode, so the rival is [a resident process](bench/libav.py) on its libraries through PyAV 15.1:

| Job | Clip | Before | Dormer | libav | libav / Dormer |
| --- | --- | ---: | ---: | ---: | ---: |
| One frame | 720p, 12 s | 20 | 10 | 22 | 2.07× |
| One frame | 720p, 5 min | 20 | 11 | 22 | 2.04× |
| One frame | 1080p, 12 s | 49 | 22 | 53 | 2.44× |
| One frame | 1080p, 5 min | 50 | 23 | 53 | 2.37× |
| One frame | 4K, 12 s | 162 | 64 | 163 | 2.57× |
| One frame | 4K, 5 min | 160 | 64 | 165 | 2.58× |
| 12-tile sheet | 720p, 12 s | 92 | 44 | 76 | 1.75× |
| 12-tile sheet | 720p, 5 min | 117 | 57 | 77 | 1.35× |
| 12-tile sheet | 1080p, 12 s | 150 | 72 | 126 | 1.76× |
| 12-tile sheet | 1080p, 5 min | 184 | 90 | 125 | 1.38× |
| 12-tile sheet | 4K, 12 s | 494 | 238 | 414 | 1.74× |
| 12-tile sheet | 4K, 5 min | 599 | 292 | 412 | 1.41× |

It decodes with 12 threads for one frame. For a sheet it uses one decoder per tile, all at once, and skips pictures nothing refers to, as Dormer does. Hardware decoding was slower.

**Dormer loses on one cold frame at 720p** and is level at 1080p. Launch takes 4 ms. Opening the first VideoToolbox decoder in a process takes about 45 ms because macOS starts a separate decoder service. FFmpeg decodes inside its own process.

Output pixels match the earlier build exactly. The check covered single frames and sheets from 13 clips, including HEVC, HDR, rotated, variable rate and 300-frame keyframe gaps, and 480 decoded frames of HTML video.

To repeat: `python3 -B bench/video.py`, and `PYAV=<folder with PyAV> python3 -B bench/frames.py`.

## Metal build

The optional `GPU=1` package is a separate 17,410,230 byte ZIP with its own [receipt](bench/metal-receipts.json), measured on the packaged library. All 110 boxes stayed within 0.7969 CSS px of WebKit and Chromium. The first render took 40.82 ms, including GPU setup, and fresh frames took 6.18 ms median. On this dashboard the default Core Graphics renderer is faster at both.

Vello reserves large buffers. One 1600×900 surface raised the process footprint to 402 MB. It reached 541 MB with 24 unclaimed surfaces, stayed there through 64 and fell to 23 MB after the tab closed.

## Lightpanda

[This check](bench/semantic.py) times process launch to all 60 dashboard labels, over ten alternating trials. Scene took 16.23 ms median and Lightpanda 1.0.10 took 21.19 ms. The paths differ: Scene reads a local file through `kit://app/`, and Lightpanda fetches the page over loopback HTTP. Lightpanda is a headless browser for remote pages, which Scene cannot load. This fixture says nothing about general browsing speed.

## Other checks

The [evidence file](bench/phase1-evidence.json) records 117 Rust tests with Metal selected, 18 of 18 selected Web Platform Tests on each renderer, React 19.3 with Hexi's ComposerSurface at two widths, and zero leaks reported in the tested lifecycles. The 90 Linux ARM64 tests passed on an earlier revision, before the final audit fixes, and have not been repeated. The full Hexi app reaches only its offline retry screen. Authenticated Hexi, untrusted web content and x86 were not validated.
