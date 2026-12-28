import type { JobInfo, StepInfo } from './types';

export type Step = <T>(command: string, action: (signal: AbortSignal) => Promise<T>, timeout?: number) => Promise<T>;
type Task = (step: Step) => Promise<string>;
type Options = { onCancel?: () => void; watch?: boolean; finished?: (job: JobInfo) => void; search?: boolean; index?: boolean; key?: string; background?: boolean; folder?: string };

class Operation {
  private control = new AbortController();
  private timer?: ReturnType<typeof setTimeout>;
  private steps: StepInfo[] = [];
  rerun = false;
  private start = Date.now();
  private detail?: string;
  private end?: number;
  state: JobInfo['state'] = 'Queued';

  constructor(readonly id: number, readonly account: string, readonly label: string,
    readonly options: Options, readonly run: Task, private changed: () => void) {}

  get lane() { return this.options.watch ? this.options.key! : (this.options.search ? 'search:' : this.options.index ? 'index:' : 'mail:') + this.account; }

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
      if (this.steps.length >= 40) this.steps.shift();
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
    return [...this.active.values(), ...this.queue]
      .sort((a, b) => Number(!!a.options.watch) - Number(!!b.options.watch))
      .map(job => job.snapshot()).concat(this.history);
  }

  add(account: string, label: string, run: Task, options: Options = {}) {
    const pending = [...this.active.values(), ...this.queue].filter(j => j.account === account);
    const duplicate = options.key && pending.find(j => (j.state === 'Queued' || j.state === 'Running') && j.options.key === options.key && j.options.folder === options.folder);
    if (duplicate) {
      if (options.index && duplicate.state === 'Running') duplicate.rerun = true;
      if (options.index && !options.background && duplicate.state === 'Queued') {
        this.queue.splice(this.queue.indexOf(duplicate), 1);
        duplicate.options.background = false;
        this.queue.unshift(duplicate);
        this.preemptIndex(duplicate.lane, 'Indexing a different folder');
      }
      return duplicate.id;
    }
    if (!options.watch && !options.index && pending.filter(j => !j.options.watch && !j.options.index).length >= 12) throw new Error('Account queue full');
    const job = new Operation(++this.serial, account, label, options, run, this.changed);
    const insert = options.background ? -1 : this.queue.findIndex(j => j.options.background || (options.index && j.lane === job.lane));
    this.queue.splice(insert < 0 ? this.queue.length : insert, 0, job);
    // An interrupted archive can wait behind another large folder. Its
    // network commands still have individual deadlines once dispatched.
    if (!options.index || !options.background) job.queued(() => this.stop(job, 'Timed out', 'Queue deadline reached'));
    const active = this.active.get(job.lane);
    if (options.index && !options.background) this.preemptIndex(job.lane, 'Indexing a different folder');
    else if (!options.background && active?.options.background) this.stop(active, 'Cancelled', 'Interactive request took priority');
    void this.next(job.lane);
    this.changed();
    return job.id;
  }

  private async next(lane: string) {
    if (this.active.has(lane)) return;
    const i = this.queue.findIndex(j => j.lane === lane);
    if (i < 0) return;
    const [job] = this.queue.splice(i, 1);
    this.active.set(lane, job);
    await job.execute(this.timeout);
    this.active.delete(lane);
    this.remember(job);
    if (job.rerun && job.state === 'Done') this.resume(job);
    void this.next(lane);
    this.changed();
  }

  private remember(job: Operation) {
    const result = job.finish();
    this.history.unshift(result);
    if (this.history.length > 80) this.history.pop();
    job.options.finished?.(result);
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

  private resume(job: Operation) {
    this.add(job.account, job.label, job.run, { ...job.options, background: true });
  }

  private preemptIndex(lane: string, reason: string) {
    const job = this.active.get(lane);
    if (!job || job.state !== 'Running') return;
    this.stop(job, 'Cancelled', reason);
    this.resume(job);
  }

  invalidateIndex(account: string, folder: string) {
    const job = this.active.get('index:' + account);
    if (job?.options.folder === folder) this.preemptIndex(job.lane, 'Folder changed during indexing');
  }

  cancel(id: number | 'all') {
    for (const job of [...this.queue, ...this.active.values()]) {
      if (id !== 'all' && id !== job.id) continue;
      this.stop(job, 'Cancelled', 'Stopped by user');
      job.options.onCancel?.();
    }
  }
}
