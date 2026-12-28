export type Protection = 'standard' | 'locked' | 'unlocked' | 'unavailable';
export type Provider = 'gmail' | 'outlook';
export type Protocol = 'IMAP' | 'SMTP';
export type RemoteFolder = Readonly<{ path: string; wire: string; selectable: boolean; delimiter?: string }>;
export type Counts = Readonly<{ total: number; unseen: number }>;
export type Identity = Readonly<{ email: string; provider: Provider }>;
export type Header = Readonly<{
  id: number; validity: number; name: string; email: string; to: string; subject: string;
  time: string; date?: string; unread: boolean; star: boolean;
}>;
export type HeaderPage = { headers: readonly Header[]; counts: Counts; start: number; cached?: boolean };
export type Content = Readonly<{ id: number; validity: number; parts: readonly { text?: string; html?: string; version?: 'plain' | 'html' }[]; partial: boolean }>;
export type Archive = { mode: 'flat' | 'year' | 'month' | 'off'; base: string; local: boolean; preserve: boolean };
export type FolderSettings = { limit: number; hidden: string[]; live: string[]; poll: string[] };
export type LocalData = { preferHtml?: boolean; folders?: Record<string, FolderSettings>; paths: string[]; messages: (Header & { folder: string })[]; archives: Record<string, Archive> };
export type Location = { account?: Identity; path: string };
export type Ref = Location & { id: number; validity: number };
export type Query = {
  field: 'TEXT' | 'FROM' | 'TO' | 'SUBJECT' | 'BODY' | 'X-GM-RAW'; text: string;
  flag: 'ALL' | 'UNSEEN' | 'SEEN' | 'FLAGGED'; since: string; before: string;
};
export type Search = { op: 'search'; serial: number; account: Identity; path?: string; query: Query;
  older?: { uid: number; validity: number } };
export type Action = Search | { op: 'localBody'; source: Ref }
  | { op: 'mark'; source: Ref; unread: boolean }
  | { op: 'copy'; source: Ref; target: Location }
  | { op: 'archive'; source: Ref; date?: string };
export type MailUpdate = { idle: number } | (Identity & (
  | { folders: readonly RemoteFolder[] }
  | { path: string; counts: Counts; refresh?: boolean }
  | ({ path: string } & HeaderPage)
  | { path: string; content: Content }
  | { serial: number; path: string; hits: Header[]; more: boolean }
  | { added: RemoteFolder[] }
  | { invalidate: string }
)) | { local: LocalData } | { localPath: string; content: Content }
   | { changed: Ref; unread?: boolean };
export type Mailbox = Readonly<{ name: string; email: string; provider: Provider; paths: readonly string[] }>;
export type Draft = Readonly<{ email: string; subject: string; body: string }>;
export type Message = Draft & Readonly<{
  id: number; account: number; folder: string; name: string; time: string;
  unread: boolean; star: boolean; sent: boolean;
  validity?: number; to?: string; loaded?: boolean; htmlText?: string; date?: string;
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

export type Registration = Record<Provider, boolean> & { addresses: Record<Provider, string[]> };

export interface MailBridge {
  start(): Promise<{ accounts: readonly Mailbox[]; messages: readonly Message[]; saved: Identity[]; jobs: readonly JobInfo[];
    local: LocalData; fake: boolean; protection: Protection }>;
  action(request: Action): Promise<number>;
  preferHtml(value: boolean): Promise<void>;
  folders(account: Identity | undefined, settings: FolderSettings): Promise<void>;
  preferences(account: Identity | undefined, archive: Archive): Promise<void>;
  demo(index: number, request: DemoRequest): Promise<number>;
  activity(fn: (jobs: readonly JobInfo[]) => void): void;
  cancel(id: number | 'all'): void;
  password(current: string, next?: string): Promise<Protection>;
  registration(): Promise<Registration>;
  importClient(provider: Provider, id: string): Promise<void>;
  connect(provider: Provider, email: string, protocol: Protocol | 'LIST' | 'RESTORE' | 'HEADERS' | 'BODY',
    reset: boolean, path?: string, uid?: number, validity?: number, background?: boolean): Promise<number>;
  onMail(fn: (update: MailUpdate) => void): void;
}

declare global {
  const fireChicken: MailBridge;
}
