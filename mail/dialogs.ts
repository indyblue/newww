import { h, type ComponentChildren, type TargetedEvent } from 'preact';
import { useLayoutEffect, useRef, useState } from 'preact/hooks';
import type { Mail } from './model';
import type { Message, Provider, Protocol, Registration } from './types';
import { icon, tool } from './icons.ts';

type Props = { mail: Mail; close(): void };

export function Dialog({ id, title, close, children }: { id: string; title: string; close(): void; children?: ComponentChildren }) {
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

export function Password({ mail, close }: Props) {
  const state = mail.protection.value;
  const unlock = state === 'locked';
  const [remove, setRemove] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function submit(e: TargetedEvent<HTMLFormElement>) {
    e.preventDefault();
    if (busy) return;
    const data = new FormData(e.currentTarget);
    const current = String(data.get('current') ?? '');
    const next = String(data.get('next') ?? '');
    if (state !== 'standard' && !current) return setError('Enter your current primary password.');
    if (!unlock && !remove && (!next || data.get('confirm') !== next)) return setError('Enter the same new password twice.');
    setError('');
    setBusy(true);
    try {
      mail.protection.value = await mail.bridge.password(current, unlock ? undefined : remove ? '' : next);
      close();
      if (unlock) mail.restore();
      else mail.notify(remove ? 'Primary password removed.' : 'Primary password saved.');
    } catch (e) { setError(String(e)); setBusy(false); }
  }
  const field = (name: string, title: string) => h('label', null, title,
    h('input', { name, type: 'password', autoComplete: name === 'current' ? 'current-password' : 'new-password' }));
  return h(Dialog, { id: 'password', title: unlock ? 'Unlock saved sign-ins' : 'Primary password', close },
    h('p', null, unlock ? 'Enter your fire-chicken primary password to reconnect your accounts. You can close this dialog to work locally.' :
      'Protect saved sign-ins with a password each time fire-chicken starts. Local messages remain readable.'),
    h('form', { onSubmit: submit },
      state !== 'standard' && field('current', unlock ? 'Primary password' : 'Current password'),
      state === 'unlocked' && h('label', null, h('input', { type: 'checkbox', checked: remove,
        onChange: () => setRemove(!remove) }), 'Remove the primary password'),
      !unlock && !remove && field('next', 'New password'),
      !unlock && !remove && field('confirm', 'Repeat password'),
      remove && h('p', null, 'Anyone with your profile will be able to use your saved sign-ins.'),
      error && h('p', { class: 'error' }, error),
      h('footer', null, h('button', { id: 'savePassword', class: 'primary', type: 'submit', disabled: busy },
        busy ? 'Working…' : unlock ? 'Unlock' : remove ? 'Remove password' : 'Save password'))));
}

export function Setup({ mail, close, clients, password }: Props & { clients: Registration; password(): void }) {
  const [registered, setRegistered] = useState(clients);
  const [provider, setProvider] = useState<Provider>(mail.list.folder.value.account.mailbox?.provider ?? 'gmail');
  const [error, setError] = useState('');
  const email = useRef<HTMLInputElement>(null);
  const reset = useRef<HTMLInputElement>(null);
  const client = useRef<HTMLInputElement>(null);
  const [address, setAddress] = useState('');
  const gmail = provider === 'gmail';
  const addresses = registered.addresses[provider];
  const live = registered[provider] || addresses.includes(address.trim().toLowerCase());
  const saved = new Set(mail.saved.filter(a => a.provider === provider).map(a => a.email));
  for (const a of mail.live.value) if (a.identity?.provider === provider) saved.add(a.identity.email);
  const pending = addresses.filter(a => ![...saved].some(s => s.toLowerCase() === a));
  if (mail.protection.value === 'unavailable') return h(Dialog, { id: 'settings', title: 'Account setup', close },
    h('p', { class: 'error' }, 'Cannot read the sign-in key. Restore login-key.json and logins.json from the same backup.'));
  async function save() {
    try {
      await mail.bridge.importClient(provider, gmail ? email.current!.value.trim() : client.current?.value.trim() ?? '');
      setRegistered(await mail.bridge.registration());
      setError('');
    } catch (e) { setError(String(e)); }
  }
  async function connect(protocol: Protocol | 'LIST', again?: string) {
    try {
      const id = await mail.bridge.connect(provider, again ?? email.current!.value.trim(), protocol, !!again || reset.current!.checked);
      mail.show(id);
      close();
    } catch (e) { setError(String(e)); }
  }
  return h(Dialog, { id: 'settings', title: 'Account setup', close },
    h('p', null, 'Add an account to browse its folders and read mail. Sign-in opens in your browser. Opening mail leaves flags unchanged. Mark and Archive change server mail.'),
    h('label', null, 'Provider',
      h('select', { id: 'provider', value: provider, onChange: (e: TargetedEvent<HTMLSelectElement>) => {
        setProvider(e.currentTarget.value as Provider); setAddress(''); setError('');
      } }, h('option', { value: 'gmail' }, 'Gmail'), h('option', { value: 'outlook' }, 'Outlook / Microsoft 365'))),
    h('div', { id: 'ready' }, live ? 'Desktop client registered. Live checks require consent.' :
      pending.length && !address.trim() ? 'Choose a registered address below, or enter another address.' :
      provider === 'gmail' ? 'Enter your Gmail address and import its Personal mode Desktop app JSON.' :
      'Enter a personal Outlook.com client ID or use mail/register.js --outlook with --tenant and --account for a work address.'),
    h('div', { id: 'live', key: provider },
      saved.size > 0 && h('div', { class: 'saved' }, 'Sign in again',
        [...saved].map(a => h('button', { key: a, onClick: () => connect('LIST', a) }, a))),
      pending.length > 0 && h('div', { class: 'saved', id: 'pending' }, 'Ready to add',
        pending.map(a => h('button', { key: a, onClick: () => { setAddress(a); email.current!.value = a; } }, a))),
      h('label', null, 'Email', h('input', { id: 'email', ref: email, placeholder: 'Your primary email address',
        onInput: (e: TargetedEvent<HTMLInputElement>) => setAddress(e.currentTarget.value) })),
      h('label', null, h('input', { id: 'reset', type: 'checkbox', ref: reset }), 'Sign in again for this address')),
    !live && h('div', { id: 'client' },
        provider === 'outlook' && h('label', null, 'Client ID', h('input', { id: 'clientId', ref: client, placeholder: 'Microsoft application (client) ID' })),
        h('button', { id: 'import', class: 'primary', onClick: save }, provider === 'gmail' ? 'Import desktop JSON' : 'Save client ID')),
    error && h('p', { class: 'error' }, error),
    live && h('footer', null,
      h('button', { id: 'list', class: 'primary', onClick: () => connect('LIST') }, 'Add account'),
      h('button', { id: 'imap', onClick: () => connect('IMAP') }, 'Check IMAP'),
      h('button', { id: 'smtp', onClick: () => connect('SMTP') }, 'Check SMTP')),
    !mail.accounts.length && h('p', null, 'Saved sign-ins persist in this profile. ',
      h('button', { id: 'primaryPassword', onClick: password },
        mail.protection.value === 'standard' ? 'Set primary password…' : 'Change primary password…')));
}
