'use strict';
// `newww check [folder]`: runs the project's own TypeScript 7, whose compiler is a native program.
// `types` has the type definitions of the newww module.
const fs = require('fs'), path = require('path');
const { spawnSync } = require('child_process');

// Without a tsconfig.json: the main script with what it loads, and everything in TypeScript.
const DEFAULTS = {
  target: 'esnext', module: 'preserve', lib: ['esnext', 'dom', 'dom.iterable'], jsx: 'react-jsx',
  allowJs: true, checkJs: true, resolveJsonModule: true, allowImportingTsExtensions: true,
  strict: false, skipLibCheck: true,
};

/** Plain scripts of pages are left out: without types, every use of the DOM would be an error. */
function defaults(root) {
  const manifest = path.join(root, 'package.json');
  const main = path.join(root, (fs.existsSync(manifest) && JSON.parse(fs.readFileSync(manifest, 'utf8')).main) || 'index.js');
  return {
    compilerOptions: DEFAULTS,
    files: /\.html?$/.test(main) || !fs.existsSync(main) ? [] : [main],
    include: [`${root}/**/*.ts`, `${root}/**/*.tsx`],
    exclude: [`${root}/**/node_modules`],
  };
}

function fail(message) {
  console.error(`newww: ${message}`);
  process.exit(1);
}

/** `node_modules/typescript` of the folder or one around it. */
function findTypeScript(dir) {
  const ts = path.join(dir, 'node_modules/typescript');
  if (fs.existsSync(ts)) return ts;
  const parent = path.dirname(dir);
  return parent === dir ? null : findTypeScript(parent);
}

async function main([folder = '.', ...args]) {
  const root = path.resolve(folder);
  if (!fs.statSync(root, { throwIfNoEntry: false })?.isDirectory()) fail(`'${root}' is not a folder`);
  const ts = findTypeScript(root);
  const version = ts && JSON.parse(fs.readFileSync(path.join(ts, 'package.json'), 'utf8')).version;
  if (!(parseInt(version, 10) >= 7)) fail(`type checking needs TypeScript 7${ts ? `, not ${version}` : ''}: newww add -D typescript @types/node`);
  // Where TypeScript's own `tsc` script looks for the native program.
  const { default: getExePath } = await import(path.join(ts, 'lib/getExePath.js'));
  const tsc = getExePath({ fs, path, module: require('module'), url: require('url') });

  // A config next to the packages, so that TypeScript finds their types from there.
  const temp = fs.mkdtempSync(path.join(path.dirname(ts), '.newww-check-'));
  const definitions = path.join(temp, 'newww.d.ts'), config = path.join(temp, 'tsconfig.json');
  fs.writeFileSync(definitions, types);
  const run = (content) => {
    if (!content.files.some((f) => path.basename(f) === 'newww.d.ts')) content.files.push(definitions);
    fs.writeFileSync(config, JSON.stringify(content));
    return spawnSync(tsc, ['-p', config, '--noEmit', ...args], { stdio: 'inherit' }).status ?? 1;
  };
  /** The project's config with our types among its files. Then those that it refers to. */
  const check = (file) => {
    const shown = spawnSync(tsc, ['-p', file, '--showConfig'], { encoding: 'utf8' });
    if (shown.status) { process.stdout.write(shown.stdout); return shown.status; }
    const { files = [], references = [] } = JSON.parse(shown.stdout), dir = path.dirname(file);
    const own = files.map((f) => path.resolve(dir, f));

    const codes = files.length ? [run({ extends: file, include: [], files: own, compilerOptions: { composite: false, incremental: false } })] : [];
    for (const r of references) {
      const to = path.resolve(dir, r.path);
      codes.push(check(fs.statSync(to).isDirectory() ? path.join(to, 'tsconfig.json') : to));
    }
    return Math.max(0, ...codes);
  };
  try {
    const own = path.join(root, 'tsconfig.json');
    process.exitCode = fs.existsSync(own) ? check(own) : run(defaults(root));
  } finally {
    fs.rmSync(temp, { recursive: true });
  }
}
main(process.argv.slice(1)).catch((e) => fail(e.message));
