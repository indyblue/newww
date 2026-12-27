import { h, type TargetedInputEvent } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Message } from './types';
import type { Mail } from './model';
import { icon, tool, type Icon } from './icons.ts';

export function Inbox({ mail }: { mail: Mail }) {
  const { list } = mail;
  const folder = list.folder.value;
  const remote = !!folder.account.remote;
  const messages = list.visible.value;
  const [filtering, setFiltering] = useState(false);
  const search = useRef<HTMLInputElement>(null);
  useEffect(() => {
    function key(e: KeyboardEvent) {
      if (e.key !== '/' || document.querySelector('dialog[open]') || document.activeElement === search.current) return;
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
      h('h1', { id: 'title', title: folder.path }, folder.name),
      h('span', { id: 'count' }, remote ? (folder.total.value === undefined ? 'Live' : folder.total.value + ' messages') :
        messages.length + (messages.length === 1 ? ' Message' : ' Messages')),
      h('span', { class: 'fill' }),
      h('button', { id: 'quick', onClick: toggleFilter, 'aria-pressed': filtering }, icon('filter'), 'Quick Filter'),
      tool('refresh', 'Refresh folder', () => void mail.check(folder), 'refresh', !folder.account.mailbox)),
    filtering && h('div', { class: 'search' }, icon('search'),
      h('input', { id: 'search', ref: search, placeholder: 'Filter this folder', value: list.filter.value,
        onInput: (e: TargetedInputEvent<HTMLInputElement>) => list.search(e.currentTarget.value),
        onKeyDown: (e: KeyboardEvent) => { if (e.key === 'Escape') toggleFilter(); } }),
      tool('x', 'Close filter', toggleFilter)),
    h('div', { class: 'scroll', id: 'messages', key: folder.account.index + ':' + folder.path },
      messages.length ? messages.map(m => h('button', {
        class: 'message' + (list.current.value === m ? ' chosen' : '') + (m.unread ? ' unread' : ''),
        key: m.id, 'data-id': m.id, onClick: () => void mail.select(m),
      },
      h('div', { class: 'line' }, h('i', { class: 'indicator' }),
        h('strong', { title: m.email }, m.name), h('time', null, m.time)),
      h('div', { class: 'subject' }, m.subject),
      h('div', { class: 'line preview' }, h('span', null, m.body.slice(0, 200)),
        h('span', { class: m.star ? 'gold' : '' }, icon('star', m.star))))) :
        h('p', { class: 'empty' }, list.filter.value ? 'No matching messages' :
          remote && folder.total.value === undefined ? (folder.syncing.value ? 'Loading messages…' : 'Refresh to load messages') :
            'This folder is empty'),
      remote && (folder.total.value ?? 0) > folder.messages.value.length &&
        h('p', { class: 'empty' }, 'Showing the newest ' + folder.messages.value.length + ' messages')));
}

export function Reader({ mail, reply }: { mail: Mail; reply(m: Message): void }) {
  const m = mail.list.current.value;
  const folder = mail.list.folder.value;
  const { account } = folder;
  if (!m) return h('article', { id: 'reader' }, h('p', { class: 'empty' }, account.remote ?
    account.name + ' / ' + folder.path : 'Select a message to read'));
  if (account.remote) return h('article', { id: 'reader' },
    h('header', null, h('span', { class: 'path' }, account.name + '  /  ' + folder.path)),
    h('div', { class: 'content scroll', key: m.id },
      h('h2', null, m.subject),
      h('div', { class: 'sender' },
        h('div', { class: 'fill' }, h('strong', null, m.name),
          m.email && m.email !== m.name && h('span', { class: 'address' }, ' <' + m.email + '>'),
          m.to && h('div', { class: 'address' }, 'To ' + m.to)),
        h('time', null, m.time)),
      m.loaded ? h('div', { class: 'copy' }, m.body) :
        folder.syncing.value ? 'Loading message…' : h('button', { onClick: () => void mail.select(m) }, 'Retry loading message')));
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
