export type Provider = 'gmail' | 'outlook';
export type Protocol = 'IMAP' | 'SMTP';
export type RemoteFolder = Readonly<{ path: string; wire: string; selectable: boolean }>;
export type Counts = Readonly<{ total: number; unseen: number }>;
export type Identity = Readonly<{ email: string; provider: Provider }>;
export type Header = Readonly<{
  id: number; validity: number; name: string; email: string; to: string; subject: string;
  time: string; unread: boolean; star: boolean;
}>;
export type Content = Readonly<{ id: number; validity: number; text?: string; html?: string; partial: boolean }>;
export type MailUpdate = Identity & (
  | { folders: readonly RemoteFolder[] }
  | { path: string; counts: Counts }
  | { path: string; headers: readonly Header[]; counts: Counts }
  | { path: string; content: Content }
);
export type Mailbox = Readonly<{ name: string; email: string; provider: Provider; paths: readonly string[] }>;
export type Draft = Readonly<{ email: string; subject: string; body: string }>;
export type Message = Draft & Readonly<{
  id: number; account: number; folder: string; name: string; time: string;
  unread: boolean; star: boolean; sent: boolean;
  validity?: number; to?: string; loaded?: boolean;
}>;

export type Check = 'sync' | 'background' | 'stall' | 'smtp';
export type DemoRequest =
  | { op: 'send'; message: Draft }
  | { op: Check; folder: string; total: number; unseen: number };
export type StepInfo = { command: string; start: number; timeout: number; end?: number };
export type JobInfo = Readonly<{
  id: number; account: string; label: string; folder?: string; key?: string;
  state: 'Queued' | 'Running' | 'Cancelled' | 'Failed' | 'Timed out' | 'Done';
  start: number; steps: readonly Readonly<StepInfo>[]; detail?: string; end?: number;
}>;

export interface MailBridge {
  start(): Promise<{ accounts: readonly Mailbox[]; messages: readonly Message[]; saved: Identity[]; jobs: readonly JobInfo[] }>;
  demo(index: number, request: DemoRequest): Promise<number>;
  activity(fn: (jobs: readonly JobInfo[]) => void): void;
  cancel(id: number | 'all'): void;
  registration(): Promise<Provider[]>;
  importClient(provider: Provider, id: string): Promise<void>;
  connect(provider: Provider, email: string, protocol: Protocol | 'LIST' | 'RESTORE' | 'HEADERS' | 'BODY',
    reset: boolean, path?: string, uid?: number, validity?: number): Promise<number>;
  onMail(fn: (update: MailUpdate) => void): void;
}

declare global {
  const fireChicken: MailBridge;
}
