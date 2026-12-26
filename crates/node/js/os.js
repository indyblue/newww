'use strict';
const process = require('process');
const os = native('os');
const signals = { SIGHUP: 1, SIGINT: 2, SIGQUIT: 3, SIGILL: 4, SIGTRAP: 5, SIGABRT: 6, SIGIOT: 6, SIGBUS: 7, SIGFPE: 8, SIGKILL: 9, SIGUSR1: 10, SIGSEGV: 11, SIGUSR2: 12, SIGPIPE: 13, SIGALRM: 14, SIGTERM: 15, SIGCHLD: 17, SIGSTKFLT: 16, SIGCONT: 18, SIGSTOP: 19, SIGTSTP: 20, SIGTTIN: 21, SIGTTOU: 22, SIGURG: 23, SIGXCPU: 24, SIGXFSZ: 25, SIGVTALRM: 26, SIGPROF: 27, SIGWINCH: 28, SIGIO: 29, SIGPOLL: 29, SIGPWR: 30, SIGSYS: 31 };
if (os.platform === 'darwin') Object.assign(signals, { SIGBUS: 10, SIGUSR1: 30, SIGUSR2: 31, SIGCHLD: 20, SIGCONT: 19, SIGSTOP: 17, SIGTSTP: 18, SIGURG: 16, SIGSYS: 12, SIGIO: 23 });
const errno = { E2BIG: 7, EACCES: 13, EADDRINUSE: 98, EADDRNOTAVAIL: 99, EAFNOSUPPORT: 97, EAGAIN: 11, EALREADY: 114, EBADF: 9, EBUSY: 16, ECANCELED: 125, ECHILD: 10, ECONNABORTED: 103, ECONNREFUSED: 111, ECONNRESET: 104, EDEADLK: 35, EDESTADDRREQ: 89, EDQUOT: 122, EEXIST: 17, EFAULT: 14, EFBIG: 27, EHOSTUNREACH: 113, EILSEQ: 84, EINTR: 4, EINVAL: 22, EIO: 5, EISCONN: 106, EISDIR: 21, ELOOP: 40, EMFILE: 24, EMLINK: 31, EMSGSIZE: 90, ENAMETOOLONG: 36, ENETDOWN: 100, ENETUNREACH: 101, ENFILE: 23, ENOBUFS: 105, ENODEV: 19, ENOENT: 2, ENOEXEC: 8, ENOMEM: 12, ENOPROTOOPT: 92, ENOSPC: 28, ENOSYS: 38, ENOTCONN: 107, ENOTDIR: 20, ENOTEMPTY: 39, ENOTSOCK: 88, ENOTSUP: 95, ENOTTY: 25, ENXIO: 6, EOVERFLOW: 75, EPERM: 1, EPIPE: 32, EPROTO: 71, EPROTONOSUPPORT: 93, ERANGE: 34, EROFS: 30, ESPIPE: 29, ESRCH: 3, ESTALE: 116, ETIMEDOUT: 110, ETXTBSY: 26, EXDEV: 18 };
const priority = { PRIORITY_LOW: 19, PRIORITY_BELOW_NORMAL: 10, PRIORITY_NORMAL: 0, PRIORITY_ABOVE_NORMAL: -7, PRIORITY_HIGH: -14, PRIORITY_HIGHEST: -20 };
const windows = os.platform === 'win32';
const trim = (p) => (p.length > 1 && p.endsWith('/') ? p.slice(0, -1) : p);
module.exports = {
  EOL: windows ? '\r\n' : '\n',
  devNull: windows ? '\\\\.\\nul' : '/dev/null',
  constants: { signals, errno, priority, dlopen: {}, UV_UDP_REUSEADDR: 4 },
  arch: () => os.arch,
  platform: () => os.platform,
  type: () => ({ linux: 'Linux', darwin: 'Darwin', win32: 'Windows_NT' })[os.platform] ?? os.platform,
  machine: () => ({ x64: 'x86_64', arm64: os.platform === 'darwin' ? 'arm64' : 'aarch64' })[os.arch] ?? os.arch,
  endianness: () => 'LE',
  release: () => os.release(),
  version: () => os.version(),
  hostname: () => os.hostname(),
  homedir: () => process.env.HOME || os.userInfo().homedir,
  tmpdir: () => trim(process.env.TMPDIR || process.env.TMP || process.env.TEMP || '/tmp'),
  uptime: () => os.uptime(),
  loadavg: () => os.loadavg(),
  totalmem: () => os.memory()[0],
  freemem: () => os.memory()[1],
  availableParallelism: () => os.parallelism(),
  cpus: () => os.cpus().map(([model, speed, user, nice, sys, idle, irq]) => ({ model, speed, times: { user, nice, sys, idle, irq } })),
  userInfo: () => os.userInfo(),
  networkInterfaces() {
    const out = {};
    for (const [name, address, netmask, prefix, family, internal] of os.interfaces()) {
      (out[name] ??= []).push({ address, netmask, family, mac: '00:00:00:00:00:00', internal, cidr: `${address}/${prefix}`, ...(family === 'IPv6' && { scopeid: 0 }) });
    }
    return out;
  },
  getPriority: () => 0,
  setPriority() {},
};
