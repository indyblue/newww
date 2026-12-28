import { h, type TargetedInputEvent } from 'preact';
import { useEffect, useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Message } from './types';
import { keyOf, type Mail } from './model.ts';
import { icon, tool, type Icon } from './icons.ts';

export function Inbox({ mail }: { mail: Mail }) {
  const { list } = mail;
  const folder = list.folder.value;
  const remote = !!folder.account.remote;
  const messages = list.visible.value.rows;
  const results = list.results.value;
  const paged = remote && !results;
  const [offset, setOffset] = useState(0);
  const start = paged ? Math.min(offset, Math.max(0, Math.ceil(messages.length / 50) - 1) * 50) : 0;
  const page = paged ? messages.slice(start, start + 50) : messages;
  function changePage(next: number) {
    mail.clearSelection();
    setOffset(next);
  }
  const filter = list.filter.value;
  const rows = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    setOffset(0);
    if (rows.current) rows.current.scrollTop = 0;
  }, [folder, filter, paged]);
  const indexed = folder.messages.value.length;
  const total = folder.total.value;
  const partial = paged && total !== undefined && indexed < total;
  const [filtering, setFiltering] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (document.querySelector('dialog[open]') || document.activeElement?.matches('input,select,textarea,[contenteditable]')) return;
      if (e.key !== '/' && !(e.ctrlKey && e.shiftKey && e.key.toLowerCase() === 'k')) return;
      e.preventDefault();
      setFiltering(true);
      search.current?.focus();
    }
    document.addEventListener('keydown', key);
    return () => document.removeEventListener('keydown', key);
  }, []);
  useEffect(() => { if (filtering) search.current?.focus(); }, [filtering]);
  function toggleFilter() {
    if (filtering) list.search('');
    setFiltering(!filtering);
  }
  return h('section', { class: 'inbox' },
    h('header', null,
      h('h1', { id: 'title', title: folder.path }, results ? 'Results' : folder.name),
      h('span', { id: 'count' }, results ? results.length + (mail.searching.value ? ' · searching…' : ' found') : remote ? (total === undefined ? '' : partial && indexed > 0 ? indexed + ' / ' + total : total + ' messages') :
        messages.length + (messages.length === 1 ? ' Message' : ' Messages')),
      h('span', { class: 'fill' }),
      h('button', { id: 'quick', onClick: toggleFilter, 'aria-pressed': filtering }, icon('filter'), 'Quick Filter'),
      !results && tool('refresh', 'Refresh folder', () => void mail.check(folder), 'refresh', !folder.account.mailbox)),
    filtering && h('div', { class: 'search' }, icon('search'),
      h('input', { id: 'search', ref: search, placeholder: 'Filter this folder', value: list.filter.value,
        onInput: (e: TargetedInputEvent<HTMLInputElement>) => {
          const selected = list.current.value;
          list.search(e.currentTarget.value);
          if (selected?.validity && !list.visible.value.rows.slice(0, paged ? 50 : undefined).includes(selected)) mail.clearSelection();
        },
        onKeyDown: (e: KeyboardEvent) => { if (e.key === 'Escape') toggleFilter(); } }),
      tool('x', 'Close filter', toggleFilter)),
    h('div', { class: 'scroll', id: 'messages', ref: rows, key: folder.account.index + ':' + folder.path + ':' + start },
      page.length ? page.map(m => h('button', {
        class: 'message' + (list.current.value === m ? ' chosen' : '') + (m.unread ? ' unread' : ''),
        key: keyOf(m), 'data-id': m.id, onClick: () => void mail.select(m),
      },
      h('div', { class: 'line' }, h('i', { class: 'indicator' }),
        h('strong', { title: m.email }, m.name), h('time', null, m.time)),
      h('div', { class: 'subject' }, m.subject),
      h('div', { class: 'line preview' }, h('span', null, results ? mail.source(m).account.name + ' / ' + m.folder : m.body.slice(0, 200)),
        h('span', { class: m.star ? 'gold' : '' }, icon('star', m.star))))) :
        h('p', { class: 'empty' }, list.filter.value ? 'No matching messages' :
          results ? (mail.searching.value ? 'Searching servers…' : 'No results. See Activity for details.') :
          remote && total !== 0 ? (folder.syncing.value ? 'Loading messages…' : 'Refresh to load messages') :
            'This folder is empty'),
      results && mail.more.value.map(page => h('button', { class: 'more', disabled: mail.searching.value,
        onClick: () => mail.nextPage(page) }, 'More · ' + page.account.email + ' / ' + page.path)),
    ),
    paged && indexed > 0 && (folder.cached.value || partial) && h('div', { id: 'indexStatus' },
      folder.syncing.value ? (folder.cached.value ? 'Checking cached headers…' : 'Loading older headers…') :
        (folder.cached.value ? 'Cached headers' : 'Partial index') + ' · Refresh to update'),
    paged && messages.length > 50 && h('footer', { id: 'pages' },
      h('button', { id: 'newer', disabled: !start, onClick: () => changePage(start - 50) }, '‹ Newer'),
      h('span', null, (start + 1) + '–' + (start + page.length) + ' of ' + messages.length),
      h('button', { id: 'older', disabled: start + 50 >= messages.length, onClick: () => changePage(start + 50) }, 'Older ›')));
}

function MessageBody({ mail, message }: { mail: Mail; message: Message }) {
  const html = mail.preferHtml.value;
  return h('div', null,
    message.htmlText && h('div', { class: 'toolbar versions', title: 'Remember this choice for messages with both versions' },
      h('button', { 'aria-pressed': !html, onClick: () => mail.chooseBody(false) }, 'Plain text'),
      h('button', { 'aria-pressed': html, onClick: () => mail.chooseBody(true) }, 'Text from HTML')),
    h('div', { class: 'copy' }, html && message.htmlText ? message.htmlText : message.body));
}

export function Reader({ mail, reply, copy }: { mail: Mail; reply(m: Message): void; copy(m: Message): void }) {
  const m = mail.list.current.value;
  const folder = m?.validity ? mail.source(m) : mail.list.folder.value;
  const { account } = folder;
  if (!m) return h('article', { id: 'reader' }, h('p', { class: 'empty' }, account.remote ?
    account.name + ' / ' + folder.path : 'Select a message to read'));
  const readKey = account.remote ? account.identity!.provider + 'BODY:' + m.validity + ':' + m.id : 'localBody:' + m.id;
  const job = !m.loaded && m.validity ? mail.jobs.value.find(j =>
    j.account === account.name && j.folder === folder.path && j.key === readKey) : undefined;
  if (m.validity) return h('article', { id: 'reader' },
    h('header', null,
      h('button', { id: 'archive', title: 'Archive (A)', onClick: () => mail.change(m, 'archive'),
        disabled: mail.rule(account).mode === 'off' }, icon('archive'), 'Archive'),
      h('button', { id: 'mark', title: 'Toggle read (M)', onClick: () => mail.change(m, 'mark') },
        icon('mail'), m.unread ? 'Mark read' : 'Mark unread'),
      h('button', { id: 'copy', title: 'Copy to folder (C)', onClick: () => copy(m) }, icon('copy'), 'Copy to…'),
      h('span', { class: 'path' }, account.name + '  /  ' + folder.path)),
    h('div', { class: 'content scroll', key: keyOf(m) },
      h('h2', null, m.subject),
      h('div', { class: 'sender' },
        h('div', { class: 'fill' }, h('strong', null, m.name),
          m.email && m.email !== m.name && h('span', { class: 'address' }, ' <' + m.email + '>'),
          m.to && h('div', { class: 'address' }, 'To ' + m.to)),
        h('time', null, m.time)),
      m.loaded ? h(MessageBody, { mail, message: m }) :
        job && !job.end ? 'Loading message…' : h('div', null,
          job && job.state !== 'Done' && h('p', { class: 'error' }, job.detail || job.state),
          h('button', { onClick: () => void mail.select(m) }, 'Retry loading message'))));
  const action = (op: string, glyph: Icon, title: string, onClick: () => void, filled = false) =>
    h('button', { 'data-op': op, class: 'compact' + (filled ? ' gold' : ''), title, 'aria-label': title, onClick },
      icon(glyph, filled));
  const archive = m.folder !== 'Archives' && m.folder !== 'Trash';
  return h('article', { id: 'reader' },
    h('header', null,
      account.mailbox && (archive
        ? action('archive', 'archive', 'Archive', () => folder.move(m, 'Archives'))
        : action('archive', 'inbox', 'Move to inbox', () => folder.move(m, 'Inbox'))),
      action('read', 'mail', m.unread ? 'Mark read' : 'Mark unread', () => folder.update(m, { unread: !m.unread })),
      account.mailbox && action('copy', 'copy', 'Copy to Local Folders', () => mail.copyLocal(m)),
      m.folder !== 'Trash' && action('delete', 'trash', 'Move to trash', () => folder.move(m, 'Trash')),
      h('span', { class: 'fill' }), h('span', { class: 'path' }, account.name + '  /  ' + folder.path),
      action('star', 'star', m.star ? 'Unstar' : 'Star', () => folder.update(m, { star: !m.star }), m.star)),
    h('div', { class: 'content scroll', key: m.id },
      h('h2', null, m.subject),
      h('div', { class: 'sender' },
        h('div', { class: 'fill' },
          h('strong', null, m.sent ? 'Me' : m.name),
          !m.sent && h('span', { class: 'address' }, ' <' + m.email + '>'),
          h('div', { class: 'address' }, 'To ' + (m.sent ? m.email : mail.accounts[m.account].mailbox?.email))),
        h('time', null, m.time)),
      h('div', { class: 'copy' },
        !m.sent && 'Hi Alex,\n\n', m.body,
        m.id === 0 && h('img', { src: 'coast.svg', alt: 'Lighthouse on the coast at sunset' }),
        !m.sent && h('p', null, m.name.split(' ')[0])),
      h('button', { id: 'reply', onClick: () => reply(m) }, icon('reply'), 'Reply')));
}
