export interface Process {
  pid: number;
  cpu: number;
  memory: number;
  user: string;
  name: string;
}
export interface Sample {
  /** Load of each core, 0 to 1. */
  cores: number[];
  memory: { used: number; total: number };
  uptime: number;
  load: number[];
  processes: Process[];
}
export interface Machine {
  host: string;
  system: string;
  cpu: string;
}

declare global {
  /** From the preload script. */
  const system: {
    machine(): Promise<Machine>;
    sample(): Promise<Sample>;
    end(pid: number): Promise<void>;
  };
}
