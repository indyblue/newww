'use strict';
// What `node:test/reporters` exports. Each turns the events of a run into text.
const process = require('process');
const { inspect } = require('internal/inspect');
const { Transform } = require('stream');

const useColors = () => { const { env, stdout } = process; return env.FORCE_COLOR ? env.FORCE_COLOR !== '0' : !env.NO_COLOR && !!stdout?.isTTY; };
const indented = (s, by) => s.replace(/^(?=.)/gm, by);
const own = (e) => (e?.code === 'ERR_TEST_FAILURE' && e.cause !== undefined ? e.cause : e);
const duration = (d) => (d.details?.duration_ms === undefined ? '' : ` (${d.details.duration_ms}ms)`);
const remark = (d) => (d.skip !== undefined ? ` # ${typeof d.skip === 'string' && d.skip ? d.skip : 'SKIP'}` : d.todo !== undefined ? ` # ${typeof d.todo === 'string' && d.todo ? d.todo : 'TODO'}` : '');
/** Without the frames of the runner itself. */
const errorText = (e, colors) => {
  e = own(e);
  if (typeof e === 'string') return e;
  return inspect(e, { colors }).split('\n').filter((l) => !/^\s+at (.*\()?node:/.test(l)).join('\n');
};

class Spec {
  #open = []; #failed = [];
  constructor() {
    const on = useColors(), paint = (code) => (s) => (on ? `\x1b[${code}m${s}\x1b[39m` : s);
    Object.assign(this, { colors: on, red: paint(31), green: paint(32), blue: paint(34), gray: paint(90) });
  }
  #line(d, failed) {
    const mark = d.skip !== undefined ? this.gray('﹣') : failed ? (d.todo !== undefined ? this.gray('⚠') : this.red('✖')) : this.green('✔');
    return `${mark} ${d.name}${this.gray(duration(d))}${remark(d)}\n`;
  }
  /** The tests around a report come first. */
  #around(nesting) {
    let s = '';
    for (const t of this.#open.slice(0, nesting)) if (t && !t.shown) { t.shown = true; s += `${'  '.repeat(t.nesting)}▶ ${t.name}\n`; }
    return s;
  }
  format({ type, data }) {
    const by = '  '.repeat(data.nesting ?? 0);
    switch (type) {
      case 'test:start':
        this.#open.length = data.nesting;
        this.#open[data.nesting] = { name: data.name, nesting: data.nesting };
        return '';
      case 'test:pass':
      case 'test:fail': {
        const failed = type === 'test:fail', around = this.#around(data.nesting);
        this.#open.length = data.nesting;
        if (failed && data.todo === undefined && data.details.error?.failureType !== 'subtestsFailed') this.#failed.push(data);
        return around + by + this.#line(data, failed);
      }
      case 'test:stdout': case 'test:stderr': return data.message;
      case 'test:diagnostic': return `${this.#around(data.nesting)}${by}${this.blue(`ℹ ${data.message}`)}\n`;
      default: return '';
    }
  }
  end() {
    if (!this.#failed.length) return '';
    const one = (d) => `\ntest at ${require('path').relative(process.cwd(), d.file ?? '') || d.file}:${d.line}:${d.column}\n${this.#line(d, true)}${indented(errorText(d.details.error, this.colors), '  ')}\n`;
    return `\n${this.red('✖ failing tests:')}\n${this.#failed.splice(0).map(one).join('')}`;
  }
}

class Tap {
  #began = false;
  format({ type, data }) {
    const by = '    '.repeat(data.nesting ?? 0), clean = (s) => String(s).replace(/[\\#]/g, '\\$&').replace(/\n/g, '\\n');
    const head = this.#began ? '' : 'TAP version 13\n';
    this.#began = true;
    switch (type) {
      case 'test:start': return `${head}${by}# Subtest: ${clean(data.name)}\n`;
      case 'test:plan': return `${head}${by}1..${data.count}\n`;
      case 'test:diagnostic': return `${head}${by}# ${clean(data.message)}\n`;
      case 'test:stdout': case 'test:stderr': return head + data.message.replace(/\n?$/, '\n').replace(/^(?=.)/gm, '# ');
      case 'test:pass': case 'test:fail': {
        const { error, duration_ms, type: kind } = data.details, note = data.skip !== undefined ? ` # SKIP${typeof data.skip === 'string' ? ` ${clean(data.skip)}` : ''}` : data.todo !== undefined ? ` # TODO${typeof data.todo === 'string' ? ` ${clean(data.todo)}` : ''}` : '';
        let s = `${head}${by}${type === 'test:pass' ? 'ok' : 'not ok'} ${data.testNumber} - ${clean(data.name)}${note}\n${by}  ---\n${by}  duration_ms: ${duration_ms}\n${by}  type: '${kind}'\n`;
        if (error) {
          const e = own(error), block = (name, text) => `${by}  ${name}: |-\n${indented(text, `${by}    `)}\n`;
          if (data.file) s += `${by}  location: '${data.file}:${data.line}:${data.column}'\n`;
          s += `${by}  failureType: '${error.failureType}'\n${block('error', String(e?.message ?? e))}`;
          if (e?.code) s += `${by}  code: '${e.code}'\n`;
          if (e?.name) s += `${by}  name: '${e.name}'\n`;
          if (e?.operator) s += `${by}  expected: ${JSON.stringify(inspect(e.expected))}\n${by}  actual: ${JSON.stringify(inspect(e.actual))}\n${by}  operator: '${e.operator}'\n`;
          if (e?.stack) s += block('stack', e.stack.split('\n').filter((l) => /^\s+at /.test(l) && !l.includes('node:internal/')).map((l) => l.trim().slice(3)).join('\n'));
        }
        return `${s}${by}  ...\n`;
      }
      default: return '';
    }
  }
  end() { return ''; }
}

class Dot {
  #n = 0; #failed = new Spec();
  format(event) {
    const { type } = event;
    if (type === 'test:fail') this.#failed.format(event);
    if (type !== 'test:pass' && type !== 'test:fail') return '';
    return (type === 'test:pass' ? '.' : 'X') + (++this.#n % 20 ? '' : '\n');
  }
  end() { return `\n${this.#failed.end()}`; }
}

class JUnit {
  #levels = [[]]; #notes = '';
  format({ type, data }) {
    const xml = (s) => String(s).replace(/[&<>"]/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
    if (type === 'test:start') this.#levels[data.nesting + 1] = [];
    else if (type === 'test:diagnostic') this.#notes += `\t<!-- ${String(data.message).replaceAll('--', '- -')} -->\n`;
    else if (type === 'test:pass' || type === 'test:fail') {
      const inner = this.#levels[data.nesting + 1] ?? [], by = '\t'.repeat(data.nesting + 1), { error, duration_ms } = data.details, time = (duration_ms / 1000).toFixed(6);
      let s;
      if (inner.length) s = `${by}<testsuite name="${xml(data.name)}" time="${time}" disabled="0" errors="0" tests="${inner.length}" failures="${inner.filter((t) => t.failed).length}" skipped="${inner.filter((t) => t.skipped).length}">\n${inner.map((t) => t.text).join('')}${by}</testsuite>\n`;
      else {
        const body = data.skip !== undefined ? `<skipped type="skipped" message="${xml(data.skip)}"/>` : error ? `<failure type="${error.failureType}" message="${xml(own(error)?.message ?? error)}">\n${xml(errorText(error))}\n${by}\t</failure>` : '';
        s = `${by}<testcase name="${xml(data.name)}" time="${time}" classname="test"${data.file ? ` file="${xml(data.file)}"` : ''}${body ? `>\n${by}\t${body}\n${by}</testcase>` : '/>'}\n`;
      }
      this.#levels[data.nesting].push({ text: s, failed: type === 'test:fail', skipped: data.skip !== undefined });
      this.#levels.length = data.nesting + 1;
    }
    return '';
  }
  end() { return `<?xml version="1.0" encoding="utf-8"?>\n<testsuites>\n${this.#levels[0].map((t) => t.text).join('')}${this.#notes}</testsuites>\n`; }
}

const generator = (Class) => async function* (source) {
  const r = new Class();
  for await (const e of source) { const s = r.format(e); if (s) yield s; }
  const s = r.end();
  if (s) yield s;
};
/** A stream, with or without `new`. */
function spec() {
  const r = new Spec();
  return new Transform({
    writableObjectMode: true,
    transform(e, _, done) { done(null, r.format(e)); },
    flush(done) { done(null, r.end()); },
  });
}
const reporters = { spec, tap: generator(Tap), dot: generator(Dot), junit: generator(JUnit) };
Object.defineProperty(reporters, 'lcov', { enumerable: true, get() { throw new Error('Coverage is not supported'); } });
module.exports = { Spec, reporters };
