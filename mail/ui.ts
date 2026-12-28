import { h, render, Fragment } from 'preact';
import { useState } from 'preact/hooks';
import type { Message, Registration } from './types';
import { Mail } from './model.ts';
import { Sidebar } from './sidebar.ts';
import { Inbox, Reader } from './panes.ts';
import { FolderDialog } from './folder-dialog.ts';
import { Activity } from './activity.ts';
import { Composer, Setup, Password } from './dialogs.ts';

import { ArchiveDialog, CopyDialog, ServerSearch, useShortcuts } from './actions.ts';

type Modal = { type: 'folders' } | { type: 'password' } | { type: 'copy'; message: Message } | { type: 'archive' } | { type: 'compose'; message?: Message } | { type: 'setup'; clients: Registration };

function Notice({ mail }: { mail: Mail }) {
  return mail.notice.value ? h('div', { id: 'notice', role: 'status' }, mail.notice.value) : null;
}

function FolderSearch({ mail }: { mail: Mail }) {
  const folder = mail.list.folder.value;
  return mail.live.value.length ? h(ServerSearch, { mail, key: folder.account.index + ':' + folder.path }) : null;
}

function App({ mail }: { mail: Mail }) {
  const [modal, setModal] = useState<Modal | null>(mail.protection.value === 'locked' ? { type: 'password' } : null);
  const close = () => setModal(null);
  const compose = (message?: Message) => setModal({ type: 'compose', message });
  const copy = (message: Message) => setModal({ type: 'copy', message });
  useShortcuts(mail, copy);
  const password = () => setModal({ type: 'password' });
  async function setup() {
    if (mail.protection.value === 'locked') return password();
    try { setModal({ type: 'setup', clients: await mail.bridge.registration() }); }
    catch (e) { mail.notify(String(e)); }
  }
  return h(Fragment, null,
    h(Sidebar, { mail, folders: () => setModal({ type: 'folders' }), compose: () => compose(), setup, archive: () => setModal({ type: 'archive' }) }),
    h('main', null,
      h(FolderSearch, { mail }),
      h('div', { class: 'workspace' }, h(Inbox, { mail }), h(Reader, { mail, reply: compose, copy })),
      h(Activity, { mail })),
    modal?.type === 'folders' && h(FolderDialog, { mail, close }),
    modal?.type === 'copy' && h(CopyDialog, { mail, message: modal.message, close }),
    modal?.type === 'archive' && h(ArchiveDialog, { mail, close }),
    modal?.type === 'compose' && h(Composer, { mail, close, message: modal.message }),
    modal?.type === 'password' && h(Password, { mail, close }),
    modal?.type === 'setup' && h(Setup, { mail, close, password, clients: modal.clients }),
    h(Notice, { mail }));
}

const root = document.querySelector('#app')!;
fireChicken.start().then(data => {
  const mail = new Mail(fireChicken, data);
  render(h(App, { mail }), root);
  mail.refreshAll(true);
}).catch(e => { root.textContent = String(e); console.error(e); });
