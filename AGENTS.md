# Working on Dormer

## Find the right API

- For a consumer, start with the [SDK quickstart and result fields](sdk/README.md). Use Swift for an AppKit child view, a `dormer session` process for terminal apps and `dormer mcp` for an agent. The [embedding guide](INTEGRATION.md) covers the C buffer contract and host responsibilities.
- For the exact accepted arguments, run `make` then `build/dormer list`. The packaged `tools.json` and MCP `tools/list` use that same catalog. Cross-field rules live in `web/page.blood`, `scene/tools.blood` and `media/tools.blood`.
- For a quick offline check, pipe these lines to one process. Expect a status object, `{"value":42}` and a close acknowledgement.

```sh
build/dormer session <<'JSONL'
{"name":"preview_open","arguments":{"url":"about:blank"}}
{"name":"preview_evaluate","arguments":{"expression":"6*7"}}
{"name":"preview_close"}
JSONL
```

## Trace a request

| Concern | Start here |
| --- | --- |
| Names, required fields and descriptions | `web/tools.blood`, `scene/tools.blood`, `media/tools.blood` |
| Property schemas, types, duplicate and unknown keys | `contract/tool.blood` |
| CLI, JSON lines, MCP, exported C symbols | `cli/main.blood`, `runtime/mcp.blood`, `cabi/abi.blood` |
| Catalog and dispatch | `registry/registry.blood` → `runtime/kit.blood` → `runtime/native/host.m` |
| Request IDs, completions and queues | `runtime/mcp.blood`, `runtime/native/stream.m` |
| Window policy, input and perception | `runtime/native/windows.m`, `input.m`, `perception.m` |
| Navigation policy, cookies, uploads and downloads | `runtime/native/network.m`, `files.m` |
| Navigation, native views and DOM automation | `runtime/native/web.m`, `web/page.blood` |
| Scene thread, bounded C buffers and replay | `runtime/native/scene_bridge.m`, `engine/crates/scene-ffi`, `scene-runtime` |
| Committed frames, CSS and QuickJS | `engine/crates/scene-ir`, `scene-layout`, `scene-js` |
| Lazy painting, Metal and IOSurface ownership | `engine/crates/scene-gpu`, `runtime/native/media.m` |
| Rooted assets and range requests | `runtime/native/scheme.m` |
| Screenshot encoding and media | `runtime/native/snapshot.m`, `runtime/native/media.m` |
| Consumer bindings and distribution | `sdk/Sources`, `sdk/python`, `sdk/node`, `examples`, `sdk/package.py` |

`workspace.blood` lists the packages. `runtime/package.blood` owns native sources, frameworks and libraries. The CLI and C ABI both call `kit.call`. Keep host-specific policy and credentials in the consuming application.

## Change a tool

1. Add its declaration to the owning `tools.blood`. Use the `preview_` prefix for web tools. Check every new argument against the shared property schema and validation. Register every new argument name in `kind_for` in `contract/tool.blood`. Unregistered names are rejected.
2. Implement the operation in the native dispatcher or page script. Keep JSON fields consistent across transports. Return the existing failure and PNG shapes. Put any tab-independent web operation before the missing-tab check. Complete a native reply exactly once on the main thread. Keep host policy in the caller.
3. Update the [SDK result table](sdk/README.md#tool-results). Add a focused Blood test for validation changes and exercise the operation through `tests/integration.py`. Its MCP coverage check requires a successful call to every listed tool. Keep `tests/sdk.py` aligned with consumer changes.
4. Run `make verify`. The package step derives the C header, catalog and TypeScript inputs from the release build. Edit sources rather than generated files. Keep `.blood/`, `build/`, `dist/`, personal paths and local fixtures out of Git.

## Add a capability

Give the domain a Blood package with `tools()` and `validate()`. List it in `workspace.blood`, `registry/package.blood` and the isolated SDK build in `sdk/package.py`. Register entries and validation in `registry/registry.blood`. Use a dedicated native source in `runtime/package.blood` and route it in `Invoke` in `runtime/native/host.m`. Choose a queue key in `stream.m` if the domain needs concurrency within a session. The default groups work by domain. Avoid adding domain-specific branches to the CLI or MCP parser.

## Preserve runtime behavior

- Serialize direct calls on the idle macOS main thread. If a buffer is short, drain the response with `dormer_read` before issuing another command. Retrying a write or click can repeat its effects.
- Retain a tab while its borrowed view is attached. Close it deterministically. Keep local IPC restricted to the trusted local main frame, and test origin locks, range bounds and symlinks when changing navigation or assets.
- Use one trusted client per stdio process. Send diagnostics to stderr. Keep per-request JSON on a single line. Keep legacy responses in order. Match v2 and MCP completions by ID. Use fixture directories and loopback URLs in tests. `tests/browser_v2.py` covers input trust, invisibility, file scopes, handoff and parallel load barriers.
- Blood 0.0.19 requires `allow_ffi: true` on dependencies reaching native code. For the static Swift package the packager transfers final link flags to a Clang module in an isolated workspace copy. Check both static and dynamic consumers after link changes.

## Reproduce results

Use an Apple Silicon Mac with a logged-in GUI session. See [build prerequisites](README.md#build-from-source). `make check` runs Blood check and lint. `make test` builds adapters, runs the Rust workspace tests and uncached Blood release tests, then exercises the real runtime. `make package` extracts the ZIP to a new directory and runs client checks. `make verify` runs both paths.

Run `make phase1` to verify, package and benchmark the same build. `make bench` alone replaces `bench/receipts.json` and `bench/scene-receipts.json`. Update [BENCHMARKS.md](BENCHMARKS.md) from the same run. Keep fresh launch, blank-tab setup, prepared navigation and repeat capture separate. Report pixel checks, memory and codec quality alongside latency changes.
