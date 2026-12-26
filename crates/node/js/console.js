'use strict';
const { createConsole } = require('internal/console');
function Console(stdout, stderr) {
  const o = typeof stdout?.write === 'function' ? { stdout, stderr } : { ...stdout };
  if (typeof o.stdout?.write !== 'function') throw require('internal/errors').codedError(TypeError, 'ERR_CONSOLE_WRITABLE_STREAM', 'Console expects a writable stream instance for stdout');
  const c = createConsole((level, text) => { (level >= 3 ? o.stderr ?? o.stdout : o.stdout).write(`${text}\n`); }, { colors: o.colorMode === true, inspectOptions: o.inspectOptions, groupIndentation: o.groupIndentation });
  return Object.setPrototypeOf(c, new.target?.prototype ?? Console.prototype);
}
module.exports = globalThis.console;
Object.defineProperty(module.exports, 'Console', { value: Console, writable: true, configurable: true });
