# Phase 0 extension compatibility probe

Date: 2026-12-08. This is the evidence record for the four real extensions
chosen before the Phase 1a implementation. The extracted packages/sources live
in the local, untracked `artifacts/ext-phase0/` evidence directory; the exact
source and manifest version are recorded here because the packages are not
committed.

## Catalogue

| Extension | Exact package or source | Version / manifest | `veyra-js` parse result | Execution probe | Missing builtins or surfaces |
|---|---|---|---|---|---|
| uBlock Origin Lite | `ddkjiahejlhfcafbddmgiahcphecmpfh.crx` (CRX3, 9,229,911 bytes) | `2026.1204.2038`, MV3, module service worker `/js/background.js` | 344/344 JS files parsed, 0 failed | Parsed only; the probe did not execute the module import graph | `declarativeNetRequest`, `offscreen`, `scripting`, `userScripts`, `alarms`, `tabs`, runtime/tab lifecycle events, extension pages, service-worker module loading |
| Dark Reader | `eimadpbcbfnmbkopoojfekhnkhdbieeh.crx` (CRX3, 858,730 bytes) | `4.9.135`, MV3, background `background/index.js` | 9/9 parsed, 0 failed | Background executes to its top-level `chrome.*.addListener` registration and fails because the event object is absent; the inject script fails on missing `document` in the bare probe, as expected | DOM/window in the content world, `fontSettings`, `scripting`, `tabs`, `alarms`, `commands`, `permissions`, `contextMenus`, full runtime event objects |
| JSON Viewer | `json-viewer` source clone. The Chrome update endpoint returned HTTP 204 with 0 bytes for `gbmdgpbipfallnflgajpaliibnhdgobh` at Chrome 109/120/132/143, for both crx3 and crx2,crx3. | `0.18.1`, MV2 | 63/63 extension JS files parsed, 0 failed | Not executed: the source tree is unbuilt and lacks `extension/assets` | MV2 background pages, `chrome.runtime`/`tabs`/`storage`, the missing build assets; source-only acceptance |
| ClearURLs | `ClearURLs-Addon` source clone (store listing removed around Aug 2025) | `1.28.0`, MV2 | 31/31 parsed, 0 failed | `browser-polyfill.js` and `core_js/tools.js` execute; the full background needs browser APIs the probe did not provide | `webRequest`/`webRequestBlocking`, `webNavigation`, `tabs`, `downloads`, `contextMenus`, DOM/window for content scripts; source-only acceptance |

## Bare `Interp` builtins

Present: `fetch`, timers, `Promise`, `Proxy`, `Reflect`, `TextEncoder`,
`TextDecoder`, `URL`, `atob`, `btoa`, `structuredClone`, `Intl`, `WeakRef`,
`FinalizationRegistry`, `BigInt`, `WebAssembly`, `Worker`, `MessageChannel`,
`MessagePort`, `console`, `crypto`, `globalThis`.

Absent: `Blob`, `File`, `FileReader`, `XMLHttpRequest`, `MutationObserver`,
`EventTarget`, `CustomEvent`, `navigator`, `location`, `document`, `window`,
`self`, `chrome`, `browser`, `indexedDB`, `performance`,
`requestAnimationFrame`, `require`, `module`, `exports`, `global`.

The engine's DOM bindings supply page/content DOM names; the Phase 1a bridge
supplies extension APIs. The bare probe is what establishes that the missing
names are runtime surfaces rather than parser gaps.

## Decision

No JavaScript syntax/compatibility workstream comes first. Four independent
extension codebases all parse, including the 344-file uBlock Origin Lite tree.
The failures are missing host APIs, missing DOM in the bare probe, and missing
extension state. Phase 1a remains the previously estimated 8–12 days of host,
isolated-world, lifecycle and persistence work.
