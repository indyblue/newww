import type { Command, Peer } from './protocol';
import type { Counts, FolderSettings, RemoteFolder } from './types';
import type { Step } from './jobs';

// Interactive requests, header indexing and searches each have a dedicated lane.
export const limits = [4, 5, 6, 7, 8, 9, 10];
export function liveSlots({ limit, live, poll }: FolderSettings) {
  const available = limit - 3;
  return poll.length || live.length > available ? available - 1 : available;
}
export function defaults(watchInbox: boolean): FolderSettings {
  return { limit: 5, hidden: [], poll: [], live: watchInbox ? ['Inbox'] : [] };
}

export function waitForCheck(step: Step, delay: number, reason: string) {
  return step(reason, signal => new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => { signal.removeEventListener('abort', cancel); resolve(); }, delay);
    function cancel() { clearTimeout(timer); reject(signal.reason); }
    signal.addEventListener('abort', cancel, { once: true });
  }), delay + 5000);
}

export type CheckState = { previous: Map<string, string>; wake?: string; polling: boolean };
type Report = (path: string, counts: Counts, refresh: boolean) => void;

// Reconcile changes missed during reconnects, then keep the same authenticated
// session for repeated checks. Renew periodically to bound job history and lifetime.
export async function watchFolders(command: Command, wire: Peer, step: Step, state: CheckState,
  folders: readonly RemoteFolder[], live: string | undefined, report: Report) {
  const capabilities = live && wire.idle ? (await command('CAPABILITY')).join(' ') : '';
  state.polling = !/\bIDLE\b/i.test(capabilities);
  const until = Date.now() + 20 * 60000;
  for (let pass = 0; pass < 20; pass++) {
    await counts(command, state, folders, report);
    if (Date.now() >= until || pass === 19) break;
    if (state.polling) {
      await waitForCheck(step, 60000, live ? 'No IDLE · checking every minute' : 'Checking every minute');
      continue;
    }
    const selected = await command('EXAMINE ' + quote(folders[0]));
    const exists = Number(/^\* (\d+) EXISTS\b/im.exec(selected.join('\n'))?.[1]);
    if (!Number.isSafeInteger(exists)) throw new Error('Missing EXISTS during watch');
    // Gmail STATUS can permanently include messages missing from EXAMINE.
    // Always enter IDLE instead of continuously reselecting the same folder.
    if (await wire.idle!(step, 300000)) state.wake = live;
    // STATUS is for unselected mailboxes. Never use CLOSE to deselect.
    if (!/\bUNSELECT\b/i.test(capabilities)) break;
    await command('UNSELECT');
  }
  await command('LOGOUT');
  return state.wake ? 'Folder changed' : 'Renewing watch';
}

function quote(folder: RemoteFolder) {
  return '"' + folder.wire.replace(/["\\]/g, '\\$&') + '"';
}

async function counts(command: Command, state: CheckState, folders: readonly RemoteFolder[], report: Report) {
  for (const f of folders) {
    const reply = await command('STATUS ' + quote(f) + ' (MESSAGES UNSEEN UIDNEXT UIDVALIDITY)');
    const status = reply.find(l => /^\* STATUS /i.test(l))?.split(' (').at(-1) ?? '';
    const total = Number(/\bMESSAGES (\d+)/i.exec(status)?.[1]);
    const unseen = Number(/\bUNSEEN (\d+)/i.exec(status)?.[1]);
    if (!Number.isSafeInteger(total) || !Number.isSafeInteger(unseen)) throw new Error('Missing mailbox counts');
    const signature = [total, unseen, /\bUIDNEXT (\d+)/i.exec(status)?.[1], /\bUIDVALIDITY (\d+)/i.exec(status)?.[1]].join('/');
    const previous = state.previous.get(f.path);
    state.previous.set(f.path, signature);
    report(f.path, { total, unseen }, state.wake === f.path || (previous !== undefined && previous !== signature));
  }
  state.wake = undefined;
}
