# Convex Backend

## Responsibility

Convex receives authenticated daily usage snapshots from the Rust native core and owns every public score. It never receives prompts, conversations, provider credentials, cookies, raw logs, or local paths. React has no Convex client, JWT, or session material. The shared Profile recovery dialog may hold the entered Recovery Key only in volatile component state until it sends one narrow native recovery command.

The deployed flow is:

`usageBuckets → userDailyUsage → publicUsages → doomerboard`

`deviceProviderSettings → filtered publicUsages recompute`

`usageBuckets` is the synchronization ledger. It owns Active Mac authority,
revisions, evidence, and correction provenance. `userDailyUsage` is the
canonical private history for one Tokenmaxxer, provider, and UTC day.
`publicUsages` materializes each public scope and window. The
`doomerboard` wraps `@convex-dev/aggregate` only for ordered
pagination. It does not calculate daily usage or rolling scores.

`packages/contracts` contains the generated sanitized Rust-to-React Tauri IPC
contract and the separate Failure Report validator. It is not the usage sync
contract. Convex generates its own TypeScript API and data-model types in
`convex/_generated`. Shared sanitized fixtures check the Failure Report wire
format against both TypeScript validation and Rust serialization.

Rust is the only desktop Convex client. It exchanges its Keychain-held Better Auth session for a short-lived memory-only Convex JWT, then uses the official Convex Rust client through typed native operations. React receives sanitized results and has no Convex client, JWT, session material, or generic backend forwarding command.

## Failure Reports

`diagnosticReporters` binds a separate report credential to the authenticated
Active Mac. `diagnosticReports` stores immutable, bounded failure evidence
under that server-owned identity. Submission uses the Convex HTTP API and
the report credential, so an enrolled installation can report a SQLite open
failure without a product session. This credential cannot read reports or
change product state. Device revocation and generation replacement remove
its authority.

Only failed operations produce reports. Healthy operations send nothing.
Reports expire 14 days after receipt and are deleted in bounded batches by
an hourly cron. Internal support queries can find reports by TouchGrass ID,
device, provider, or failure group. See the
[support guide](failure-diagnostics.md) for commands and evidence limits.

## Snapshot invariant

The display and synchronization use the same selected Daily Usage Aggregate.
When a newer Codex local total replaces an omitted, older account bucket,
both the native queue and backend accept it only if its token count and
observation time are greater. The new value replaces the old value. A later
account report can replace that local fallback through the existing audited
provider-replacement path.

One Usage Bucket represents one Active Mac generation, Coding Provider, and UTC Ranking Day. Rust sends a cumulative Daily Usage Snapshot with a monotonically increasing revision. The server treats an equal, exact payload as idempotent. A lower revision is stale. An equal revision with different data is also stale if its token total is not lower. The client rebases that snapshot to the server revision plus one. A snapshot is a conflict if its observation time moves backward or an equal revision has a lower unproved total. The client keeps that uncommitted request, records a terminal conflict for the exact revision, and stops retrying it. A new local observation can create a later revision. An older observation cannot overwrite a newer one. A higher revision may increase the total; a decrease is accepted only with an explicit provider-replacement or parser-correction reason. The request pairs that reason with the original correction revision. A later cumulative retry can identify the same correction without a second audit or authority for a new decrease. Disappearance of a local record is never valid downward evidence.

Each request contains at most 62 snapshots and commits atomically. A committed or idempotent acknowledgement names the submitted revision. A conflict result also names the submitted revision, but it does not acknowledge a commit. A stale acknowledgement names the same or a newer server revision. A timeout retry or concurrent duplicate is a no-op; one invalid snapshot rolls back the whole request. An accepted snapshot updates its Usage Bucket. The server then rebuilds the User Daily Usage value from every accepted Active Mac generation segment. It recomputes the derived score state in the same mutation. “Corrected” is audit provenance rather than a lasting public state. The client cannot submit a Tokenmaxxer ID, combined total, Token Score, rank, or public projection.

The native synchronization module also keeps one latest-only provider-setting
outbox row for the Active Mac generation. Its authenticated mutation stores a
monotonic enabled-provider revision before later usage delivery. Score
recomputation includes a provider while any connected Mac enables it. The daily
facts stay retained and private to this projection path. A later re-enable
restores their valid 1-day, 7-day, and 30-day contribution without a new scan.
A stale provider-setting acknowledgement advances the local revision floor;
therefore, a late disable or re-enable request cannot restore an older setting.

Each connected Mac has a separate installation credential, session and revision sequence. Adding a Mac preserves the other sessions and their queues. Forgetting a Mac freezes its contribution. Full recovery freezes the contributions of all previous Macs. The server marks the affected transfer day as partial.

For each provider and UTC day, the server groups Macs that can report the same history between recoveries. Matching local counts, observation times and costs establish a shared baseline. Later local changes add only the increases over that baseline. A change to a provider report preserves the last verified local count. The server compares the sum of local segments with the largest full account report. It keeps the larger count. A positive provider segment on the activation day can include `cumulativeTokens`. The server counts only the part of the interval from the baseline to the cumulative count that earlier reports did not cover. It omits the segment price if it cannot attribute the cost to the uncovered tokens. See [ADR 0022](adr/0022-connect-and-forget-macs.md) for the limits of aggregate data.

Native records the server-owned activation time. It captures a sanitized
baseline at installation only when the observation matches that time. Native
ignores earlier totals. The first later observation becomes a partial baseline.
Native subtracts compatible tokens and cost for the transfer day.

If authority installation occurs after a UTC rollover, Native does not relabel
current usage as transfer-day usage. It first sends one tagged transfer-day
carryover for each affected provider, with a maximum of two carryovers. A
carryover is either a zero-token partial record or an unacknowledged non-zero
partial segment that was observed after activation on that UTC day.

The backend accepts this historical exception only from the Active Mac
generation after the first generation. Its Ranking Day must equal the
server-owned device activation day and precede the current day. Its coverage
must be partial, and its observation time must be at or after activation and
remain within that day. A non-zero segment uses the normal token, cost,
correction, and revision rules. The zero-token marker must use the exact
activation time when Native creates it during delayed installation. A first
post-activation partial baseline can also leave a later zero-token carryover.
Both zero-token forms must use revision one and no cost or correction. The same
mutation records the carryover, rebuilds `userDailyUsage` for the transfer day
with unavailable API-Equivalent Cost, and recomputes the rolling scores.
A stale zero-token carryover is complete because the server has a newer
historical revision. Native removes it. A stale non-zero carryover rebases and
keeps its carryover tag.

Each connected Mac can retry pending uploads for UTC days after its activation
day. The observation time must be in the same UTC day as the usage. The 60-day
retention limit applies. A Mac sends transfer-day data first, then pending
days in date order and then current usage.

The first Active Mac can submit one atomic sparse Profile backfill for its server-owned
creation Ranking Day and the preceding 29 UTC days. This backfill has at most
60 provider-day rows. The request includes the server-owned creation Ranking
Day as a completion marker, including when no row is derivable. The marker and
all rows commit atomically. An exact retry is idempotent. After completion, a
later historical request can update an existing generation-one bucket at a
higher revision or add a recovered day inside the original 30-day window.
The retained 60-day limit still applies. An absent day is not proof of zero
usage or a permanent exclusion. Only the first Mac can backfill a Profile.
A backfill observation can occur after its Ranking Day. It cannot precede that
day or exceed the clock-skew limit.

## Usage-contract verification

Automated fixtures must cover Quota Lane freshness and reset transitions; provider/day source precedence; Codex and Claude token-category counting without overlap; complete, partial, stale, unavailable, and missing-not-zero behavior; revision idempotency and authorized downward corrections; effective-dated pricing and catalog-triggered cost recomputation; unknown-price omission; and the sanitized synchronization payload. Native-boundary gates additionally cover generated-contract drift and unknown-version rejection; sentinel secret, path, identifier, and raw-content exclusion from IPC and sync payloads; SQLite migration and atomic-outbox crash recovery; refresh timing with a fake clock; Active Mac revocation; and release CSP/capability restrictions. These fixtures define the acceptance contract but do not replace final release QA.

## Score materialization

Every accepted change writes `userDailyUsage` and recomputes the affected Tokenmaxxer's Codex, Claude, and Combined Token Scores for 1, 7, and 30 UTC days. Recompute reads at most 30 rows for each enabled provider through the Tokenmaxxer, provider, and Ranking Day index. It does not scan older history. The same mutation updates `publicUsages` and `doomerboard`. Each daily fact and score keeps the complete API-equivalent cost object: micros, quality, coverage, and pricing basis. Combined scores use the same conservative reduction as the native usage summary. They sum valid estimates, keep all pricing bases, use the weakest quality, and report token-weighted modeled coverage. An unpriced provider does not hide another provider's valid estimate.

The `@convex-dev/aggregate` component has one installation named `doomerboard`.
The local `doomerboard` symbol partitions score document IDs by keys
such as:

- `tokens-v1:codex:30d`
- `tokens-v1:claude:7d`
- `tokens-v1:combined:1d`

Doomerboards use the composite Aggregate key `[-TokenScore, TouchGrass ID]`.
Ascending Aggregate pagination therefore returns the highest score first and
uses TouchGrass ID as the deterministic tie break. The current Global query is
limited to the validated Codex, Claude, or Combined scope and the 1-, 7-, or
30-day window. It requires the live Profile and returns at most 100 public
rows. It accepts no client identity. The native caller sends its validated UTC
Ranking Day, scope, and window. The Ranking Day keeps the cached query stable
within a day and changes its argument at rollover.

`publicUsages` and `doomerboard` have one write path: every insert,
replacement, or deletion changes both within the same mutation. Global reads
use the canonical composite key to select positive scores. The current Global
query scans at most 640 keys. It reads score documents in rank order, in
batches, until it has enough rows for the requested Ranking Day or runs out of
keys. Each stale row counts toward the scan limit. Production dashboard edits
to either side are prohibited.

My Tokenmaxxers contains at most 100 saved Tokenmaxxers. The add mutation
rejects a new unique entry at that limit but keeps an existing entry
idempotent. Its query reads at most 101 indexed edges, fails closed if legacy
data exceeds the limit, performs at most 100 indexed score lookups, and sorts
only that bounded set in memory. An existing overflow can still be reduced by
the exact indexed remove mutation. It never scans the global score table. The
current-day response also reports the exact saved Tokenmaxxer count. The native
client accepts the board only when every saved entry has a current score, so an
empty saved list stays distinct from a partial or unavailable score set.

## Maintenance

A built-in daily cron starts at 00:05 UTC. It stores one generation, cursor, and
completion record in `scoreRecomputeDrains`. Each page recomputes up to five
Tokenmaxxers in creation order and commits its cursor with the score writes.
Synchronization cannot move a Profile across the cursor. A ten-minute
watchdog logs a count-only error and reschedules the persisted cursor after 15
minutes without progress. Stale or duplicate page jobs fail closed against the
stored generation and cursor. The drain continues until every Tokenmaxxer has
been processed, so expired Ranking Days leave all windows. It has no
correctness cutoff or fixed-record ceiling. Its launch-load fixture must remain
within the approved backend performance budget.

When a deployment changes the pagination index, deploy between daily runs.
Check that `scoreRecomputeDrains` is empty or has status `complete` and a null
cursor. Leave enough time before the next 00:05 UTC run. The old index cursor
cannot resume a run on the new index. After the next run, verify that the
generation advanced, the status is `complete`, and the cursor is null.

The migrations component owns the bounded Device completion repair.
`backfillDeviceUsageCompletion` adds an explicit `null` pending state to older
Device documents before `usageBackfillCompletedAt` becomes a required schema
field. Missing and `null` use the same fail-closed behavior during this bounded
migration.

This feature requires the credential-based Active Mac and current usage schemas
directly. It has no compatibility migration for an earlier feature shape.
Reset a local development deployment if it contains that older shape. The
bounded Device completion-field migration applies only to current Active Mac
documents. This branch does not change a cloud deployment.

## Authentication boundary

Protected Convex functions derive the Profile from the live Better Auth user and session. A sync request must also match the installation credential and generation for that session. The newest connected Mac uses the session fields on the Profile. Other connected Macs use their device records. The server retains the last issued generation when it forgets the newest Mac.

The native client uses the installation credential to renew its session, list connected Macs, replace the Recovery Key or forget another Mac. The server checks authorization again when it commits a change. Forgetting a Mac and changing the key are one transaction. Recovery uses the signed preparation and retry protocol. Full recovery revokes all previous installations. When the owner adds a Mac, the server saves the new credential and replaces the key in one transaction. Other sessions stay active.

The server stores an indexed digest for the current high-entropy key. It uses a unique match to find a missing TouchGrass ID and verifies the key with Better Auth before returning the ID. An existing installation can register its verified key when the owner opens Profile Settings online. An ambiguous match requires the ID.

## Abuse policy

Rate limits and query caps live in one typed policy table whose boundary tests are generated from the same values. A policy change invalidates Backend Readiness Evidence.

- Synchronization accepts at most 62 snapshots per request. Its token bucket has capacity 180 and refills 60 snapshots per minute, keyed by Tokenmaxxer, Active Mac generation, and installation.
- Failed generated-credential or recovery attempts are limited to five per 15 minutes independently by IP and TouchGrass ID, with non-enumerating responses.
- A Profile can connect or recover a Mac three times per hour. The server checks at most 64 connected Macs when it revokes all sessions in a transaction.

An automated hostile-input suite rejects oversized payloads, invalid or future Ranking Days, unsafe numbers, unauthorized decreases, malformed installation credentials, and any raw identifier or path. Rejection never partially writes or reveals whether a Tokenmaxxer exists.

## Production readiness contract

Backend readiness is binary and automated. Local or development results do not qualify. Every mandatory check must pass; failed, skipped, or stale evidence blocks launch. Auth, privacy, authorization, data-integrity, migration, and canary failures cannot be waived.

The automated evidence set contains:

- generated-credential tests for one-time signup-proof expiry and replay rejection, Recovery Key hashing, session and JWT claims, immediate revocation, and secret exclusion from Convex data, logs, React persistence, previews, and artifacts;
- authorization tests for absent, expired, revoked, and mismatched sessions; wrong installations; stale Active Mac generations; and transfer/sync races;
- atomic synchronization tests for retries, duplicate and concurrent delivery, valid corrections, rollback, same-day transfer segmentation, and abandoned old-generation work;
- fake-clock UTC rollover tests across month, year, leap-day, and daylight-saving boundaries, plus a complete paginated-drain test;
- an independent reference oracle that applies randomized synchronization, correction, transfer, and rollover sequences and compares User Daily Usage, Public Usage projections, and Doomerboard index ranks;
- bounded-query and rate-limit boundary tests, hostile-input tests, and an interrupted migration rehearsal;
- a disposable authenticated canary against the exact production deployment before public visibility. It proves generated credentials, session/JWT exchange, Active Mac claim, synchronization and identical retry, public and private reads, transfer, old-Mac rejection, new-Mac synchronization, and complete internal cleanup without logging secrets; and
- a production health check for the exact deployment, presence-only required environment variables, installed schema and components, the canary's sanitized correlation window, zero unhandled backend errors, and the Public Usage/Doomerboard index invariant.

The resulting Backend Readiness Evidence is one machine-readable CI artifact containing the exact Git commit, dependency-lock hash, schema and Board Key versions, policy version, deployment identity, suite results, migration rehearsal, production-canary result, and production-health result. Relevant code, configuration, schema, dependency, or policy changes make it stale. Before real traffic exists, production evidence is explicitly labeled `canary-only`; post-launch monitoring is a separate operational gate.

## Validation

This document defines the target contract; it does not claim launch readiness. The issue 26 and issue 27 implementations have a typed current-day mutation, a bounded first-Profile backfill, live Better Auth authorization, Active Mac generation checks, correction provenance, and a native latest-revision outbox. Local tests do not prove a production deployment, authenticated canary, production Active Mac transfer or backfill, rollover completion, or release approval. Those items and regenerated Backend Readiness Evidence remain separate gates.
