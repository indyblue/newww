// `utilityProcess`: scripts of the app in a process of their own.
'use strict';

const { app } = require('newww');
const EventEmitter = require('events');
const { spawn } = require('child_process');
const path = require('path');
const { bridge } = require('newww/port-bridge');
const { wrap, unwrap } = require('newww/ports');

class UtilityProcess extends EventEmitter {
  #child;
  #bridge;
  pid;
  stdout = null;
  stderr = null;
  constructor(file, args, { env = process.env, cwd, stdio = 'inherit', execArgv = [] }) {
    super();
    if (typeof stdio === 'string') stdio = ['ignore', stdio, stdio];
    const child = (this.#child = spawn(process.execPath, [...execArgv, file, ...args.map(String)], {
      cwd,
      env: { ...env, ELECTRON_RUN_AS_NODE: '1', NEWWW_UTILITY: '1' },
      serialization: 'advanced',
      stdio: ['ignore', stdio[1], stdio[2], 'ipc'],
    }));
    this.#bridge = bridge(1, (packet) => child.connected && child.send(packet, () => {}), (data, ports) => this.emit('message', data, ports.map(wrap)));
    child.on('message', this.#bridge.receive);
    child.on('spawn', () => {
      this.pid = child.pid;
      this.emit('spawn');
    });
    child.on('error', (e) => {
      if (child.pid === undefined) this.#end(1, e);
    });
    child.on('exit', (code, signal) => this.#end(code ?? 128 + (require('os').constants.signals[signal] ?? 0)));
    [this.stdout, this.stderr] = [child.stdout, child.stderr];
  }
  #end(code, error) {
    this.#bridge.end();
    this.pid = undefined;
    if (error) console.error(`utilityProcess: ${error.message}`);
    this.emit('exit', code);
    if (code !== 0) app.emit('child-process-gone', {}, { type: 'Utility', reason: 'abnormal-exit', exitCode: code, name: this.name });
  }
  postMessage(message, transfer) {
    if (this.#child.connected) this.#bridge.post(message, unwrap(transfer));
  }
  kill() {
    return this.#child.kill();
  }
}

const utilityProcess = {
  fork(file, args = [], options = {}) {
    if (!Array.isArray(args)) [args, options] = [[], args];
    if (!app.isReady()) throw new Error('utilityProcess cannot be created before app is ready.');
    if (typeof file !== 'string') throw new TypeError('Missing UtilityProcess entry script.');
    const child = new UtilityProcess(path.resolve(file), args, options ?? {});
    child.name = options?.serviceName ?? 'Node Utility Process';
    return child;
  },
};

module.exports = { utilityProcess };
