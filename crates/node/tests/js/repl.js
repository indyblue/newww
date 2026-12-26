const { test } = require('node:test');
const assert = require('node:assert/strict');
const repl = require('node:repl'), fs = require('fs'), path = require('path');
const { PassThrough } = require('stream');

/** What a console prints for `lines`. */
async function session(lines, options) {
  const input = new PassThrough(), output = new PassThrough().setEncoding('utf8');
  let text = '';
  output.on('data', (d) => { text += d; });
  const r = repl.start({ input, output, ...options });
  input.end(lines.map((l) => `${l}\n`).join(''));
  await new Promise((resolve) => r.on('exit', resolve));
  return text;
}
test('values, statements over several lines, and commands', async () => {
  assert.equal(await session(['1 + 1', '_ * 21', 'const x = {', ' a: 1 }', 'x', '{ b: 2 }', 'let t = `a', 'b`; t', 'function f() {', 'return 1 }', 'f()', 'if (1) {', '.break', '.nope', 'os.EOL', 'global === globalThis']), [
    '> 2', '> 42', '> ... undefined', '> { a: 1 }', '> { b: 2 }', "> ... 'a\\nb'", '> ... undefined', '> 1', '> ... > Invalid REPL keyword', "> '\\n'", '> true', '> ',
  ].join('\n'));
  assert.match(await session(['.help']), /\.load .*\n\.save /);
});
test('await', async () => {
  assert.equal(await session(['await Promise.resolve(5)', 'const { y, z = 3 } = await { y: 1 }; class A { n = y + z }; new A().n', 'z', 'for await (const v of [1, 2]) {', 'console.assert(v)', '}', 'async () => await 1']), '> 5\n> 4\n> 3\n> ... ... undefined\n> [AsyncFunction (anonymous)]\n> ');
});
test('errors', async () => {
  assert.equal(await session(['throw 1', 'await Promise.reject(new TypeError("no"))', 'nope', '_error.name', '1 +* 2', '2'], { prompt: '$ ' }).then((s) => s.replace(/\n {4}at .*/g, '')),
    "$ Uncaught 1\n$ Uncaught TypeError: no\n$ Uncaught ReferenceError: nope is not defined\n$ 'ReferenceError'\n$ Uncaught SyntaxError: Unexpected token '*'\n$ 2\n$ ");
});
test('its own evaluation, output and commands', async () => {
  const evaluate = (code, _context, _file, cb) => (code.includes(';') ? cb(null, code.trim().toUpperCase()) : cb(new repl.Recoverable(new SyntaxError())));
  assert.equal(await session(['a', 'b;'], { eval: evaluate, writer: (s) => `<${s}>` }), '> ... <A\nB;>\n> ');
  const input = new PassThrough(), r = repl.start({ input, output: new PassThrough(), ignoreUndefined: true });
  r.context.given = 6;
  const said = new Promise((resolve) => r.defineCommand('say', { help: 'says', action(text) { resolve(text); this.displayPrompt(); } }));
  input.write('.say hello  you\ngiven *= 7\n');
  assert.equal(await said, 'hello  you');
  await new Promise((resolve) => setImmediate(resolve));
  assert.equal(r.context.given, 42);
  const complete = (line) => new Promise((resolve) => r.complete(line, (_, [hits]) => resolve(hits)));
  assert.deepEqual(await complete('1 + given.toF'), ['toFixed']);
  assert.deepEqual(await complete("require('node:test"), ['node:test', 'node:test/reporters']);
  assert.deepEqual(await complete('.sa'), ['save', 'say']);
  assert.ok((await complete('giv')).includes('given') && (await complete('awa')).includes('await'));
  r.close();
});
test('history', async () => {
  const file = path.resolve('state/history');
  const r = repl.start({ input: new PassThrough(), output: new PassThrough() });
  await new Promise((resolve) => r.setupHistory(file, resolve));
  r.history.unshift('1', '2');
  r.close();
  const next = repl.start({ input: new PassThrough(), output: new PassThrough() });
  await new Promise((resolve) => next.setupHistory(file, resolve));
  assert.deepEqual([next.history, fs.statSync(file).mode & 0o777], [['1', '2'], 0o600]);
  next.close();
});
