# Plan

Order: get the demo working end to end, then widen test262 and CSS coverage.

## 0. Setup
- [x] Git repo, pinned Rust toolchain
- [x] Fetch references: QuickJS, test262, html5lib-tests
- [x] Workspace of about 8-12 crates, wide and shallow, with build profiles tuned for fast rebuilds
- [x] Script to fetch `refs/`

## 1. JS engine (QuickJS design, rewritten in Rust)
- [x] Values, strings, atoms, shapes, objects
- [x] Reference counting plus cycle collector
- [x] Lexer and parser, with early errors
- [x] Bytecode compiler and interpreter
- [x] Closures, classes, destructuring, generators, async, modules, eval
- [x] Regex: `libregexp` port as its own crate, with interrupt support
- [x] Built-ins: Object, Function, Array, String, Number, Math, BigInt, Date, JSON, Symbol, Promise, Map/Set, Weak*, typed arrays, Proxy, Reflect
- [x] Rust embedding API
- [x] test262 runner: parallel, filter, per-test timeout
- [x] QuickJS's own tests passing
- [x] 90% or more of core test262 (excluding `Intl`)
- [x] `Temporal` with the ISO calendar; `Intl` with CLDR data for 62 locales, made by `crates/js/tools/locales.js`

## 2. Node-style runtime
- [x] Event loop, timers, microtasks
- [x] ES modules, CommonJS, `node_modules` resolution
- [x] fs, path, os, process, child_process
- [x] events, stream, buffer, util, url, assert
- [x] net, dns, http, https, fetch, WebSocket
- [x] crypto, zlib
- [x] dgram; ECDH, X25519, RSA-OAEP; hints for packages with native addons
- [x] Built-in JS loads from disk in dev mode, embedded in release
- [x] `add` command: download npm packages, never run install scripts

## 3. Renderer
- [x] HTML parsing (`html5ever`) and our DOM tree
- [x] CSS parsing (`cssparser`, `selectors`), our cascade, variables, media queries
- [x] Layout: `taffy` for boxes, our inline text flow, positioned, scrolling
- [x] Text: font lookup, shaping, wrapping, fallback
- [x] Painting (`tiny-skia`): backgrounds, borders, radius, shadows, gradients, images, transforms, opacity
- [x] Headless render to PNG
- [x] CSS transitions and animations
- [x] SVG basics, multi-column text
- [x] Canvas 2D: `Canvas2d` in `crates/gfx`, `getContext` in `crates/web`

## 4. DOM bindings
- [x] Node, Element, Document, classList, style, attributes
- [x] Events: capture, bubble, mouse, keyboard, input, focus
- [x] Form controls and text editing, clipboard
- [x] requestAnimationFrame, localStorage, observers, history
- [x] Preact works
- [x] React works
- [x] Shadow DOM, custom elements in forms, web animations
- [x] Workers, BroadcastChannel, dragging, lazy images and `srcset`
- [x] Rich text commands (`document.execCommand`)
- [x] `<iframe>` with `src`, `srcdoc`, `sandbox` and messages
- [x] `document.cookie` and frames share the session, forms with files are sent with POST
- [x] IndexedDB, File System Access, canvas in workers, view transitions
- [x] About 70 public websites look and work much as in browsers
- [x] 22 groups of npm packages checked in throwaway apps: Vue, Svelte, SolidJS, Lit, Alpine, htmx, Radix UI, Headless UI, CodeMirror, ProseMirror, TipTap, Monaco, Chart.js, D3 and more

## 5. App shell
- [x] Windows, input, resize, HiDPI
- [x] `app`, `BrowserWindow`, `ipcMain`, `ipcRenderer`, preload, `contextBridge`
- [x] Menus and dialogs
- [x] `session`, `utilityProcess`, message ports, `safeStorage`, `powerMonitor`, `powerSaveBlocker`
- [x] Type definitions (`.d.ts`) for our own APIs
- [x] Package an app into one distributable

## 6. Demo
- [x] Preact todo app: add, edit, complete, filter, delete, saved to disk
- [x] Automated run with synthetic input and screenshots
- [x] Running in a real window on the virtual desktop
- [x] Notes in the todo app: rich text, find, saved when the window closes
- [x] Todos that repeat every day, week or month (`Temporal`)
- [x] `examples/browser`: tabs with real websites, history, find, downloads
- [x] `examples/notebook`: cells of JavaScript in a process of their own, plots, tables, completion
- [x] `examples/photos`: brightness, color, crop and turn on canvas, histogram from a worker, undo, copy and paste

## 7. Checkpoint
- [x] Clean dev build in 60s or less (46s; a clean release build takes 71s, both next to light load)
- [x] Default crate downloads 25 MB or less (21.7 MB)
- [x] Offline build works after `cargo fetch`
- [x] README: how to run, limits, test262 results, `unsafe` list, crate list

## Later
- [x] TypeScript/JSX via `oxc`, behind an off-by-default feature
- [x] SQLite, behind an off-by-default feature
- [x] Sound (`<audio>`, simple Web Audio), behind an off-by-default feature
- [x] `node:test` with `newww --test`, and a console (`newww` without arguments)
- [x] Debugger: Chrome DevTools and VS Code attach through `--inspect`
- [x] Elements panel (`DOM` and `CSS` domains), highlighting and picking elements, screenshots and screencast
- [x] Network panel (requests, bodies, WebSocket messages), event listeners, local and session storage
- [x] Type checking (`newww check`)
- [x] Node's own tests: a runner, and pass rates per module in the README
- [x] web-platform-tests for CSS and the DOM: a runner, and pass rates per folder in [crates/wpt](crates/wpt/README.md)
- [x] Elements and Network panels, and find in page, look into frames
- [x] [fire-chicken](mail/README.md) mail prototype with offline accounts, cancellable IMAP/SMTP checks and OAuth registration helpers
- [x] fire-chicken account trees, Local Folders and IMAP folder discovery with TypeScript, Preact and Signals
- [x] Verify Google OAuth, IMAP LIST and STATUS, and SMTP authentication with both live Gmail accounts individually
- [x] fire-chicken server search, read flags, persistent local copies and configurable archiving with offline IMAP tests
- [x] fire-chicken encrypted profile sign-ins, optional primary password and offline refresh rotation tests
- [x] fire-chicken Google Personal mode clients per address and saved sign-in restore on live Gmail
- [x] fire-chicken background header indexing, paged folder views and cached UID/flag reconciliation
- [x] fire-chicken Microsoft 365 delegated sign-in and live IMAP restore alongside two Gmail accounts
- [x] fire-chicken folder visibility, configurable connection limits, cancellable IDLE and shared minute checks
- [x] fire-chicken selective IMAP body section reads and a remembered plain text or HTML-derived text preference
- [x] Exercise fire-chicken cold, stale and warm caches on both providers, restart interrupted indexing and simulate 100,000 messages
- [x] Verify fire-chicken remote search and opening results on live Gmail and Outlook accounts
- [ ] Verify copies and archive behavior in disposable live Gmail and Outlook folders
- [x] Check independent operation with both Gmail accounts in the same session
- [ ] Verify OAuth and mail connections with a live Outlook.com account
- [ ] macOS and Windows testing

## Out of scope for the prototype
JIT, GPU rendering, video, WebRTC, accessibility tree, process sandboxing, signed installers, native addons. For trusted local apps only, not untrusted web pages.
