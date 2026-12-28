import { accountKey, archivePath, validatePath } from './archive.ts';
import type { LocalStore } from './local';
import type { Command } from './protocol';
import { content, decodeHeader, decodeHeaders, fetchData, headerFields, mailboxVersion } from './read.ts';
import type { Step } from './jobs';
import type { Action, Identity, MailUpdate, Query, Ref, RemoteFolder, Search } from './types';

type Publish = (event: MailUpdate) => void;
type Remote = (account: Identity, run: (command: Command, folders: readonly RemoteFolder[]) => Promise<string>) => Promise<string>;

function quote(value: string) {
  if (/[\r\n\0]/.test(value)) throw new Error('Invalid IMAP string');
  return '"' + value.replace(/["\\]/g, '\\$&') + '"';
}

function mailbox(folders: readonly RemoteFolder[], path: string) {
  const folder = folders.find(f => f.selectable && f.path === path);
  if (!folder) throw new Error('Folder unavailable. Refresh the folder list.');
  return quote(folder.wire);
}

function searchDate(input: string) {
  const date = new Date(input + 'T00:00:00Z');
  if (!Number.isFinite(date.valueOf()) || date.toISOString().slice(0, 10) !== input) throw new Error('Use YYYY-MM-DD for dates.');
  const month = 'Jan Feb Mar Apr May Jun Jul Aug Sep Oct Nov Dec'.split(' ')[date.getUTCMonth()];
  return date.getUTCDate() + '-' + month + '-' + date.getUTCFullYear();
}

export function criteria(q: Query) {
  if (!['TEXT', 'FROM', 'TO', 'SUBJECT', 'BODY', 'X-GM-RAW'].includes(q.field) || !['ALL', 'SEEN', 'UNSEEN', 'FLAGGED'].includes(q.flag) ||
      q.text.length > 500 || /[\r\n\0]/.test(q.text)) throw new Error('Invalid search');
  const terms = ['UNDELETED'];
  if (q.flag !== 'ALL') terms.push(q.flag);
  if (q.since) terms.push('SINCE', searchDate(q.since));
  if (q.before) terms.push('BEFORE', searchDate(q.before));
  if (q.since && q.before && q.since >= q.before) throw new Error('End date must be later than start date.');
  let literal: Buffer | undefined;
  if (q.text.trim()) {
    const value = q.text.trim();
    if (/[^\x20-\x7e]/.test(value)) {
      literal = Buffer.from(value);
      terms.unshift('CHARSET UTF-8');
    }
    terms.push(q.field, literal ? '{' + literal.length + '}' : quote(value));
  }
  return { line: 'UID SEARCH ' + terms.join(' '), literal };
}

async function search(command: Command, folders: readonly RemoteFolder[], request: Search, publish: Publish) {
  const { account, path, query, serial, older } = request;
  if (query.field === 'X-GM-RAW' && account.provider !== 'gmail') throw new Error('Gmail syntax requires a Gmail account.');
  const { line, literal } = criteria(query);
  const scope = folders.filter(f => f.selectable && (path === undefined || path === f.path));
  if (!scope.length) throw new Error('No folders available to search');
  let count = 0;
  const failed: string[] = [];
  for (const f of scope) {
    try {
      const selected = await command('EXAMINE ' + quote(f.wire));
      const validity = mailboxVersion(selected, older?.validity);
      const lines = await command(line, literal);
      const uids = lines.filter(s => /^\* SEARCH\b/i.test(s)).flatMap(s => s.slice(8).trim().split(/\s+/))
        .map(Number).filter(id => Number.isSafeInteger(id) && id > 0 && (!older || id < older.uid))
        .sort((a, b) => b - a);
      const page = uids.slice(0, 50);
      const hits = page.length ? await decodeHeaders(await command('UID FETCH ' + page.join(',') + ' ' + headerFields), validity) : [];
      count += hits.length;
      publish({ ...account, path: f.path, serial, hits, more: uids.length > page.length });
    } catch (error) {
      if (scope.length === 1 || !(error instanceof Error) || !error.message.includes('rejected')) throw error;
      failed.push(f.path);
    }
  }
  if (failed.length) throw new Error(count + ' results. Could not search ' + failed.join(', '));
  return count + ' results in ' + scope.length + ' folders';
}

// Encode new mailbox segments in modified UTF-7. Reuse known wire names verbatim.
function encode(name: string) {
  return name.replace(/&|[^\x20-\x7e]+/g, s => s === '&' ? '&-' :
    '&' + Buffer.from(s, 'utf16le').swap16().toString('base64').replaceAll('/', ',').replace(/=+$/, '') + '-');
}

async function createArchive(command: Command, folders: readonly RemoteFolder[], path: string, source: string,
  added: (folder: RemoteFolder) => void) {
  const parts = path.split('/');
  const delimiter = folders.find(f => f.path === parts[0])?.delimiter ?? folders.find(f => f.path === source)?.delimiter;
  if (parts.length > 1 && !delimiter) throw new Error('Server does not support subfolders');
  let wire = '';
  for (let i = 0; i < parts.length; ++i) {
    const prefix = parts.slice(0, i + 1).join('/');
    const existing = folders.find(f => f.path === prefix);
    if (existing) {
      if (!existing.selectable && prefix === path) throw new Error('Archive folder cannot hold messages');
      wire = existing.wire;
    } else {
      if (delimiter && parts[i].includes(delimiter)) throw new Error('Folder name contains the server delimiter');
      wire = (wire ? wire + delimiter : '') + encode(parts[i]);
      await command('CREATE ' + quote(wire));
      added({ path: prefix, wire, delimiter, selectable: true });
    }
  }
  return quote(wire);
}

async function select(command: Command, folders: readonly RemoteFolder[], source: Ref, write: boolean) {
  if (!Number.isSafeInteger(source.id) || source.id < 1 || !Number.isSafeInteger(source.validity)) throw new Error('Invalid message ID');
  const lines = await command((write ? 'SELECT ' : 'EXAMINE ') + mailbox(folders, source.path));
  mailboxVersion(lines, source.validity);
  const uid = 'UID ' + source.id;
  const data = await command('UID FETCH ' + source.id + ' (UID FLAGS)');
  if (!data.some(s => s.startsWith('* ') && /\bFETCH \(/i.test(s) && new RegExp('\\b' + uid + '\\b').test(s))) {
    throw new Error('Message no longer in this folder. Search again.');
  }
}

export async function perform(request: Action, local: LocalStore, step: Step, remote: Remote, publish: Publish) {
  if (request.op === 'search') {
    return remote(request.account, (command, folders) => search(command, folders, request, publish));
  }
  const { source } = request;
  const account = source.account;
  const changed = () => publish({ local: local.data });
  if (request.op === 'localBody') {
    const raw = await step('Read local message', () => local.read(source));
    const body = await step('Decode local message', () => content(raw.subarray(0, 512 * 1024), source.id, 1, raw.length > 512 * 1024));
    publish({ localPath: source.path, content: body });
    return 'Message opened';
  }
  if (request.op === 'mark') {
    const { unread } = request;
    if (!account) {
      local.change(source, { unread });
      changed();
      return unread ? 'Marked unread' : 'Marked read';
    }
    return remote(account, async (command, folders) => {
      await select(command, folders, source, true);
      const lines = await command('UID STORE ' + source.id + (unread ? ' -' : ' +') + 'FLAGS (\\Seen)');
      const flags = lines.find(s => new RegExp('\\bUID ' + source.id + '\\b').test(s) && /FLAGS \(/i.test(s));
      if (!flags || /\\Seen\b/i.test(flags) === unread) throw new Error('Read status not confirmed. Refresh the folder.');
      publish({ changed: source, unread });
      return unread ? 'Marked unread' : 'Marked read';
    });
  }
  if (request.op !== 'archive' && request.op !== 'copy') throw new Error('Invalid action');
  const archive = request.op === 'archive';
  const rule = local.settings(account);
  const target = archive ? { account: rule.local ? undefined : account, path: archivePath(rule, source.path, request.date) } : request.target;
  validatePath(target.path);
  if (accountKey(account) === accountKey(target.account) && source.path === target.path) throw new Error('Message already in that folder.');
  const destination = target.path;
  const summary = (archive ? 'Archived in ' : 'Copied to ') + destination;
  if (!account && !target.account) {
    if (archive) local.change(source, { folder: destination });
    else {
      const raw = await step('Read local message', () => local.read(source));
      await step('Copy to ' + destination, signal => local.add(destination, local.message(source), raw, signal));
    }
    changed();
    return summary;
  }
  if (!account) {
    const message = local.message(source);
    const raw = await step('Read local message', () => local.read(source));
    return remote(target.account!, async (command, folders) => {
      const flags = [message.unread ? '' : '\\Seen', message.star ? '\\Flagged' : ''].filter(Boolean);
      await command('APPEND ' + mailbox(folders, destination) + ' (' + flags.join(' ') + ') {' + raw.length + '}', raw);
      publish({ ...target.account!, invalidate: destination });
      return summary;
    });
  }
  if (target.account && accountKey(account) !== accountKey(target.account)) throw new Error('Copy to Local Folders first.');
  return remote(account, async (command, folders) => {
    await select(command, folders, source, archive);
    if (target.account) {
      const dest = archive ? await createArchive(command, folders, destination, source.path,
        folder => publish({ ...account, added: [folder] })) : mailbox(folders, destination);
      await command('UID ' + (archive ? 'MOVE ' : 'COPY ') + source.id + ' ' + dest);
      publish({ ...account, invalidate: destination });
    } else {
      if (archive && !(await command('CAPABILITY')).some(line => /\bUIDPLUS\b/i.test(line))) {
        throw new Error('Local archiving needs UIDPLUS. Use Copy instead.');
      }
      const max = 16 * 1024 * 1024;
      const lines = await command('UID FETCH ' + source.id + ' (UID FLAGS RFC822.SIZE BODY.PEEK[]<0.' + (max + 1) + '>)');
      const part = fetchData(lines).find(p => p.id === source.id);
      if (!part || part.raw.length !== part.size || part.raw.length > max) throw new Error('Incomplete message or over 16 MiB. Nothing copied.');
      const header = await decodeHeader(part, source.validity);
      await step('Save complete message in ' + destination, signal => local.add(destination, header, part.raw, signal));
      changed();
      // Commit the entire local copy before marking exactly this UID for removal.
      if (archive) {
        try {
          await command('UID STORE ' + source.id + ' +FLAGS.SILENT (\\Deleted)');
          await command('UID EXPUNGE ' + source.id);
        } catch (error) {
          throw new Error('Local copy saved in ' + destination + '. Refresh the source to check removal. ' + String(error));
        }
      }
    }
    if (archive) publish({ changed: source });
    return summary;
  });
}
