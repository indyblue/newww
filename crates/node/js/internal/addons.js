'use strict';
// Packages with native addons (.node files), which cannot be loaded here, and what works instead.
const path = require('path');
const { codedError } = require('internal/errors');

const sqlite = () => `node:sqlite${require('module').isBuiltin('node:sqlite') ? '' : ' (in builds of newww with `--features sqlite`)'}`;
const INSTEAD = {
  'better-sqlite3': sqlite, 'better-sqlite3-multiple-ciphers': sqlite, sqlite3: sqlite, '@vscode/sqlite3': sqlite, libsql: sqlite,
  keytar: "safeStorage of require('electron'), and a file for what it encrypts",
  bcrypt: 'bcryptjs, or scrypt of node:crypto', argon2: 'scrypt of node:crypto', '@node-rs/bcrypt': 'bcryptjs', '@node-rs/argon2': 'scrypt of node:crypto',
  sharp: "nativeImage of require('electron') to crop and resize", canvas: 'a <canvas> in a page', '@napi-rs/canvas': 'a <canvas> in a page',
  'node-sass': 'sass', '@parcel/watcher': 'fs.watch with `recursive`, or chokidar', iconv: 'iconv-lite', re2: 'RegExp', 'zlib-sync': 'node:zlib', snappy: 'snappyjs',
  '@swc/core': 'builds of newww with `--features typescript`, which load .ts and .tsx files', 'node-pty': 'child_process, which has no terminals but runs the same programs',
  rollup: '`"overrides": { "rollup": "npm:@rollup/wasm-node@4" }` in package.json, with builds of newww with `--features wasm`,',
  rolldown: 'vite 6 or 7 with the WebAssembly build of rollup, or esbuild,',
  leveldown: 'memory-level or node:sqlite', 'classic-level': 'memory-level or node:sqlite', bufferutil: 'ws without it', 'utf-8-validate': 'ws without it',
  'electron-clipboard-ex': "clipboard of require('electron')", 'node-mac-permissions': "systemPreferences of require('electron')", 'xxhash-addon': 'xxhash-wasm',
};
/** Packages that look for the addon of the package that asks them. */
const LOADERS = ['bindings', 'node-gyp-build', 'node-gyp-build-optional-packages', '@mapbox/node-pre-gyp'];
const PLATFORM = /[-/](linux|darwin|win32|freebsd|android|linuxmusl)-(x64|arm64|arm|ia32|riscv64|ppc64|s390x)(-\w+)?$/;

/** The package a file belongs to. Those with a build for one platform count as the one they are for. */
function packageOf(file) {
  const m = /.*[\\/]node_modules[\\/]((?:@[^\\/]+[\\/])?[^\\/]+)/.exec(file);
  if (m) return m[1].replace('\\', '/').replace(PLATFORM, '').replace(/^@img\/sharp$/, 'sharp');
  return path.basename(file, '.node');
}
function advice(name) {
  const other = Object.hasOwn(INSTEAD, name) ? INSTEAD[name] : null;
  const what = typeof other === 'function' ? other() : other;
  return `${name} needs a native addon, which newww cannot load. ${what ? `Use ${what} instead.` : 'Look for a package in plain JavaScript or WebAssembly.'}`;
}
const addonError = (file, code = 'ERR_DLOPEN_FAILED') => codedError(Error, code, `${advice(packageOf(file))} (${file})`);

/** Stands in for the packages above, so that the error is not only about files they did not find. */
function loader(module) {
  const f = (from) => { throw addonError(typeof from === 'string' && path.isAbsolute(from) ? path.join(from, 'binding.node') : module.parent?.filename ?? module.filename); };
  return Object.assign(f, { path: f, resolve: f });
}
/** Whether an installed package needs an addon: by what npm knows about it, and its folder. */
function needsAddon({ name, dependencies, optionalDependencies }, dir) {
  const fs = require('fs');
  if ([dependencies, optionalDependencies].some((d) => d && LOADERS.some((l) => Object.hasOwn(d, l)))) return true;
  if (fs.existsSync(path.join(dir, 'binding.gyp'))) return true;
  return PLATFORM.test(name) && fs.readdirSync(dir).some((f) => f.endsWith('.node'));
}
module.exports = { addonError, advice, loader, needsAddon, packageOf };
