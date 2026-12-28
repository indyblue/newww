import { h, type TargetedEvent } from 'preact';
import { useEffect, useState } from 'preact/hooks';
import type { Archive, Message, Query } from './types';
import type { Mail } from './model';
import { Dialog } from './dialogs.ts';
import { icon } from './icons.ts';
import { archivePath, validatePath } from './archive.ts';

type Props = { mail: Mail; close(): void };
const option = (value: string, label: string) => h('option', { value }, label);
type Change = TargetedEvent<HTMLSelectElement>;

export function CopyDialog({ mail, message, close }: Props & { message: Message }) {
  const from = mail.source(message);
  const accounts = [mail.local, ...(from.account === mail.local ? mail.live.value : [from.account])];
  const [account, choose] = useState(mail.local);
  const [error, setError] = useState('');
  const paths = account.paths().filter(path => from.account !== account || path !== from.path);
  const preferred = account === mail.local ? 'Archives' : 'Inbox';
  paths.sort((a, b) => Number(b === preferred) - Number(a === preferred));
  function submit(e: TargetedEvent<HTMLFormElement>) {
    e.preventDefault();
    const values = new FormData(e.currentTarget);
    const path = String(values.get('new') || values.get('folder') || '').trim();
    try {
      validatePath(path);
      if (account === from.account && from.path === path) throw new Error('Choose a different folder.');
      void mail.act({ op: 'copy', source: mail.ref(message), target: { account: account.identity, path } });
      close();
    } catch (err) { setError(String(err)); }
  }
  return h(Dialog, { id: 'copyDialog', title: 'Copy message', close },
    h('p', { class: 'subject' }, message.subject),
    h('form', { onSubmit: submit },
      h('label', null, 'Destination', h('select', { id: 'destination', value: String(account.index),
        onChange: (e: Change) => choose(accounts.find(a => a.index === Number(e.currentTarget.value))!) },
        accounts.map(a => option(String(a.index), a.name)))),
      h('label', null, 'Folder', h('select', { name: 'folder', key: account.index, id: 'copyFolder' },
        paths.map(path => option(path, path)))),
      account === mail.local && h('label', null, 'Or create', h('input', { name: 'new', placeholder: 'Folder/subfolder', id: 'newFolder' })),
      error && h('p', { class: 'error' }, error),
      h('footer', null, h('button', { id: 'confirmCopy', type: 'submit', class: 'primary' }, icon('copy'), 'Copy'),
        'The original stays in ' + from.path + '.')));
}

export function ArchiveDialog({ mail, close }: Props) {
  const initial = mail.list.current.value;
  const [account, choose] = useState(initial?.validity ? mail.source(initial).account : mail.list.folder.value.account);
  const [rule, set] = useState(mail.rule(account));
  const [error, setError] = useState('');
  const accounts = [...mail.live.value, mail.local];
  const example = () => {
    try { return archivePath(rule, 'Inbox/Later', initial?.date ?? new Date().toISOString()); }
    catch (err) { return String(err); }
  };
  async function save() {
    try { await mail.bridge.preferences(account.identity, rule); close(); }
    catch (err) { setError(String(err)); }
  }
  return h(Dialog, { id: 'archiveDialog', title: 'Archive options', close },
    h('label', null, 'Account', h('select', { value: String(account.index), onChange: (e: Change) => {
      const next = accounts.find(a => a.index === Number(e.currentTarget.value))!;
      choose(next); set(mail.rule(next)); setError('');
    } }, accounts.map(a => option(String(a.index), a.name)))),
    h('label', null, 'Group by', h('select', { id: 'group', value: rule.mode,
      onChange: (e: Change) => set({ ...rule, mode: e.currentTarget.value as Archive['mode'] }) },
      option('flat', 'Single folder'), option('year', 'Year'), option('month', 'Year and month'), option('off', 'Disable archiving'))),
    rule.mode !== 'off' && h('div', null,
      account !== mail.local && h('label', null, 'Move to', h('select', { id: 'archiveLocation', value: rule.local ? 'local' : 'server',
        onChange: (e: Change) => set({ ...rule, local: e.currentTarget.value === 'local' }) },
        option('server', 'This account'), option('local', 'Local Folders'))),
      h('label', null, 'Archive folder', h('input', { id: 'archiveBase', value: rule.base,
        onInput: (e: TargetedEvent<HTMLInputElement>) => set({ ...rule, base: e.currentTarget.value }) })),
      h('label', null, h('input', { type: 'checkbox', id: 'preserve', checked: rule.preserve,
        onChange: (e: TargetedEvent<HTMLInputElement>) => set({ ...rule, preserve: e.currentTarget.checked }) }),
        'Keep original folder structure'),
      h('p', { id: 'ready' }, 'Example · ' + example()),
      rule.local && account !== mail.local && h('p', null, 'Local archiving removes the server message after saving the complete local copy.')),
    error && h('p', { class: 'error' }, error),
    h('footer', null, h('button', { class: 'primary', id: 'saveArchive', onClick: save }, 'Save options'),
      'Applies to future moves with A.'));
}

export function ServerSearch({ mail }: { mail: Mail }) {
  const folder = mail.list.folder.value;
  const [advanced, setAdvanced] = useState(false);
  const live = mail.live.value;
  const [scope, setScope] = useState(folder.account.remote ? String(folder.account.index) : 'all');
  const accounts = scope === 'all' ? live : scope === 'folder' ? [folder.account] : live.filter(a => a.index === Number(scope));
  const gmail = accounts.every(a => a.identity?.provider === 'gmail');
  const results = mail.list.results.value;
  const [error, setError] = useState('');
  function submit(e: TargetedEvent<HTMLFormElement>) {
    e.preventDefault();
    const values = new FormData(e.currentTarget);
    const text = String(values.get('text')).trim();
    const query: Query = { text, field: values.get('field') as Query['field'], flag: (values.get('flag') || 'ALL') as Query['flag'],
      since: String(values.get('since') ?? ''), before: String(values.get('before') ?? '') };
    if (!text && !query.since && !query.before && query.flag === 'ALL') return setError('Enter a term or select a filter.');
    if (query.field === 'X-GM-RAW' && !gmail) return setError('Select a Gmail account to use Gmail syntax.');
    setError('');
    mail.search(query, accounts, scope === 'folder' ? folder.path : undefined);
  }
  return h('form', { id: 'remoteSearch', onSubmit: submit },
    h('div', { class: 'toolbar' }, icon('search'),
      h('input', { id: 'terms', name: 'text', placeholder: 'Search server mail  ·  Ctrl+K', maxLength: 500 }),
      h('select', { name: 'field', title: 'Search field', id: 'field' },
        option('TEXT', 'All text'), option('SUBJECT', 'Subject'), option('FROM', 'From'), option('TO', 'To'), option('BODY', 'Body'),
        gmail && !mail.fake && option('X-GM-RAW', 'Gmail syntax')),
      h('select', { title: 'Search in', value: scope, id: 'scope', onChange: (e: Change) => setScope(e.currentTarget.value) },
        folder.account.remote && option('folder', 'This folder'), live.map(a => option(String(a.index), a.name)), option('all', 'All accounts')),
      h('button', { type: 'button', id: 'filters', 'aria-pressed': advanced, onClick: () => setAdvanced(!advanced) }, icon('filter'), advanced ? 'Clear filters' : 'Filters'),
      h('button', { type: 'submit', class: 'primary', id: 'runSearch' }, 'Search'),
      results && h('button', { type: 'button', id: 'exitSearch', title: 'Close search', onClick: () => mail.open(folder) }, icon('x'))),
    advanced && h('div', { class: 'toolbar' },
      h('select', { name: 'flag', id: 'flag' }, option('ALL', 'Any status'), option('UNSEEN', 'Unread'), option('SEEN', 'Read'), option('FLAGGED', 'Starred')),
      'Since', h('input', { name: 'since', placeholder: 'YYYY-MM-DD' }),
      'Before', h('input', { name: 'before', placeholder: 'YYYY-MM-DD' })),
    error && h('div', { class: 'error' }, error));
}

export function useShortcuts(mail: Mail, copy: (message: Message) => void) {
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (e.defaultPrevented || e.repeat || e.isComposing || e.altKey || e.metaKey || document.querySelector('dialog[open]')) return;
      const k = e.key.toLowerCase();
      if (e.ctrlKey && k === 'k' && !e.shiftKey) {
        const field = document.querySelector<HTMLInputElement>('#terms');
        if (field) { e.preventDefault(); field.focus(); field.select?.(); }
        return;
      }
      if (document.activeElement?.matches('input,select,textarea,[contenteditable]')) return;
      const m = mail.list.current.value;
      if (!m || e.shiftKey || e.ctrlKey) return;
      if (k === 'm' || k === 'a') {
        e.preventDefault();
        mail.change(m, k === 'm' ? 'mark' : 'archive');
      } else if (k === 'c' && m.validity) {
        e.preventDefault();
        copy(m);
      }
    }
    document.addEventListener('keydown', key);
    return () => document.removeEventListener('keydown', key);
  }, [mail, copy]);
}
