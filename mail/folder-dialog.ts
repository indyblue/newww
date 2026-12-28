import { h, type TargetedEvent } from 'preact';
import { useState } from 'preact/hooks';
import type { Mail } from './model';
import type { FolderSettings } from './types';
import { Dialog } from './dialogs.ts';
import { limits, liveSlots } from './watch.ts';

type Change = TargetedEvent<HTMLSelectElement>;
export function FolderDialog({ mail, close }: { mail: Mail; close(): void }) {
  const accounts = [...mail.live.value, mail.local];
  const [index, choose] = useState(mail.list.folder.value.account.index);
  const [edits, setEdits] = useState<Record<number, FolderSettings>>({});
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const account = accounts.find(a => a.index === index) ?? mail.local;
  account.revision.value;
  const paths = account.allPaths();
  const saved = edits[index] ?? mail.folderSettings(account);
  const valid = (p: string) => !!account.find(p)?.selectable;
  const settings = { ...saved, hidden: saved.hidden.filter(p => paths.includes(p)),
    live: saved.live.filter(valid), poll: saved.poll.filter(valid) };
  const { hidden, poll, live, limit } = settings;
  const slots = liveSlots(settings);
  const overflow = live.slice(slots);
  function edit(change: Partial<FolderSettings>) {
    setEdits({ ...edits, [index]: { ...settings, ...change } });
  }
  function visible(path: string) {
    return !hidden.some(p => path === p || path.startsWith(p + '/'));
  }
  function toggle(path: string) {
    const show = !visible(path);
    edit({ hidden: paths.filter(p => {
      if (p === path || p.startsWith(path + '/')) return !show;
      if (show && path.startsWith(p + '/')) return false;
      return !visible(p);
    }) });
  }
  function watch(path: string, mode: string) {
    const update = (list: string[], value: string) => mode === value ? [...list, path] : list.filter(p => p !== path);
    edit({ live: update(live, 'live'), poll: update(poll, 'poll') });
  }
  async function save() {
    setBusy(true);
    try {
      for (const a of accounts) {
        const change = a === account ? settings : edits[a.index];
        if (change) await mail.bridge.folders(a.identity, change);
      }
      close();
    } catch (e) { setError(String(e)); setBusy(false); }
  }
  return h(Dialog, { id: 'folderDialog', title: 'Folders', close },
    h('label', null, 'Account', h('select', { id: 'folderAccount', value: String(index),
      onChange: (e: Change) => choose(Number(e.currentTarget.value)) },
      accounts.map(a => h('option', { value: String(a.index) }, a.name)))),
    account.remote && h('label', null, 'Maximum connections', h('select', { id: 'connectionLimit', value: String(limit),
      onChange: (e: Change) => edit({ limit: Number(e.currentTarget.value) }) },
      limits.map(n => h('option', { value: String(n) }, n === 5 ? '5 (default)' : String(n))))),
    account.remote && h('p', null, 'Three slots stay available for mail, indexing and search. ',
      overflow.length ? 'Folders marked “Every minute” exceed the Live limit. Raise the limit or choose fewer Live folders.' :
        'Live uses one connection per folder. Minute checks share one.'),
    h('div', { class: 'line folder-head' }, h('span', { class: 'fill' }, 'Show in sidebar'),
      h('button', { id: 'showAll', onClick: () => edit({ hidden: [] }) }, 'Show all'), account.remote && 'Check for changes'),
    h('div', { class: 'scroll folder-options', key: index }, paths.map(path => {
      const folder = account.folder(path);
      return h('div', { key: path, class: 'line folder-option' },
        h('label', { title: path, class: 'fill' },
          h('input', { type: 'checkbox', 'data-show': path, checked: visible(path), onChange: () => toggle(path) }),
          h('span', { style: 'margin-left:' + Math.min(84, (path.split('/').length - 1) * 15) + 'px' }, folder.name)),
        overflow.includes(path) && h('small', null, 'Every minute'),
        account.remote && folder.selectable && h('select', { 'data-watch': path, 'aria-label': 'Check ' + path,
          value: live.includes(path) ? 'live' : poll.includes(path) ? 'poll' : 'manual',
          onChange: (e: Change) => watch(path, e.currentTarget.value) },
          h('option', { value: 'manual' }, 'Manual'), h('option', { value: 'live' }, 'Live'),
          h('option', { value: 'poll' }, 'Every minute')));
    })),
    error && h('p', { class: 'error' }, error),
    h('footer', null, h('button', { id: 'saveFolders', class: 'primary', onClick: save, disabled: busy }, 'Save'),
      account.remote ? 'Save restarts checks. Hidden folders can still be watched.' : 'Hiding folders keeps their mail.'));
}
