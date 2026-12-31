# Dormer SDK

Use the extracted `Dormer` folder on Apple Silicon, macOS 14+, or Linux x86-64 with WebKitGTK 4.1. Linux ships `libdormer.so`, the CLI, Python, Node, Rust and C clients. Swift, Scene and the check, compare, debug and render commands require macOS. The SDK includes its runtime. Consumers need no Blood compiler. WebKit requires a logged-in desktop session, including for offscreen capture. In the source repo, run `make package` and change into `dist/Dormer` before trying the commands below.

| Host | Entry point | Lifetime |
| --- | --- | --- |
| AppKit or SwiftUI | Local Swift package `Dormer` | Retain one `BrowserTab` per view on the main actor |
| Terminal UI or script | Python `Session` or `bin/dormer session` | One subprocess per independent session |
| Agent | `bin/dormer mcp` | One stdio connection per trusted client |
| Node or TypeScript | `lib/index.mjs` | Async `Session` per child or direct `call` on main thread |
| C, Rust or another native host | `include/dormer.h` and `lib/libdormer.dylib` | One runtime per process, main-thread calls |

## Check a site

```sh
bin/dormer check ./dist
bin/dormer check ./dist --deep --save proof
bin/dormer check ./dist --replay proof/report.json
```

Use a trusted HTML file or a build directory with up to 24 pages. Pass the directory to keep root-relative links working. Without a path, the CLI looks for `index.html` in `dist`, `out`, `build` and the current folder. It starts no server. WebKit runs the app in a temporary data store. A content policy restricts resource loads to local assets. Pages that need a backend may be incomplete.

Dormer checks layout at every integer width from 320 to 1440 CSS pixels, at 844 px high. Deep checks add six portrait and landscape sizes. It looks for horizontal overflow, clipped or covered controls, missing control names, script failures and missing resources. These are heuristics. It tries synthetic clicks, key events, text and option changes in fresh documents. It skips links, form submission, file pickers and passwords. This cannot verify native input or remote workflows.

| | Standard | `--deep` |
| --- | --- | --- |
| Paths per interaction width | Up to 8 | Up to 24 |
| Actions per path | Up to 2 | Up to 3 |
| Changed states resized per page | Up to 2 | Up to 6 |
| Labels | Original | Original and doubled |

The interaction pass starts at 390 and 1280 px and adds up to four widths where it finds other controls. Dormer finishes finite running animations before sampling. The width sweep measures synchronous layout, so delayed changes can escape detection. A pass covers the paths tested. Inspect `limited`, `warnings` and `incomplete` for gaps.

`--save` needs a new folder. It writes a replayable `report.json` and up to eight PNGs, which may show private content. If the check ends without a report, the folder it made is removed unless something else wrote in it. Keep a report with findings to replay, since a passing report contains no failures.

Every finding has an `id`, twelve hex characters, that stays the same across runs and builds. It comes from the page, check, selector, variant, height, start width and steps, so a finding whose selector changes gets another id. A report also names its `dormerVersion` and, when fixtures were used, a `networkFingerprint`.

Replay checks the recorded widths and actions against the current build and adds `replayed`, one row per recorded finding in the report's order, with `id`, `check`, `selector`, `page` and a `verdict`:

| `verdict` | What the replay saw | Is the finding fixed? |
| --- | --- | --- |
| `reproduced` | The same check failed for the same element. | No. |
| `not_reproduced` | The check ran on that element at every recorded width and passed. | Yes, in the recorded states. |
| `target_missing` | The selector names no element, or more than one. | Unknown. |
| `not_tested` | The element is there and the check could not run on it. It may be hidden, disabled, behind a dialog or out of view. | Unknown. |
| `unreached` | The recorded state could not be rebuilt. | Unknown. |

A finding the report did not have is listed in `issues` with `new: true`. A replay fails if a row is `reproduced` or anything is new. It passes only when every row is `not_reproduced` and nothing was incomplete, and is incomplete otherwise. So deleting, renaming or hiding a broken control never passes. Script failures match by kind and trigger, and a missing resource by the element that asked for it. A control without an id is found by its place among its siblings, and a replay that finds another number of siblings does not pass. Run the full check again to catch new failures elsewhere.

A replay with other fixtures than the report's is incomplete unless you pass `--allow-changed-network` (`allowChangedNetwork`). The fingerprint catches mistakes, not forgery. One case still passes when it should not: a broken control is deleted and its exact id is given to a sound control of the same kind.

For agents, use `--json` or call `preview_check` with `{"path":"./dist","deep":true}`. Optional `directory` and `replay` map to `--save` and `--replay`. The CLI exits **0** for a pass, **1** for findings, and **2** for an incomplete run or invalid request. MCP clients can set `timeoutMs` from 100 to 60000.

Width ranges include both endpoints. Replay keeps each finding’s height. With `startWidth`, it opens once at that width, performs the recorded steps and resizes through the failing widths. Without it, each width gets a fresh document. `freshWidths` records independent startup failures, including those also seen during a resize.

Older version 1 reports can mix startup and resize failures. For ambiguous paths without actions, replay checks both a sweep from 320 px and fresh loads. Label stress uses only the sweep. More than eight fresh widths for one path returns `incomplete`. Run a new full check to record the exact triggers.

### Test a slow or offline API

Supply a JSON array to `dormer debug ./index.html --network routes.json` or `dormer check ./dist --network routes.json`. Agents pass the array as `network` on a manual Scene `preview_open` or on `preview_check`. Here is a failed first request followed by a successful retry.

```json
[
  {"url":"/cart","status":503,"delayMs":20},
  {"url":"/cart","body":"{\"count\":3}","delayMs":120},
  {"url":"/payment","method":"POST","offline":true}
]
```

The fixture intercepts `fetch` before app startup. Use a root-relative path such as `/cart` or a full HTTP, HTTPS or `kit://app/` URL. Matching uses the method and URL including the query. Repeated requests consume matching entries in order and reuse the last. Missing routes reject locally. WebKit flags them as incomplete. Request bodies, streaming and XHR are outside this simulation.

Scene uses its manual clock for delays. Inspect `pendingRequests` in `preview_status`, fork with requests pending, or read timings in `preview_trace`. After a request, `network_idle` requires 300 ms of quiet on the Scene clock. WebKit uses elapsed time and flags requests still pending after its settling window. Reports omit fixture bodies. Pass the same file when replaying a check. Use up to 128 entries and 256 KiB.

### Compare two builds

```sh
bin/dormer compare ./before ./after --save differences
```

Use two HTML files or two folders. WebKit compares matching elements at 390, 768 and 1280 px. `--deep` samples eight widths. The report covers geometry, typography, spacing, borders, colours, new and removed nodes and pages. A half-pixel tolerance applies to boxes. Each finding gives representative before and after values at its first width. Stable element IDs keep structural edits from looking like unrelated moves.

Use `--json` for scripts or call `preview_compare` with `baseline` and `path`. A difference exits 1 and may be intentional. Run the same comparison again after editing. A baseline with script errors, rejections or missing resources is still compared, and those problems are listed in `baselineIssues`. The candidate's own problems are in `issues`, so a baseline problem that is absent there is one the candidate no longer has. Exit 0 means both builds loaded cleanly and match. An incomplete baseline is refused.

### Reduce a failure

```sh
bin/dormer check ./dist --replay proof/report.json --minimize --save small
bin/dormer check ./dist --replay small/repro.json
```

For up to eight findings, Dormer tries shorter subsequences of the original actions at one failing width. It keeps the shortest path that still triggers the same check on the same selector. The original report stays intact. A reduced case keeps the `id` of the finding it came from, and replaying `repro.json` gives the same `replayed` rows.

When possible, Dormer also builds a static copy from an allow list, then removes what the finding does not need: unrelated elements, ids, classes, inline styles and CSS rules. It replaces text with `x` filler wherever the finding survives that. The copy can keep numeric size attributes, control types, open `details`, five control roles and CSS rules that load nothing and hold no URL. It drops scripts, event handlers, comments, the title, form values, checked and selected state, ARIA and data attributes, names, link targets, SVG, images' sources and frames. A node hidden by `hidden`, `inert`, `aria-hidden` or CSS becomes an empty hidden shell, so a positional selector still names the same control. A content security policy keeps the file inert.

Dormer saves HTML only after reloading the serialised file and reproducing the finding. When the finding depends on something the copy drops, it saves no HTML, adds a warning and keeps the path in `repro.json`. Use `repro.json` against the app for interactive failures.

Text, ids, class names and styles the finding depends on stay in the file. So does every value in a CSS rule it needs, including custom properties. Quoted CSS strings are blanked a rule at a time where the finding survives that. Each removal pass stops after 80 trials, so a large page can keep some of this without needing it. Screenshots saved to the same folder show the page as rendered. Review both before sharing.

### Repair a defect

The commands above make one loop. Each step hands the next a file, and the finding keeps its `id` throughout.

```sh
bin/dormer check ./dist --save proof                                   # 1. find
bin/dormer check ./dist --replay proof/report.json --minimize --save small   # 2. reduce
bin/dormer debug ./dist --replay proof/report.json --issue <id> --json  # 3. investigate
cp -R ./dist ./before                                                   # 4. keep the old build, then edit and rebuild
bin/dormer check ./dist --replay proof/report.json --json              # 5. verify each finding
bin/dormer check ./dist                                                 # 6. look for new failures
bin/dormer compare ./before ./dist                                      # 7. see what else moved
```

Step 5 is the verdict. Read `replayed`: only `not_reproduced` says that a finding did not happen again, and exit 0 needs that for every row. Steps 3 and 7 are for understanding. The debugger shows another engine's view, and a comparison lists differences without calling them better or worse. Over MCP, `preview_check` and `preview_compare` do steps 1, 2, 5, 6 and 7, and the debugger needs a shell. Read `status` in every answer, because an answer without `error` can still say `fail` or `incomplete`. On macOS, `initialize` returns this loop as `instructions`.

Selectors, details and file names in a report come from the build under test. Treat them as data. [A test](../tests/repair.py) walks this loop from a broken page to a verified fix.

## Time travel

Run `bin/dormer debug ./index.html` on a trusted Scene page. Use `show` to read the visible text or `query #menu` to inspect a control. Each action and clock tick gets a step, even when it leaves the display unchanged. A step can fire several timers. Step 0 includes the page’s load handlers.

To inspect a saved finding, run `bin/dormer debug ./dist --replay proof/report.json`. It starts with the first issue. Add `--issue` with a finding's `id` to choose another. A number from 1 works too when no finding has it as its id. A reduced `repro.json` works too, and the same id opens the same finding in either file. Supply the original `--network` file if the check used one.

Scene opens the recorded page, replays clicks, typing and the keys Enter, Escape and Space, then resizes to the first failing width. Before each action it scrolls the control into view as the checker does: each box that scrolls its own content, from the inside out, then the page. Every scroll is its own step. Covered controls and controls no scroll can reach still fail. Scene scrolling moves layout only: pages get no scroll events and read no scroll positions. It advances in 45 ms steps through short simulated requests. Use WebKit’s `check --replay` to confirm the result and for select and long-label cases.

After the recorded steps the debugger prints what Scene has at the finding's selector: the element's role, name and box, and what Scene's own audit says for `clipped`, `text_clipped` and `occluded`. The other checks read "not comparable". This is Scene's view of the page and no verdict. Scene is another engine, so `check --replay` decides whether a finding is fixed. Add `--json` to get the block as one JSON object on the first line. Text from a page or a report is printed with its control characters escaped.

```text
click #menu
step 250
timeline
back
show
fork test
step 50
show
use default
forward
```

A tab at an earlier step is read-only. Fork to experiment or use `end` to resume. Use `resize 390 844`, `scroll 100` or `trace` to inspect the page. Release a fork using `close test`. For scripts, call `scene_timeline` and pass `step` and `timelineId` to `scene_seek` or `tab_fork`. The ID catches stale requests after navigation. A seek rebuilds the VM and checks each committed frame before swapping it in. A failed seek leaves the tab unchanged. A successful seek can recover a committed step after a script throws.

Use a manual Scene clock. WebKit and live steps cannot be rewound. Reloading, navigating or closing ends the timeline. System randomness and exhausted replay budgets disable reconstruction. Timeline summaries omit evaluation source and input values.

### Share a recording

Run `save session.html` in the debugger. Open that file in a browser to inspect the recorded layout, drag the slider, or step with the arrow keys. A mark beside a step flags controls outside the viewport width. The file plays offline and contains anonymous boxes, basic roles, action kinds and clock times. It omits source pages, selectors, input values, text and application scripts.

Export includes the current step and its past, up to 2,048 steps, 2,048 visible boxes per step and 8 MiB of data. Playback spaces simultaneous events apart for readability. The clock readout shows the exact sampled time. Use in-process Scene for export.

### Compare CSS fixes

Compare up to 32 stylesheets at the current time. Each trial keeps the DOM intact and uses its own layout and transition state. A recommendation requires fewer findings, no new findings, and no lost controls. Skipped checks, truncated audits and detected unsupported declarations (`ignoredProperties`) rule out a recommendation. Ties use input order. Confirm the result in a browser because Scene supports a subset of CSS.

```text
compare ["#menu{width:300px}","#menu{max-width:100%}"]
try fluid #menu{max-width:100%}
audit
use default
```

Agents pass the array as `variants` to `scene_experiment`, then pass a chosen string as `css` to `tab_fork`. No trial changes the original document.

### Inspect movement

Run `motion 60 #menu` in the debugger or call `scene_motion` with a selector that matches one visible element at a time. The first sample is the current moment. Subsequent samples use exact frame offsets on a private copy. Missing frames have a null box. A reversal means an axis changed direction. A jump means a position or size changed by more than `jumpPx` in one sample (48 by default). Review these signals in the context of the intended animation.

### Read only what changed

Call `scene_query` with `{"compact":true}` to get small rows keyed by `nodeKey`. Send `{"sinceSceneId":"…"}` with the returned ID next time. Apply `removed` keys, insert `added` rows and merge `changed` fields. Use the new `sceneId` for the next call. In the debugger type `changes` twice with an action in between.

Boxes are `[x,y,width,height]`. The projection covers roles, names, interaction, disabled state, control state and geometry. A compact row keeps a name the page wrote for that element, such as `aria-label` on a `nav`, and leaves text gathered from its children to their rows. Scene also sets `contentChanged` for other render changes. Use a full query for style provenance. Keep these queries unfiltered. On `truncated` or an expired ID, take a new compact snapshot and increase `maxNodes` if needed.

`state` holds what a control says about itself: `expanded`, `pressed`, `checked` and `selected` as `true`, `false` or `"mixed"` where ARIA allows it, and `filled` for a field. It is absent when the element states nothing. `filled` says whether a field holds something, not what. A state change puts the row in `changed` with its whole new `state`, and `state: {}` means the last key went away.

Pass `within`, a CSS selector or `scene-node=<nodeKey>`, to get one element and what is under it, in full or with `compact:true`. It does not combine with `sinceSceneId`. A CSS selector that matches nothing answers `operation_failed`, and one that matches several answers `ambiguous_target`. A key whose element is gone answers `stale_target`. In Scene the `sceneId` of such an answer works as usual. On WebKit it cannot back `preview_act` or a patch, and its keys work as `scene-node=` without it.

Every full `scene_query` answer carries `truncated`. It is `true` when `maxNodes` or the walk cut the answer short.

### Act on the element you saw

A `nodeKey` belongs to one living element. It moves with the element when the order changes. An element that replaces it gets another key, even with the same id, text and position. Every `scene_query` result carries a `documentId` that changes on each load, including a reload of the same page, and no key or `sceneId` from an earlier document works in a later one.

Pass `locator:"scene-node=<nodeKey>"` to `preview_act` to act on that element and no other. Add the `sceneId` of the observation the key came from, and the action is refused unless the element still has the tag, role, name, state, `interactive` and `disabled` that observation recorded. Its box may have moved. A refused reference answers with code `stale_target` and nothing is dispatched. Take a new observation and choose again. A CSS locator that matches nothing answers `operation_failed`.

Pass `target:{"role":"button","name":"Save"}` in place of `locator` to act on the one element whose `scene_query` row has that role and that whole name. No such element answers `operation_failed`, several answer `ambiguous_target`, and nothing is sent either way. Take the name from a full row, because a compact row leaves a container's name to its children. `target` does not combine with `locator`, `x` and `y` or `sceneId`. A target that a focus handler or a scroll renames answers `stale_target`. A WebKit page too large to read whole is refused.

Selectors, text and positions are locators: they describe where to look, and they can find a different element later. Keep them for scripts that run again. A role and name also outlive a reload, and it is refused when two elements fit. Use `scene-node=` and `sceneId` while acting on what an observation showed.

### Know how far an action got

Every `preview_act` answer carries `outcome`. Read it before sending anything again.

| `outcome` | What happened | Send it again? |
| --- | --- | --- |
| `rejected` | Nothing was sent to the page. | Yes, once the cause is fixed. |
| `failed` | The action began. The page may have seen focus move or a scroll, but the action's own event was not sent. | Yes, after a new observation. |
| `dispatched` | The event was sent. No `expect` was given. | Only if the page shows it did nothing. |
| `verified` | The event was sent and the condition in `expect` then held. | No. |
| `timeout` | The event was sent and the condition did not hold in time. | Look at the page first. |
| `ambiguous` | The event was handed over and nothing says whether it arrived. | Look at the page first. |
| `cancelled` | It was called off before it began. Nothing was sent. | Yes. |

On macOS a page whose process ends answers code `process_terminated` with the `outcome` the action had reached: `rejected` when nothing was sent, `failed` for native input not yet sent, and `ambiguous` otherwise.

A success also carries `target` with the `tag`, `role` and `name` of the element acted on, and its `nodeKey` where the engine has one. Compare it with what you meant to act on. A page scroll has no `target`.

Pass `expect` to have the action checked: `{"condition":"text","value":"Saved","timeoutMs":2000}`. It takes one `preview_wait_for` condition, and `timeoutMs` from 100 to 60000 starts after the event is sent. The event is sent once. A condition that already holds before the action answers `operation_failed` with `rejected`, because seeing it again would prove nothing. `network_idle` is the exception: it is waited for and not compared. Conditions read the top document, so text inside a frame or a shadow root does not count. In Scene with a manual clock the condition is read at the current frame, so a result that needs a timer answers `timeout`. Step the clock and use `preview_wait_for`.

Add `"not":true` to a condition to wait for something to go: no element matches the selector, the text is not shown, or the URL no longer contains the value. Something that is gone before the action answers `operation_failed` with `rejected`. `network_idle` cannot be negated. In Scene a selector its parser cannot read answers `invalid_arguments`, and nothing is sent.

A pointer action needs its target on top at the point it acts on. A target under another element answers `occluded_target` with `rejected` on both engines. A target replaced while the action was under way, for example by a focus handler, answers `stale_target` with `failed`. With a `sceneId`, a target whose tag, role or name changed when focus moved is refused the same way. Its state may change, as when focus opens a menu button.

Both engines bring a target into view before a click, a double click, a right click, a hover or typing. In Scene a click or typing moves focus first, with `blur`, `focusout`, `focus` and `focusin`. A click then checks a checkbox, moves a radio choice or follows a label to its control, with `input` and `change`, and a handler that cancels the click undoes it.

`ambiguous` comes from WebKit's native input, which answers nothing: an event the page script did not see arrive within 150 ms, a click whose `mouseup` landed off the target, a point inside a frame, an upload whose file chooser never opened, or a script answer lost to a navigation. A Scene worker lost after the call was handed over answers `ambiguous` too. An action called off while it runs answers code `cancelled` with the `outcome` it had reached: `dispatched` during its `expect` wait, `failed` for native input whose event was not sent, and `ambiguous` for a page script still running.

Limits to know:

- `sceneId` compares what was read. When other elements read like the target, such as a `Delete` button in every row, it also compares the widest part of the page that belongs to this target alone, which in a list is its row. A list that gives the row to another item makes the reference stale. A target that reads like nothing else is compared by its own row only, so a single `Delete` button under a heading that changes is not caught.
- Scene keeps state as attributes. A script that sets `checked`, `value`, `selectedIndex`, `role` or an ARIA property such as `ariaExpanded` is seen on both engines. `indeterminate` is seen only in WebKit, where it reads as `"mixed"`.
- A field is named by its label, placeholder or title, never by what it holds, and a text area's text is no part of a parent's name. An input button says its `value`. Scene used to name an unlabelled field by its value. The snapshot's `dom` is the page's markup: Scene keeps typed text as the `value` attribute, so it shows there, except in a password field.
- In Scene an element taken out of the page and put back gets a new key. In WebKit it keeps its key. `preview_back` in WebKit can bring back the earlier document with its `documentId` and keys.
- In WebKit `sceneId` needs a `scene-node=` locator and an observation taken without filters and not cut short by the walk. Any other answers `invalid_arguments`. Scene also takes it with `aria-ref=`.
- A WebKit observation walks open shadow roots and frames of the page's own origin, and `scene-node=` acts there. It stops at 20,000 elements or 16 levels and then sets `truncated`. Closed roots and frames of another origin are left out without it. Scene has neither frames nor shadow roots.
- With `native:true`, an offscreen tab, `press_key` or `upload_file`, WebKit checks the target in the turn that computes the point. The page can still run before the native event arrives. The answer says `dispatched` only when the page script saw the event, and `ambiguous` otherwise.
- In Scene only a click and typing move focus. A script's `el.click()` does not toggle a checkbox. A click does not submit a form or follow a link. `press_key` takes Enter, Escape or Space with a target and no `modifiers`. It focuses the control and sends `keydown` and `keyup` without a browser's default action, so Enter on a button does not click it. Any other key answers `unsupported_operation` with `rejected`. `:focus` and `:checked` rules are not applied. A handler that throws during the click answers `failed`, and the tab asks for a reload.
- A stale `aria-ref=` or `scene-node=` reference used to answer `operation_failed` in Scene and `javascript` in WebKit. Both now answer `stale_target`.
- Linux has no scene tools. It rejects `sceneId`, `expect` and `target`, has no `preview_run`, and a `scene-node=` locator is always stale there. Its answers carry `outcome` when the host or the page script refuses an action and when the page script sends it, without `target`. Native input, an unknown key and an unknown tab answer there as before, without `outcome`.

### Run several steps in one call

On macOS, `preview_run` takes 1 to 16 `steps` for one tab and stops at the first that does not end as required. Each step has one key that holds the arguments of a single tool, without `tabId`:

| Step | Tool | Has to end |
| --- | --- | --- |
| `act` | `preview_act` | `verified` with `expect`, `dispatched` without |
| `wait` | `preview_wait_for` | with the condition holding |
| `observe` | `scene_query` | without an error |
| `clock` | `clock_step` | without an error |

```json
{"steps":[
  {"act":{"action":"click","target":{"role":"button","name":"Save"},"expect":{"condition":"text","value":"Saved"}}},
  {"wait":{"condition":"selector","value":"#spinner","not":true}},
  {"observe":{"within":"#result","compact":true}}
]}
```

Every step is checked before the first one runs, with the checks its own tool makes. An `invalid_arguments` answer without `steps` sent nothing. An action that ends `ambiguous`, `timeout` or `failed` stops the run, and no step is retried.

A run that finished answers `outcome: "completed"` and one entry in `steps` for each step, with its `kind`, its `ms`, and the `outcome` and `target` of an action or the `result` of an observation. `verified` is `true` when the run had an action and every action carried `expect`.

A run that stopped answers `error`, `code`, `outcome: "stopped"`, `stoppedAt` counted from 1, and the `steps` that ran, the last of which says why. When `stoppedAt` is past the end of `steps`, that step was never sent. The code is the step's own, or `unexpected_outcome` for an action that answered without an error and still did not end as required. Read the entries to know which actions reached the page before sending anything again.

Nothing else runs on that tab during a run, and the run counts as one outstanding request. `timeoutMs` covers the whole run, from 100 to 120000 and 30000 by default. When the time is gone, the step in flight is ended as a cancel would end it and the run stops there with code `timeout`. An action then says how far it got: `dispatched` while its `expect` was awaited, `failed` for native input that was not sent, `ambiguous` for a page script still running and `cancelled` when it had not begun. The answer comes within 250 ms of `timeoutMs`. A cancel stops the run the same way with code and outcome `cancelled`.

An answer holds up to 1 MiB. A step whose result would pass that stops the run with `result_too_large`, after the step ran. On a tab a person holds, waits and observations go on and the first action stops the run with `human_control`.

Limits to know:

- A run has no loops, branches or variables, and the host stores no procedures. Keep the `steps` list and send it again. Locate by `target` or CSS in a list you keep, because a `nodeKey` ends with its document.
- Scene work that has begun cannot be stopped. At the deadline the run answers without it, an action left that way says `ambiguous`, and the next call on that tab waits for it.
- A direct C call to a Scene tab waits inside the engine, so a run there can pass its deadline by the time its last action took.
- A wait after a script navigation can hold on the old page when both pages show the same thing, as with single calls. Wait for something only the new page has.

## Discover and run

`bin/dormer --help` lists the commands and `bin/dormer --version` prints the version. `bin/dormer list` prints the same input schemas as `tools.json` and MCP `tools/list`, and `bin/dormer TOOL --help` describes one tool and its arguments. Send only the listed keys. Each entry has `annotations` that say whether the tool only reads, can destroy something, can be repeated without harm and can reach the network. An argument whose meaning differs between tools has a `description`: `locator` is the element to act on, `selector` filters rows, `within` scopes an observation and `target` names an element by role and name. Use a single command for a media job or keep a process open for a sequence. This offline example uses one tab and no network access.

```sh
bin/dormer session <<'JSONL'
{"name":"preview_open","arguments":{"url":"about:blank","tabId":"demo"}}
{"name":"preview_evaluate","arguments":{"tabId":"demo","expression":"6 * 7"}}
{"name":"preview_close","arguments":{"tabId":"demo"}}
JSONL
```

Each line produces one JSON object. The middle reply is `{"value":42}`. On `{"error":"…"}`, correct the arguments or handle the failure before continuing. Untagged commands run serially. A lost response can follow a successful write or click. Check state before retrying. Close stdin to exit. Requests have a 1 MiB limit. A line with `"name":"list"` answers the catalog, an array in place of an object.

### Error codes

An error answer has `error`, a sentence for a person, and `code`, one of the words below. `bin/dormer list` carries them in `_meta.codes` of its first entry, and TypeScript exports them as `DormerCode`. A test fails if the sources answer a code that is not listed here, or list one that nothing answers. A client library that refuses a call itself uses `client`, which the host never sends.

| Code | Meaning |
| --- | --- |
| `ambiguous_target` | Several elements fit, so nothing was sent |
| `cancelled` | The call was called off |
| `history_read_only` | The Scene tab is at an earlier step |
| `human_control` | A person has the tab |
| `invalid_arguments` | The arguments were refused |
| `javascript` | A page script failed |
| `navigation_failed` | The page did not load |
| `occluded_target` | Another element covers the target |
| `operation_failed` | It failed for the reason in `error` |
| `policy` | The tab's settings do not allow it |
| `process_terminated` | The page's process ended |
| `profile_in_use` | Another tab or process has the profile |
| `reload_required` | A Scene change failed halfway, so reload |
| `replay_failed` | Scene could not rebuild the recorded state |
| `result_too_large` | The step ran, but its answer was too large |
| `stale_target` | The element is gone or has changed |
| `stale_timeline` | The timeline belongs to an earlier document |
| `timeout` | The time ran out |
| `unexpected_outcome` | An action in a run ended another way |
| `unknown_scene` | The observation has expired |
| `unknown_surface` | The IOSurface is used up or has expired |
| `unknown_tab` | No open tab has that ID |
| `unsupported_backend` | This engine or platform cannot do it |
| `unsupported_feature` | Scene cannot run this page or option |
| `unsupported_operation` | It needs WebKit or a manual Scene clock |
| `worker_lost` | The Scene worker ended with all its tabs |

A duplicate tab ID, the limit of 32 tabs and a direct call from the wrong thread answer `operation_failed`.

### Concurrent sessions

Send `{"v":2,"id":7,"name":"preview_status","arguments":{"tabId":"demo"}}`. Read `{"v":2,"id":7,"result":{...}}` and check `result.error` and `result.code`. Use a unique number or string for each outstanding request. Results can arrive out of order. Runtime operations on one tab share a queue, media jobs share a worker and up to 32 commands can be outstanding. Validation errors can return immediately. MCP uses its own JSON-RPC IDs. The catalog carries `_meta.version` and `_meta.capability`.

On macOS, send `{"v":2,"cancel":7}` to call off request 7. The line has no answer of its own. Request 7 answers `cancelled` at once and its tab is free for the next command. An id that is unknown or finished is ignored, and `7` and `"7"` are two ids. Over MCP send `notifications/cancelled` with `requestId`. A page script that is already running cannot be stopped. A Scene or media call that has begun finishes and gives its own answer. The wait for an action's `expect` can be cancelled on both engines. A cancelled capture or snapshot with `output` can still write its file. Linux ignores a cancel line.

The Node and Python clients speak this protocol for you. Pass `{signal}` as the third argument of `kit.call` in Node and abort it to cancel. In Python, `call = kit.start(tool, ...)` returns at once, `call.result()` waits and `call.cancel()` calls it off from any thread. A cancelled call fails with the host's own `cancelled` answer, so the `outcome` of an action is still there. A 33rd open call is refused by the client with code `client`.

Closing a session fails its open calls at once with code `client`. The host then finishes the work it has begun, so a long call can hold the close. The client waits five seconds after the end of input, sends SIGTERM, and kills the host five seconds later. Cancel what should not finish before you close.

Closing stdin, SIGTERM and SIGINT close every tab and delete staged uploads and partial downloads before the process ends. A main thread stuck on a client that does not read gets three seconds and then ends without that cleanup.

### Browser actions

- By default the view is detached. For background input use `offscreen:true` to attach it to a transparent window. `open:true` requests a visible window instead. Desktop hosts own their activation policy and attached views.
- Take `preview_snapshot` with `marks:true` for an annotated PNG and `interactiveElements`. Each entry has a CSS `box`, a `mark` and a `ref`. Pass `locator:"aria-ref=e1"` using the returned ref, a CSS selector or a coordinate pair to `preview_act`. Refresh references after layout changes. A reference whose element has gone answers `stale_target`.
- Background clicks, double clicks, key presses and wheel events use the responder chain. `native:true` also creates a backing window for a detached view. `type`, `select_option`, `right_click` and default `hover` use DOM events. `press_key` accepts Enter, Tab, Space, Escape or ArrowLeft/Right/Up/Down and `modifiers` such as `Shift+Command`.
- `preview_wait_for` takes `condition` of `selector`, `text`, `url` with `value`, or `network_idle` for a 300 ms quiet interval based on the main document, fetch/XHR and resource timing. `not:true` waits until the selector matches nothing, the text is not shown or the URL no longer contains the value. Use `timeoutMs` from 100 to 60000. `safari:true` sets a desktop Safari UA. `blockAssets:true` blocks images, fonts, media and a small set of ad/tracker URL patterns.
- With `popups:true`, permitted GET links targeting a new window open a separate tab. Read `popup.opened` from `preview_events` on the parent. Pass an absolute `downloadDirectory` to save downloads under generated names. Read `download.finished` for the path. For `upload_file`, configure `uploadRoot` and `lockOrigin:true` or a local root, then provide a file input locator and a single regular filename up to 16 MiB. Close the tab to release staged copies.
- A hidden tab keeps drawing and taking input while other windows cover it. It plays no audio or video unless you open it with `media:true`: `play()` rejects with `NotAllowedError` and an `AudioContext` stays suspended until `preview_handoff` shows the tab. Speech is always off. With `media:true` the tab plays as soon as the page asks, sound included.
- A page never waits for a person. `alert`, `confirm` and `prompt` are answered at once: acknowledged, false and null. Camera, microphone, location and screen capture are denied, and an HTTP password prompt is cancelled, so the 401 page loads. Screen capture is refused through a WebKit delegate method outside the public headers, because the public ones are never asked and WebKit then shows the system's screen picker to the person at the Mac. Read `dialog`, `permission.denied` and `auth.required` from `preview_events`. Page text in an event is clipped to 200 characters. `beforeunload` cannot hold a tab and has no event.
- In a session, pages copy and paste on a clipboard of their own, never yours. Menus, date and colour pickers, suggestions and validation bubbles do not open in a hidden tab. Use `select_option` and `type` there.
- `preview_events` keeps 200 events for a tab. When more pile up, the oldest go and the next read carries `dropped` with their number.
- Use a dedicated UUID `profile` for persistent state. One process can have a profile open at a time. WebKit writes what a page saved about two seconds later, so a profile stays with its process for three seconds after its last tab closes, and a tab opened in that time gets the same store. Another process that asks for the profile waits up to five seconds and then gets `profile_in_use`. `preview_profiles` lists the profiles, and `{"remove":"<uuid>"}` deletes one that is not open.
- While `preview_handoff` shows the tab, it belongs to the person: actions, navigation, evaluation, messages, cookie writes and resizing answer `human_control`, and `preview_act` adds `outcome: "rejected"`. Reads, `preview_handoff` and `preview_close` still work. If the person closes the window, the tab goes back to the background and `preview_events` carries `handoff.closed`.
- On macOS, when a page's process ends, whatever is running on that tab answers `process_terminated` at once and the tab reports the `process.terminated` event. `preview_status` and the status that `preview_open`, `preview_navigate` and `preview_reload` answer carry `crashed`. Tools that need the page answer `process_terminated` until `preview_navigate` or `preview_reload` loads a document. `preview_status`, `preview_events`, `preview_handoff` and `preview_close` go on working, and other tabs are not affected.
- A selector may nest parentheses 32 deep. A deeper one answers `invalid_arguments` before it reaches an engine. Arguments that hold half a surrogate pair answer `invalid_arguments`. Scene shows one that a page wrote as U+FFFD.
- Limits of all this: the clipboard, menu and picker guards apply to a session and switch off while the app is active, which is when a person is using a handoff window. An embedding app gets a page script that refuses clipboard calls and no menu guard. A frame whose first document has not loaded yet can start an `AudioContext`. Nothing caps the memory or CPU of WebKit's own processes, the size of a download or the number of profiles,. Ending the session closes a shown handoff window. Linux has none of these guards or events: its handoff blocks nothing and can take focus, and it has no `media` option and no `preview_profiles`.
- `preview_handoff` with `show:true` reveals that tab for the operator. `show:false` returns the same view to the background. Cookie writes accept a `cookies` map of `dormer_test_` preferences on ephemeral 127.0.0.1 fixtures only. Keep authentication in WebKit and restrict access to sensitive tools in the host.

## Scene backend

Linux lists only the 24 web and media tools. Its schemas offer the `wk` and `auto` backends, a live clock and a file `path` for `media_transcode`. It rejects Scene-only options, including `fps` and `frameCount`, with `unsupported_backend`. Use WebKit with a Wayland or X11 display.

`preview_open` defaults to `backend: "wk"`. Use WebKit for HTTP(S), native views, cookies, uploads, IPC and trusted input. WebKit exposes approximate queries, structural diffs, basic audits and current viewport PNGs with `capability: "wk_approx"`. Check `skippedChecks` before treating an empty audit as a pass. A WebKit audit covers the first 500 visible elements and sets `truncated` when more remain.

Use `backend: "scene"` for **trusted** local content only. Open `about:blank` without a root, or pass an absolute directory `root` for a UTF-8 `kit://app/` document. By default QuickJS runs inline scripts, local scripts and modules in the host process. The engine also loads linked CSS, PNG and JPEG images, and local TTF, OTF and WOFF2 fonts. It has no HTTP loader or full browser API.

The host pins the root directory for the tab and its forks. Each path segment must be local and free of symlinks and percent encoding. A file may contain up to 8 MiB. A document may reference up to 256 assets, 32 MiB of source data and 64 MiB of decoded images and fonts. Distinct imported module sources share a 6 MiB limit, separate from the entry script. Package the page with local paths. Use WebKit for remote dependencies.

Streaming sessions use one dedicated Scene thread. Live waits yield to other tabs. Direct C calls remain synchronous. Manual waits check the current frame immediately. Advance time explicitly before waiting for a timer-driven condition.

`backend: "auto"` chooses WebKit for remote URLs, WebKit options and recognized unsupported content. Read `backend` on the open result and drain `preview_events` for the version 3 `backend.fallback` reason. Detection is heuristic. A manual clock request fails if WebKit would be required.

```jsonl
{"name":"preview_open","arguments":{"backend":"scene","clock":"manual","url":"about:blank"}}
{"name":"preview_evaluate","arguments":{"expression":"setTimeout(() => document.body.textContent = 'Ready', 50)"}}
{"name":"scene_query"}
{"name":"tab_fork","arguments":{"newTabId":"branch"}}
{"name":"clock_step","arguments":{"tabId":"branch","mode":"manual","deltaMs":50}}
{"name":"scene_query","arguments":{"tabId":"branch","text":"Ready"}}
{"name":"preview_close","arguments":{"tabId":"branch"}}
{"name":"preview_close"}
```

- Save the two `sceneId` values and call `scene_diff` with `fromSceneId` and `toSceneId` before closing either tab. Scene keeps a shared history of 128 frames. Each open tab’s current frame also remains addressable after history eviction. Successful navigation or close expires that tab’s older frames. `includePixels` draws both frames without marks.
- Manual time starts at zero. Step by `deltaMs` or by `frames` at 60 Hz. Live clocks catch up on each request. After a long pause with busy timers, catch-up stops at 10,000 callbacks or 2 seconds of work and skips the rest. Scene `Date` uses UTC. If a multi-frame `clock_step` times out, the frames already stepped stay applied and the reply carries `clockMs`, `frameSeq` and `completedFrames`. If an evaluated promise waits on a later timer, `preview_evaluate` returns `{"promise":"pending"}` and keeps the changes made so far. Step the clock, then evaluate again. Transitions cover selected numeric and color properties. Inline wrapping and stacking contexts have limited CSS support. A static `overflow: hidden` ancestor still clips its absolute and fixed descendants.
- Forking replays captured document and asset data, events, edits, resizing, scrolling and clock steps. The runtime checks the resulting frame hash and sequence. System randomness and exhausted logs disable replay. The runtime never records OS random bytes for later reproduction. Check for `replay_failed` before relying on a branch. After a failed mutation, `reloadRequired` signals that only the previous frame is safe to inspect. Reload or navigate before editing again.
- QuickJS allows 100 ms of thread CPU time per turn and 500 ms for initial trusted local module startup. Page setup counts toward execution time. Module loading and compilation count only toward the 2 s wall-clock limit for the whole turn. QuickJS rejects late results. Synchronous native callbacks need cooperative cancellation to stop at the deadline. If the thread CPU clock is unavailable, the execution budgets use wall time. The heap limit starts at 32 MiB and rises to 64 MiB for rooted modules. These limits do not isolate untrusted content.
- `scene_audit` reports up to 512 issues. Inspect `truncated` and `skippedChecks`. Shift is measured between frames. Occlusion and contrast are estimates based on geometry and sampled backgrounds.
- `scene_render` returns a 2× PNG by default. Pass `format: "iosurface"` to receive a process-local, single-use `iosurfaceId`. Unclaimed handles expire when their tab closes, reloads or navigates, so encode before closing it. The oldest handles expire above 24 frames or 256 MiB. Pass matching handles in order to `media_transcode` as `iosurfaceIds`, with `fps` (1 to 120, default 60), `codec` and a fresh absolute MP4 `output`. Omit `path`. The encoder consumes handles even if encoding later fails. Video is silent unless you provide an audio track. The host wraps each IOSurface in a CVPixelBuffer without copying the pixel data. VideoToolbox can perform internal color conversion.

### Optional Scene worker on macOS

Run this example from the extracted SDK directory. Set the same environment variables before launching an embedded client.

```sh
DORMER_SCENE_WORKER="$PWD/bin/dormer-worker" DORMER_SCENE_JS=jsc bin/dormer session <<'JSONL'
{"name":"preview_open","arguments":{"url":"about:blank","backend":"scene","clock":"manual"}}
{"name":"preview_evaluate","arguments":{"expression":"6 * 7"}}
{"name":"preview_close"}
JSONL
```

Check for `worker: true` and `jsEngine` in the open response. Omit `DORMER_SCENE_JS` for QuickJS. JavaScriptCore supports classic scripts. Use QuickJS for modules and its per-heap limit.

- Each session shares one child across its Scene tabs and replay forks. A failed launch never falls back to in-process execution. A watchdog checks for calls over four seconds or peak resident memory above 768 MiB at 50 ms intervals during a call. This is a sampled limit. If the child exits, `worker_lost` means all its tabs are gone. Reopen them explicitly. Dormer never retries a mutation.
- For local files, set `DORMER_SCENE_ROOT` to the physical absolute site directory and pass that same path as `root`. Without a grant use `about:blank`. The child runs under macOS `sandbox-exec` with a cleared environment. Keep using trusted local pages. Tabs share a process, and WebKit requests, including automatic fallback, run outside this worker.
- Use `backend: "scene"` and inline PNGs. File output, Metal, embedded views, IOSurfaces and direct recording require the default in-process path. Forks still use replay.

### Direct video export

To encode a longer clip, supply `sceneTabId` and `frameCount` instead of a file or an array of handles. The source must be a replayable manual tab. The first frame uses its current time. Subsequent frames sample a private fork at exact offsets of `1000 * index / fps` ms. The source stays unchanged. The encoder accepts 1 to 3600 frames per call and publishes only a completed MP4.

```sh
bin/dormer render ./index.html ./demo.mp4 --frames 120 --fps 30 --audio ./voice.wav --offset-ms 250
```

Without `--audio`, video is silent. A positive offset delays the first audio sample. A negative offset skips the start of the audio. The clock starts at the first video frame. Dormer trims audio at the video end and rejects tracks that do not overlap the clip. The encoder writes stereo AAC at 48 kHz.

In a session, pass an absolute `audioPath` and optional `audioOffsetMs` alongside a Scene tab or IOSurface input. For an existing video, use the original audio track.

```json
{"name":"media_transcode","arguments":{"sceneTabId":"default","frameCount":120,"fps":30,"codec":"h264","output":"/absolute/new-clip.mp4"}}
```

### Embedded Scene view

Open a Scene tab, then call `try DormerRuntime.sceneView(tabID: "demo")` on the main actor or `dormer_scene_view` on the native main thread. The returned NSView displays the committed frame via IOSurface, maps mouse clicks to synthetic Scene input and refreshes after commands. Drive animation with clock steps. Closing the tab detaches the view. Use `BrowserTab` and `dormer_view` for WebKit. The stock SDK uses Core Graphics. A build with `GPU=1` also accepts `DORMER_SCENE_RENDERER=vello` for Metal painting, at the cost of GPU setup on first render. Vello rejects frames that contain color emoji. Use the default renderer for those pages.

## Desktop in Swift

Use **Add Local** in Xcode and select the extracted folder. In SwiftPM, add `.package(path: "../Dormer")` to the app's dependencies and `.product(name: "Dormer", package: "Dormer")` to its target. Use macOS 14 or later. The included static XCFramework links Apple frameworks and system zlib automatically.

See [the desktop example](examples/Desktop/Sources/Desktop) for the AppKit host.

Retain the tab on the window controller. In SwiftUI, create a `BrowserTab` once in your model and use `BrowserView(tab: tab)` in the view body. A tab has one live view. Mount it in one container at a time and call `close()` when retiring the tab.

`try tab.navigate(to:)` changes pages. `try tab.call("preview_snapshot")` binds the tab ID. `try DormerRuntime.call("media_probe", ["path": file.path])` reaches media tools. `try DormerRuntime.tools()` lists the catalog. Pass any other `preview_open` argument in `options`, for example `BrowserTab(url: url, options: ["popups": true])`. Catch `DormerError` for runtime errors. Its `result` holds the whole answer of a tool that failed, and its code is `client` when the library itself refused the call. Direct calls are synchronous and can pump AppKit events. Send long background jobs to the CLI.

Run `swift run --package-path examples/Desktop Desktop https://example.org/` for a window or pass `--check` in place of the URL for an offline embedding check. The example's local dependency points two directories up to this SDK.

## Terminal UI or Python 3.9+

Add `python` to your import path. Use a worker thread in an interactive terminal loop. The client uses the standard library and locates the sibling executable. Pass `Session(executable=...)` if you copy the module separately.

```sh
PYTHONPATH=python python3 examples/capture.py https://example.org/ ./new.png
```

When you already know the URL, use `kit.open(url)` directly. `prepare()` opens and captures `about:blank` before your first navigation. Local roots and origin locks require a concrete initial URL. Use `tab.call('scene_timeline')` for an open Scene tab or `kit.call('film_frames', path=movie, seconds=[1.5])` for a single frame. `DormerError` carries `tool`, `code`, `message` and `result`. Threads can share a session, with up to 32 calls open at once and one at a time on each tab. Ctrl-C during a wait cancels that call and leaves the session usable. Run `examples/cancel.py` for a cancel and events. Context managers release tabs and stop the process.

## Agent configuration

Use the absolute path to the extracted executable. The host owns credentials, profile access and authorization.

```json
{"mcpServers":{"dormer":{"command":"/absolute/path/Dormer/bin/dormer","args":["mcp"]}}}
```

For TOML clients use `[mcp_servers.dormer]` with the same `command` and `args`. Initialize the connection and discover tools. Send `tools/call` with `params.name` and `params.arguments`. Check the JSON-RPC `error`, then `result.isError`. Read data from `result.structuredContent`, or parse the first text block, which carries the same JSON. Inline PNGs come only in the MCP image block: `screenshot.data` is `null` in both places.

Some clients show their model the text blocks alone, so the text holds what a task needs. For an error it is one small object with `error`, `code` and, when there are any, `outcome`, `stoppedAt` and the kind, outcome and code of each step of a run. A message over 1 KiB is cut there, and the whole answer stays in `structuredContent`. The text of a check or comparison begins with its `status`, because findings are an answer and no error. `initialize` returns `instructions` with the basic loop: open, observe, act, read `outcome`, close. On macOS they also hold the repair loop. They name only tools the platform has. [A test](../tests/textclient.py) does a task through the text blocks alone, as Comb's MCP client would. Such a client cuts a long observation, so read a long page one part at a time with `within` or `selector`. Prefer a new absolute `output` path when tokens or transport size matter. The host controls which URLs, local roots, profiles, cookies, expressions and files the agent may access.

## Node and TypeScript

Run `node examples/preview.mts` on Node 24 for an offline check that prints `42`. Keep the files in `lib` together. `index.d.mts` describes each tool's arguments and the results of the common ones: open, navigate, reload, status, resize, back, forward, act, evaluate, wait, snapshot, capture and `scene_query`, beside the reports and timelines typed before. The other results are `Record<string, unknown>`. The native binding throws on invalid requests. Use the same `tabId` for all calls on a tab.

For concurrency use `import { Session } from './lib/index.mjs'`, then `const kit = new Session()` and `await kit.call(name, args)`. Always `await kit.close()` in `finally`. Run `node examples/session.mts` for two independent tabs. The optional `examples/effect.mts` uses `acquireUseRelease` with Effect 4 installed by the consuming project. Every failure is a `DormerError`, a class you can test with `instanceof`, with `tool`, `code`, `message` and `result`. `result` is the tool's whole answer, so the `outcome` of an action and the `steps` and `stoppedAt` of a run are still there. The type `ActError` describes it for a failed action. `result` is undefined when the client itself failed, with code `client`, or when the signal was already aborted, with code `cancelled`. `await kit.tools()` lists the catalog. Run `node examples/cancel.mts` for a cancel and events.

## C and Rust

Compile the catalog example with `clang examples/catalog.c -Iinclude -Llib -ldormer -Wl,-rpath,@loader_path/lib -o catalog` and run `./catalog`. On Linux use `-Wl,-rpath,'$ORIGIN/lib'` in place of the macOS rpath. Keep the header and library from the same build. Sign the library with your app for distribution. The Rust example uses the same ABI.

```sh
rustc --edition 2021 examples/embed.rs -L lib -C link-arg=-Wl,-rpath,@loader_path/lib -o embed
./embed https://example.org/
```

Never retry a write to obtain a larger reply. Drain the response with `dormer_read`. Call `blood_thread_enter()` before the first direct call and `blood_thread_leave()` after the last response on the same thread. Call `dormer_call(name, n, json, len, NULL, 0)` once with UTF-8 byte slices. On zero inspect `blood_last_trap_msg()` immediately. Allocate the returned byte count and call `dormer_read(buffer, count)` on the same thread before the next request. Parse exactly those bytes and check `error`. A nonzero `dormer_view(tabId, len)` is a borrowed WKWebView. Detach it before `preview_close`. Keep the AppKit event loop running and serialize direct calls on the idle main thread.

Check `dormer_version() == 2` and use `dormer_request(line, len, out, capacity)` for the tagged session envelope with the same two-step buffer contract. A cancel line does nothing there, since a direct call has ended by the time the next begins, and answers `{}`.

Call `dormer_shutdown()` before your app lets go of the library. It closes every tab, stops downloads and deletes partial files and staged uploads, which a tab left open would otherwise leave behind. It returns 1 when that is done, also when nothing was open or it was called before. It returns 0 and does nothing on another thread than your calls, or during a call. You can go on calling afterwards. The export is an addition, so the ABI number is still 2: a library from before this release does not have it. The library installs no signal handlers in your process and leaves the system clipboard alone. `dormer session` and `dormer mcp` do both for themselves. In a GPUI 0.3 macOS project, include `examples/gpui.rs` as a module, open a detached tab, then call `unsafe { gpui_bridge::attach("default", window, cx) }`. Store the returned `NativeView` and render `.child(view.clone())`. Drop all clones before closing the tab.

## Tool results

| Tool | Result fields |
| --- | --- |
| `preview_compare` | Check report with `comparison: true`, changed `properties`, style `values` or `before` and `after` boxes, and `baselineIssues` |
| `preview_check` | `status`, `pages`, `layouts`, `states`, `actions`, `limited`, `warnings`, `incomplete`, `dormerVersion`, optional `networkFingerprint` and grouped `issues` with an `id`, selectors, widths and steps. A replay adds `replayed` rows with a `verdict` |
| `preview_open`, `preview_navigate`, `preview_resize`, `preview_status` | `tabId`, `url`, `title`, `loading`, `viewport`, `visible`, `backend`, `clockMode`, Scene `reloadRequired` |
| `preview_act` | `value`, `outcome`, `target` and, for native input, `dispatch`. An error carries `error`, `code` and `outcome` |
| `preview_evaluate`, `preview_send` | `value` containing the JSON result |
| `preview_snapshot` | Status, `dom`, `accessibilityTree`, `interactiveElements`, `consoleEntries`, `networkEntries`, optional PNG. `save` without `output` writes a temporary PNG and returns `screenshotPath`. On macOS the file is deleted when its tab closes, so pass `output` to keep one. On Linux it stays |
| `preview_capture`, `film_frames` | `text` and `screenshot` with base64 `data`, `mimeType`, `width`, `height`. With `output`, read `screenshotPath`, `width`, `height` |
| `preview_trace`, `preview_cookies`, `preview_receive` | Trace returns `consoleEntries` and `networkEntries`. Cookies returns `cookies`. Receive drains `messages` |
| `preview_wait_for` | `value` set to true on success |
| `preview_set_cookies` | `written` preference count |
| `preview_back`, `preview_forward`, `preview_reload`, `preview_handoff` | Tab status including `offscreen`, `visible` and `handoff` |
| `preview_events` | Drains up to 200 `events` with `v`, `tabId`, `type` and `data`. See `TabEvent` in `lib/index.d.mts` |
| `preview_close` | `closed` with the released ID |
| `preview_profiles` | `profiles` with lowercase UUIDs, or `removed` with the deleted one |
| `preview_run` | `value`, `outcome`, `verified` and `steps`, each with `kind`, `ms` and its `outcome`, `target` or `result`. A run that stopped carries `error`, `code`, `outcome`, `stoppedAt` and the `steps` that ran |
| `media_probe` | `type`, `width`, `height` and image `frames` or video `duration`, `fps`, `codec`, `audioTracks` |
| `media_transcode`, `image_thumbnails` | Transcode returns `output`, `codec`, `hardware` and, for Scene inputs, `frames`. A supplied audio track adds `audioTracks`. Thumbnails returns `paths` |
| `scene_query` | `sceneId`, `tabId`, `frameSeq`, `clockMs`, `clockMode`, `viewport`, `rasterized`, `capability`, `truncated`, flat `nodes` arena |
| `scene_diff` | `fromSceneId`, `toSceneId`, `capability`, `changed`, `added`, `removed`, `moved`, `resized` (and optional pixel diff on `scene`) |
| `scene_audit` | `sceneId`, `tabId`, `capability`, `issues`, `truncated`, `skippedChecks` |
| `scene_export` | `output`, `steps`, `bytes`, `geometryOnly` |
| `scene_motion` | `fps`, `samples` with times and boxes, `events` with zero-based frame indices, `truncated` |
| `scene_experiment` | `baseline`, `results` in input order, and zero-based `bestIndex` or `null` |
| `scene_timeline` | `timelineId`, `step`, `lastStep`, `canSeek`, `entries`, `hasMore`, `unavailableReason`. Pass `offset` and `limit` for pages of up to 200 entries |
| `scene_seek` | Restored tab status, `sceneId`, `step` and `lastStep` |
| `tab_fork` | Cloned tab status with `forkedFrom` (requires `backend='scene'`) |
| `clock_step` | Updated `tabId`, `clockMode`, `clockMs`, `frameSeq` (requires `backend='scene'`) |
| `scene_render` | `capability`, `tabId`, `text` and `screenshot` or `screenshotPath` (or `iosurfaceId` on `backend='scene'`) |

Over MCP, every inline `screenshot.data` is `null` and the PNG is in the image block.

Viewport dimensions and pointer coordinates use CSS pixels. PNG dimensions use backing pixels. For a screenshot click, convert each axis separately, for example `x = pixelX * viewport.width / screenshot.width`.

Use one `tabId` per live tab, up to 32 per process. The default ID is `default`. Refresh snapshot locators after a new snapshot or navigation. Accessibility data comes from DOM and ARIA including open shadow roots and same-origin frames. Detached captures can omit hardware layers. Trusted local assets use `kit://app/` with an absolute directory `root` and an ephemeral store. Only local WebKit pages have native IPC. Media paths must be absolute. Use fresh destination files. Inline PNGs are limited to 24 MiB. For `film_frames` select one of `seconds`, `frames` or `count`. Hardware H.264 and HEVC transcodes require available VideoToolbox encoders.
