# Architecture

## System shape

TouchGrassBar is a Bun-managed Turborepo with one native desktop product, one static landing site, one Convex backend, and shared packages.

### `apps/desktop`

A Tauri menu-bar application for macOS and Linux. Rust is the trusted native core; React and Vite render sanitized application state with Tailwind CSS. [ADR 0023](adr/0023-run-on-linux-with-secret-service-custody.md) gives the Linux platform rules.

Rust owns:

- Codex and Claude detection
- Provider-native limit retrieval
- Local usage parsing and historical aggregation
- Model-aware API-equivalent cost estimation
- Keychain or Secret Service credentials and session material
- Local caching and offline reconciliation
- Background refresh
- Bounded Failure Report capture and delivery
- Profile creation and restoration
- Convex reads and synchronization
- Launch at login and update orchestration

React owns:

- The compact menu-bar panel
- Onboarding and settings presentation
- Loading, stale, unavailable, and error presentation
- User intent delivered to Rust through narrow Tauri commands

React cannot read provider source material, cookies, raw logs, local paths, Convex session material, or local storage. Pairing codes stay in volatile dialog state. Other credentials remain native-owned, except that Profile Settings may receive the stored Recovery Key through one narrow command after the Tokenmaxxer selects **View**, and the shared recovery dialog may hold the entered Recovery Key in volatile component state until it sends one narrow recovery intent. React receives versioned Sanitized Desktop State and bounded view data for all other presentation. Release WebViews are network-dark; development may allow only the localhost Vite/HMR connection.

#### Desktop React module layout

`App.tsx` is only the production surface router. Application-owned components
are grouped by cohesive domain: `components/panel`,
`components/screens/onboarding`, `components/screens/settings`, and
`components/dialogs`. Onboarding keeps its flow definition, coordinator, and
individual step components together in one flat domain folder; a component
does not receive a one-file folder merely for symmetry.

`native-state` owns the production delivery contract and Tauri adapter. `dev`
owns browser adapters, fixture values, query-string scenario parsing, preview
controls, and preview-only styling. The development entry point is dynamically
loaded by `main.tsx`; production modules never import from `dev`. The dependency
direction is `dev` → desktop product modules → `packages/ui`.

The root development runner starts the selected Convex backend, desktop, and
landing tasks in one owned process group. Package commands delegate to scoped
root commands. The desktop task derives one bounded display identity from the
current branch and worktree. It supplies that identity only through development
environment values and an ignored Tauri configuration overlay. The same Vite
server serves the native WebView and browser preview. Parallel worktrees receive
separate desktop localhost ports, runtime namespaces, and local application data
locations. They share the stable development bundle identifier required by the
development signing profile. Production configuration, product modules, and
Sanitized Desktop State do not contain the development identity.

### `apps/landing`

An Astro and Tailwind CSS static marketing and distribution site. It has no authenticated or live product surface.

### `packages/backend`

Convex owns public Tokenmaxxer Profiles, Active Mac authority, revisioned Usage Buckets, server-derived daily usage, materialized scores, My Tokenmaxxers, and Doomerboard projections. Better Auth owns generated-credential hashing and sessions.

The backend rejects raw provider material. Usage synchronization accepts
validated daily snapshots and private Usage Contributions from each Active Mac.
A separate
submission endpoint accepts bounded Failure Reports under an enrolled
device's report credential. Only internal support queries can read these
reports. Convex calculates all daily totals, combined scores, ranks, and
public projections. The Doomerboard uses one namespaced Aggregate component;
My Tokenmaxxers uses bounded indexed reads and in-memory sorting. Rate limits
protect synchronization and diagnostic submission. Migrations own repairs,
a daily UTC cron expires rolling windows, and an hourly cron removes expired
Failure Reports.

#### Development deployment isolation

Each worktree owns its ignored `.convex/` state and root `.env.local`. The
standard `CONVEX_DEPLOYMENT`, `CONVEX_URL`, and `CONVEX_SITE_URL` values select
the backend used by every development command. Setup creates an anonymous local
deployment and private Better Auth secret only when no deployment is selected.
It does not replace a developer's explicit cloud development selection. The
development runner keeps a selected local backend active during native Profile
tests. Startup never rewrites the selected environment.

Default repository setup selects local development. Cloud development and
production require an explicit Convex CLI command and human authorization.
Local success is development evidence only and never qualifies as Backend
Readiness Evidence. This decision is recorded in [ADR 0014](adr/0014-isolate-agent-worktrees-with-local-convex.md).

### `packages/contracts`

Generated TypeScript types and strict runtime validators for sanitized
Rust-to-React Tauri IPC. Sanitized Rust DTOs are canonical; generation is
deterministic and CI fails when checked-in bindings drift. A separate,
manually defined Failure Report validator and shared sanitized fixtures
check the native-to-backend diagnostic wire format. This report does not
cross Tauri IPC. Convex owns and generates its API and data-model types.

### `packages/ui`

`packages/ui` stays business-stateless. It owns reusable controlled
presentation modules—including the Profile and Coding Provider cards—plus
icons, CSS variables, and Tailwind configuration. Product composition,
workflow state, domain validation, policy, and native intents remain in the
owning application.

### `packages/tooling`

Shared strict TypeScript and Oxlint configuration.

## Trust boundaries

1. Rust reads local provider sources and immediately reduces them into private parser metadata, sanitized Quota Snapshots, and Daily Usage Aggregates.
2. DTOs in the sanitized contract, pairing codes, the deliberate Profile Settings Recovery Key reveal, and the entered Profile recovery credentials may serialize across narrow Tauri commands. Privileged provider credentials and session types are separate and non-serializable through commands.
3. React sends narrow typed intents and receives Sanitized Desktop State, bounded sanitized views, a pairing code, or the stored Recovery Key after the explicit **View** action. The recovery dialog holds its entered credentials only in volatile component state. React has no generic transport command or direct provider, filesystem, Keychain, or network access.
4. Rust synchronizes validated Usage Snapshots and Usage Contributions through the official Convex Rust client. It submits bounded Failure Reports separately through the Convex HTTP API with a credential that grants report submission only.
5. Convex validates the live Profile and Active Mac generation, synchronizes the monotonic enabled-provider setting, then updates Daily Usage, filtered scores, and Aggregate projections transactionally.
6. Rust sanitizes Convex results before React receives them.

## Native contract and state delivery

The top-level Sanitized Desktop State carries a breaking-change contract version, generation time, and monotonic state revision. TypeScript types and strict runtime validators are generated from the canonical Rust DTOs. An unknown contract version fails closed instead of being interpreted approximately.

The main panel uses a snapshot-oriented native interface: React fetches the current cached snapshot, may request a refresh without waiting for provider I/O, and receives revision notices as invalidation hints. It subscribes before the initial read, coalesces notices, refetches the complete snapshot, and accepts only a higher revision. Missed, duplicated, delayed, or reordered notices cannot replace newer state, and partial state patches never cross Tauri IPC.

Rust also derives Overall Quota Headroom from the same committed cached revision. The cached projection keeps the enabled-provider set with that revision. It reduces each enabled provider's active Quota Lanes and then calculates the equal-weighted mean. The menu-bar presenter makes one icon, hover label, and accessibility label from that revision. It subscribes before its initial read, accepts only a higher revision, and does not replace the native image when the visible result is unchanged. The status-item interaction path does not read a provider or the disk. A debug-only `TOUCHGRASS_MENU_BAR_FIXTURE` value can select `unavailable`, `current-0`, `current-34`, `current-100`, or `sequence` for physical checks. Run `TOUCHGRASS_MENU_BAR_FIXTURE=sequence bun run dev:desktop`, then select **Refresh now** to move to the next state. An unknown fixture value, or a fixture without an isolated development instance, stops startup. The fixture uses the production presenter and native status-item adapter, omits the development title, and does not use provider data.

Run `bun run dev:desktop:fixture` to compare the native panel with fake data in the browser preview. The command prints the preview URL; append `?fixture=current&syncStatus=synced`. In the browser, add `&computers=2` to show usage by computer. Both views use the same fixtures. This debug-only mode uses an isolated app namespace, disables provider reads and usage synchronization, skips onboarding, and keeps the panel open when focus moves to the browser. The panel fits its content up to 800 logical pixels or the screen work area. A shorter viewport can scroll without changing the content height used by the native resize observer.

Expected provider, parsing, network, and persistence failures appear as sanitized unavailable, stale, retry, or synchronization state. Only closed caller, lifecycle, serialization, contract, and internal-invariant failures reject a command. Large Doomerboards use separate typed, bounded commands rather than inflating the main snapshot; settings, Profile, recovery, updates, and future focused surfaces likewise receive narrow interfaces instead of a generic dispatcher.

The accepted interface and ordering contract are recorded in [ADR 0013](adr/0013-use-snapshot-refresh-and-revision-notices-for-native-state.md).

Production WebViews deny arbitrary HTTP and WebSocket egress through CSP and receive no filesystem, shell, HTTP, or Keychain plugin capability. Window-specific command allowlists are backed by Rust caller-window checks. Development builds may permit only localhost traffic required by Vite and HMR.

## Local persistence

Rust owns one transactional SQLite database in Application Support. It separates private parser checkpoints and deduplication metadata, sanitized provider/read-model state, effective-dated pricing versions, and a synchronization outbox. Raw provider content is never copied into the database. The Recovery Key, Better Auth session, and opaque installation credential are separate non-synchronizing Keychain items. On Linux they are Secret Service items. Provider credentials remain in provider-owned storage and exist in TouchGrassBar memory only while needed. Profile creation stores the Recovery Key without displaying it. Settings State may contain only its real final three characters for the masked field. Profile Settings may request the full stored Recovery Key through one narrow command and hold it in React memory only while the inline field is visible. After reveal, an explicit Copy action may place the key on the macOS clipboard, which remains outside TouchGrassBar's clearing guarantees. This exception is recorded in [ADR 0015](adr/0015-allow-a-deliberate-recovery-key-reveal-in-react.md). The shared recovery dialog may hold the entered Recovery Key in volatile React state until it sends the narrow recovery command. It does not persist, log, preview, or include the value in evidence. This exception is recorded in [ADR 0019](adr/0019-use-the-shared-react-profile-recovery-dialog.md).

SQLite keeps the connected provider folders and quota results on each Mac. Only Rust reads the folder paths. Each probe receives the folder for its own account. Settings reads up to eight accounts per page. A partial quota reading keeps the available values. A failed probe keeps the last known quota. The provider writes private Usage Contributions to SQLite with its parser results. Rust scopes each key to the Profile, provider and UTC day before upload. A pending contribution stays in the queue until Convex accepts that value. An acknowledgement for an earlier count cannot remove a later change.

Pending uploads can outlive the history window. The native core retains 60 UTC Ranking Days of sanitized Daily Usage Aggregates and synchronization deduplication metadata. The Codex provider account cache uses the same 60-day UTC window and does not store future account buckets. Provider-private cost-detail indexes retain only the current UTC Ranking Day and the preceding 29 days. The Claude index uses a salt from this installation for its frame and message keys. It stores a separate work key for the UTC day, approved token and pricing metadata, and bounded file checkpoints. It does not store transcript content. Model and pricing details are removed after the 30-day cost window. File checkpoints remain only while they can contribute to the 60-day aggregate and trend window. Pricing versions remain while referenced. A stale Quota Snapshot retains every last-known Quota Lane until the next full provider report replaces it. At reset, the old lane leaves the active headroom set, but its allowance, remaining value, and reset time remain in the sanitized snapshot. Profile creation queues at most the approved 30-day aggregate backfill.

The usage chart defaults to Combined and Today. Today uses recorded hourly buckets in UTC; the 7-day and 30-day views use Daily Usage Aggregates. The optional `usageHistory` projection in the native snapshot contains at most three provider scopes, 30 daily buckets and 24 hourly buckets per scope, and one model winner for each period. Rust builds this projection during refresh, before the revision comparison. Panel reads use only the cached projection. Provider disablement and UTC day changes clear obsolete projections. Model winners use the full local model counts for the selected period; private or unknown model names do not enter IPC.

If a Profile has two or more connected computers, the panel also reads `computerUsage:current` through a typed native command. The answer has the Profile totals and the uploaded totals of each computer for each provider scope and period. React validates it, then keeps it in the same UTC-day cache as the leaderboard, so a score notice refreshes both. The panel takes the Profile total and all computer rows from the same server response. Local records can include work that has not synced or work from before pairing. Only the chart uses the local count. The panel uses the leaderboard price for the same Profile, UTC day, provider, period and token count. If the network is offline or the read fails, the panel shows only local records until a new read succeeds. The read failure sends no Failure Report.

When the panel is hidden, score notices mark the cached results as stale. They do not start new reads. The panel also pauses the remaining prefetch requests. When the panel opens, it checks the UTC day and the Profile before it uses cached results. It refreshes the active leaderboard and computer totals once for all pending notices. The five-minute refresh interval for the open panel stays the same.

The chart includes only accounts connected on this Mac. The selected quota account does not limit the chart. SQLite format 11 associates Codex account reports with local slots and Claude frames with hashes of their source folders. Claude index version 9 replays available files once to establish those links. If any account is disconnected, Rust filters the inputs before it resolves copies and computes prices, model counts and trends. It omits unverified sources from that view. It applies the result to the panel copy only. Sync still uses the full retained evidence.

Codex reads plain `.jsonl` files and closed `.jsonl.zst` files from the same session folders. The scanner reads the decoded size from a single Zstandard frame. It streams the records through the same parser. A checkpoint uses decoded bytes. The file identity check samples stored bytes. To resume, the scanner decodes up to the checkpoint in memory. An invalid archive makes the scan incomplete. The [local usage audit](usage-audit.md) compares a fresh index and a replay.

Codex index version 13 stores independent response checkpoints and the dates of known response gaps. Parser version 29 replays older checkpoints. It counts each response once, including compaction, when a task resumes. It records accepted hourly and daily tokens in the same transaction. For pricing, the parser uses the model in the response record when available. It uses the turn model when the response omits the model. A verified Fast model with a published multiplier takes precedence. An unknown response model cannot borrow the turn model's price.

A replay can prove that a legacy Codex token notification duplicates a response. The scanner records a zero count for the old work key only after it verifies the source, response and counters. Account totals cannot use this operation. The uploader sends the correction even if the panel totals did not change. During a scan, the uploader holds new counts for today if they exceed the committed snapshot. It checks the queue again when the scan ends. The server keeps the retired key so a delayed upload cannot add the same tokens again.

A device snapshot can retain a previous price for unchanged token and evidence values. A correction invalidates that estimate. The stored daily price must cover the merged provider count. When it is absent, the leaderboard checks current device snapshots for the same provider and UTC day. It prefers a price for the exact count. For completed Claude message batches, it can model the cost as the sum of the prices if the counts add up to the distinct message total. The server cannot assign each message to a device. If the totals disagree or the batches are incomplete, it uses only the largest priced snapshot and adjusts the coverage percentage. The estimate does not change the stored daily price or the recovery baseline. The panel can show a matching local estimate or retain the previous estimate while the server catches up. The display cache separates Profiles, UTC days, audiences, providers and periods. For matching token totals, the chart and leaderboard sum the daily prices in integer millionths of a dollar. A rate for one day cannot price an entire missing day elsewhere in the period. A local estimate never changes the public score.

The Codex scanner uses up to 2 MiB for 262,144 pairs of a 32-bit work key fingerprint and a 32-bit row ID. For larger sets, the scanner reuses the memory budget for a Bloom filter. If a key might repeat, a second read includes every occurrence. SQLite compares the original UTC day and work key. A collision can only add candidates. SQLite ranks the full date range if a row ID does not fit the pair buffer, more than 1,048,576 rows match the date range, or there are more than 4,096 candidates. Each chart uses one database snapshot and one check for copied work across daily, model, and hourly totals.

On large Codex histories with up to 1,024 files, the scanner can check the retention limits for each path in the work and snapshot indexes. It skips both deletion queries only if it reaches the end of both indexes and finds no expired rows or future snapshots. An incomplete check uses the usual bounded cleanup in the same transaction.

For reads of 30 days or more, Codex first checks that all complete priced rows in the range use the stored price catalog. If they do, one eligible priced row per day identifies the catalog for that day. Shorter reads and ranges with missing or mixed pricing evidence use the full daily check.

The scanner can skip path resolution for an expired file only if it has no stored entry, no parent lookup is pending, and the session folders do not overlap.

A smaller account bucket cannot erase validated local usage. Source selection follows ADR 0016. Replay, file replacement, and fork re-accounting replace both projections. The index removes hour detail after its UTC day ends. If copied work cannot be assigned to a specific hour or model, the app omits that breakdown and keeps the daily total. Claude hour detail uses the existing deduplicated messages. Both adapters use the current pricing catalog. A chart does not distribute a provider-reported daily total over hours. Missing hours become zero only after a complete scan reconciles hourly and daily tokens. When the sums differ, the UI identifies the local hourly detail. The shared chart and controls also serve the landing page; synthetic records are confined to its demo and browser fixtures.

Each aggregate update and Pending Usage Snapshot upsert commits in one SQLite transaction. The outbox contains one latest cumulative revision per Active Mac generation, provider, and Ranking Day; uploads are bounded and idempotent, and acknowledged revisions alone leave the queue. Adding a Mac preserves each existing queue. The server rejects uploads from a revoked generation. See [ADR 0022](adr/0022-share-usage-across-macs.md).

SQLite and IPC schemas use explicit forward-only versions. One database coordinator inspects the complete SQLite format without a write, rejects an unknown or newer format, creates and verifies one durable backup, runs registered module migrations in a deterministic order, and checks structural and domain invariants. It issues an opaque Ready token only after every check succeeds. Native persistence, provider work, synchronization, and update checks require that token. An open or migration failure stops those operations and never deletes, resets, or partly accepts the database. Every official release keeps one sanitized database fixture. The release gate upgrades and reopens every fixture with the exact candidate code and records the result in release evidence. [ADR 0017](adr/0017-coordinate-forward-sqlite-compatibility.md) records this contract.

Failure Reports use a separate bounded file queue and Keychain credential.
This narrow delivery path can run when SQLite is unavailable. Capture pauses
during Profile recovery, and work started under an earlier authority cannot
attach a delayed failure to the new Profile. The queue retains reports for
seven days within a 2 MiB disk budget, including atomic replacement. Reports
contain fixed reason codes and approved context; successful operations send
nothing. [ADR 0021](adr/0021-send-bounded-failure-diagnostics.md) records the
boundary and delivery limits.

## Pending Usage Snapshot synchronization

Pending Usage Snapshot synchronization is a distinct deep Rust Module. Its
external Interface has a cause-free `request()` operation and an independent
update pause. The Profile Module keeps provisioning and secret custody. The
synchronization Module gets live Active Mac authority through production and
test Adapters. Convex delivery also has production and test Adapters. SQLite is
a concrete internal seam and has no generic repository Interface. A narrow
local-state Adapter lets the Sanitized Desktop State projection keep its safe
status, revision, aggregate, and outbox in one outer transaction.

These events can request synchronization:

- app launch;
- a committed Pending Usage Snapshot;
- new or restored Active Mac authority;
- network recovery;
- app foreground;
- operating-system resume;
- the explicit **Refresh now** action;
- update resume;
- the five-minute retry timer.

The Module does not use every Sanitized Desktop State Revision Notice as a
wake source. It does not use a generic event bus. Work is single-flight.
Requests during an attempt produce one rerun.

When a snapshot and up to 256 contribution keys are ready for the same Coding
Provider and the current UTC day, the Mac sends them in one request. It does
not wait for either part. Convex writes the daily total once and updates the
scores in the same transaction. The Mac checks the full response before it
clears the acknowledged revision and counts. New work stays in the queue.
If the server rejects the combined request, the next attempt in the same
generation sends the snapshot separately.

Each Coding Provider can request delivery as soon as its own commit completes.
It does not wait for another provider. Outbox changes, safe synchronization
status, and the Sanitized Desktop State revision commit atomically. A generation-one Mac can send its activation day and the preceding
29 days. An explicit marker completes an empty or sparse backfill. Later scans
can add missing days within that window. A queued upload can retry after its
UTC day closes. On recovery, one bounded transfer-day carryover can preserve
partial coverage. Pairing keeps each existing queue active. See
[ADR 0018](adr/0018-separate-pending-usage-synchronization-from-profile-provisioning.md)
and [ADR 0022](adr/0022-share-usage-across-macs.md).

## Refresh and backend transport

A separate Rust provider-refresh coordinator shows cached state immediately and refreshes after launch, when stale data is opened, on manual request, wake, network recovery, and every five minutes. Refresh work is single-flight and coalesced; failures preserve stale values and back off. A persistent enabled-by-default provider policy filters refresh adapters before provider work starts. The native panel state marks disabled providers and clears their Quota Lanes. The panel hides their cards and excludes them from local usage filters. TouchGrassBar does not start later refresh or probe work for it. Its Provider Quota Headroom does not enter Overall Quota Headroom or make the result incomplete. Its Observed Usage and API-Equivalent Cost do not enter Combined totals. Its private local history remains stored. TouchGrassBar reads Claude quota by running `/usage` through the installed Claude CLI in a bounded private terminal. It does not install or change a Claude status-line bridge. It can accept Claude's standard trust prompt for the isolated probe directory, which Claude can record in provider-owned settings. TouchGrassBar stores a private exact-session cleanup marker in that directory so a later run can remove a probe transcript after a crash. It identifies each quota candidate and horizon from its own shape: a percentage counter immediately followed by the reset clause that belongs to it. Heading text is not a parse gate. When a plan renders both provider-wide and model-specific weekly candidates with the same shape, the compacted all-model marker selects the provider-wide candidate. A missing or renamed marker falls back to shape. A window it cannot read leaves its own lane out instead of discarding the window it could read. It discards terminal output after it reduces the result to those quota lanes. A refresh that contains only a Codex provider notification, local usage catch-up, or both does not start a Claude quota probe.

A local catch-up request runs only providers that are still indexing. If a regular refresh joins the request, the coordinator checks all enabled providers. On macOS, the Codex worker requests utility priority for automatic local scans. A manual refresh keeps its original priority. Each refresh still checks the session folders. The scanner must detect changes made while the app was closed and must check retained work when UTC days or prices change.

Claude quota and Claude Observed Usage are independent observations. A quota
failure does not block a new local usage aggregate. The usage scanner reads
main and subagent JSONL files with byte, file, traversal, and time limits.

The scanner records nine reviewed Claude Code versions: `2.1.223`, `2.1.224`,
`2.1.236`, `2.1.241`, `2.1.258`, `2.1.259`, `2.1.260`, `2.1.261`, and `2.1.263`.
The [pricing runbook](../apps/desktop/src-tauri/pricing/README.md) records the
package and fixture evidence. The reviewed set does not gate parsing.
A record from another version with a reviewed shape keeps its known Observed
Tokens and leaves its Ranking Day partial and unpriced. A reviewed-version
record with an unreviewed shape also keeps only its known top-level counters and
leaves the day partial and unpriced. Only a record whose version and usage shape
are both unreviewed withholds its counters. [ADR 0020](adr/0020-audit-coding-provider-contracts-against-reviewed-snapshots.md)
records why identity does not gate observation.

The scanner accepts one message iteration when its counters equal the top-level
counters. It also accepts one exact `thinking_tokens` value when it is not more
than `output_tokens`. These fields are breakdowns. The scanner does not add them
to the top-level counters. Non-null `fallback_credit`, mismatched iterations,
and other output-token detail shapes make a record partial and unpriced.

The Claude scanner ignores only reviewed synthetic notices. These include
plain notices, failed responses without a tool call, and HTTP errors. The
message must contain one text block. All token, cache, and tool counters must
be present and zero. If present, `fallback_credit` must be null. For an HTTP
429 notice with two copies of the rate limit data, all six fields must agree.
The scanner discards this metadata. It does not update the quota from a
transcript. Unknown fields or inconsistent counters prevent the scanner from
ignoring a notice.

The scanner reads approved wrapper, model, token, modifier, and paid-tool
metadata only. It resolves `supersedes` before it groups files by the salted
provider message key. It then adds input, cache-creation input, cache-read
input, and output once. Invalid or missing counters keep only a proved partial
lower bound. The scanner excludes the quota probe transcript during a probe
and after a cleanup failure.

The Claude scanner parses records before it starts a write transaction. It
writes up to 64 records per transaction and saves the file offset only after
all batches for that pass succeed. A retry uses the same frame keys. Each
refresh uses the same set of validated messages for daily totals and the
most used model today. The scan connection requests an 8 MiB SQLite page
cache. It reads messages in message key order and calculates each distinct
pricing rule fingerprint once per day. Each message keeps its own cost.
In the same transaction, it compares up to 32,768 work keys with stored
contributions. It skips a write only when provider, day, key and token count
match. Missing or changed rows and rows outside this limit use the existing
contribution rules.

`bun run debug:claude-usage` runs the same scanner with an isolated private index. It reports scan state, Today, 7-day, and 30-day totals, model-day token categories, price coverage, and catalog fingerprints. It does not report transcript paths, provider message or session identifiers, credentials, or content.

Rust holds the Better Auth session from Keychain or the Linux Secret Service, exchanges it for a short-lived memory-only Convex JWT, and uses one official Convex Rust client for typed queries, mutations, and subscriptions. There is no generic endpoint-plus-JSON forwarding command. Authentication or Active Mac rejection stops the applicable queue; ordinary network failure retains it for retry.

## Local-first behavior

The trusted native core remains useful when the network or Convex is unavailable. It caches sanitized provider state and Pending Usage Snapshots locally, labels freshness explicitly, and resumes synchronization when connectivity returns and the same Active Mac generation remains authoritative.

Profile and social features may be unavailable offline, but provider limits and locally observed history must not be blocked by backend readiness.

## Process model

The application runs as a menu-bar-only Tauri process with no Dock icon. The tray interaction controls a compact panel, while onboarding and settings use separate windows. Background refresh, SQLite persistence, backend transport, and update checks run in the native process.

The Tauri viability spike validated the implementation path and identified the remaining physical and release gates documented in `docs/spikes/tauri-menubar-viability.md`.

## Release trust

One unprivileged GitHub Actions job validates an exact stable SemVer tag,
membership in `main`, and successful exact-head CI before a protected job can
request release approval. The `macos-release` environment owns signing,
notarization, provisioning, and updater private material. It creates an arm64
draft Release only. The secretless `public-release` environment is a separate
publication authority.

The release build binds the validated tag version into Tauri, signs and
notarizes the app, creates the Tauri updater archive and signature, and then
independently notarizes and staples the DMG. Sanitized receipts contain public
trust facts and artifact digests only. The executable controls and operator
procedure are in [the release runbook](release.md).
