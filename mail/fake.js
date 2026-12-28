// Stateful peer for --fake-imap. This entry point never loads the user's clients or keyring.
/** @type {import('./types').Identity[]} */
const accounts = [
  { email: 'work@example.org', provider: 'gmail' },
  { email: 'home@example.org', provider: 'outlook' },
];

const quote = s => JSON.stringify(s);
function initial(account) {
  const folders = new Map();
  for (const name of ['INBOX', 'Projects', 'Archives', 'Archives/2024', 'Trash']) folders.set(name, []);
  for (const name of ['INBOX', 'Projects']) {
    const rows = folders.get(name);
    for (let uid = 1; uid <= (name === 'INBOX' ? 63 : 3); uid++) {
      const date = new Date(Date.UTC(2024, 5, uid, 12)).toUTCString();
      const subject = uid === 1 ? 'Lighthouse survey' : 'Field report ' + uid;
      const raw = Buffer.from([
        'From: Robin <robin@example.org>', 'To: ' + account.email, 'Subject: ' + subject, 'Date: ' + date,
        'Message-ID: <' + uid + '.' + name + '@example.org>', 'Content-Type: text/plain; charset=utf-8', '',
        name + ' / ' + account.email + ' / ' + uid, uid === 1 ? 'Breakwater notes · café' : 'Observations and measurements.', '',
      ].join('\r\n'));
      rows.push({ uid, raw, flags: uid % 2 ? [] : ['\\Seen'] });
    }
  }
  return folders;
}

let nextUid = 1000;
const stores = new Map(accounts.map(a => [a.email, initial(a)]));
const unquote = name => name.startsWith('"') ? JSON.parse(name) : name;
function matches(row, query, literal) {
  const raw = row.raw.toString();
  const [headers, body] = raw.split('\r\n\r\n');
  const field = / (TEXT|FROM|TO|SUBJECT|BODY) (.+)$/.exec(query);
  if (field) {
    const value = field[1] === 'TEXT' ? raw : field[1] === 'BODY' ? body :
      headers.split('\r\n').find(line => line.toUpperCase().startsWith(field[1] + ':')) ?? '';
    if (!value.toLowerCase().includes((literal?.toString() ?? unquote(field[2])).toLowerCase())) return false;
    query = query.slice(0, field.index);
  }
  if (query.includes(' UNSEEN') && row.flags.includes('\\Seen')) return false;
  if (query.includes(' SEEN') && !row.flags.includes('\\Seen')) return false;
  if (query.includes(' FLAGGED') && !row.flags.includes('\\Flagged')) return false;
  const date = Date.parse(/^Date: (.+)$/m.exec(headers)?.[1]);
  const since = / SINCE (\S+)/.exec(query), before = / BEFORE (\S+)/.exec(query);
  return !(since && date < Date.parse(since[1]) || before && date >= Date.parse(before[1]));
}

function transport(email) {
  const folders = stores.get(email);
  if (!folders) throw new Error('Unknown fixture account');
  return () => {
    let selected;
    return {
      async connect() { return ['* OK ready']; },
      async upgrade() {},
      close() {},
      async request(line, signal, literal) {
        await new Promise(resolve => setTimeout(resolve, 12));
        signal.throwIfAborted();
        const [, tag, cmd] = /^(\S+) (.*)$/.exec(line);
        const ok = (...lines) => [...lines, tag + ' OK done'];
        const no = [tag + ' NO invalid command or folder'];
        if (/^AUTHENTICATE |^LOGOUT$/.test(cmd)) return ok();
        if (cmd === 'CAPABILITY') return ok('* CAPABILITY IMAP4rev1 UIDPLUS MOVE');
        if (cmd.startsWith('LIST ')) return ok(...Array.from(folders.keys(), key => '* LIST () "/" ' + quote(key)));
        if (cmd.startsWith('CREATE ')) {
          const path = unquote(cmd.slice(7));
          if (folders.has(path)) return no;
          folders.set(path, []);
          return ok();
        }
        if (cmd.startsWith('STATUS ')) {
          const key = cmd.slice(7, cmd.lastIndexOf(' ('));
          const rows = folders.get(unquote(key));
          return rows ? ok('* STATUS ' + key + ' (MESSAGES ' + rows.length + ' UNSEEN ' +
            rows.filter(r => !r.flags.includes('\\Seen')).length + ')') : no;
        }
        if (/^(EXAMINE|SELECT) /.test(cmd)) {
          selected = folders.get(unquote(cmd.slice(cmd.indexOf(' ') + 1)));
          return selected ? ok('* ' + selected.length + ' EXISTS', '* OK [UIDVALIDITY 87] valid') : no;
        }
        const append = /^APPEND (.+) \(([^)]*)\) \{(\d+)\}$/.exec(cmd);
        if (append) {
          const rows = folders.get(unquote(append[1]));
          if (!rows || literal?.length !== Number(append[3])) return no;
          rows.push({ uid: nextUid++, flags: append[2].split(' ').filter(Boolean), raw: literal });
          return ok();
        }
        if (!selected) return no;
        if (cmd.startsWith('UID SEARCH ')) {
          return ok('* SEARCH ' + selected.filter(r => matches(r, cmd, literal)).map(r => r.uid).join(' '));
        }
        const fetch = /^(UID )?FETCH ([\d,:]+) /.exec(cmd);
        if (fetch) {
          const [first, last] = fetch[2].split(':').map(Number);
          const ids = fetch[2].split(',').map(Number);
          return ok(...selected.flatMap(({ uid, flags, raw }, i) => {
            if (fetch[1] ? !ids.includes(uid) : i + 1 < first || i + 1 > last) return [];
            const start = '* ' + (i + 1) + ' FETCH (UID ' + uid + ' FLAGS (' + flags.join(' ') + ')';
            const data = raw.toString('latin1');
            const body = data.slice(data.indexOf('\r\n\r\n') + 4);
            if (cmd.includes('BODYSTRUCTURE')) return [start + ' BODYSTRUCTURE ("TEXT" "PLAIN" ("CHARSET" "UTF-8") NIL NIL "8BIT" ' + body.length + ' 1))'];
            if (cmd.includes('BODY.PEEK[1]')) {
              const part = body.slice(0, Number(/<0\.(\d+)>/.exec(cmd)[1]));
              return [start + ' BODY[1]<0> {' + part.length + '}\r\n' + part + ')'];
            }
            if (!cmd.includes('BODY.PEEK')) return [start + ')'];
            const len = Number(/<0\.(\d+)>/.exec(cmd)[1]);
            const text = (cmd.includes('HEADER.FIELDS') ? data.split('\r\n\r\n')[0] + '\r\n\r\n' : data).slice(0, len);
            return [start + ' RFC822.SIZE ' + raw.length + ' BODY[]<0> {' + text.length + '}\r\n' + text + ')'];
          }));
        }
        const [, op, id, rest] = /^UID (STORE|COPY|MOVE|EXPUNGE) (\d+) ?(.*)$/.exec(cmd) ?? [];
        const index = selected.findIndex(row => row.uid === Number(id));
        if (index < 0) return no;
        const row = selected[index];
        if (op === 'STORE') {
          const flag = /\((\\\w+)\)/.exec(rest)[1];
          row.flags = row.flags.filter(f => f !== flag);
          if (rest.startsWith('+')) row.flags.push(flag);
          return ok('* ' + (index + 1) + ' FETCH (UID ' + id + ' FLAGS (' + row.flags.join(' ') + '))');
        }
        if (op === 'EXPUNGE') {
          if (!row.flags.includes('\\Deleted')) return no;
        } else {
          const rows = folders.get(unquote(rest));
          if (!rows) return no;
          rows.push({ ...row, uid: nextUid++ });
        }
        if (op !== 'COPY') selected.splice(index, 1);
        return ok();
      },
    };
  };
}
module.exports = { accounts, transport };
