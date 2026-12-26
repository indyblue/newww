# newww

Desktop apps from HTML, CSS and JavaScript, like Electron, but with everything written from scratch in Rust: the JavaScript engine, the Node-style runtime, the renderer and the shell. No Chromium, V8, Node or webview. It is a prototype.

```sh
cargo run -- examples/todo                          # the demo, in a window
cargo run -- examples/browser https://react.dev      # a browser with tabs, for sites you trust
cargo run -- examples/notebook                      # cells of JavaScript with plots and tables, kept in a .js file
cargo run -- examples/photos                        # a photo editor: light and color, crop, undo
cargo run --features typescript -- examples/monitor # React and TypeScript, after `newww add` in that folder
cargo run -- --shot todo.png examples/todo          # the same without a screen
cargo run -- --headless --require examples/todo/test.js examples/todo   # its automated test
cargo run -- --watch examples/todo                  # reload on changes while developing
cargo run -- --inspect examples/todo                # debug with chrome://inspect or VS Code
cargo run -- script.js                              # a script, as with node
cargo run                                           # a console, with `await`, history and completion
cargo run -- --test                                 # runs test files that use node:test
cargo run -- --help
```

Needs only a Rust toolchain (`rust-toolchain.toml` picks the version) and, for windows, X11 or Wayland.

## Writing an app

An app is a folder with a `package.json` whose `main` is a script. `require('newww')` has the parts of Electron's API that most apps use; `require('electron')` is the same module.

```js
const { app, BrowserWindow } = require('newww');
app.whenReady().then(() => new BrowserWindow({ width: 800, height: 600 }).loadFile('index.html'));
```

Covered are `app` (also single instances), `BrowserWindow` and `webContents` (find in page, history, context menus, PDF), `WebContentsView` and `BrowserView`, `ipcMain`/`ipcRenderer`, `contextBridge`, `Menu`, `dialog`, `protocol`, `net`, `nativeImage`, `nativeTheme`, `Notification`, `clipboard`, `shell`, `screen`, `session` (cookies, `webRequest`, downloads), `utilityProcess`, `MessageChannelMain`, `safeStorage`, `powerMonitor` and `powerSaveBlocker`. `crashReporter`, `autoUpdater`, `desktopCapturer`, `netLog` and `contentTracing` exist, but only answer that they are not supported. `crates/shell/types/newww.d.ts` has the details. The todo app in `examples/todo` uses most of it; `examples/browser` has the views, downloads and history, `examples/notebook` a process of its own for code that may never end, `examples/photos` canvas filters, workers and pictures on the clipboard.

- `newww add preact` downloads npm packages into `node_modules`. Install scripts are never run. `-D` adds to `devDependencies` and `--prod` leaves them out, and `electron` is always skipped.
- `overrides` in `package.json` replace packages wherever they are needed. Vite 6 works like this, in builds with `--features wasm`: `"overrides": { "rollup": "npm:@rollup/wasm-node@4" }`. Vite 8 needs a native addon.
- `newww types` writes `newww.d.ts` for editors.
- `newww check [folder]` checks types with the TypeScript 7 of the project (`newww add -D typescript @types/node`). It knows the types of `newww` by itself and uses the `tsconfig.json`. Without one it checks the main script, what that loads, and all `.ts` and `.tsx` files. It exits like `tsc`, and passes on further options for it.
- `newww package <app>` copies the executable, app source, installed dependencies and assets into one folder. Its reported size covers all of them. No bundling step or `dist` input is required. The packager preserves dependencies’ own `dist` folders and rejects symlinks that create cycles or lead outside the app.
- Windows share the default session. Set `webPreferences.partition` to a name for a separate in-memory session, or prefix it with `persist:` to keep its data on disk. Windows using the same name share cookies, local storage and IndexedDB. You can also pass a `Session` as `webPreferences.session`.
- `import` and `require` mix freely in the main process and in preload scripts, as in Bun: ES modules also have `require`, `module`, `exports`, `__filename` and `__dirname`, and the syntax of a file decides what it is, not `"type"` in `package.json`. Only `.mjs` and `.cjs` are taken by their word. A file with both `export` and `module.exports` exports the former.
- No build step is needed. Pages can import npm packages from `node_modules`, CommonJS ones too, as well as `.css`, `.json` and pictures. Import maps work as in browsers.
- `.ts`, `.tsx` and `.jsx` files load directly in builds with `--features typescript`. Types are dropped, not checked.
- `node:sqlite` is there in builds with `--features sqlite`, which need a C compiler.
- `<audio>`, `new Audio()` and the simple part of Web Audio (gain, oscillator, buffers, analyser) play in builds with `--features audio`: MP3, AAC/M4A, FLAC, Ogg Vorbis and WAV, through PulseAudio or PipeWire. Files are loaded as a whole before they play. Without the feature, media elements fail as with an unknown format, and there is no `AudioContext`. `<video>` shows nothing.
- `WebAssembly` is there in builds with `--features wasm`, in the main process and in pages. It is interpreted, and has no SIMD or threads.
- `webContents.printToPDF` writes vector PDFs with selectable text and working links; `print()` and `window.print()` ask for a printer (through CUPS) or a file.
- `webContents.sendInputEvent`, `executeJavaScript`, `capturePage` and `settle` (ours: resolves when the page has nothing left to do) make tests without a browser driver possible.
- `newww --test [files]` runs tests written with `node:test`, each file in a process of its own: suites, hooks, mocks, timers, snapshots, the `spec`, `tap`, `dot` and `junit` reporters. Test files can open windows.
- `webContents.debugger` talks to the same debugging server as `--inspect`.

## Debugging

`newww --inspect app` listens on port 9229; `--inspect=port` picks another, and `--inspect-brk` waits for a debugger before the app starts. In Chrome, open `chrome://inspect`: the main process and every window are separate targets. The Elements panel works on windows: the tree, styles and their editing, forced states, highlighting, and picking an element in the window. So do Network, with `fetch`, `XMLHttpRequest`, WebSocket messages and everything the page loads, Event Listeners, and local and session storage under Application. In VS Code, use a launch configuration with `"type": "node", "request": "attach", "port": 9229` for the main process, or with `"websocketAddress"` from `http://127.0.0.1:9229/json` for a window.

Breakpoints, stepping, exceptions, variables and the console work. Elements, styles and a live view that takes input work too. Network and the other panels stay empty. All windows share one thread, so they all stand still while one is paused.

## Parts

| Crate | What it is |
|---|---|
| `crates/syntax`, `crates/js` | JavaScript engine after QuickJS's design: parser, bytecode, interpreter, reference counting with a cycle collector |
| `crates/regexp` | Port of QuickJS's `libregexp` |
| `crates/node` | Event loop, Node modules, web platform APIs without a DOM (fetch, WebSocket, streams, crypto) |
| `crates/dom` | HTML parsing, DOM tree, CSS parsing and cascade, animations |
| `crates/layout`, `crates/gfx` | Layout and text; painting, fonts, images, SVG |
| `crates/web` | DOM bindings for scripts, events, forms, editing |
| `crates/inspect` | Debugging server for the Chrome DevTools Protocol |
| `crates/audio` | Decodes, mixes and plays sound, only with the `audio` feature. Knows nothing of JS |
| `crates/transpile` | TypeScript and JSX through `oxc`, only with the `typescript` feature |
| `crates/shell` | The `newww` program: windows, menus, dialogs, processes, command line |
| `crates/test262` | Conformance test runner |
| `crates/wpt` | Runner for web-platform-tests, [results](crates/wpt/README.md) |

Main process and windows run on separate threads and talk through structured clones. A window and its preload script share one JavaScript context; only the preload script, CommonJS or ES module, sees Node's globals.

## Limits

- **For your own code only.** There is no sandbox. Do not open untrusted web pages. Pages that are not files themselves cannot load `file:` URLs, unless `webSecurity` is `false`.
- Linux is the only system tried so far.
- No JIT: about as fast as QuickJS in C (1.07 times its cycles over 14 benchmarks), which is far slower than V8. The user interface is drawn by the CPU.
- No video, WebRTC, WebGL, accessibility tree or native addons. Global shortcuts need X11. No translucent windows.
- `<iframe>` separates windows, not trust: frames share the page's thread, and `X-Frame-Options` does not apply to them. DevTools look into them like into the page.
- IndexedDB keeps a database in memory as a whole while it is open. Canvases draw in 2D only; their `filter` knows no `url(#…)`.
- View transitions show pictures of the new state, not the live page, and scripts cannot pause CSS animations.
- `Intl` knows 62 locales and the calendars that count months as the Gregorian does. Without a locale it follows `LC_ALL`, `LC_MESSAGES` and `LANG`, the first that is set; `app.getLocale()` and `navigator.language` say the same. Words are split without a dictionary, which does not work for Thai, Chinese and Japanese, and Chinese is sorted by code point.
- `Temporal` has the ISO calendar only, and takes time zones from the system (`/usr/share/zoneinfo`).
- Packages with native addons do not work; `newww add` and the error at run time name what to use instead, such as `node:sqlite` for `better-sqlite3`.
- Node modules without an implementation: `http2` and `cluster`. `inspector` only says that it is not available. `node:test` has no coverage. Brotli is only decompressed. Public-key crypto knows P-256, P-384, Ed25519, X25519 and RSA, but no classic Diffie-Hellman.

## Conformance

test262: 51,314 of 51,375 tests pass, `Intl` and `Temporal` included; most of the others need calendars that we do not have. 665 tests of unfinished proposals and 2,071 of `Temporal` with other calendars are skipped.

Node's own tests for the modules below: 1,466 of 2,483 pass (59%). 57 are skipped, and those of V8, of Node's insides and of unplanned modules are left out. A file with one failing check counts as failed, and the tests are those of Node's main branch, newer than the version 22 that we follow.

| `assert` 3/13 | `buffer` 50/65 | `child_process` 80/104 | `crypto` 30/215 | `events` 31/37 | `fs` 285/360 |
|---|---|---|---|---|---|
| `http` 265/417 | `https` 37/70 | `net` 119/160 | `path` 8/17 | `process` 63/112 | `querystring` 3/5 |
| `readline` 9/16 | `stream` 175/236 | `string_decoder` 3/4 | `timers` 43/48 | `tls` 73/238 | `url` 31/39 |
| `util` 11/22 | `vm` 51/73 | `worker_threads` 68/128 | `zlib` 28/104 |  |  |

```sh
scripts/fetch-refs.sh                               # test262, html5lib-tests, QuickJS, web-platform-tests, the tests of Node
scripts/check.sh                                    # all our own tests; --engine adds all of test262
cargo run --release -p nw-test262 -- built-ins/Promise
cargo build --release -p nw-node --examples         # Node's tests need bwrap
target/release/examples/node_tests -v fs http
```

## `unsafe`

None in this repository; `unsafe_code` is denied for the whole workspace. Dependencies do use it.

## Dependencies

Crates do what is not the point of this project: `html5ever`, `cssparser` and `selectors` for parsing, `taffy` for flexbox and grid, `tiny-skia` for rasterizing, `skrifa` and friends for fonts, `rustls` for TLS, `winit` and `softbuffer` for windows. The only C code is in `ring`, and SQLite with the `sqlite` feature. See `AGENTS.md` for the rules.

## License

MIT. `crates/js` and `crates/regexp` contain code ported from [QuickJS](https://bellard.org/quickjs/), copyright Fabrice Bellard and Charlie Gordon; see `LICENSE-QUICKJS` there. The data of `Intl` in `crates/js` comes from the [Unicode CLDR](https://cldr.unicode.org/); see `LICENSE-UNICODE` there.
