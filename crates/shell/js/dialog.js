// Message boxes and file dialogs: small windows drawn by newww itself.
'use strict';

const { BrowserWindow, nativeTheme, app } = require('newww');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { spawnSync } = require('child_process');
const info = native('ui').appInfo();

const esc = (s) => String(s).replace(/[&<>"]/g, (c) => `&#${c.charCodeAt(0)};`);

const CSS = `
  * { box-sizing: border-box }
  html { font: 14px system-ui, sans-serif; background: var(--bg); color: var(--fg); cursor: default;
    --bg: #fff; --fg: #1f2328; --soft: #66707b; --line: #d5d9de; --field: #fff; --hover: #f1f3f5; --accent: #2f6fed }
  html.dark { --bg: #26282c; --fg: #e8eaed; --soft: #a0a7b0; --line: #44484f; --field: #1d1f22; --hover: #33363c }
  body { margin: 0; height: 100vh; display: flex; flex-direction: column }
  button { font: inherit; padding: 6px 16px; border-radius: 7px; border: 1px solid var(--line); background: var(--field); color: inherit }
  button:hover { background: var(--hover) }
  button.main { background: var(--accent); border-color: var(--accent); color: #fff }
  button:disabled { opacity: .5 }
  button:focus-visible, input:focus { outline: 2px solid color-mix(in srgb, var(--accent) 55%, transparent); outline-offset: 1px }
  footer { display: flex; justify-content: flex-end; gap: 8px; padding: 12px 16px; align-items: center }
  input:not([type]), select { font: inherit; padding: 6px 9px; border-radius: 7px; border: 1px solid var(--line); background: var(--field); color: inherit }
`;

/** Shows `body`, whose script calls `done(value)`; resolves with it, or `fallback` if closed. */
function ask(parent, { title, width, height, body, script, data, resizable = false, handlers = {} }, fallback) {
  return new Promise((resolve) => {
    let result = fallback;
    const win = new BrowserWindow({ title, width, height, resizable, parent, modal: !!parent, _internal: true, webPreferences: { nodeIntegration: true } });
    win.webContents.ipc.on('done', (_e, value) => {
      result = value;
      win.destroy();
    });
    for (const name in handlers) win.webContents.ipc.handle(name, (_e, ...args) => handlers[name](...args));
    win.on('closed', () => resolve(result));
    win.loadHTML(`<!doctype html><html class="${nativeTheme.shouldUseDarkColors ? 'dark' : ''}"><title>${esc(title)}</title>
<style>${CSS}</style><body>${body}<script>{
const { ipcRenderer } = require('newww');
const done = (v) => ipcRenderer.send('done', v);
const ask = (name, ...args) => ipcRenderer.invoke(name, ...args);
const $ = (s) => document.querySelector(s);
const data = ${JSON.stringify(data ?? null).replace(/</g, '\\u003c')};
(${script})({ done, ask, $, data });
}</script>`);
  });
}

/** The parent window is optional in all of Electron's dialog functions. */
const args = (win, options) => (win instanceof BrowserWindow ? [win, options ?? {}] : [undefined, win ?? {}]);

const ICONS = {
  info: ['#2f6fed', 'i'],
  question: ['#2f6fed', '?'],
  warning: ['#d98a00', '!'],
  error: ['#d13438', '×'],
};

function showMessageBox(win, options) {
  const [parent, o] = args(win, options);
  const buttons = o.buttons?.length ? o.buttons : ['OK'];
  const main = o.defaultId ?? 0;
  const cancel = o.cancelId ?? Math.max(0, buttons.findIndex((b) => /^(cancel|no)$/i.test(b)));
  const icon = ICONS[o.type];
  const lines = String(o.message ?? '').length / 46 + String(o.detail ?? '').length / 52 + String(o.detail ?? '').split('\n').length;
  return ask(
    parent,
    {
      title: o.title || app.name,
      width: 440,
      height: Math.min(560, 118 + Math.ceil(lines) * 20 + (o.checkboxLabel ? 30 : 0)),
      body: `
<style>
  main { flex: 1; display: flex; gap: 14px; padding: 20px 20px 4px; overflow: auto }
  .icon { flex: none; width: 34px; height: 34px; border-radius: 50%; color: #fff; font: 700 20px/34px system-ui; text-align: center }
  h1 { font-size: 15px; margin: 6px 0 6px; line-height: 1.35; overflow-wrap: anywhere }
  p { margin: 0; color: var(--soft); white-space: pre-wrap; line-height: 1.45; overflow-wrap: anywhere }
  label { display: flex; gap: 8px; align-items: center; margin-top: 12px }
</style>
<main>${icon ? `<div class=icon style="background:${icon[0]}">${icon[1]}</div>` : ''}
<div><h1>${esc(o.message ?? '')}</h1>${o.detail ? `<p>${esc(o.detail)}</p>` : ''}
${o.checkboxLabel ? `<label><input type=checkbox id=check ${o.checkboxChecked ? 'checked' : ''}>${esc(o.checkboxLabel)}</label>` : ''}</div></main>
<footer>${buttons.map((b, i) => `<button data-i=${i} class="${i === main ? 'main' : ''}">${esc(b)}</button>`).reverse().join('')}</footer>`,
      data: { main, cancel },
      script: ({ done, $, data }) => {
        const answer = (i) => done({ response: i, checkboxChecked: !!$('#check')?.checked });
        for (const b of document.querySelectorAll('button')) b.onclick = () => answer(+b.dataset.i);
        $(`[data-i="${data.main}"]`)?.focus();
        addEventListener('keydown', (e) => e.key === 'Escape' && answer(data.cancel));
      },
    },
    { response: cancel, checkboxChecked: !!o.checkboxChecked },
  );
}

function showErrorBox(title, content) {
  console.error(`${title}: ${content}`);
  showMessageBox({ type: 'error', title, message: title, detail: content });
}

async function list(dir) {
  const entries = await fs.promises.readdir(dir, { withFileTypes: true });
  const items = await Promise.all(
    entries.map(async (e) => {
      const stat = await fs.promises.stat(path.join(dir, e.name)).catch(() => null);
      return { name: e.name, dir: !!stat?.isDirectory(), size: stat?.size ?? 0, time: stat?.mtimeMs ?? 0 };
    }),
  );
  items.sort((a, b) => b.dir - a.dir || a.name.localeCompare(b.name));
  return { dir, parent: path.dirname(dir), items };
}

function fileDialog(parent, o, save) {
  const props = o.properties ?? ['openFile'];
  const folders = !save && props.includes('openDirectory');
  let start = o.defaultPath ? path.resolve(o.defaultPath) : os.homedir();
  let name = '';
  if (!fs.existsSync(start) || !fs.statSync(start).isDirectory()) {
    name = path.basename(start);
    start = path.dirname(start);
  }
  return ask(
    parent,
    {
      title: o.title || (save ? 'Save File' : folders ? 'Open Folder' : 'Open File'),
      width: 720,
      height: 480,
      resizable: true,
      body: `
<style>
  header { display: flex; gap: 8px; padding: 12px 16px; border-bottom: 1px solid var(--line) }
  header input { flex: 1; min-width: 0 }
  main { flex: 1; display: flex; min-height: 0 }
  nav { width: 150px; flex: none; padding: 8px; border-right: 1px solid var(--line); overflow: auto }
  nav div, li { padding: 5px 9px; border-radius: 6px; white-space: nowrap }
  nav div:hover, li:hover { background: var(--hover) }
  ul { flex: 1; margin: 0; padding: 8px; list-style: none; overflow: auto; min-width: 0 }
  li { display: flex; gap: 10px }
  li.on { background: var(--accent); color: #fff }
  li.off { opacity: .45 }
  li b { flex: 1; font-weight: 400; overflow: hidden; text-overflow: ellipsis }
  li i { font-style: normal; width: 16px; color: #e0a030 }
  li span { color: var(--soft); font-size: 12px } li.on span { color: #dce7ff }
  footer { border-top: 1px solid var(--line) } footer input { flex: 1 }
</style>
<header><button id=up title="Parent folder">↑</button><input id=dir spellcheck=false></header>
<main><nav></nav><ul></ul></main>
<footer>${save ? '<input id=name spellcheck=false>' : '<span style="flex:1"></span>'}
<select id=filter hidden></select><button id=cancel>Cancel</button><button id=ok class=main></button></footer>`,
      data: {
        save,
        folders,
        multi: props.includes('multiSelections'),
        hidden: props.includes('showHiddenFiles'),
        files: save || props.includes('openFile') || !folders,
        filters: o.filters ?? [],
        ok: o.buttonLabel || (save ? 'Save' : 'Open'),
        start,
        name,
        sep: path.sep,
        places: [['Home', os.homedir()], ...['Desktop', 'Documents', 'Downloads', 'Pictures'].map((n) => [n, path.join(os.homedir(), n)]), ['Computer', path.parse(os.homedir()).root]].filter((p) => fs.existsSync(p[1])),
      },
      handlers: { list, exists: (p) => fs.existsSync(p) },
      script: ({ done, ask, $, data }) => {
        let cur = { dir: data.start, parent: data.start, items: [] };
        let picked = new Set();
        const ul = $('ul');
        const join = (n) => (n.startsWith(data.sep) ? n : cur.dir.endsWith(data.sep) ? cur.dir + n : cur.dir + data.sep + n);
        const size = (n) => {
          for (const u of ['B', 'KB', 'MB', 'GB']) {
            if (n < 1000 || u === 'GB') return `${n < 10 && u !== 'B' ? n.toFixed(1) : Math.round(n)} ${u}`;
            n /= 1000;
          }
        };
        const allowed = (item) => {
          if (item.dir) return true;
          if (!data.files) return false;
          const f = data.filters[$('#filter').value || 0];
          return !f || f.extensions.includes('*') || f.extensions.some((x) => item.name.toLowerCase().endsWith('.' + x.toLowerCase()));
        };
        const update = () => {
          for (const li of ul.children) li.classList.toggle('on', picked.has(li.item.name));
          $('#ok').disabled = data.save ? !$('#name').value : !picked.size && !data.folders;
        };
        const show = () => {
          ul.replaceChildren();
          for (const item of cur.items) {
            if (!data.hidden && item.name.startsWith('.')) continue;
            const li = document.createElement('li');
            li.item = item;
            if (!allowed(item)) li.className = 'off';
            for (const [tag, text] of [['i', item.dir ? '■' : ''], ['b', item.name], ['span', item.dir ? '' : size(item.size)]]) {
              li.appendChild(document.createElement(tag)).textContent = text;
            }
            ul.append(li);
          }
          update();
        };
        const go = async (dir) => {
          try {
            cur = await ask('list', dir);
          } catch (e) {
            $('#dir').value = cur.dir;
            return;
          }
          picked.clear();
          $('#dir').value = cur.dir;
          ul.scrollTop = 0;
          show();
        };
        const accept = async () => {
          const names = [...picked];
          const first = cur.items.find((i) => i.name === names[0]);
          if (!data.save && !data.folders && names.length === 1 && first?.dir) return go(join(first.name));
          if (!data.save) return done({ canceled: false, filePaths: names.length ? names.map(join) : [cur.dir] });
          let name = $('#name').value;
          const ext = data.filters[$('#filter').value || 0]?.extensions[0];
          if (ext && ext !== '*' && !/\.[^.]+$/.test(name)) name += '.' + ext;
          if ((await ask('exists', join(name))) && !confirm(`"${name}" already exists. Replace it?`)) return;
          done({ canceled: false, filePath: join(name) });
        };
        ul.addEventListener('mousedown', (e) => {
          const item = e.target.closest('li')?.item;
          if (!item || !allowed(item)) return;
          if (!(data.multi && e.ctrlKey)) picked.clear();
          if (data.save) {
            if (!item.dir) $('#name').value = item.name;
          }
          if (!data.save || item.dir) picked.add(item.name);
          update();
        });
        ul.addEventListener('dblclick', (e) => {
          const item = e.target.closest('li')?.item;
          if (item?.dir) go(join(item.name));
          else if (item && allowed(item)) accept();
        });
        for (const [label, dir] of data.places) {
          const div = $('nav').appendChild(document.createElement('div'));
          div.textContent = label;
          div.onclick = () => go(dir);
        }
        if (data.filters.length) {
          $('#filter').hidden = false;
          data.filters.forEach((f, i) => $('#filter').add(new Option(f.name, i)));
          $('#filter').onchange = show;
        }
        $('#ok').textContent = data.ok;
        $('#ok').onclick = accept;
        $('#up').onclick = () => go(cur.parent);
        $('#cancel').onclick = () => close();
        $('#dir').onkeydown = (e) => e.key === 'Enter' && go(e.target.value);
        if (data.save) {
          $('#name').value = data.name;
          $('#name').oninput = update;
          $('#name').onkeydown = (e) => e.key === 'Enter' && e.target.value && accept();
          $('#name').focus();
        }
        addEventListener('keydown', (e) => e.key === 'Escape' && close());
        go(data.start);
      },
    },
    save ? { canceled: true, filePath: '' } : { canceled: true, filePaths: [] },
  );
}

/** Extensions for the types an `<input type=file>` may accept. */
const TYPES = {
  'image/*': ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'avif', 'bmp', 'ico'],
  'audio/*': ['mp3', 'wav', 'ogg', 'flac', 'm4a'],
  'video/*': ['mp4', 'webm', 'mkv', 'mov'],
  'text/*': ['txt', 'md', 'csv', 'html', 'css', 'js', 'json', 'xml'],
  'application/json': ['json'],
  'application/pdf': ['pdf'],
};

/** The dialog in a process of its own, while this one waits. */
function wait(name, win, options) {
  const [, o] = args(win, options);
  if (info.headless) throw new Error(`dialog.${name}Sync needs a display`);
  const { stdout } = spawnSync(process.execPath, ['--ask', name, JSON.stringify(o), ''], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] });
  return JSON.parse(stdout || '{}');
}

/** Runs in a process of its own for `wait` and the page functions `alert`, `confirm` and `prompt`. */
async function answer(kind, text, value) {
  await app.whenReady();
  app.on('window-all-closed', () => {});
  if (kind.startsWith('show')) {
    process.stdout.write(JSON.stringify(await module.exports[kind](JSON.parse(text))));
    app.exit(0);
  }
  if (kind === 'files') {
    const { multiple, directory, save, accept } = JSON.parse(text);
    const properties = [directory ? 'openDirectory' : 'openFile', multiple && 'multiSelections'].filter(Boolean);
    const extensions = accept.flatMap((a) => (a[0] === '.' ? a.slice(1) : TYPES[a] ?? TYPES[a.split('/')[0] + '/*'] ?? []));
    const filters = extensions.length ? [{ name: extensions.map((e) => '.' + e).join(' '), extensions }, { name: 'All files', extensions: ['*'] }] : [];
    // The page suggests a name, but not a folder.
    const defaultPath = save ? path.join(os.homedir(), path.basename(value) || 'Untitled') : undefined;
    const { canceled, filePaths, filePath } = await fileDialog(undefined, { title: save ? 'Save' : 'Open', properties, filters, defaultPath }, save);
    process.stdout.write(save ? (filePath ?? '') : filePaths.join('\0'));
    app.exit(canceled ? 1 : 0);
  }
  if (kind !== 'prompt') {
    const buttons = kind === 'alert' ? ['OK'] : ['OK', 'Cancel'];
    const { response } = await showMessageBox({ message: text, buttons, cancelId: buttons.length - 1 });
    app.exit(response);
  }
  const typed = await ask(
    undefined,
    {
      title: app.name,
      width: 440,
      height: 150 + Math.floor(text.length / 48) * 20,
      body: `<form style="flex:1;padding:18px 18px 0;display:grid;align-content:start;gap:10px"><label for=v>${esc(text)}</label><input id=v></form>
<footer><button id=cancel>Cancel</button><button id=ok class=main>OK</button></footer>`,
      data: value,
      script: ({ done, $, data }) => {
        $('#v').value = data;
        $('#v').select();
        $('#v').focus();
        $('#ok').onclick = () => done($('#v').value);
        $('form').onsubmit = (e) => (e.preventDefault(), done($('#v').value));
        $('#cancel').onclick = () => done(null);
        addEventListener('keydown', (e) => e.key === 'Escape' && done(null));
      },
    },
    null,
  );
  if (typed !== null) process.stdout.write(typed + '\n');
  app.exit(typed === null ? 1 : 0);
}

module.exports = {
  answer,
  showMessageBox,
  showErrorBox,
  showOpenDialog: (win, options) => fileDialog(...args(win, options), false),
  showSaveDialog: (win, options) => fileDialog(...args(win, options), true),
  showMessageBoxSync: (win, options) => wait('showMessageBox', win, options).response,
  showOpenDialogSync(win, options) {
    const { filePaths } = wait('showOpenDialog', win, options);
    return filePaths?.length ? filePaths : undefined;
  },
  showSaveDialogSync: (win, options) => wait('showSaveDialog', win, options).filePath ?? '',
};
