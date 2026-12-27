import { h, type ComponentChildren, type TargetedEvent } from 'preact';
import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Mail } from './model';
import type { Message, Provider, Protocol } from './types';
import { icon, tool } from './icons.ts';

type Props = { mail: Mail; close(): void };

function Dialog({ id, title, close, children }: { id: string; title: string; close(): void; children?: ComponentChildren }) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return h('dialog', { id, ref, onCancel: close },
    h('header', null, h('h2', null, title), tool('x', 'Close', close)), children);
}

export function Composer({ mail, message, close }: Props & { message?: Message }) {
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const initial = message?.account ?? Math.max(0, mail.list.folder.value.account.index);
  async function send(e: TargetedEvent<HTMLFormElement>) {
    e.preventDefault();
    if (busy) return;
    const values = new FormData(e.currentTarget);
    const email = String(values.get('to')).trim();
    if (!/^[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+$/.test(email)) return setError('Enter one valid recipient.');
    setBusy(true);
    try {
      await mail.send(Number(values.get('from')), {
        email, subject: String(values.get('subject')).trim() || '(no subject)', body: String(values.get('body')),
      });
      close();
    } catch (err) { setError(String(err)); setBusy(false); }
  }
  return h(Dialog, { id: 'draft', title: 'New message', close },
    h('form', { onSubmit: send },
      h('label', null, 'From', h('select', { id: 'from', name: 'from' },
        mail.accounts.map(a => h('option', { value: a.index, selected: a.index === initial }, a.mailbox?.email)))),
      h('label', null, 'To', h('input', { id: 'to', name: 'to', defaultValue: message?.email ?? '', placeholder: 'recipient@example.com' })),
      h('label', null, 'Subject', h('input', { id: 'subject', name: 'subject', defaultValue: message ? 'Re: ' + message.subject : '' })),
      h('textarea', { id: 'body', name: 'body', placeholder: 'Write a message…' }),
      error && h('p', { class: 'error' }, error),
      h('footer', null, h('button', { id: 'send', class: 'primary', type: 'submit', disabled: busy },
        icon('send'), 'Simulate send'), 'No email will leave this device.')));
}

export function Setup({ mail, close, clients }: Props & { clients: Provider[] }) {
  const [registered, setRegistered] = useState(clients);
  const [provider, setProvider] = useState<Provider>(mail.list.folder.value.account.mailbox?.provider ?? 'gmail');
  const [error, setError] = useState('');
  const email = useRef<HTMLInputElement>(null);
  const reset = useRef<HTMLInputElement>(null);
  const client = useRef<HTMLInputElement>(null);
  const live = registered.includes(provider);
  async function save() {
    try {
      await mail.bridge.importClient(provider, client.current?.value.trim() ?? '');
      setRegistered(await mail.bridge.registration());
      setError('');
    } catch (e) { setError(String(e)); }
  }
  async function connect(protocol: Protocol | 'LIST') {
    try {
      const id = await mail.bridge.connect(provider, email.current!.value.trim(), protocol, reset.current!.checked);
      mail.show(id);
      close();
    } catch (e) { setError(String(e)); }
  }
  return h(Dialog, { id: 'settings', title: 'Account setup', close },
    h('p', null, 'Add an account to browse its folders and read mail. Sign-in opens in your browser. Messages stay unread on the server.'),
    h('label', null, 'Provider',
      h('select', { id: 'provider', value: provider, onChange: (e: TargetedEvent<HTMLSelectElement>) => {
        setProvider(e.currentTarget.value as Provider); setError('');
      } }, h('option', { value: 'gmail' }, 'Gmail'), h('option', { value: 'outlook' }, 'Outlook.com'))),
    h('div', { id: 'ready' }, live ? 'Desktop client registered. Live checks require consent.' :
      provider === 'gmail' ? 'Import the Desktop app JSON from Google Auth Platform. One client covers both Gmail accounts.' :
      'Run mail/register.js with --create-outlook or enter a client ID with redirect http://localhost/callback.'),
    live ? h('div', { id: 'live', key: provider },
      h('label', null, 'Email', h('input', { id: 'email', ref: email, placeholder: 'Your primary email address' })),
      h('label', null, h('input', { id: 'reset', type: 'checkbox', ref: reset }), 'Sign in again for this address')) :
      h('div', { id: 'client' },
        provider === 'outlook' && h('label', null, 'Client ID', h('input', { id: 'clientId', ref: client, placeholder: 'Microsoft application (client) ID' })),
        h('button', { id: 'import', class: 'primary', onClick: save }, provider === 'gmail' ? 'Import desktop JSON' : 'Save client ID')),
    error && h('p', { class: 'error' }, error),
    live && h('footer', null,
      h('button', { id: 'list', class: 'primary', onClick: () => connect('LIST') }, 'Add account'),
      h('button', { id: 'imap', onClick: () => connect('IMAP') }, 'Check IMAP'),
      h('button', { id: 'smtp', onClick: () => connect('SMTP') }, 'Check SMTP')),
    h('p', null, 'Added accounts use the desktop keyring until logout. Follow or cancel requests in Activity.'));
}
