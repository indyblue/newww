import { h } from 'preact';
import { useEffect } from 'preact/hooks';
import { signal } from '@preact/signals';
import type { JobInfo } from './types';
import type { Mail } from './model';
import { icon, tool } from './icons.ts';

// Only live durations subscribe to this clock.
const now = signal(Date.now());
function Elapsed({ start, end }: { start: number; end?: number }) {
  const ms = Math.max(0, (end ?? now.value) - start);
  return h('span', { class: 'duration' }, ms < 1000 ? ms + ' ms' : (ms / 1000).toFixed(1) + ' s');
}

function Row({ mail, job }: { mail: Mail; job: JobInfo }) {
  const last = job.steps.at(-1);
  const summary = job.detail || last?.command || 'Waiting for account';
  const more = mail.detail.value === job.id;
  const account = mail.accounts.find(a => a.name === job.account);
  const status = job.state === 'Done' ? 'ok' : job.state === 'Cancelled' ? 'cancelled' : job.end ? 'error' : 'busy';
  const retry = account && job.key && job.state !== 'Done';
  return h('div', { class: 'job' },
    h('div', { class: 'jobline' },
      h('button', { class: 'job-summary', 'aria-expanded': more, onClick: () => mail.show(more ? undefined : job.id) },
        icon(more ? 'down' : 'right'),
        h('span', { class: 'jobAccount', title: job.account }, job.account),
        h('b', { title: job.label }, job.folder ? job.label.split(' · ')[0] + ' · ' + job.folder : job.label),
        h('code', { title: summary }, summary),
        h(Elapsed, { start: job.start, end: job.end }),
        h('span', { class: 'state ' + status }, status === 'ok' && icon('check'), job.state)),
      !job.end ? h('button', { class: 'compact cancel', title: 'Cancel operation', onClick: () => mail.bridge.cancel(job.id) }, icon('x')) :
        retry ? h('button', { class: 'compact retry', title: 'Retry',
          onClick: () => mail.check(account.folder(job.folder ?? 'Inbox'), job.key === 'smtp' ? 'smtp' : 'sync') },
        icon('refresh')) : h('span', { class: 'space' })),
    more && h('div', { class: 'steps' }, job.steps.map((step, i) =>
      h('div', { key: i }, h('code', null, step.command), h(Elapsed, { start: step.start, end: step.end }),
        ' / ' + step.timeout / 1000 + ' s')), h('p', null, job.account + ' · ' + summary)));
}

export function Activity({ mail }: { mail: Mail }) {
  const count = mail.running.value;
  const idle = mail.idleConnections.value;
  const watching = mail.jobs.value.filter(j => !j.end && j.label === 'Watch').length;
  const active = count - watching;
  const folded = mail.collapsed.value;
  const folder = mail.list.folder.value;
  const interval = folded || !count ? 0 : active || mail.detail.value !== undefined ? 250 : 1000;
  useEffect(() => {
    if (!interval) return;
    now.value = Date.now();
    const timer = window.setInterval(() => { now.value = Date.now(); }, interval);
    return () => window.clearInterval(timer);
  }, [interval]);
  const toggle = () => mail.togglePanel();
  return h('section', { id: 'activity', class: folded ? 'folded' : mail.detail.value ? 'detail' : '' },
    h('header', null,
      h('button', { id: 'toggle', onClick: toggle }, icon('activity'), 'Activity'),
      h('span', { id: 'running', class: active ? 'busy' : '' },
        [active ? active + ' active' : '', watching ? watching + ' watching' : '', idle ? idle + ' idle' : ''].filter(Boolean).join(' · ') || 'Idle'),
      h('span', { class: 'fill' }),
      mail.accounts.length > 0 && h('button', { id: 'stall', disabled: folder.account.index < 0,
        onClick: () => mail.check(folder, 'stall') }, 'Simulate stall'),
      h('button', { id: 'cancelAll', disabled: !count && !idle, title: 'Stop operations and close idle connections', onClick: () => mail.bridge.cancel('all') }, icon('stop'), 'Cancel all'),
      tool(folded ? 'up' : 'down', 'Toggle activity', toggle, 'fold')),
    !folded && h('div', { id: 'log', class: 'scroll' }, mail.jobs.value.map(job => h(Row, { key: job.id, job, mail }))));
}
