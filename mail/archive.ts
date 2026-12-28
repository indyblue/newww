import type { Archive, Identity } from './types';

export const accountKey = (a?: Identity) => a ? a.provider + ':' + a.email : 'local';
export function defaults(account?: Identity): Archive {
  return { mode: 'year', local: !account, base: 'Archives', preserve: false };
}

export function validatePath(path: string) {
  if (typeof path !== 'string' || path.length > 800 || path.split('/').length > 80 ||
    path.split('/').some(p => !p.trim() || p === '.' || p === '..' || /[\x00-\x1f\x7f]/.test(p))) {
    throw new Error('Use nonempty folder names separated by /.');
  }
  return path;
}

export function archivePath(rule: Archive, source: string, date?: string) {
  if (rule.mode === 'off') throw new Error('Archiving is disabled for this account.');
  const parts = [rule.base];
  if (rule.mode !== 'flat') {
    const when = new Date(date ?? '');
    if (Number.isFinite(when.valueOf())) {
      const year = String(when.getFullYear());
      parts.push(year);
      if (rule.mode === 'month') parts.push(year + '-' + String(when.getMonth() + 1).padStart(2, '0'));
    } else parts.push('Undated');
  }
  if (rule.preserve && source !== rule.base && !source.startsWith(rule.base + '/')) parts.push(source);
  return validatePath(parts.join('/'));
}
