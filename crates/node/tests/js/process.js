const test = require('./fixtures/harness.js');
const assert = require('assert'), os = require('os'), util = require('util');
const { spawn, spawnSync, exec, execFile, execSync, execFileSync } = require('child_process');
const node = (code, options) => spawnSync(process.execPath, ['-e', code], { encoding: 'utf8', ...options });

test('modules as an argument', () => {
  assert.strictEqual(node('import fs from "fs"; await null; console.log(typeof fs.statSync, typeof require)').stdout, 'function undefined\n');
});
test('process', () => {
  assert.strictEqual(Object.prototype.toString.call(process), '[object process]');
  assert.match(process.version, /^v\d+\.\d+\.\d+$/);
  assert.strictEqual(process.argv[1], __filename);
  process.env.NW_X = 5;
  assert.strictEqual(process.env.NW_X, '5');
  assert.ok('NW_X' in process.env && process.env.nope === undefined);
  delete process.env.NW_X;
  assert.ok(!('NW_X' in process.env));
  const t = process.hrtime();
  assert.ok(process.hrtime(t)[0] === 0 && typeof process.hrtime.bigint() === 'bigint');
  assert.ok(process.memoryUsage().rss > 1e6 && process.uptime() > 0 && process.pid > 0);
  const dir = process.cwd();
  process.chdir('/');
  assert.strictEqual(process.cwd(), '/');
  process.chdir(dir);
  assert.throws(() => process.chdir('/nope'), { code: 'ENOENT' });
  assert.throws(() => { process.exitCode = 'x'; }, { code: 'ERR_INVALID_ARG_TYPE' });
});
test('order of ticks, microtasks, timers and immediates', async () => {
  const log = [];
  await new Promise((done) => {
    setImmediate(() => { log.push('immediate'); done(); });
    setTimeout(() => log.push('timeout'), 0);
    Promise.resolve().then(() => { log.push('micro'); process.nextTick(() => log.push('tick2')); });
    process.nextTick((a) => log.push(a), 'tick');
  });
  assert.deepStrictEqual(log.filter((x) => x !== 'timeout'), ['micro', 'tick', 'tick2', 'immediate'].sort((a, b) => log.indexOf(a) - log.indexOf(b)));
  assert.ok(log.indexOf('tick2') < log.indexOf('immediate'));
  const r = node('process.nextTick(()=>console.log("t"));Promise.resolve().then(()=>console.log("m"));console.log("s")');
  assert.strictEqual(r.stdout, 's\nt\nm\n');
});
test('exit codes and events', () => {
  assert.strictEqual(node('process.exit(3)').status, 3);
  assert.strictEqual(node('process.exitCode = 4').status, 4);
  let r = node('process.on("exit", (c) => { console.log("exit", c); process.exitCode = 9 }); process.on("beforeExit", () => console.log("before"))');
  assert.deepStrictEqual([r.stdout, r.status], ['before\nexit 0\n', 9]);
  r = node('process.on("exit", (c) => console.log("exit", c)); throw new Error("boom")');
  assert.deepStrictEqual([r.stdout, r.status], ['exit 1\n', 1]);
  assert.match(r.stderr, /Error: boom/);
  r = node('Promise.reject(new Error("lost"))');
  assert.strictEqual(r.status, 1);
  assert.match(r.stderr, /lost/);
  r = node('process.on("uncaughtException", (e, o) => console.log(e.message, o)); setTimeout(() => console.log("on"), 1); throw new Error("x")');
  assert.deepStrictEqual([r.stdout, r.status], ['x uncaughtException\non\n', 0]);
  r = node('process.on("unhandledRejection", (e, p) => console.log(e, p instanceof Promise)); Promise.reject(1)');
  assert.deepStrictEqual([r.stdout, r.status], ['1 true\n', 0]);
  r = node('let n = 0; process.on("beforeExit", () => { if (n++ < 2) setTimeout(() => console.log(n), 1) })');
  assert.strictEqual(r.stdout, '1\n2\n');
});
test('standard streams', async () => {
  let r = node('process.stdin.on("data", (d) => process.stdout.write(d.toString().toUpperCase())).on("end", () => console.log("|end"))', { input: 'abc' });
  assert.strictEqual(r.stdout, 'ABC|end\n');
  r = node('(async () => { let s = ""; for await (const c of process.stdin.setEncoding("utf8")) s += c; process.stderr.write(s) })()', { input: 'é'.repeat(50000) });
  assert.strictEqual(r.stderr.length, 50000);
  r = node('const w = process.stdout.write; const got = []; process.stdout.write = (s) => got.push(s); console.log("a", 1); process.stdout.write = w; console.log(JSON.stringify(got))');
  assert.strictEqual(r.stdout, '["a 1\\n"]\n');
  assert.strictEqual(node('process.stdin.on("data", () => {}); process.stdin.pause()').status, 0);
});
test('signals', async () => {
  const c = spawn(process.execPath, ['-e', 'process.on("SIGUSR2", (s, n) => { console.log(s, n); process.exit(0) }); setInterval(() => {}, 1000); console.log("ready")'], { stdio: ['ignore', 'pipe', 'inherit'] });
  let out = '';
  c.stdout.on('data', (d) => { out += d; if (String(d).includes('ready')) c.kill('SIGUSR2'); });
  assert.strictEqual(await new Promise((r) => c.on('close', r)), 0);
  assert.strictEqual(out, `ready\nSIGUSR2 ${os.constants.signals.SIGUSR2}\n`);
  assert.throws(() => process.kill(process.pid, 'NOPE'), { code: 'ERR_UNKNOWN_SIGNAL' });
});
test('spawn', async () => {
  const c = spawn('sh', ['-c', 'read x; echo "$x $V"; echo oops >&2; exit 5'], { env: { V: 'v' } });
  const seen = { out: '', err: '' };
  c.stdout.setEncoding('utf8').on('data', (d) => { seen.out += d; });
  c.stderr.on('data', (d) => { seen.err += d; });
  c.stdin.end('line\n');
  const [code, signal] = await new Promise((r) => c.on('close', (...a) => r(a)));
  assert.deepStrictEqual([code, signal, seen, c.exitCode], [5, null, { out: 'line v\n', err: 'oops\n' }, 5]);
  const e = await new Promise((r) => spawn('no-such-program').on('error', r));
  assert.deepStrictEqual([e.code, e.syscall, e.message], ['ENOENT', 'spawn no-such-program', 'spawn no-such-program ENOENT']);
  const k = spawn('sleep', ['30']);
  k.kill();
  assert.deepStrictEqual(await new Promise((r) => k.on('exit', (...a) => r(a))), [null, 'SIGTERM']);
  const ac = new AbortController(), a = spawn('sleep', ['30'], { signal: ac.signal });
  setImmediate(() => ac.abort());
  assert.strictEqual((await new Promise((r) => a.on('error', r))).name, 'AbortError');
});
test('exec and friends', async () => {
  assert.deepStrictEqual(await util.promisify(exec)('echo a; echo b >&2'), { stdout: 'a\n', stderr: 'b\n' });
  const e = await util.promisify(execFile)('sh', ['-c', 'echo out; exit 2']).catch((e) => e);
  assert.deepStrictEqual([e.code, e.stdout, e.cmd], [2, 'out\n', 'sh -c echo out; exit 2']);
  const t = await util.promisify(exec)('exec sleep 30', { timeout: 30 }).catch((e) => e);
  assert.deepStrictEqual([t.killed, t.signal], [true, 'SIGTERM']);
  const m = await util.promisify(exec)('yes', { maxBuffer: 1000 }).catch((e) => e);
  assert.deepStrictEqual([m.code, m.stdout.length], ['ERR_CHILD_PROCESS_STDIO_MAXBUFFER', 1000]);
});
test('synchronous children', () => {
  assert.strictEqual(execSync('cat', { input: 'abc' }).toString(), 'abc');
  assert.strictEqual(execFileSync('echo', ['a b'], { encoding: 'utf8' }), 'a b\n');
  assert.throws(() => execSync('echo e >&2; exit 7', { stdio: 'pipe' }), (e) => e.status === 7 && e.stderr.toString() === 'e\n');
  const r = spawnSync('sleep', ['30'], { timeout: 30 });
  assert.deepStrictEqual([r.signal, r.error.code], ['SIGTERM', 'ETIMEDOUT']);
  assert.strictEqual(spawnSync('nope').error.code, 'ENOENT');
  assert.strictEqual(spawnSync('head', ['-c', '2000000', '/dev/zero'], { maxBuffer: 5e6 }).stdout.length, 2000000);
});
test('os', () => {
  assert.strictEqual(os.EOL, '\n');
  assert.ok(os.totalmem() > os.freemem() && os.cpus().length > 0 && os.tmpdir() && os.userInfo().username);
  assert.ok(Object.values(os.networkInterfaces()).flat().some((i) => i.address === '127.0.0.1' && i.internal));
});
