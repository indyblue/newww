'use strict';
const { codedError } = require('internal/errors');
class MIMEParams extends Map { toString() { return [...this].map(([k, v]) => `${k}=${/^[\w!#$%&'*+.^`|~-]+$/.test(v) ? v : `"${v.replace(/["\\]/g, '\\$&')}"`}`).join(';'); } }
class MIMEType {
  constructor(input) {
    const m = /^\s*([\w!#$%&'*+.^`|~-]+)\/([\w!#$%&'*+.^`|~-]+)\s*(?:;(.*))?$/s.exec(`${input}`);
    if (!m) throw codedError(TypeError, 'ERR_INVALID_MIME_SYNTAX', `The MIME syntax for a type in "${input}" is invalid`);
    this.type = m[1].toLowerCase();
    this.subtype = m[2].toLowerCase();
    this.params = new MIMEParams();
    for (const [, k, q, v] of (m[3] ?? '').matchAll(/([^\s=;]+)=(?:"((?:\\.|[^"])*)"|([^;]*))/g)) if (!this.params.has(k.toLowerCase())) this.params.set(k.toLowerCase(), q?.replace(/\\(.)/g, '$1') ?? v.trim());
  }
  get essence() { return `${this.type}/${this.subtype}`; }
  toString() { const p = this.params.toString(); return p ? `${this.essence};${p}` : this.essence; }
  toJSON() { return this.toString(); }
}
module.exports = { MIMEType, MIMEParams };
