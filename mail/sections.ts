// Only the FETCH replies for BODYSTRUCTURE and numeric BODY sections use this
// parser. The transport already framed each reply as one byte-preserving string.
type Value = string | null | Value[];
const invalid = () => new Error('Invalid IMAP body response');

function attributes(line: string, start: number): Value[] {
  let at = start, tokens = 0;
  function value(depth: number): Value {
    if (depth > 40 || ++tokens > 20000) throw invalid();
    if (line[at] === '(') {
      at++;
      const list: Value[] = [];
      while (true) {
        while (line[at] === ' ') at++;
        if (line[at] === ')') { at++; return list; }
        list.push(value(depth + 1));
      }
    }
    if (line[at] === '{') {
      const mark = /^\{(\d+)\}\r\n/.exec(line.slice(at, at + 24));
      if (!mark) throw invalid();
      at += mark[0].length;
      const begin = at;
      at += Number(mark[1]);
      if (at > line.length) throw invalid();
      return line.slice(begin, at);
    }
    if (line[at] === '"') {
      const begin = ++at;
      while (at < line.length && line[at] !== '"') {
        if (line[at] === '\\') at++;
        at++;
      }
      if (at >= line.length) throw invalid();
      return line.slice(begin, at++).replace(/\\(.)/g, '$1');
    }
    const begin = at;
    while (at < line.length && !' ()\r\n'.includes(line[at])) at++;
    if (begin === at) throw invalid();
    const atom = line.slice(begin, at);
    return atom.toUpperCase() === 'NIL' ? null : atom;
  }
  const list = value(0);
  if (at !== line.length || !Array.isArray(list) || list.length % 2) throw invalid();
  return list;
}

// A UID may follow the literals. Never look for tags or UIDs inside a payload.
export function fields(lines: string[], uid: number) {
  const result = new Map<string, Value>();
  for (const line of lines) {
    const fetch = /^\* \d+ FETCH /i.exec(line);
    if (!fetch) continue;
    const list = attributes(line, fetch[0].length);
    const row = new Map<string, Value>();
    for (let i = 0; i < list.length; i += 2) {
      const key = list[i];
      if (typeof key !== 'string') throw invalid();
      row.set(key.toUpperCase(), list[i + 1]);
    }
    if (row.get('UID') === String(uid)) for (const [k, v] of row) result.set(k, v);
  }
  if (!result.size) throw new Error('Message no longer available. Refresh the folder or search again.');
  return result;
}

function lower(v: Value) { return typeof v === 'string' ? v.toLowerCase() : ''; }
function parameter(params: Value, key: string) {
  if (Array.isArray(params)) for (let i = 0; i < params.length; i += 2) {
    const v = params[i + 1];
    if (lower(params[i]).split('*')[0] === key && typeof v === 'string') return v;
  }
  return '';
}
function attachment(disposition: Value, params: Value) {
  return (Array.isArray(disposition) && (lower(disposition[0]) === 'attachment' ||
    !!parameter(disposition[1], 'filename'))) || !!parameter(params, 'name');
}

type Part = { section: string; size: number; kind: 'plain' | 'html' | 'calendar'; headers: string; version?: 'plain' | 'html' };
export function bodyParts(tree: Value | undefined, path = ''): Part[] {
  if (!Array.isArray(tree) || !tree.length) throw invalid();
  if (Array.isArray(tree[0])) {
    const n = tree.findIndex(v => !Array.isArray(v));
    if (n < 1) throw invalid();
    const subtype = lower(tree[n]), params = tree[n + 1];
    if (attachment(tree[n + 2], params)) return [];
    const child = (i: number) => bodyParts(tree[i], (path ? path + '.' : '') + (i + 1));
    if (subtype === 'related') {
      const start = parameter(params, 'start');
      const root = start ? tree.findIndex(v => Array.isArray(v) && v[3] === start) : 0;
      return child(root < 0 || root >= n ? 0 : root);
    }
    const groups = Array.from({ length: n }, (_, i) => child(i));
    if (subtype === 'alternative') {
      const plain = groups.find(g => g.some(p => p.kind === 'plain'));
      const html = groups.find(g => g.some(p => p.kind === 'html'));
      if (!plain || !html || plain === html) return plain ?? html ?? groups.find(g => g.length) ?? [];
      for (const part of plain) part.version = 'plain';
      for (const part of html) part.version = 'html';
      return [...plain, ...html];
    }
    return groups.flat();
  }
  const kind = lower(tree[1]), params = tree[2];
  if (lower(tree[0]) !== 'text' || (kind !== 'plain' && kind !== 'html' && kind !== 'calendar') || attachment(tree[9], params)) return [];
  const size = Number(tree[6]);
  if (typeof tree[6] !== 'string' || !Number.isSafeInteger(size) || size < 0) throw invalid();
  if (!size) return [];
  // Supply only the decoding fields PostalMime needs. Never interpolate arbitrary
  // server strings into a header or use a server-provided IMAP section number.
  // Decode inline calendar fallbacks as text. Never pass them to a calendar app.
  let headers = 'Content-Type: text/' + (kind === 'calendar' ? 'plain' : kind);
  for (const name of ['charset', 'format', 'delsp']) {
    const value = parameter(params, name);
    if (/^[a-z0-9._:-]{1,64}$/i.test(value)) headers += '; ' + name + '=' + value;
  }
  const encoding = lower(tree[5]);
  if (encoding === 'base64' || encoding === 'quoted-printable') headers += '\r\nContent-Transfer-Encoding: ' + encoding;
  return [{ section: path || '1', kind, size, headers: headers + '\r\n\r\n' }];
}
