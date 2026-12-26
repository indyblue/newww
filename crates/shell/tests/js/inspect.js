// A client of the Chrome DevTools Protocol that debugs `inspect-app`.
'use strict';
const assert = require('node:assert');
const path = require('node:path');
const debug = require('./cdp.js');
const { Client } = debug;

const app = path.join(__dirname, 'inspect-app');
const place = (paused) => {
  const f = paused.callFrames[0];
  return `${f.functionName}:${f.location.lineNumber + 1}`;
};
async function scope(c, frame, type) {
  const s = frame.scopeChain.find((s) => s.type === type);
  const { result } = await c.send('Runtime.getProperties', { objectId: s.object.objectId, ownProperties: true });
  return Object.fromEntries(result.map((p) => [p.name, p.value.value ?? p.value.description]));
}

async function mainProcess(url) {
  const c = await Client.open(url);
  const step = async (method, params) => {
    const next = c.event('Debugger.paused');
    await c.send(method, params);
    return next;
  };
  await c.send('Runtime.enable');
  await c.event('Runtime.executionContextCreated');
  await c.send('Debugger.enable');
  const file = `file://${app}/main.js`;
  const { breakpointId, locations } = await c.send('Debugger.setBreakpointByUrl', { url: file, lineNumber: 4, condition: 'sum > 5' });
  assert.deepEqual(locations, []);

  // Stops before the first statement, with the file as the client knows it.
  let p = await step('Runtime.runIfWaitingForDebugger');
  assert.equal(p.reason, 'Break on start');
  assert.equal(place(p), ':1');
  const script = await c.event('Debugger.scriptParsed', (s) => s.url === file);
  await c.event('Debugger.breakpointResolved', (b) => b.breakpointId === breakpointId);
  const { scriptSource } = await c.send('Debugger.getScriptSource', { scriptId: script.scriptId });
  assert.equal(scriptSource, require('node:fs').readFileSync(path.join(app, 'main.js'), 'utf8'));
  const possible = await c.send('Debugger.getPossibleBreakpoints', { start: { scriptId: script.scriptId, lineNumber: 2 }, end: { scriptId: script.scriptId, lineNumber: 6 } });
  assert.deepEqual(possible.locations.map((l) => [l.lineNumber, l.columnNumber]), [[3, 6], [4, 2]]);

  // A breakpoint with a condition; variables are read, set and used.
  p = await step('Debugger.resume');
  assert.equal(place(p), 'add:5');
  assert.deepEqual(p.hitBreakpoints, [breakpointId]);
  assert.equal(p.callFrames[1].location.lineNumber, 8);
  assert.deepEqual(await scope(c, p.callFrames[0], 'local'), { a: 40, b: 2, sum: 42 });
  assert.equal((await scope(c, p.callFrames[1], 'local')).greeting, 'hello');
  const on = (callFrameId, expression) => c.send('Debugger.evaluateOnCallFrame', { callFrameId, expression, returnByValue: true });
  assert.equal((await on(p.callFrames[0].callFrameId, 'a * 2 + greeting.length')).result.value, 85);
  assert.match((await on(p.callFrames[0].callFrameId, 'nope')).exceptionDetails.exception.description, /^ReferenceError: nope is not defined/);
  await c.send('Debugger.setVariableValue', { callFrameId: p.callFrames[0].callFrameId, scopeNumber: 0, variableName: 'sum', newValue: { value: 7 } });
  assert.equal((await scope(c, p.callFrames[0], 'local')).sum, 7);
  // While paused, the rest of the protocol works too.
  assert.equal(await c.value('1 + 1'), 2);

  // Stepping, also over `await`.
  p = await step('Debugger.stepOut');
  assert.equal(place(p), ':15');
  p = await step('Debugger.stepInto');
  assert.equal(place(p), 'later:11');
  p = await step('Debugger.stepOver');
  assert.equal(place(p), 'later:12');
  p = await step('Debugger.stepInto');
  assert.equal(place(p), 'add:4');
  await c.send('Debugger.removeBreakpoint', { breakpointId });
  await c.send('Debugger.resume');
  await assert.rejects(c.send('Debugger.resume'), /while paused/);

  // The console, with previews.
  const log = await c.event('Runtime.consoleAPICalled', (e) => e.type === 'log');
  assert.equal(log.args[0].value, 'hello');
  assert.deepEqual(log.args[1].preview.properties, [{ name: 'answer', type: 'number', value: '7' }]);
  assert.equal(log.args[2].description, 'Map(1)');
  assert.deepEqual([log.args[2].preview.entries[0].key.description, log.args[2].preview.entries[0].value.description], ['k', '1']);
  assert.equal(log.stackTrace.callFrames[0].lineNumber, 8);

  // Objects by id.
  const { result: point } = await c.send('Runtime.evaluate', { expression: 'point', objectGroup: 'test' });
  assert.deepEqual([point.type, point.className, point.description], ['object', 'Point', 'Point']);
  const props = await c.send('Runtime.getProperties', { objectId: point.objectId, ownProperties: true });
  assert.deepEqual(props.result.map((x) => [x.name, x.value.value]), [['x', 4]]);
  assert.equal(props.internalProperties[0].name, '[[Prototype]]');
  const called = await c.send('Runtime.callFunctionOn', {
    objectId: point.objectId, functionDeclaration: 'function (n, big) { return [this.double + n, big]; }',
    arguments: [{ value: 1 }, { unserializableValue: '-0' }], returnByValue: true,
  });
  assert.deepEqual(called.result.value, [9, '-0']);
  await c.send('Runtime.releaseObjectGroup', { objectGroup: 'test' });
  await assert.rejects(c.send('Runtime.getProperties', { objectId: point.objectId }), /Could not find object/);
  assert.equal(await c.value('await Promise.resolve(5)', { replMode: true }), 5);
  assert.equal(await c.value('const awaited = await Promise.resolve(6); awaited', { replMode: true }), 6);
  const failed = await c.send('Runtime.evaluate', { expression: 'Promise.reject(new RangeError("no"))', awaitPromise: true });
  assert.match(failed.exceptionDetails.exception.description, /^RangeError: no/);
  // Evaluating while the user types must not change anything.
  const eager = await c.send('Runtime.evaluate', { expression: 'point.x = 5', throwOnSideEffect: true });
  assert.match(eager.exceptionDetails.exception.description, /side-effect/);
  assert.equal(await c.value('point.x'), 4);
  const syntax = await c.send('Runtime.compileScript', { expression: 'if (' });
  assert.match(syntax.exceptionDetails.exception.description, /^SyntaxError/);
  await assert.rejects(c.send('Nothing.here'), (e) => e.code === -32601);

  // Exceptions: caught ones only on request, uncaught ones with an event for the console.
  await c.send('Debugger.setPauseOnExceptions', { state: 'all' });
  let result = c.value('tryIt()');
  p = await c.event('Debugger.paused');
  assert.deepEqual([p.reason, p.data.uncaught, p.data.className, place(p)], ['exception', false, 'TypeError', ':17']);
  await c.send('Debugger.resume');
  assert.equal(await result, 'caught');
  await c.send('Debugger.setPauseOnExceptions', { state: 'uncaught' });
  assert.equal(await c.value('tryIt()'), 'caught');
  await c.send('Debugger.setPauseOnExceptions', { state: 'none' });
  await c.value('process.on("uncaughtException", () => {}); setTimeout(fail); 0');
  const thrown = await c.event('Runtime.exceptionThrown');
  assert.match(thrown.exceptionDetails.exception.description, /^TypeError: on purpose\n\s+at .*main\.js:17:/);
  assert.equal(thrown.exceptionDetails.lineNumber, 16);

  // Code from the console can pause too, also later.
  await c.value('setTimeout(function t() { const here = 1; debugger; }, 1); 0');
  p = await c.event('Debugger.paused');
  assert.equal(place(p), 't:1');
  assert.deepEqual(await scope(c, p.callFrames[0], 'local'), { here: 1 });
  const { scriptSource: typed } = await c.send('Debugger.getScriptSource', { scriptId: p.callFrames[0].location.scriptId });
  assert.match(typed, /^setTimeout/);
  await c.send('Debugger.resume');
  const { result: typedArray } = await c.send('Runtime.evaluate', { expression: 'new Uint8Array([1, 2])', generatePreview: true });
  assert.deepEqual([typedArray.subtype, typedArray.description, typedArray.preview.properties.length], ['typedarray', 'Uint8Array(2)', 2]);

  // `pause` interrupts code that never ends.
  await c.value('globalThis.stop = false');
  result = c.value('spin()');
  await new Promise((ok) => setTimeout(ok, 50));
  p = await step('Debugger.pause');
  await on(p.callFrames[0].callFrameId, 'stop = true');
  await c.send('Debugger.resume');
  await result;
  return c;
}

async function page(url) {
  const c = await Client.open(url);
  await c.send('Runtime.enable');
  await c.send('Debugger.enable');
  await c.send('Page.enable');
  // Console calls from before are repeated.
  const warning = await c.event('Runtime.consoleAPICalled', (e) => e.type === 'warning');
  assert.equal(warning.args[0].value, 'page loaded');
  const file = `file://${app}/page.js`;
  const { locations } = await c.send('Debugger.setBreakpointByUrl', { urlRegex: 'page\\.js$', lineNumber: 2 });
  assert.equal(locations.length, 1);
  const result = c.value('bump(3)');
  let p = await c.event('Debugger.paused');
  assert.equal(place(p), 'bump:3');
  assert.equal(p.callFrames[0].url, file);
  assert.deepEqual((await scope(c, p.callFrames[0], 'script')).count, 0);
  await c.send('Debugger.resume');
  assert.equal(await result, 3);
  assert.equal(await c.value('document.getElementById("p").textContent'), 'count 3');

  // Breakpoints survive a reload, which brings a new context.
  c.events.length = 0;
  await c.send('Page.reload');
  await c.event('Runtime.executionContextsCleared');
  const { context } = await c.event('Runtime.executionContextCreated');
  assert.ok(context.id > 1);
  await c.event('Debugger.breakpointResolved');
  await c.event('Runtime.consoleAPICalled', (e) => e.type === 'warning');
  const again = c.value('bump(1)');
  p = await c.event('Debugger.paused');
  assert.equal(place(p), 'bump:3');
  // A client that leaves lets the page go on.
  c.ws.close();
  await assert.rejects(Promise.race([again, new Promise((_, no) => setTimeout(() => no(new Error('gone')), 100))]), /gone/);
  const other = await Client.open(url);
  assert.equal(await other.value('count'), 1);
}

debug(['--inspect-brk=0', app], async (url, get) => {
  await mainProcess(url);
  assert.match((await get('/json/version')).Browser, /^newww\//);
  let targets;
  do { targets = await get('/json/list'); } while (targets[1]?.title !== 'Inspected');
  assert.deepEqual(targets.map((t) => t.type), ['node', 'page']);
  assert.equal(targets[0].webSocketDebuggerUrl, url);
  await page(targets[1].webSocketDebuggerUrl);
});
