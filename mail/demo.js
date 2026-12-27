const gmail = ['Drafts', 'Sent', 'All Mail', 'Archives', 'Spam', 'Trash', 'Starred'];
/** @type {import('./types').Mailbox[]} */
const accounts = [
  { name: 'Personal', email: 'alex.rivera@example.com', provider: 'gmail',
    paths: ['Inbox', 'Inbox/Later', ...gmail] },
  { name: 'Studio', email: 'alex@studio.example', provider: 'gmail',
    paths: ['Inbox', 'Inbox/To do', ...gmail] },
  { name: 'Outlook', email: 'rivera@example.net', provider: 'outlook',
    paths: ['Inbox', 'Inbox/Errors', 'Inbox/Notifications', 'Drafts', 'Sent', 'Archives', 'Archives/2026',
      'Archives/Old', 'Archives/Old/2025', 'Spam', 'Trash', 'Starred'] },
];

function pause(signal, ms) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => { signal.removeEventListener('abort', cancel); resolve(); }, ms);
    function cancel() { clearTimeout(timer); reject(signal.reason); }
    signal.addEventListener('abort', cancel, { once: true });
  });
}

// A scripted peer for the same protocol driver used by connection checks.
function simulate(stall = false, counts = { total: 3, unseen: 2 }) {
  return (host, port, protocol) => ({
    async connect(signal) {
      await pause(signal, 360);
      return protocol === 'IMAP' ? ['* OK ready'] : ['220 ready'];
    },
    async upgrade(signal) { await pause(signal, 240); },
    async request(command, signal) {
      if (command.startsWith('A2 ')) {
        await pause(signal, stall ? 30000 : 1400);
        const mailbox = command.slice('A2 STATUS '.length, command.lastIndexOf(' ('));
        return ['* STATUS ' + mailbox + ' (MESSAGES ' + counts.total + ' UNSEEN ' + counts.unseen + ')', 'A2 OK'];
      }
      await pause(signal, 320);
      if (protocol === 'IMAP') return [command.split(' ')[0] + ' OK'];
      if (command.startsWith('EHLO')) return ['250-STARTTLS', '250 AUTH XOAUTH2'];
      return [{ STARTTLS: '220 ready', AUTH: '235 accepted', NOOP: '250 OK', QUIT: '221 bye' }[command.split(' ')[0]]];
    },
    close() {},
  });
}

// Model the bytes after DATA including SMTP dot-stuffing. Only the byte count
// enters the trace. Neither headers nor content are written to a socket.
function messageData(from, message) {
  const body = message.body.replace(/\r\n?|\n/g, '\n').replace(/^\./gm, '..').replace(/\n/g, '\r\n');
  return [
    'From: ' + from, 'To: ' + message.email, 'Subject: ' + message.subject.replace(/[\r\n]/g, ' '),
    'MIME-Version: 1.0', 'Content-Type: text/plain; charset=utf-8', 'Content-Transfer-Encoding: 8bit',
    '', body, '.', '',
  ].join('\r\n');
}

function delivery(account, message) {
  return (...args) => ({
    ...simulate()(...args),
    async simulateDelivery(step) {
      const bytes = Buffer.byteLength(messageData(account.email, message));
      for (const command of ['MAIL FROM:<' + account.email + '>', 'RCPT TO:<' + message.email + '>',
        'DATA', bytes + ' bytes · simulated']) {
        await step(command, signal => pause(signal, 380));
      }
    },
  });
}

module.exports = { accounts, simulate, delivery, messageData };
