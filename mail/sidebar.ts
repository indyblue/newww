import { h } from 'preact';
import { useComputed } from '@preact/signals';
import { useState } from 'preact/hooks';
import type { Account, Folder, Mail } from './model';
import { icon, tool, type Icon } from './icons.ts';

const icons = new Map<string, Icon>([
  ['Inbox', 'inbox'], ['Drafts', 'draft'], ['Sent', 'send'], ['All Mail', 'archive'],
  ['Archives', 'archive'], ['Spam', 'spam'], ['Trash', 'trash'], ['Starred', 'star'], ['Outbox', 'outbox'],
]);

type BranchProps = { mail: Mail; account: Account; folder?: Folder };

function Branch({ mail, account, folder }: BranchProps) {
  const [open, setOpen] = useState(folder?.path !== 'Archives/Old');
  account.revision.value;
  const hidden = mail.folderSettings(account).hidden;
  const children = (folder ? folder.children : account.roots).filter(child => !hidden.includes(child.path));
  const name = folder?.name ?? account.name;
  const glyph = folder ? icons.get(folder.path) ?? 'folder' : account.mailbox ? 'mail' : 'folder';
  const current = useComputed(() => folder ? mail.list.folder.value === folder :
    mail.list.folder.value.account === account).value;
  const active = current && !!folder;
  const busy = folder ? folder.syncing.value : !open && account.pending.value.some(j => j.label !== 'Watch');
  const unread = folder?.unread.value ?? 0;
  const toggle = () => setOpen(!open);
  return h('div', { class: 'branch', 'data-index': account.index, 'data-path': folder?.path ?? '' },
    h('div', { class: 'tree-row' + (folder ? '' : ' root') + (active ? ' active' : '') +
      (current && !folder ? ' current' : '') + (unread ? ' unread' : '') },
      children.length ? h('button', { class: 'twist', onClick: toggle, 'aria-expanded': open,
        'aria-label': (open ? 'Collapse ' : 'Expand ') + name }, icon(open ? 'down' : 'right')) : h('span', { class: 'twist' }),
      h('button', { class: 'tree-label', title: folder?.path ?? account.mailbox?.email ?? name,
        'data-folder': folder?.path, 'aria-current': active ? 'true' : undefined,
        onClick: folder?.selectable ? () => mail.open(folder) : toggle },
        h('span', { class: 'glyph icon-' + glyph }, icon(glyph)), h('span', { class: 'name' }, name),
        busy && h('span', { class: 'sync', title: 'Checking folder' }, icon('refresh')),
        unread > 0 && h('span', { class: 'badge' }, unread))),
    // Keep each child's expansion state while its parent is closed.
    children.length > 0 && h('div', { class: 'children', hidden: !open },
      children.map(child => h(Branch, { key: child.path, mail, account, folder: child }))));
}

export function Sidebar({ mail, compose, setup, archive, folders }: { mail: Mail; compose(): void; setup(): void; archive(): void; folders(): void }) {
  const demo = mail.accounts.length > 0;
  const remote = useComputed(() => !!mail.list.folder.value.account.remote).value;
  return h('aside', null,
    h('header', null, tool('download', 'Refresh all inboxes', () => mail.refreshAll(), 'refreshAll',
      !demo && !mail.live.value.length),
      demo ? h('button', { id: 'compose', class: 'primary', onClick: compose }, icon('plus'), 'New Message') :
        mail.fake ? h('span', { class: 'fill' }, 'Offline IMAP') : h('button', { id: 'setup', class: 'primary', onClick: setup }, icon('plus'), mail.protection.value === 'locked' ? 'Unlock accounts' : 'Add account'),
      demo ? tool('settings', 'Account setup', setup, 'setup') : tool('settings', 'Archive options', archive, 'archiveOptions')),
    h('nav', { id: 'folders', class: 'scroll', 'aria-label': 'Mail folders' },
      [...mail.live.value, ...mail.accounts, mail.local].map(account => h(Branch, { key: account.index, account, mail }))),
    h('footer', null, demo ? 'fire-chicken' : h('button', { id: 'manageFolders', onClick: folders }, icon('folder'), 'Folders'), h('span', null, remote ? mail.fake ? 'Fixture' : 'IMAP' : demo ? 'Demo' : 'Local')));
}
