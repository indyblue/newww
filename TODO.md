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
- [ ] QuickJS's own tests passing
- [x] 90% or more of core test262 (excluding `Intl`)

## 2. Node-style runtime
- [ ] Event loop, timers, microtasks
- [ ] ES modules, CommonJS, `node_modules` resolution
- [ ] fs, path, os, process, child_process
- [ ] events, stream, buffer, util, url, assert
- [ ] net, dns, http, https, fetch, WebSocket
- [ ] crypto, zlib
- [ ] Built-in JS loads from disk in dev mode, embedded in release
- [ ] `add` command: download npm packages, never run install scripts

## 3. Renderer
- [x] HTML parsing (`html5ever`) and our DOM tree
- [x] CSS parsing (`cssparser`, `selectors`), our cascade, variables, media queries
- [ ] Layout: `taffy` for boxes, our inline text flow, positioned, scrolling
- [ ] Text: font lookup, shaping, wrapping, fallback
- [ ] Painting (`tiny-skia`): backgrounds, borders, radius, shadows, gradients, images, transforms, opacity
- [ ] Headless render to PNG
- [x] CSS transitions and animations
- [ ] SVG basics, canvas 2D

## 4. DOM bindings
- [ ] Node, Element, Document, classList, style, attributes
- [ ] Events: capture, bubble, mouse, keyboard, input, focus
- [ ] Form controls and text editing, clipboard
- [ ] requestAnimationFrame, localStorage, observers, history
- [ ] Preact works
- [ ] React works

## 5. App shell
- [ ] Windows, input, resize, HiDPI
- [ ] `app`, `BrowserWindow`, `ipcMain`, `ipcRenderer`, preload, `contextBridge`
- [ ] Menus and dialogs
- [ ] Type definitions (`.d.ts`) for our own APIs
- [ ] Package an app into one distributable

## 6. Demo
- [ ] Preact todo app: add, edit, complete, filter, delete, saved to disk
- [ ] Automated run with synthetic input and screenshots
- [ ] Running in a real window on the virtual desktop

## 7. Checkpoint
- [ ] Clean dev build in 60s or less
- [ ] Default crate downloads 25 MB or less
- [ ] Offline build works after `cargo fetch`
- [ ] README: how to run, limits, test262 results, `unsafe` list, crate list

## Later
- [ ] TypeScript/JSX via `oxc`, behind an off-by-default feature
- [ ] SQLite, behind an off-by-default feature
- [ ] Type checking (`check` command)
- [ ] macOS and Windows testing

## Out of scope for the prototype
JIT, GPU rendering, video, WebRTC, accessibility tree, devtools UI, process sandboxing, signed installers, native addons. For trusted local apps only, not untrusted web pages.
