# Phase 1 measurements

The [complete run](bench/receipts.json) used Apple M4 Pro, macOS 27.2.1, SDK 27.2 and Python 3.9.6. All sizes use decimal MB. The release CLI measured 5,383,235 bytes, the dylib 5,129,084 bytes and the SDK ZIP 10,240,592 bytes. The dashboard, click, tab, memory, media and video results on this page all come from that one build. The [earlier WebKit-only receipts](bench/receipts-v2.json) describe a different build. So do the Metal, Lightpanda and other checks near the end, which have not been repeated.

## Where Dormer loses

- **Clicking in a real browser page.** Launch, inspect, click and capture took 247 ms in Dormer's WebKit and 143 ms in Chromium.
- **WebKit launch.** WebKit took 206 ms to its first PNG and Chromium 114 ms. Only Scene launches faster, and it opens trusted local files only.
- **One cold frame from a 720p or 1080p video.** FFmpeg took 50 ms against 78 ms at 720p, and 83 ms against 90 ms at 1080p. At 1080p that makes FFmpeg 7 to 8% faster across the two clips.
- **H.264 above 1080p from HTML.** Parallel Chromium pages with a CPU encoder were up to 1.8 times faster.
- **File transcodes.** FFmpeg was 0.6% faster for H.264 and 2.0% for HEVC, which is close to a tie.

## Reproduce

Run `make phase1` in a logged-in Apple Silicon desktop session. It runs `make verify`, then the [benchmark suite](bench/run.py). Use `make bench` for measurements alone. The runner needs FFmpeg, FFprobe, Chromium headless shell and Electron. Set `CHROME` and `ELECTRON` or use the local Playwright and Electron caches. Set `DORMER_RENDER_DIR` to an existing directory for temporary video files. The runner replaces the current JSON receipts after the checks pass.

## Layout and design checks

[The comparison](bench/layout.py) checks 286 boxes across 23 fixtures. The largest absolute error in x, y, width or height was 0.8438 CSS px against either WebKit or Chromium. The limit is 1 CSS px. Chromium runs with emulated 2× scale here, which keeps text rows on whole CSS px. Launched at a real 2× scale, it rounds rows to device pixels. Its dashboard cards are then 1 CSS px taller and the last row sits 10.7 CSS px lower than in Scene, WebKit and emulated Chromium. Cases cover box sizing, flex, grid, text wrapping, overflow, sticky and fixed elements after scrolling, paint order, the local dashboard and geometry extracted from Hexi’s loading skeleton and composer. The Hexi fixtures use resolved CSS without launching the app.

Eight of the fixtures are [ordinary pages](bench/pages), written by hand with indented source and a normal `<head>`. The task list and the report build themselves from script.

| Ordinary page | Boxes | WebKit, CSS px | Chromium, CSS px |
| --- | ---: | ---: | ---: |
| [article](bench/pages/article.html) | 15 | 0.81 | 0.81 |
| [cards](bench/pages/cards.html) | 20 | 0.48 | 0.48 |
| [form](bench/pages/form.html) | 26 | 0.67 | 0.67 |
| [nav](bench/pages/nav.html) | 12 | 0.84 | 0.84 |
| [report](bench/pages/report.html) | 39 | 0.47 | 0.47 |
| [settings](bench/pages/settings.html) | 20 | 0.48 | 0.48 |
| [table](bench/pages/table.html) | 24 | 0.50 | 0.50 |
| [todo](bench/pages/todo.html) | 20 | 0.23 | 0.23 |

Before the fixes they prompted, the same pages were off by up to 605 CSS px: the table had no columns, a centred button sat at the left edge, and one-sided borders and fractional line heights moved everything below them. The comparison measures boxes only. Scene still draws no list bullets, underlines, strike-through or select arrows.

The seeded audit requires the specific nodes for an overlapping pair, clipped text, an occluded button, and low APCA contrast. The test sets the WCAG threshold to 1 so WCAG alone cannot trigger that contrast finding. It also checks clipping by an ancestor. This sample cannot establish general browser parity.

## Dashboard

| Engine | Launch to PNG, ms | Prepared navigation to PNG, ms | Repeat PNG, new frame, ms | After capture, MB |
| --- | ---: | ---: | ---: | ---: |
| Scene | 19.69 | 9.12 | 5.07 | 27.88 |
| WebKit | 205.81 | 15.33 | 7.01 | 61.56 |
| Chromium | 114.10 | 33.46 | 18.52 | 79.52 |
| Electron | 268.97 | 31.63 | 17.20 | 132.31 |

Twelve trials per engine rotate the order, so each runs in every position three times. Each uses a fresh process and the same 60-card HTML file at 800×450 CSS px, read from local disk by every engine. Timings include driver communication, JSON decoding and a 1600×900 PNG. System caches stay warm. Prepared runs start a fresh process on a blank local page, capture it, then time navigation through receipt of the next PNG. Each driver checks the decoded pixel hash against its own initial capture. Chromium and Electron draw identical pixels. Scene and WebKit differ from them and from each other.

**Repeat PNG has two Scene results.** Asked again for an unchanged frame, Scene returns its last PNG in 0.94 ms. The table does not use that number. It steps the clock before every capture, which forces a new frame to be drawn, and times both requests. Each repeat figure pools 96 captures. A [separate C ABI test](bench/scene-receipts.json) without the command line in between took 5.31 ms per new frame, excluding the clock step. The first render after a query took 7.20 ms in that already loaded process. Fork, CSS edit, query and diff took 5.45 ms median over eight trials. The source stayed unchanged.

**Correction.** Earlier versions of this table ran the rivals on slow settings and compared them with Scene's reused PNG. They listed Chromium at 177.81, 95.00 and 83.18 ms, Electron at 349.97, 117.60 and 99.24 ms, and WebKit navigation at 23.93 ms.

### Rival settings

Each engine now runs the fastest settings found for this page, keeping its sandbox and producing a lossless 1600×900 PNG. Exploratory figures below are medians of four to seven trials.

- **Chromium** (headless shell 159): `--disable-gpu-vsync --disable-frame-rate-limit`, `Page.captureScreenshot` with `optimizeForSpeed`, and the page address on the command line with `--window-size=800,450 --force-device-scale-factor=2 --hide-scrollbars`. Fast PNG alone cut a repeat from 83 to 50 ms, and the two flags cut it to 20 ms. Opening the page directly instead of a blank one first saved about 8 ms at launch.
- **Metal is off for Chromium here.** `--use-angle=metal --ignore-gpu-blocklist` raised launch from 117 to 136 ms, navigation from 37 to 49 ms and memory from 76 to 312 MB. It does help on larger pages, so the [video test](#video-speed) uses it from 1440p up.
- `--disable-gpu`, `--in-process-gpu` and a set of flags that turn off background services made no clear difference.
- **Electron** (44.4.0): offscreen rendering at `deviceScaleFactor` 2, `disableHardwareAcceleration()`, the same two flags, and `Page.captureScreenshot` with `optimizeForSpeed` through its debugger. A hidden window with `capturePage().toPNG()` took 100 ms per repeat. That window with the fast PNG path took 23 ms with the GPU and 29 ms without. This setup launched about 4% slower than the quickest launch variant and was fastest or level at everything else.
- **WebKit** (Dormer's default backend): the page now comes from the same local file through `kit://app/`, which cut navigation from 24 to 16 ms. `offscreen` tabs and `DORMER_SYSTEM_DRAWING=1` were no faster. The second used 173 MB.

A Chromium process that has already shown this dashboard once navigates back to it in about 27 ms. Every engine in the table starts from a process that has not.

### Process launch and memory

Twelve Scene launch-to-query samples ranged from 14.71 to 16.18 ms, median 15.21 ms. These include process creation, open and a 60-node query. One tab used 5.51 MB before drawing and five tabs used 6.94 MB. The driver submits the four additional opens together. One worker owns Scene state in each session.

Physical footprint comes from `/usr/bin/footprint`. The post-capture sample waits 250 ms and includes child processes plus newly observed WebKit helpers. Other WebKit clients can affect attribution. Standalone Dormer registers `WebKitDebugAcceleratedDrawingEnabled=false`, an undocumented preference that WebKit may ignore. Use `DORMER_SYSTEM_DRAWING=1` to test system defaults.

Five pages held at a loopback barrier used 101.69 MB in WebKit and 158.58 MB in Chromium. Chromium scales each tab over DevTools in this test, because its launch flag for 2× makes hidden tabs draw at full size and raised the total to 259 MB. The separate launch, inspect, trusted click and capture workflow took 247.42 ms and 143.48 ms respectively, so Chromium is 1.7 times faster there. Both use the settings above and twelve alternating trials. Scene input is synthetic and excluded from the trusted click comparison.

## Media

The [Scene check](bench/scene.py) changes the dashboard on every tick and hands each IOSurface to a CVPixelBuffer without a host pixel copy. VideoToolbox may convert colors internally. FFprobe verifies eight decoded frames per silent clip at 1600×900 and 30 fps. FFmpeg compares each decoded frame to its matching PNG in YUV 4:2:0. Every frame must reach 0.95 SSIM.

| Hardware codec | Mean SSIM | Lowest frame SSIM |
| --- | ---: | ---: |
| h264 | 0.992505 | 0.989872 |
| hevc | 0.990602 | 0.988488 |

The file workflow uses a separate 12-second, 1280×720 H.264 fixture with a keyframe every two seconds. Nine trials per tool alternate order. Timing includes process launch and file output, and ends when stdout closes. The [receipts](bench/receipts.json) hold every sample and the FFmpeg commands.

| File operation | Dormer, ms | FFmpeg, ms | Faster |
| --- | ---: | ---: | --- |
| One frame | 83.81 | 48.20 | FFmpeg, 1.7× |
| 12-frame sheet | 114.48 | 110.41 | Tie, FFmpeg ahead by 3.7% |
| H.264 | 904.96 | 899.98 | Tie, FFmpeg ahead by 0.6% |
| HEVC | 659.21 | 646.42 | Tie, FFmpeg ahead by 2.0% |

**Correction.** Earlier versions of this page showed Dormer more than three times faster than FFmpeg on contact sheets. That comparison was unfair. It ran FFmpeg with `-hwaccel videotoolbox`, which copied all 360 decoded frames back to the CPU. Plain CPU decoding is about five times faster on this clip. The old single frame test also left FFmpeg on its slower default PNG compression.

FFmpeg now runs the fastest exact settings found:

- Contact sheet: CPU decode with `select`, 112 ms. Twelve `-ss` inputs took 199 ms at best, VideoToolbox decode with copy back 607 ms, and `scale_vt` 661 ms.
- One frame: `-ss` before the input with CPU decode, 46 ms. VideoToolbox decode took 154 ms.
- PNG: `-compression_level 1 -pred up`, which saved about 2 ms over level 1 alone. Dormer uses the same filter and also compresses for speed.
- Transcodes: CPU decode to NV12, then the VideoToolbox encoder with `-prio_speed 1`. This beat VideoToolbox decode, with or without copy back, by 5 to 11%.

Those exploratory figures are medians of 5 to 7 trials. The benchmark checks that every sheet tile and single frame matches the requested source frame better than either neighbour.

The frame seek is at 6.5 s. Dormer labels sheet tiles with timestamps. FFmpeg leaves the strip blank. Transcodes target 6 Mb/s and must produce 360 frames at 30 fps. The raw measurements include SSIM with matching BT.709 matrices and as tagged, plus host memory sampled separately during encoding.

## Video speed

These results have their own [receipts](bench/video-receipts.json), recorded on the build above. "Before" is commit 8deee3d in the same harness. The last column divides the best rival's time by Dormer's. **Bold** means Dormer is slower or level.

### HTML to video

[The benchmark](bench/video.py) renders 360 frames at 60 fps from two pages. `dashboard` changes three cards per frame and `motion` moves every card. Times are milliseconds per frame, medians of three clips, starting from an open page. Both engines draw the same HTML at the same size, codec and 24 Mb/s target. SSIM compares eight frames with the same engine's own PNGs and is listed as Dormer / rival.

Rival figures are each setting's fastest of four runs of this harness on this machine: one on the previous build and three on this one. On the day of the final runs the machine ran warm, and thermal pressure rose every time during the H.264 stage above 1080p. That slowed the rival's CPU encoder by up to 40% there and left Dormer's hardware encoder untouched, so a single run would have flattered Dormer. Across the four runs rival times varied by a median of 12% and Dormer's by 0.7%. Dormer's figures are from the last run on this build. The receipts name the run behind every row.

| Codec | Output | Page | Before | Dormer | Chromium + FFmpeg | Rival / Dormer | SSIM |
| --- | --- | --- | ---: | ---: | ---: | ---: | ---: |
| H.264 | 1280×720 | dashboard | 2.78 | 2.24 | 3.04 | 1.36× | 0.9962 / 0.9956 |
| H.264 | 1280×720 | motion | 2.65 | 2.21 | 2.44 | 1.11× | 0.9970 / 0.9965 |
| H.264 | 1920×1080 | dashboard | 4.37 | 4.37 | 4.85 | 1.11× | 0.9952 / 0.9954 |
| H.264 | 1920×1080 | motion | 4.34 | 4.35 | 4.81 | 1.11× | 0.9955 / 0.9956 |
| H.264 | 2560×1440 | dashboard | 7.48 | 7.55 | 5.79 | **0.77×** | 0.9960 / 0.9964 |
| H.264 | 2560×1440 | motion | 7.50 | 7.47 | 5.85 | **0.78×** | 0.9962 / 0.9961 |
| H.264 | 3840×2160 | dashboard | 16.17 | 16.12 | 9.32 | **0.58×** | 0.9974 / 0.9976 |
| H.264 | 3840×2160 | motion | 16.14 | 16.11 | 8.98 | **0.56×** | 0.9980 / 0.9975 |
| HEVC | 1280×720 | dashboard | 2.57 | 1.58 | 3.47 | 2.19× | 0.9960 / 0.9957 |
| HEVC | 1280×720 | motion | 2.50 | 1.61 | 3.49 | 2.17× | 0.9967 / 0.9966 |
| HEVC | 1920×1080 | dashboard | 3.62 | 2.84 | 4.97 | 1.75× | 0.9955 / 0.9956 |
| HEVC | 1920×1080 | motion | 3.16 | 2.86 | 5.14 | 1.80× | 0.9956 / 0.9961 |
| HEVC | 2560×1440 | dashboard | 4.63 | 4.63 | 6.25 | 1.35× | 0.9963 / 0.9964 |
| HEVC | 2560×1440 | motion | 4.63 | 4.67 | 6.41 | 1.37× | 0.9963 / 0.9967 |
| HEVC | 3840×2160 | dashboard | 9.93 | 9.90 | 11.89 | 1.20× | 0.9976 / 0.9979 |
| HEVC | 3840×2160 | motion | 9.96 | 9.93 | 12.10 | 1.22× | 0.9981 / 0.9983 |

**Dormer loses at H.264 above 1080p.** It uses only the hardware encoder, which needs about 7.4 ms per 1440p H.264 frame with nothing to render. Its profile, entropy, speed and reordering settings made no difference, and neither did up to four sessions. The rival uses `libx264 ultrafast` on the CPU and has no such limit. HEVC takes the same encoder about 4.4 ms.

The rival settings were chosen by trying the alternatives:

- One headless Chromium and one FFmpeg per slice of the clip, all at once, joined with `-c copy`. Three or four settings from three to eight slices are measured for each size and codec, with and without Metal at 720p and 1080p. The fastest one counts. Ten and twelve were no faster.
- `--disable-gpu-vsync --disable-frame-rate-limit` everywhere, plus `--use-angle=metal --ignore-gpu-blocklist` where it helps. Metal saved 4 to 14% at 1440p and 4K but made 720p H.264 about 30% slower. An earlier version of this table used Metal at every size, which overstated Dormer's lead at 720p.
- JPEG at quality 95. With all four flags, one 1440p capture dropped from 83 to 49 ms as fast PNG and to 17 ms as JPEG.
- H.264 uses `libx264 -preset ultrafast`. It beat `superfast`, `veryfast` and VideoToolbox. HEVC uses `hevc_videotoolbox -prio_speed 1`.
- Each capture and pipe runs in its own process, so Python is not the limit.

The page's elements use one font weight because Scene drew bold Helvetica at regular weight in the first version of this test. Scene's JavaScript also has no locale data, so `toLocaleString` adds no thousands separators there.

### Frames and sheets from video files

[The benchmark](bench/frames.py) uses H.264 test cards with light noise at 30 fps and keyframes at most two seconds apart. The 5 minute clip repeats the 12 second one. Times are milliseconds, medians of five runs. Every engine's first, middle and last picture must match its source frame better than either neighbour.

SSIM is listed as Dormer / rival. It compares the single frame, or the last tile of a sheet, with the source frame as FFmpeg scales it, so FFmpeg scores 1 by construction. Dormer has the hardware decoder scale each sheet tile, which is faster and less exact the larger the source: 0.956 from 720p, 0.931 from 1080p and 0.886 from 4K, against 0.983 to 0.985 for libav. Weigh the sheet rows with that in mind.

Cold, one process per job:

| Job | Clip | Before | Dormer | FFmpeg | FFmpeg / Dormer | SSIM |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| One frame | 720p, 12 s | 80 | 78 | 50 (seek) | **0.64×** | 0.989 / 1.000 |
| One frame | 720p, 5 min | 81 | 80 | 50 (seek) | **0.63×** | 0.989 / 1.000 |
| One frame | 1080p, 12 s | 111 | 90 | 83 (seek) | **0.92×** | 0.990 / 1.000 |
| One frame | 1080p, 5 min | 111 | 89 | 83 (seek) | **0.93×** | 0.990 / 1.000 |
| One frame | 4K, 12 s | 220 | 140 | 220 (seek) | 1.57× | 0.993 / 1.000 |
| One frame | 4K, 5 min | 224 | 138 | 224 (seek) | 1.62× | 0.993 / 1.000 |
| 12-tile sheet | 720p, 12 s | 166 | 114 | 122 (one pass) | 1.07× | 0.956 / 1.000 |
| 12-tile sheet | 720p, 5 min | 197 | 136 | 248 (12 seeks) | 1.82× | 0.956 / 1.000 |
| 12-tile sheet | 1080p, 12 s | 228 | 133 | 193 (one pass) | 1.46× | 0.931 / 1.000 |
| 12-tile sheet | 1080p, 5 min | 261 | 167 | 399 (12 seeks) | 2.39× | 0.931 / 1.000 |
| 12-tile sheet | 4K, 12 s | 576 | 299 | 587 (one pass) | 1.96× | 0.886 / 1.000 |
| 12-tile sheet | 4K, 5 min | 668 | 354 | 1313 (12 seeks) | 3.71× | 0.886 / 1.000 |

FFmpeg runs its fastest exact command per case: a CPU seek with PNG level 1 and the Up filter, one pass with `select`, or twelve `-ss` inputs. VideoToolbox decoding took about three times as long or worse in separate trials.

Already running. FFmpeg's command line has no such mode, so the rival is [a resident process](bench/libav.py) on its libraries through PyAV 15.1:

| Job | Clip | Before | Dormer | libav | libav / Dormer | SSIM |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| One frame | 720p, 12 s | 20 | 11 | 22 | 1.94× | 0.989 / 0.994 |
| One frame | 720p, 5 min | 20 | 16 | 22 | 1.43× | 0.989 / 0.994 |
| One frame | 1080p, 12 s | 49 | 23 | 54 | 2.30× | 0.990 / 0.993 |
| One frame | 1080p, 5 min | 50 | 24 | 54 | 2.29× | 0.990 / 0.993 |
| One frame | 4K, 12 s | 162 | 70 | 167 | 2.37× | 0.993 / 0.994 |
| One frame | 4K, 5 min | 160 | 73 | 166 | 2.28× | 0.993 / 0.994 |
| 12-tile sheet | 720p, 12 s | 92 | 46 | 76 | 1.65× | 0.956 / 0.985 |
| 12-tile sheet | 720p, 5 min | 117 | 59 | 81 | 1.38× | 0.956 / 0.985 |
| 12-tile sheet | 1080p, 12 s | 150 | 69 | 126 | 1.83× | 0.931 / 0.985 |
| 12-tile sheet | 1080p, 5 min | 184 | 88 | 130 | 1.48× | 0.931 / 0.985 |
| 12-tile sheet | 4K, 12 s | 494 | 233 | 423 | 1.81× | 0.886 / 0.983 |
| 12-tile sheet | 4K, 5 min | 599 | 282 | 421 | 1.49× | 0.886 / 0.983 |

It decodes with 12 threads for one frame. For a sheet it uses one decoder per tile, all at once, and skips pictures nothing refers to, as Dormer does. Hardware decoding was slower.

**Dormer loses on one cold frame at 720p**, and by 7 to 8% at 1080p. Launch takes 4 ms. Opening the first VideoToolbox decoder in a process takes about 45 ms because macOS starts a separate decoder service. FFmpeg decodes inside its own process.

For 8-bit H.264 and HEVC, output pixels match the earlier build exactly. The check covered single frames and sheets from 13 clips, including HEVC, HDR, rotated, variable rate and 300-frame keyframe gaps, and 480 decoded frames of HTML video. An earlier version of this page claimed that for every clip. It was false for 10-bit SDR HEVC, which the new decoder returned as 8-bit PNGs. 10-bit video now takes the earlier path again and keeps its 16-bit PNG, and a test holds it there.

To repeat the HTML table, run the four sets it merges. The best rival per row counts:

```sh
python3 -B bench/video.py --codecs h264 --sizes 640x360,960x540 --engines dormer,4:95:ultrafast:cpu,6:95:ultrafast:cpu,8:95:ultrafast:cpu,6:95:ultrafast
python3 -B bench/video.py --codecs hevc --sizes 640x360,960x540 --engines dormer,3:95:hardware:cpu,4:95:hardware:cpu,6:95:hardware:cpu,6:95:hardware
python3 -B bench/video.py --codecs h264 --sizes 1280x720,1920x1080 --engines dormer,4:95:ultrafast,6:95:ultrafast,8:95:ultrafast
python3 -B bench/video.py --codecs hevc --sizes 1280x720,1920x1080 --engines dormer,3:95:hardware,4:95:hardware,6:95:hardware
```

Sizes are CSS pixels and the video is twice as wide and tall. To repeat the frame and sheet tables:

```sh
pip3 install --only-binary=:all: --target pyav av==15.1.0 numpy
PYAV=pyav python3 -B bench/frames.py
```

## Metal build

The optional `GPU=1` package is a separate 17,410,230 byte ZIP with its own [receipt](bench/metal-receipts.json), measured on the packaged library. All 110 boxes stayed within 0.7969 CSS px of WebKit and Chromium. The first render took 40.82 ms, including GPU setup, and fresh frames took 6.18 ms median. On this dashboard the default Core Graphics renderer is faster at both.

Vello reserves large buffers. One 1600×900 surface raised the process footprint to 402 MB. It reached 541 MB with 24 unclaimed surfaces, stayed there through 64 and fell to 23 MB after the tab closed.

## Lightpanda

[This check](bench/semantic.py) times process launch to all 60 dashboard labels, over ten alternating trials. Scene took 16.23 ms median and Lightpanda 1.0.10 took 21.19 ms. The paths differ: Scene reads a local file through `kit://app/`, and Lightpanda fetches the page over loopback HTTP. Lightpanda is a headless browser for remote pages, which Scene cannot load. This fixture says nothing about general browsing speed.

## Other checks

The [evidence file](bench/phase1-evidence.json) records 117 Rust tests with Metal selected, 18 of 18 selected Web Platform Tests on each renderer, React 19.3 with Hexi's ComposerSurface at two widths, and zero leaks reported in the tested lifecycles. The 90 Linux ARM64 tests passed on an earlier revision, before the final audit fixes, and have not been repeated. The full Hexi app reaches only its offline retry screen. Authenticated Hexi, untrusted web content and x86 were not validated.
