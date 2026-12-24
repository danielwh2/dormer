# Phase 1 measurements

The [complete run](bench/receipts.json) used Apple M4 Pro, macOS 27.2.1, SDK 27.2 and Python 3.9.6. All sizes use decimal MB. The release CLI measured 5,151,296 bytes, the dylib 4,928,041 bytes and the SDK ZIP 9,924,715 bytes. The [earlier WebKit-only receipts](bench/receipts-v2.json) describe a different build.

## Reproduce

Run `make phase1` in a logged-in Apple Silicon desktop session. It runs `make verify`, then the [benchmark suite](bench/run.py). Use `make bench` for measurements alone. The runner needs FFmpeg, FFprobe, Chromium headless shell and Electron. Set `CHROME` and `ELECTRON` or use the local Playwright and Electron caches. Set `DORMER_RENDER_DIR` to an existing directory for temporary video files. The runner replaces the current JSON receipts after the checks pass.

## Layout and design checks

[The comparison](bench/layout.py) checks 110 boxes across 15 fixtures. The largest absolute error in x, y, width or height was 0.7969 CSS px against either WebKit or Chromium. The limit is 1 CSS px. Cases cover box sizing, flex, grid, text wrapping, overflow, sticky and fixed elements after scrolling, paint order, the local dashboard and geometry extracted from Hexi’s loading skeleton and composer. The Hexi fixtures use resolved CSS without launching the app.

The seeded audit requires the specific nodes for an overlapping pair, clipped text, an occluded button, and low APCA contrast. The test sets the WCAG threshold to 1 so WCAG alone cannot trigger that contrast finding. It also checks clipping by an ancestor. This sample cannot establish general browser parity.

## Dashboard

| Engine | Launch to PNG, ms | Prepared navigation to PNG, ms | Repeat PNG, ms | After capture, MB |
| --- | ---: | ---: | ---: | ---: |
| Scene | 23.24 | 10.18 | 1.05 | 27.66 |
| WebKit | 249.38 | 28.19 | 8.02 | 61.40 |
| Chromium | 202.11 | 99.28 | 83.44 | 75.46 |
| Electron | 406.29 | 128.30 | 105.35 | 391.81 |

Four trials rotate launch order. Each uses a fresh process and the same 60-card HTML at 800×450 CSS px. Scene reads a pinned local file via `kit://app/`. The others use loopback HTTP. Timings include driver communication, JSON decoding and a 1600×900 PNG. System caches stay warm. Prepared runs capture a blank page first and time navigation through receipt of the next PNG. Each driver checks the decoded pixel hash against its own initial capture. Pixels differ across engines.

Repeat times pool eight additional captures per trial. Scene may reuse the last encoded PNG for the same frame and marks. A [separate C ABI test](bench/scene-receipts.json) forces eight new frame IDs by stepping manual time on the static dashboard. Median fresh raster and PNG delivery took 5.85 ms, excluding the tick. The first render after a query took 6.94 ms in that already loaded process. Fork, CSS edit, query and diff took 5.43 ms median over eight trials. The source stayed unchanged.

### Process launch and memory

The three Scene launch-to-query samples were 16.578, 15.363, 16.698 ms, median 16.58 ms. These include process creation, open and a 60-node query. One tab used 5.57 MB before drawing and five tabs used 6.98 MB. The driver submits the four additional opens together. One worker owns Scene state in each session.

Physical footprint comes from `/usr/bin/footprint`. The post-capture sample waits 250 ms and includes child processes plus newly observed WebKit helpers. Other WebKit clients can affect attribution. Standalone Dormer registers `WebKitDebugAcceleratedDrawingEnabled=false`, an undocumented preference that WebKit may ignore. Use `DORMER_SYSTEM_DRAWING=1` to test system defaults.

The five-page loopback barrier measured 101.46 MB in WebKit and 160.46 MB in Chromium. The separate launch, inspect, trusted click and capture workflow took 263.62 ms and 196.05 ms respectively. Scene input is synthetic and excluded from the trusted click comparison.

## Media

The [Scene check](bench/scene.py) changes the dashboard on every tick and hands each IOSurface to a CVPixelBuffer without a host pixel copy. VideoToolbox may convert colors internally. FFprobe verifies eight decoded frames per silent clip at 1600×900 and 30 fps. FFmpeg compares each decoded frame to its matching PNG in YUV 4:2:0. Every frame must reach 0.95 SSIM.

| Hardware codec | Mean SSIM | Lowest frame SSIM |
| --- | ---: | ---: |
| h264 | 0.992505 | 0.989872 |
| hevc | 0.990609 | 0.988488 |

The file workflow uses a separate 12-second, 1280×720 H.264 fixture. Three trials alternate order. Timing includes process launch and file output. The primary timer waits for stdout EOF. The JSON retains separate polling samples for historical comparisons.

| File operation | Dormer, ms | FFmpeg, ms |
| --- | ---: | ---: |
| One frame | 93.39 | 60.68 |
| 12-frame sheet | 167.09 | 548.21 |
| H.264 | 919.58 | 980.35 |
| HEVC | 666.14 | 707.89 |

The frame seek is at 6.5 s. Dormer labels sheet tiles with timestamps. FFmpeg leaves the strip blank. Hardware transcodes target 6 Mb/s and must produce 360 frames at 30 fps. Both encoders prioritize speed over quality: Dormer by default, FFmpeg through `-prio_speed 1`. The raw measurements include SSIM with matching BT.709 matrices and as tagged, plus host memory sampled separately during encoding.

## Metal build

The optional `GPU=1` package is a separate 17,410,230 byte ZIP with its own [receipt](bench/metal-receipts.json), measured on the packaged library. All 110 boxes stayed within 0.7969 CSS px of WebKit and Chromium. The first render took 40.82 ms, including GPU setup, and fresh frames took 6.18 ms median. On this dashboard the default Core Graphics renderer is faster at both.

Vello reserves large buffers. One 1600×900 surface raised the process footprint to 402 MB. It reached 541 MB with 24 unclaimed surfaces, stayed there through 64 and fell to 23 MB after the tab closed.

## Lightpanda

[This check](bench/semantic.py) times process launch to all 60 dashboard labels, over ten alternating trials. Scene took 16.23 ms median and Lightpanda 1.0.10 took 21.19 ms. The paths differ: Scene reads a local file through `kit://app/`, and Lightpanda fetches the page over loopback HTTP. Lightpanda is a headless browser for remote pages, which Scene cannot load. This fixture says nothing about general browsing speed.

## Other checks

The [evidence file](bench/phase1-evidence.json) records 117 Rust tests with Metal selected, 18 of 18 selected Web Platform Tests on each renderer, React 19.3 with Hexi's ComposerSurface at two widths, and zero leaks reported in the tested lifecycles. The 90 Linux ARM64 tests passed on an earlier revision, before the final audit fixes, and have not been repeated. The full Hexi app reaches only its offline retry screen. Authenticated Hexi, untrusted web content and x86 were not validated.
