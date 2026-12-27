# fire-chicken

A desktop mail prototype for newww. Build the shell with TypeScript support and install the locked packages once from the repository root.

```sh
cargo build --features typescript
(cd mail && ../target/debug/newww add)
target/debug/newww mail
```

Subsequent launches only need `target/debug/newww mail`. The app runs from source without a bundler or a hosted backend.

## How state works

The renderer uses strict TypeScript, Preact's `h()` and Preact Signals. `model.ts` owns accounts, folders, immutable message records and the current message list. Components read signals and call model methods. Hooks hold temporary UI state such as tree expansion and dialog visibility. The mail scheduler and sockets in `jobs.ts` and `protocol.ts` run independently in the main process. The preload bridge shares typed events and commands from `types.ts`.

## Reading mail

Normal startup shows Local Folders and restores previously added accounts. **Add account** opens setup. Each remote folder loads its newest 50 headers when first opened. The download button refreshes all connected inboxes, and the refresh button checks one folder. Quick Filter searches the loaded messages. Select a message to fetch up to 512 KiB, including its MIME metadata. fire-chicken displays plain text, with a text-only view for HTML mail. It never marks messages read on the server. This read-only mode has no compose or delivery controls.

On Linux, added accounts use `secret-tool` and the GNOME Keyring session collection. Their addresses and providers go in `mail/.private/accounts.json`. The keyring holds refresh tokens until desktop logout. Reopening fire-chicken in the same session restores accounts without a browser prompt. After logout, add the account again to sign in. If the keyring is unavailable, Activity reports the failure and the current process can still use its sign-in. Tokens are never saved to the account file.

## Try the offline fixtures

Run `target/debug/newww mail --demo` to load sample accounts and simulated operations explicitly. Use the arrows to expand and collapse branches, select a folder and press `/` to filter it. Starred, All Mail, unread badges and sent copies belong to each account. **Copy to Local Folders** creates an independent demo copy under the original account's name. Local copies and other demo changes last for this run. No Thunderbird profile or archive is opened. Compose **always** simulates delivery.

- Expand an Activity row for commands, elapsed time, deadlines and the result. The × stops the operation and its remaining commands. **Cancel all** also removes queued work.
- Click **Simulate stall**, then refresh a different account. The blocked IMAP STATUS times out after 12 seconds. Queued work continues on a fresh connection. The retry button runs a normal check.
- The download icon checks every demo inbox. The refresh icon beside Quick Filter checks just the selected folder. Interactive work can interrupt a background check on the same account. Other accounts progress independently. The queue allows 12 pending operations per account with a 30-second queue deadline. Activity keeps the last 80 completed operations.

## Register later

Run `target/debug/newww mail/register.js` with no options for a local status report. It makes no requests. The following options can be combined. Only the creation options contact provider management APIs. They use existing signed-in CLI sessions, print each command and have a 60-second limit per call. Check the active cloud account and tenant before creation.

| Option | Effect |
| --- | --- |
| `--google-project PROJECT_ID` | Use an accessible project or ask gcloud to create it, then print Google console links. |
| `--gmail PATH_TO_JSON` | Import the downloaded Google Desktop app file for both Gmail accounts. |
| `--create-outlook` | Use Azure CLI and Microsoft Graph to register a public desktop client for personal Microsoft accounts. Reuse the saved registration on subsequent runs. |
| `--outlook CLIENT_ID` | Import an existing Microsoft application ID instead. |

The **Account setup** dialog can import either client without a CLI. Imports via the script replace the corresponding saved client. Keep `mail/.private/` and the original download private. The client configuration is stored as a local file with mode 0600, excluded from Git. Never include this folder when distributing the app.

### Google

Use an existing project or sign in to the Google Cloud CLI and supply `--google-project`. Google directs standard OAuth client creation to the [Cloud console](https://docs.cloud.google.com/iam/docs/workforce-manage-oauth-app). The remaining console steps are manual in this version.

1. In [Google Auth Platform](https://console.cloud.google.com/auth/overview), configure branding, support and contact email. For personal Gmail use External, review the required agreements, and add both Gmail addresses as test users under Audience. See [Google's consent guide](https://developers.google.com/workspace/guides/configure-oauth-consent).
2. Under Data Access add `https://mail.google.com/`. [Gmail IMAP and SMTP](https://developers.google.com/workspace/gmail/imap/xoauth2-protocol) require this full mailbox scope even for a count-only check. External apps in Testing have a [seven-day refresh token lifetime](https://developers.google.com/identity/protocols/oauth2#expiration) for this scope.
3. Under Clients create a [Desktop app](https://developers.google.com/workspace/guides/create-credentials#desktop-app), download the JSON and import it. Use the same client with each address.

### Personal Outlook.com

For automatic registration use an Azure CLI session in a tenant where app creation is allowed. A tenant with no subscriptions can use `az login --allow-no-subscriptions`. The script uses the [Graph applications API](https://learn.microsoft.com/en-us/graph/api/application-post-applications?view=graph-rest-1.0). It creates no client secret or paid service.

For manual registration use [App registrations](https://entra.microsoft.com/) with personal Microsoft accounts and a mobile/desktop redirect URI of `http://localhost/callback`. Import the **application (client) ID**. The [delegated scopes](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth) requested at sign-in are `offline_access`, `https://outlook.office.com/IMAP.AccessAsUser.All` and `https://outlook.office.com/SMTP.Send`. Enable IMAP under [Outlook.com settings](https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com) if disabled. Work and school tenants are outside this pass.

## Check a live connection

In Account setup select a registered provider, enter the primary mailbox address and choose **Check IMAP** or **Check SMTP**. Complete sign-in, MFA and consent in your system browser. A temporary loopback listener checks the callback state. PKCE binds the code to this session. Cancel via Activity or let the three-minute sign-in deadline expire. A cancelled browser tab can be closed manually.

Select **Sign in again** after a revoked grant or incorrect account selection. Activity never includes bearer strings or authorization codes.

**Add account** asks the server for its IMAP hierarchy. The prototype understands quoted and atom LIST names with modified UTF-7. Literal folder names and LIST responses larger than 64 KiB are unsupported.

**Check IMAP** requests INBOX counts over TLS. **Check SMTP** checks authentication, NOOP and QUIT using Gmail TLS or mandatory Outlook STARTTLS. Google OAuth, folder discovery, inbox counts and SMTP authentication passed on two live Gmail accounts in separate sessions. Outlook.com still needs live verification. Pagination, attachments, real sending and archive import are future work.

## Offline checks

Run `target/debug/newww check mail` for type checking and `target/debug/newww mail/test.js` for scheduling, OAuth callbacks, mock token exchange, IMAP over TLS and SMTP STARTTLS on loopback. Run `target/debug/newww --headless --require mail/ui-test.js mail` for clean startup and read-only mail. Append `--demo` to test the simulated desktop flow. Set `SHOTS` to an existing folder to save demo screenshots.
