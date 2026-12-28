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

## Reading and organizing mail

Normal startup shows Local Folders and restores previously added accounts. **Add account** opens setup. On first open, each remote folder shows the newest 50 messages first and continues loading older headers. Use **Older** and **Newer** to page through the list. The download button refreshes all connected inboxes, and the refresh button checks one folder. Quick Filter searches all indexed messages across pages. Opening a remote message requests its IMAP BODYSTRUCTURE and then the readable plain text and HTML sections with BODY.PEEK. If neither has a nonempty section, the reader can preview the first event in an inline calendar invitation. It shows the sender’s time zone when provided and offers no RSVP or calendar actions. It skips attachments and inline images and leaves the read flag unchanged. Each preview is limited to 16 sections and 512 KiB of encoded body data in total. Activity shows the requested sections. When both alternatives are present, choose **Plain text** or **Text from HTML**. The reader remembers the last choice across accounts and restarts, starting with plain text. HTML is converted to text without displaying remote images. Switching versions needs no extra request. Compose and delivery remain demo-only.

**Folders** at the bottom of the sidebar controls visibility per account, including Local Folders. Hiding a branch leaves the mail, search scope and server subscriptions alone. For each remote folder choose **Manual**, **Every minute** or **Live**. Inbox starts Live and other folders start Manual. The offline fixture starts with all folders Manual.

The connection limit defaults to five per account and can be set from four to ten. The app reserves capacity for interactive work, indexing and search, opening those connections only when needed. Each Live folder uses one IMAP IDLE connection. Minute checks share one connection per account. If the Live choices exceed the remaining slots, the first folders chosen stay Live and the dialog marks the rest **Every minute**. With five slots you can have two Live folders, or one Live folder plus minute checks. This setting applies to this app only.

After a successful listing or read, fire-chicken keeps one authenticated connection per account available for 30 seconds. It uses UNSELECT after reading a mailbox, then checks the folder and UIDVALIDITY again on the next read. The reader and indexer can borrow an available connection without waiting for each other. Activity shows idle connections, and **Cancel all** closes them. Selecting another message cancels the previous preview.

Live watches use read-only EXAMINE, renew IDLE after five minutes, and reuse the authenticated connection with UNSELECT between checks when available. Each pass checks message and unread counts, UIDNEXT and UIDVALIDITY. Changes update the sidebar and refresh the open folder's header index. Watches without IDLE support use minute checks. Activity shows commands, reconnects and waiting time. A watch retries transient failures after 5, 10 and 20 seconds. Cancel its row to stop that connection, including any folders sharing it. **Cancel all** also stops scheduled checks. Save in **Folders** to restart checks for that account or restart the app.

**Folder index.** Each account uses a separate IMAP connection for indexing, so reading a message can proceed in parallel. Activity shows each request as it runs and lets you stop it. Each job keeps its last 40 steps. The first load saves each completed page as private, unencrypted header data under `mail/.private/headers/`. It contains sender and recipient details, subjects, dates, UIDs and flags. Message bodies and attachments are excluded. This directory is disposable with the app closed.

Reopening a folder shows the cached first page while fire-chicken restores the rest and checks the server. New folders fetch 50 headers first, then adjust the batch size to server speed. Folders with up to 500 messages refresh UIDs and flags together. Larger folders use UID SEARCH for unread and starred messages, check UIDNEXT for arrivals, and fetch only missing headers. A partial cache, inconsistent counts or a day since the last full check triggers a UID inventory. Servers that reject these searches fall back to batched flag checks. EXAMINE determines the visible message count because STATUS can disagree. A changed UIDVALIDITY starts a new index.

The cache appends changed rows and periodically compacts them. A final checkpoint records a successful reconciliation. Switching folders moves interrupted work behind the new selection. After restart, unfinished visible folders resume when the account reconnects. Cancelling an index explicitly keeps its saved headers and clears automatic restart for that job. If the mailbox changes during indexing, fire-chicken retries once from saved progress. Only visited folders are indexed. Server search works independently of the index.

| Shortcut | Action |
| --- | --- |
| M | Toggle read or unread on the selected message. |
| A | Move the selected message to its account's archive. |
| C | Choose an existing destination or create a local folder. Copy keeps the original. |
| Ctrl+K | Search mail on the server, including older messages outside the current list. |
| / or Ctrl+Shift+K | Filter the loaded list or search results. |

M and A follow [Thunderbird's shortcuts](https://support.mozilla.org/en-US/kb/keyboard-shortcuts-thunderbird). The letter shortcuts are inactive while typing or using a dialog. **In normal mode, these actions can write to real accounts.** New IMAP search and write operations have only been tested offline.

Use the gear above the folder tree for **Archive options**. Each account defaults to `Archives/YYYY` on that account, based on the message date in local time. Missing dates go into `Undated`. As in [Thunderbird's archive settings](https://support.mozilla.org/en-US/kb/archived-messages), you can choose a single folder, yearly or monthly folders, and keep the original hierarchy. For example, with both monthly grouping and preservation enabled, mail from Projects can move to `Archives/2024/2024-06/Projects`. You can also change the base path, disable archiving or opt into Local Folders. Server archiving uses UID MOVE and creates missing folders.

**Copying and local storage.** Copy within an account, between local folders or in either direction between an account and Local Folders. To copy between accounts, use a local copy as the intermediate step. Local copies include the original message and attachments, with a 16 MiB limit per complete message. Larger or incomplete downloads fail without removing the original. The reader still previews 512 KiB. Local mail is stored unencrypted in private `.eml` files under `mail/.private/local/`. Back up that directory including `index.json`, which maps messages to folders and stores flags and archive preferences.

**Archiving to Local Folders removes the server copy.** It requires UIDPLUS. fire-chicken checks the complete byte count and syncs the file and index to disk before requesting removal of that one UID. Cancellation stops remaining steps. A server can already have applied a command before cancellation or a dropped connection, so refresh before retrying. See the [IMAP specification](https://datatracker.ietf.org/doc/html/rfc9051).

**Server search.** Choose the current folder, one account or all connected accounts. Search all text, subject, sender, recipient or body. Filters support read, unread or starred status and a date range with an inclusive start and exclusive end (server internal dates). Gmail-only scopes also offer [Gmail query syntax](https://developers.google.com/workspace/gmail/imap/imap-extensions) in live mode. Results arrive by folder, 50 at a time, with a **More** button for older matches. The same message can appear under multiple Gmail labels. Each row keeps its own account, folder, UIDVALIDITY and UID so the reader can fetch it directly. A moved or stale message may require another search. Search runs separately from opening mail. Expand Activity for individual commands and failures, or cancel any search there.

## Sign-ins

**Add account** saves a refresh token after a successful IMAP folder listing. The app restores saved accounts at launch and saves replacement refresh tokens as providers rotate them. Access tokens stay in memory. Older accounts can import an existing fire-chicken sign-in from the current desktop session if `secret-tool` is available. If the session ended, use **Add account → Sign in again** for that address. No keyring is required for subsequent launches.

The portable profile is `mail/.private/` (directory mode 0700). Back it up with the app closed. The account list and desktop clients are in `accounts.json` and `clients.json`. The app stores refresh tokens for each provider, client ID and address in `logins.json` using AES-256-GCM, with a random key in `login-key.json`. Both login files use mode 0600. These files are specific to fire-chicken. **By default, anyone with a copy of the profile can use its saved sign-ins.**

Choose **Add account → Set primary password** to encrypt the profile key. Version 1 uses PBKDF2-HMAC-SHA256 with a random salt and 600,000 iterations to derive the wrapping key. At startup you can unlock once or close the prompt to read local mail. **Unlock accounts** reopens it. Change or remove the password from Account setup using the current password. It protects sign-ins only. Earlier backups made without a password still contain the unprotected key.

## What a Thunderbird profile contains

On Linux, a standard [Thunderbird profile](https://support.mozilla.org/en-US/kb/profiles-where-thunderbird-stores-user-data) usually lives under `~/.thunderbird/`. In Thunderbird, Help → Troubleshooting Information → Profile Folder identifies the active directory. Account settings are in `prefs.js`. [Mail and ImapMail](https://support.mozilla.org/en-US/questions/1492378) hold local mail and IMAP data respectively. With offline downloads disabled, the IMAP cache can lack message bodies. Local Folders normally lives under `Mail/Local Folders/`.

Thunderbird's [folder storage](https://source-docs.thunderbird.net/en/latest/backend/folder_storage.html) normally uses one mbox file per folder. The adjacent `.msf` file is an index. The optional [Maildir format](https://support.mozilla.org/en-US/kb/maildir-thunderbird) uses a file per message. The [global search index](https://support.mozilla.org/en-US/kb/global-search) is separate from the messages themselves.

Thunderbird's [OAuth implementation](https://searchfox.org/comm-central/source/mailnews/base/src/OAuth2Module.sys.mjs) saves refresh tokens through the login manager. [Mozilla describes the two profile files](https://support.mozilla.org/en-US/kb/use-primary-password-protect-stored-logins) involved. `logins.json` contains encrypted logins and `key4.db` stores their encryption key. A Primary Password protects that key. This is why moving the entire profile can preserve sign-ins while the provider accepts the grant. Treat profile backups as credentials, particularly without a Primary Password. That password does not encrypt stored mail. fire-chicken does not import Thunderbird mail or credentials.

## Try the offline fixtures

Run `target/debug/newww mail --fake-imap` to exercise the regular search, read, copy and archive paths against two in-memory accounts. No registration, keyring or network connection is used. Search for **lighthouse** across all accounts. Four results share a UID and subject, including two outside the newest 50 messages. Open them to compare their source and body. Fake server changes reset on exit. Local copies and preferences in this mode persist separately in `mail/.private/fake-local/`.

Run `target/debug/newww mail --demo` to load sample accounts and simulated operations explicitly. Use the arrows to expand and collapse branches, select a folder and press `/` to filter it. Starred, All Mail, unread badges and sent copies belong to each account. **Copy to Local Folders** creates an independent demo copy under the original account's name. Local copies and other demo changes last for this run. No Thunderbird profile or archive is opened. Compose **always** simulates delivery.

- Expand an Activity row for commands, elapsed time, deadlines and the result. The × stops the operation and its remaining commands. **Cancel all** also removes queued work.
- Click **Simulate stall**, then refresh a different account. The blocked IMAP STATUS times out after 12 seconds. Queued work continues on a fresh connection. The retry button runs a normal check.
- The download icon checks every demo inbox. The refresh icon beside Quick Filter checks just the selected folder. Interactive work can interrupt a background check on the same account. Other accounts progress independently. The queue allows 12 pending operations per account with a 30-second queue deadline. Activity keeps the last 80 completed operations.

## Register later

Run `target/debug/newww mail/register.js` with no options for a local status report. It makes no requests. The following options can be combined. Only the creation options contact provider management APIs. They use existing signed-in CLI sessions, print each command and have a 60-second limit per call. Check the active cloud account and tenant before creation.

| Option | Effect |
| --- | --- |
| `--google-project PROJECT_ID` | Use an accessible project or ask gcloud to create it, then print Google console links. |
| `--gmail PATH_TO_JSON --account ADDRESS` | Import a Personal mode Desktop client for the Google account that created it. |
| `--gmail PATH_TO_JSON` | Import a shared client for addresses without a Personal client. |
| `--create-outlook` | Use Azure CLI and Microsoft Graph to register a public desktop client for personal Microsoft accounts. Reuse the saved registration on subsequent runs. |
| `--outlook CLIENT_ID` | Import a personal Microsoft application ID. |
| `--outlook CLIENT_ID --tenant TENANT_ID --account ADDRESS` | Associate a Microsoft 365 public client with one work address. |

The **Account setup** dialog can import Personal Gmail clients and Outlook IDs without a CLI. Imports via the script replace the corresponding saved client. Keep `mail/.private/` and the original download private. The client configuration is stored as a local file with mode 0600, excluded from Git. Never include this folder when distributing the app.

### Gmail with Personal mode

Use [Personal mode onboarding](https://console.cloud.google.com/auth/overview/personal) while signed in as the mailbox owner. Create a project for that address, select **Desktop app**, review the agreement and download the client JSON. Repeat for each Google account. [Personal mode](https://support.google.com/cloud/answer/15544987?hl=en) avoids the External testing seven-day limit and the unverified-app warning. Existing External projects cannot be converted.

In **Add account**, enter the same Gmail address and choose **Import desktop JSON**. Alternatively run `target/debug/newww mail/register.js --gmail PATH_TO_JSON --account ADDRESS` from the repository root. Choose the registered address in **Add account**, then click **Add account** and authorize Gmail in the browser. The first successful folder listing saves the sign-in. A Personal client takes priority over a shared client for its address.

[Gmail IMAP and SMTP](https://developers.google.com/workspace/gmail/imap/xoauth2-protocol) require the full `https://mail.google.com/` scope even for a count-only check. Workspace administrators can restrict access, and Google can still revoke grants.

### Shared Google client

Use an existing project or sign in to the Google Cloud CLI and supply `--google-project`. Google directs standard OAuth client creation to the [Cloud console](https://docs.cloud.google.com/iam/docs/workforce-manage-oauth-app). The remaining console steps are manual in this version.

1. In [Google Auth Platform](https://console.cloud.google.com/auth/overview), configure branding, support and contact email. For an External app in Testing, review the required agreements and add the Gmail addresses as test users under Audience. See [Google's consent guide](https://developers.google.com/workspace/guides/configure-oauth-consent).
2. Under Data Access add `https://mail.google.com/`. External apps in Testing have a [seven-day refresh token lifetime](https://developers.google.com/identity/protocols/oauth2#expiration) for this scope.
3. Under Clients create a [Desktop app](https://developers.google.com/workspace/guides/create-credentials#desktop-app), download the JSON and import it with `--gmail PATH_TO_JSON` without `--account`.
4. External production requires [Branding](https://support.google.com/cloud/answer/15549049) with public homepage and policy links. Google disables publishing if this information is missing, even when the app is exempt from verification. After completing Branding, select the existing project in [Audience](https://console.cloud.google.com/auth/audience), choose **Publish app** and confirm that the status reads **In production**. Use **Add account → Sign in again** for each address to get fresh grants. This removes the [Testing seven-day limit](https://support.google.com/cloud/answer/15549945?hl=en). Revocation and other [token expiration rules](https://developers.google.com/identity/protocols/oauth2#expiration) still apply.

Google documents a [personal-use exception to restricted scope verification](https://developers.google.com/identity/protocols/oauth2/production-readiness/restricted-scope-verification). An unverified External project can still show a warning. Workspace administrators may restrict access. Publishing opens the OAuth audience beyond test users. Each account must authorize access individually.

### Personal Outlook.com

For automatic registration use an Azure CLI session in a tenant where app creation is allowed. A tenant with no subscriptions can use `az login --allow-no-subscriptions`. The script uses the [Graph applications API](https://learn.microsoft.com/en-us/graph/api/application-post-applications?view=graph-rest-1.0). It creates no client secret or paid service.

For manual registration use [App registrations](https://entra.microsoft.com/) with personal Microsoft accounts and a mobile/desktop redirect URI of `http://localhost/callback`. Import the **application (client) ID**. The [delegated scopes](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth) requested at sign-in are `offline_access`, `https://outlook.office.com/IMAP.AccessAsUser.All` and `https://outlook.office.com/SMTP.Send`. Enable IMAP under [Outlook.com settings](https://support.microsoft.com/en-us/outlook/pop-imap-and-smtp-settings-for-outlook-com) if disabled.

### Microsoft 365 work accounts

For a work mailbox, register a single-tenant public desktop app with the same loopback redirect and delegated scopes. Import the application and directory IDs with `--outlook CLIENT_ID --tenant TENANT_ID --account ADDRESS`. There is no client secret to renew. Sign-in uses that tenant for the specified mailbox. Other Outlook addresses use the separate personal registration. Tenant policies can still restrict consent or protocol access.

## Check a live connection

In Account setup select a registered provider, enter the primary mailbox address and choose **Check IMAP** or **Check SMTP**. Complete sign-in, MFA and consent in your system browser. A temporary loopback listener checks the callback state. PKCE binds the code to this session. Cancel via Activity or let the three-minute sign-in deadline expire. A cancelled browser tab can be closed manually.

Select **Sign in again** after a revoked grant or incorrect account selection. Activity never includes bearer strings or authorization codes.

**Add account** asks the server for its IMAP hierarchy. The prototype understands quoted and atom LIST names with modified UTF-7. Literal folder names and LIST responses larger than 64 KiB are unsupported.

**Check IMAP** requests INBOX counts over TLS. If IMAP authentication gives no response for three seconds, fire-chicken closes that socket and tries once on a fresh TLS connection. Both attempts appear in Activity. If a reused connection drops on its initial STATUS or EXAMINE, fire-chicken retries that read once on a fresh connection. It never replays a rejected sign-in or a write. **Check SMTP** checks authentication, NOOP and QUIT using Gmail TLS or mandatory Outlook STARTTLS. Two Gmail accounts using distinct Personal clients and a Microsoft 365 work account restored together after restart. Each inbox completed two live IDLE cycles with one authentication in a test using a shortened renewal interval. Gmail SMTP authentication was tested separately without sending. Microsoft 365 SMTP and personal Outlook.com still need live verification. Attachment viewing, real sending and archive import are future work.

## Offline checks

Run `target/debug/newww check mail` for type checking and `target/debug/newww mail/test.js` for scheduling, OAuth callbacks, mock token exchange, IMAP over TLS and SMTP STARTTLS on loopback. Run `target/debug/newww mail/operations-test.js` for header paging and cache reconciliation, searches, message transfers, persistence and failure cases. For an opt-in 100,000-message simulation, run `target/debug/newww mail/large-folder-test.js` in the same offline sandbox. It measures first-page delivery to the model, full indexing and incremental refreshes without network latency. Run `target/debug/newww --headless --require mail/ui-test.js mail` for clean startup and reading mail. Append `--test-profile` for password unlock and mock refresh rotation, `--fake-imap` for the complete offline IMAP desktop flow or `--demo` for the original simulated desktop. Set `SHOTS` to an existing folder to save screenshots.
