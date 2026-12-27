// Run with newww. No arguments only reports local readiness.
const { spawnSync } = require('child_process');
const fs = require('fs');
const { google, outlook, load, save, redirect } = require('./clients');

function run(cli, args) {
  console.log('Running', cli, ...args);
  const r = spawnSync(cli, args, { encoding: 'utf8', timeout: 60000 });
  if (r.error) throw r.error;
  if (r.status !== 0) throw new Error(r.stderr || cli + ' failed');
  return r.stdout.trim();
}

function register(args) {
  const clients = load();
  const options = new Map();
  while (args.length) {
    const name = args.shift();
    if (options.has(name) || !['--gmail', '--outlook', '--create-outlook', '--google-project'].includes(name)) {
      throw new Error('Unknown or repeated option ' + name);
    }
    const value = name === '--create-outlook' || args.shift();
    if (!value || String(value).startsWith('--')) throw new Error('Missing value for ' + name);
    options.set(name, value);
  }
  if (options.has('--create-outlook') && options.has('--outlook')) throw new Error('Choose import or creation for Outlook.');
  if (options.has('--gmail')) clients.gmail = google(JSON.parse(fs.readFileSync(options.get('--gmail'), 'utf8')));
  if (options.has('--outlook')) clients.outlook = outlook(options.get('--outlook'));
  if (options.has('--gmail') || options.has('--outlook')) save(clients);

  const id = options.get('--google-project');
  if (id && !clients.gmail) {
    if (!/^[a-z][a-z0-9-]{4,28}[a-z0-9]$/.test(id)) throw new Error('Invalid Google Cloud project ID.');
    const projects = JSON.parse(run('gcloud', ['projects', 'list', '--filter=projectId=' + id, '--format=json(projectId)']));
    if (!projects.some(p => p.projectId === id)) run('gcloud', ['projects', 'create', id, '--name=fire-chicken', '--quiet']);
  }
  if (options.has('--create-outlook') && !clients.outlook) {
    // A stable, random display name lets us find a previous creation after a lost response.
    const marker = __dirname + '/.private/registration';
    save(clients);
    if (!fs.existsSync(marker)) {
      fs.writeFileSync(marker, 'fire-chicken ' + require('crypto').randomBytes(8).toString('hex'), { flag: 'wx', mode: 0o600 });
    }
    const displayName = fs.readFileSync(marker, 'utf8');
    if (!/^fire-chicken [a-f0-9]{16}$/.test(displayName)) throw new Error('Invalid registration marker.');
    const found = JSON.parse(run('az', ['ad', 'app', 'list', '--display-name', displayName, '--output', 'json']));
    if (found.length > 1) throw new Error('Multiple registrations found. Import the selected ID with --outlook.');
    const manifest = {
      displayName, signInAudience: 'PersonalMicrosoftAccount',
      publicClient: { redirectUris: [redirect] }, api: { requestedAccessTokenVersion: 2 },
    };
    const app = found[0] ?? JSON.parse(run('az', ['rest', '--method', 'POST',
      '--url', 'https://graph.microsoft.com/v1.0/applications', '--body', JSON.stringify(manifest), '--output', 'json']));
    clients.outlook = outlook(app.appId);
    save(clients);
  }
  console.log('Gmail:', clients.gmail ? 'registered locally' : 'needs a Desktop app JSON file');
  console.log('Outlook.com:', clients.outlook ? 'registered locally' : 'needs a public client with ' + redirect);
  if (!clients.gmail) {
    const query = id ? '?project=' + id : '';
    console.log('Google Auth Platform: https://console.cloud.google.com/auth/overview' + query);
    console.log('Create Desktop app: https://console.cloud.google.com/auth/clients/create' + query);
  }
  console.log('Options: [--google-project PROJECT_ID] [--gmail DESKTOP_JSON] [--create-outlook | --outlook CLIENT_ID]');
}

try { register(process.argv.slice(2)); }
catch (e) { console.error(e.message); process.exitCode = 1; }
