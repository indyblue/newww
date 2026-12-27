import { h, render, Fragment } from 'preact';
import { useState } from 'preact/hooks';
import type { Message, Provider } from './types';
import { Mail } from './model.ts';
import { Sidebar } from './sidebar.ts';
import { Inbox, Reader } from './panes.ts';
import { Activity } from './activity.ts';
import { Composer, Setup } from './dialogs.ts';

type Modal = { type: 'compose'; message?: Message } | { type: 'setup'; clients: Provider[] };

function Notice({ mail }: { mail: Mail }) {
  return mail.notice.value ? h('div', { id: 'notice', role: 'status' }, mail.notice.value) : null;
}

function App({ mail }: { mail: Mail }) {
  const [modal, setModal] = useState<Modal | null>(null);
  const close = () => setModal(null);
  const compose = (message?: Message) => setModal({ type: 'compose', message });
  async function setup() {
    try { setModal({ type: 'setup', clients: await mail.bridge.registration() }); }
    catch (e) { mail.notify(String(e)); }
  }
  return h(Fragment, null,
    h(Sidebar, { mail, compose: () => compose(), setup }),
    h('main', null,
      h('div', { class: 'workspace' }, h(Inbox, { mail }), h(Reader, { mail, reply: compose })),
      h(Activity, { mail })),
    modal?.type === 'compose' && h(Composer, { mail, close, message: modal.message }),
    modal?.type === 'setup' && h(Setup, { mail, close, clients: modal.clients }),
    h(Notice, { mail }));
}

const root = document.querySelector('#app')!;
fireChicken.start().then(data => {
  const mail = new Mail(fireChicken, data);
  render(h(App, { mail }), root);
  mail.refreshAll(true);
}).catch(e => { root.textContent = String(e); console.error(e); });
