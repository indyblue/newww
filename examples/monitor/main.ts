import { app, BrowserWindow, ipcMain } from 'newww';
import { execFile } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { promisify } from 'node:util';
import type { Process, Sample } from './src/types';

const run = promisify(execFile);

/** Busy and total time of every core since the last call. */
let before = os.cpus();
function cores(): number[] {
  const now = os.cpus();
  const load = now.map((cpu, i) => {
    const old = before[i]?.times ?? cpu.times;
    const total = Object.keys(cpu.times).reduce((sum, k) => sum + cpu.times[k as 'idle'] - old[k as 'idle'], 0);
    return total ? 1 - (cpu.times.idle - old.idle) / total : 0;
  });
  before = now;
  return load;
}

async function processes(): Promise<Process[]> {
  const { stdout } = await run('ps', ['-eo', 'pid=,pcpu=,rss=,user=,comm='], { maxBuffer: 1 << 24 });
  return stdout.split('\n').flatMap((line) => {
    const m = /^\s*(\d+)\s+([\d.]+)\s+(\d+)\s+(\S+)\s+(.*)$/.exec(line);
    return m ? [{ pid: +m[1], cpu: +m[2], memory: +m[3] * 1024, user: m[4], name: path.basename(m[5]) }] : [];
  });
}

ipcMain.handle('sample', async (): Promise<Sample> => ({
  cores: cores(),
  memory: { used: os.totalmem() - os.freemem(), total: os.totalmem() },
  uptime: os.uptime(),
  load: os.loadavg(),
  processes: await processes(),
}));
ipcMain.handle('machine', () => ({ host: os.hostname(), system: `${os.type()} ${os.release()}`, cpu: os.cpus()[0]?.model.trim() ?? '' }));
ipcMain.handle('end', (_event, pid: number) => void process.kill(pid, 'SIGTERM'));

app.whenReady().then(() => {
  const win = new BrowserWindow({
    width: 900,
    height: 680,
    title: 'System Monitor',
    backgroundColor: '#0f1217',
    webPreferences: { preload: path.join(import.meta.dirname, 'preload.ts') },
  });
  win.loadFile('index.html');
});
app.on('window-all-closed', () => app.quit());
