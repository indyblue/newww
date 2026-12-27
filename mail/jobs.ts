import type { JobInfo, StepInfo } from './types';

export type Step = <T>(command: string, action: (signal: AbortSignal) => Promise<T>, timeout?: number) => Promise<T>;
type Task = (step: Step) => Promise<string>;
type Options = { key?: string; background?: boolean; folder?: string };

class Operation {
  private control = new AbortController();
  private timer?: ReturnType<typeof setTimeout>;
  private steps: StepInfo[] = [];
  private start = Date.now();
  private detail?: string;
  private end?: number;
  state: JobInfo['state'] = 'Queued';

  constructor(readonly id: number, readonly account: string, readonly label: string,
    readonly options: Options, private run: Task, private changed: () => void) {}

  snapshot(): JobInfo {
    const { id, account, label, state, start, end, detail, steps, options: { key, folder } } = this;
    return { id, account, label, state, start, end, detail, steps, key, folder };
  }

  queued(expire: () => void) { this.timer = setTimeout(expire, 30000); }

  stop(state: 'Cancelled' | 'Timed out', detail: string) {
    if (this.state !== 'Queued' && this.state !== 'Running') return;
    this.state = state;
    this.detail = detail;
    this.control.abort(new Error(state));
  }

  finish() {
    clearTimeout(this.timer);
    this.end = Date.now();
    return this.snapshot();
  }

  async execute(timeout: number) {
    clearTimeout(this.timer);
    this.state = 'Running';
    const { signal } = this.control;
    const stopped = new Promise<never>((_, reject) => {
      signal.addEventListener('abort', () => reject(signal.reason), { once: true });
    });
    const step: Step = async (command, action, limit = timeout) => {
      signal.throwIfAborted();
      const row: StepInfo = { command, start: Date.now(), timeout: limit };
      this.steps.push(row);
      this.changed();
      const timer = setTimeout(() => this.stop('Timed out', command), limit);
      try {
        const result = await Promise.race([action(signal), stopped]);
        signal.throwIfAborted();
        return result;
      } finally {
        clearTimeout(timer);
        row.end = Date.now();
      }
    };
    try {
      const result = await Promise.race([this.run(step), stopped]);
      if (!signal.aborted) {
        this.detail = result;
        this.state = 'Done';
      }
    } catch (err) {
      if (!signal.aborted) {
        this.state = 'Failed';
        this.detail = err instanceof Error ? err.message : String(err);
      }
    }
  }
}

// Each account progresses independently. Only background work can be preempted.
export class Jobs {
  readonly active = new Map<string, Operation>();
  readonly queue: Operation[] = [];
  private history: JobInfo[] = [];
  private serial = 0;

  constructor(private changed: () => void, private timeout = 12000) {}

  snapshot(): JobInfo[] {
    return [...this.active.values(), ...this.queue].map(job => job.snapshot()).concat(this.history);
  }

  add(account: string, label: string, run: Task, options: Options = {}) {
    const pending = [...this.active.values(), ...this.queue].filter(j => j.account === account);
    const duplicate = options.key && pending.find(j => j.options.key === options.key && j.options.folder === options.folder);
    if (duplicate) return duplicate.id;
    if (pending.length >= 12) throw new Error('Account queue full');
    const job = new Operation(++this.serial, account, label, options, run, this.changed);
    const insert = options.background ? -1 : this.queue.findIndex(j => j.options.background);
    this.queue.splice(insert < 0 ? this.queue.length : insert, 0, job);
    job.queued(() => this.stop(job, 'Timed out', 'Queue deadline reached'));
    const active = this.active.get(account);
    if (!options.background && active?.options.background) this.stop(active, 'Cancelled', 'Interactive request took priority');
    void this.next(account);
    this.changed();
    return job.id;
  }

  private async next(account: string) {
    if (this.active.has(account)) return;
    const i = this.queue.findIndex(j => j.account === account);
    if (i < 0) return;
    const [job] = this.queue.splice(i, 1);
    this.active.set(account, job);
    await job.execute(this.timeout);
    this.active.delete(account);
    this.remember(job);
    void this.next(account);
    this.changed();
  }

  private remember(job: Operation) {
    this.history.unshift(job.finish());
    if (this.history.length > 80) this.history.pop();
  }

  private stop(job: Operation, state: 'Cancelled' | 'Timed out', detail: string) {
    const queued = job.state === 'Queued';
    job.stop(state, detail);
    if (queued) {
      this.queue.splice(this.queue.indexOf(job), 1);
      this.remember(job);
    }
    this.changed();
  }

  cancel(id: number | 'all') {
    for (const job of [...this.queue, ...this.active.values()]) {
      if (id === 'all' || id === job.id) this.stop(job, 'Cancelled', 'Stopped by user');
    }
  }
}
