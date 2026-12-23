# M4 Pro receipts

The [machine-readable run](bench/receipts.json) records the per-process counters, raw timings, executable SHA-256 values, versions and generated fixture identity. Run `make bench` in a logged-in Apple Silicon desktop session. The runner uses Python 3.9+, `/usr/bin/footprint`, `ffmpeg`, `ffprobe`, a local Chromium headless shell and Electron. Set `CHROME` and `ELECTRON` to executable paths or use the Playwright and Electron caches under `~/Library/Caches`. The Electron cache fallback extracts a local arm64 zip into `build/bench`. The command regenerates the receipt file.

The reference run used macOS 27.2.1 (26B131), SDK 27.2, Python 3.9.6, Blood 0.0.19, Chrome for Testing 159.0.8154.6, Electron 44.4.0 and FFmpeg 9.0.2. Values below are medians. MB denotes decimal megabytes.

## Browser load and PNG capture

| Engine | Physical footprint, MB | Launch to first PNG, ms | Warm PNG, ms | Executable, bytes | Distribution, bytes |
| --- | ---: | ---: | ---: | ---: | ---: |
| Native kit | 62.786 | 240.076 | 7.287 | 452,000 | 452,000 |
| Chromium headless shell | 87.611 | 182.048 | 82.862 | 179,825,568 | 216,095,742 |
| Electron | 389.274 | 376.890 | 96.642 | 33,968 | 301,030,568 |

Chromium returned the first PNG 58.028 ms sooner. Warm PNG capture was 11.37× faster with the kit. The kit's three cold samples were 401.918, 223.571 and 240.076 ms. The median includes the slow first launch.

The standalone session registers `WebKitDebugAcceleratedDrawingEnabled=false` for the lifetime of the process. WebKit can ignore this undocumented preference. `BNK_SYSTEM_DRAWING=1 make bench` measures the system drawing path used by default in embedded hosts. This run used the standalone default. Startup includes WebKit process launch, networking and first rendering. During profiling the GPU process initialized audio services even for the silent dashboard.

The [runner](bench/run.py) rotates launch order over three trials, loads the same static page from loopback in fresh processes and profiles, and requests 800×450 logical viewports. Each returned PNG measured 1600×900. Cold time runs from driver construction to receiving the first base64 PNG. OS caches remain warm. Drivers use the kit's line protocol, Chromium's CDP pipe and an [Electron main process](bench/electron.cjs). Warm time pools eight more captures per process, including transport and JSON decoding. Engine rendering, PNG compression and driver overhead differ. The runner checks dimensions, minimum payload size and equality of decoded RGBA hashes for the first and last PNG in each trial. Pixels can differ across engines. Native PNGs were 394,629 bytes versus 301,124 for Chromium and 463,667 for Electron.

After the warm captures and 250 ms of settling, `/usr/bin/footprint --noCategories -f bytes -p PID` supplies `phys_footprint` in bytes. Each trial sums the live host and descendants plus newly observed WebKit XPC processes for the native run. Each native sample included WebContent, GPU and Networking. Launching unrelated WebKit clients during sampling may affect attribution. Sequential process readings approximate group memory at one instant. System caches and shared services outside those groups are excluded. Sizes are logical file bytes. Bundle totals exclude symlinks and OS frameworks. The native CLI runs alone. Its separate embedding library measured 433,289 bytes.

### Prepared navigation

A second set of fresh processes and profiles measures a harness that can start before receiving the URL. Each engine opens `about:blank` and captures one blank PNG. Electron paints the hidden blank surface white and waits two animation frames during setup. Only then does the driver send the dashboard URL, wait for navigation and request a PNG. Each decoded dashboard must match that engine's cold result. The total includes both phases. Each column reports its own median over three runs.

| Engine | Setup through blank PNG, ms | Dashboard URL to PNG, ms | Total, ms |
| --- | ---: | ---: | ---: |
| Native kit | 190.551 | 27.054 | 217.605 |
| Chromium headless shell | 132.936 | 93.939 | 226.875 |
| Electron | 261.754 | 117.975 | 380.100 |

## Parallel tabs and agent workflow

| Engine | Five tabs, MB | Launch through click and PNG, ms |
| --- | ---: | ---: |
| Native kit | 103.864 | 255.196 |
| Chromium headless shell | 160.558 | 186.563 |

The five-tab run creates five independent dashboard views in one process. The kit uses five ephemeral stores. Chromium uses five targets in one fresh profile. The loopback server waits until all five GET requests have arrived before releasing any page. After checking all five titles and waiting 250 ms, the driver sums physical footprints using the same process selection as the single-tab run. This load-only sample includes eight processes per engine in each trial. The one-tab sample above includes screenshot work.

The workflow starts a fresh process, opens a dashboard with a Run button, inspects the DOM, finds the button, issues a native pointer click, verifies that a trusted click changed the label to Done and receives a base64 PNG. The kit uses a display-backed transparent tab, `preview_snapshot` and a returned locator. Chromium uses CDP, a page script returning DOM, visible text and button rectangles, and `Input.dispatchMouseEvent`. The kit also returns accessibility and diagnostic data. The timings include driver overhead. Model inference and remote services are outside the measurement. The driver validates PNG dimensions and records decoded pixel hashes after timing. Each engine produced the same workflow pixels across its three trials. The `agents` records contain per-trial samples.

## Media

| Workload | Kit, ms | FFmpeg, ms | Kit frames/s | FFmpeg frames/s | FFmpeg time / kit time |
| --- | ---: | ---: | ---: | ---: | ---: |
| One frame | 80.468 | 54.266 | 12.427 | 18.428 | 0.67× |
| 12-frame sheet | 160.278 | 846.760 | 74.870 | 14.172 | 5.28× |
| H.264 | 905.980 | 976.267 | 397.360 | 368.752 | 1.08× |
| HEVC | 691.362 | 1120.567 | 520.711 | 321.266 | 1.62× |

Only the sheet exceeded the 3× media speed target. FFmpeg extracted a single frame faster. Median physical footprint sampled 200 ms into separate H.264 runs was 10.372 MB for the kit and 55.788 MB for FFmpeg. HEVC measured 11.191 MB and 58.000 MB. These host-process samples exclude external codec services. The FFmpeg executable was 426,512 bytes, excluding linked libraries.

Each media time includes spawning a fresh CLI and completing a file write. Three trials alternate execution order. The fixture is a 12-second silent `testsrc2` H.264 clip at 1280×720, 30 fps. Single-frame jobs seek to 6.5 s and write a full-size PNG. Sheets use frames 15, 45, …, 345 with 320×180 tiles and a 22-pixel label strip, producing 1280×606 PNGs. The kit labels timestamps. FFmpeg leaves the strip blank and uses a sequential select/scale/tile filter. The timings describe these particular algorithms and seek distances. Transcodes use a 6 Mb/s target, 360 output frames and hardware-only H.264 or HEVC encoding. The runner checks codec and frame count. Bitstreams, quality settings and output sizes can differ.

The primary timer (`ms`) waits for stdout EOF through a pipe and process exit. A timed wait with stdout redirected to `/dev/null` polls process exit in Python 3.9 and can add up to 50 ms. The runner repeats each job with this original timer (`polling_ms`) for comparison. Throughput uses the primary timer. Decoding, quality checks and footprint sampling run outside both timers.

### Transcode fidelity

The default `preferSpeed:true` requests VideoToolbox's speed preference. Pass `preferSpeed:false` to return to the system quality setting. The runner decodes every timed transcode and checks 360 frames at 30 fps over 12 seconds. It records structural similarity (SSIM, higher is better) against the source using FFmpeg. The source and FFmpeg outputs have unspecified color matrices. AVFoundation tags the HD output BT.709. The runner reports the decoder's interpretation of those tags and a comparison with BT.709 assigned to both streams. Both use a 1/30 time base.

| Encoder | Matched matrix SSIM | As-tagged SSIM |
| --- | ---: | ---: |
| Kit H.264 | 0.998518 | 0.974448 |
| FFmpeg H.264 | 0.998706 | 0.998706 |
| Kit HEVC | 0.998038 | 0.974185 |
| FFmpeg HEVC | 0.998886 | 0.998886 |
