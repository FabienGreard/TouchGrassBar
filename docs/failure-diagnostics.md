# Failure Diagnostics

Use this support interface to inspect received failures without access to a
Tokenmaxxer's Mac. Collection and upload run automatically during normal app
work. The person does not need to copy a report, start a session, or approve
a diagnostic request. Support reads reports already received by the backend.
The module implements
[ADR-0021](adr/0021-send-bounded-failure-diagnostics.md). The Linux app sends no
reports. See [ADR-0023](adr/0023-run-on-linux-with-secret-service-custody.md).

## Read reports

Start with the TouchGrass ID shown in the app. From the repository root:

```sh
bun run --cwd packages/backend convex run diagnostics:forTouchGrassId \
  '{"touchGrassId":"TG-AAAAAA","paginationOpts":{"numItems":20,"cursor":null}}' \
  --typecheck disable --codegen disable
```

This command reads the deployment selected by the root `.env.local`. Normal
development uses the isolated local deployment. For an authorized production
investigation, add `--deployment <authorized-deployment>` explicitly. Do not
change `.env.local` to select production.

The response contains a `page`, `isDone`, and `continueCursor`. To read the
next page, pass `continueCursor` as `paginationOpts.cursor`. Other internal
queries support device, provider, and failure-group lookup:

- `diagnostics:forDevice` takes `deviceId` and `paginationOpts`.
- `diagnostics:forProvider` takes `provider` and `paginationOpts`; `null`
  selects application-wide reports.
- `diagnostics:forGroup` takes `groupKey` and `paginationOpts`.

These queries require deployment administrator access. They are unavailable
through public client queries and Doomerboards. Do not copy report data into
public issues. Use a minimal description and synthetic reproduction data.

## Capture triggers

| Area            | Report trigger                                                                                   | States that stay quiet                                                                      |
| --------------- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------- |
| Database        | Open, migration, invariant, or a supported runtime storage operation fails.                      | Successful open or migration.                                                               |
| Parser          | A source read fails, or a complete usage record has an invalid or unsupported shape.             | No source, initial indexing, an unfinished trailing record, or an unreviewed version alone. |
| Pricing         | A calculation fails, or an existing cost is removed because its catalog is not approved.         | No usage or low coverage alone.                                                             |
| Provider access | A quota/account request fails, a refresh times out or panics, or a provider response is invalid. | Provider absent, provider disabled, or normal cancellation.                                 |
| Sync            | Delivery fails, a response is invalid, or an exact usage revision conflicts.                     | No pending work, normal Active Mac transfer, or a successful session refresh.               |
| Doomerboard     | A native read ends with an operational failure or exceeds its deadline.                          | Normal cancellation, a paused feature, an invalid selection, or a Profile change.           |

A later success does not send a recovery report. The worker retries only
queued failures. A report credential must have been registered during an
earlier healthy Profile session to report a database failure remotely.

## Automatic log content

Each event contains an app version, architecture, occurrence timestamps,
repeat count, provider when applicable, fixed error code, and typed context.
These are structured operational logs. Raw console output and provider log
files can contain private source data, so they stay on the Mac.

A `provider_access_failed` event with `operation: refresh_provider` records:

- `deadline_exceeded`: the provider refresh exceeded its time limit;
- `adapter_panicked`: the provider adapter panicked; its panic text stays local;
- `invalid_response`: the response named a different provider.

Database, provider-request, and sync events retain their existing stage,
reason, HTTP status, and revision fields when known. Scan and pricing events
now include the bounded local index evidence described below. This permits
remote diagnosis from received events without a command channel to the Mac.

## Interpret a report

For a Codex or Claude parser or pricing failure, updated clients can include
`context.scan`. It contains the completed scan attempt's status, the running
parser version, the last committed aggregate parser version, the pricing
catalog, file counts by state, and at most 30 days of stored token and cost
evidence. A missing scan field means unknown, including for older reports.

`scan_incomplete` is a failed scan that cannot finish. It can report a retained
file error even when no record is parsed again. For Claude, `files.error > 0`
keeps the scan unavailable. Releases through v0.0.53 also block replacement
costs in this state. Updated clients can accept a larger valid priced subset
while keeping usage partial and retaining the known token total. Codex can retain partial
pricing evidence. Its optional `files.deferred` and `files.excluded` counts
show deferred processing and excluded usage. These counts can overlap other
states. `files.indexing` shows unfinished files. `files.olderParser` includes retained files from earlier
parsers; missing files can remain in this count. File counts cover the whole
index, not one usage day. For Claude, a lower aggregate parser version means
that the current parser has not completed its aggregate update. Codex does not store
that marker or a daily scan revision; those fields are null. These fields
explain the captured attempt; they do not prove the present device state.

Claude parser 16 can retain `error` on an unfinished file when the rejected
prefix precedes a byte or time boundary. That file can contribute to both the
error and indexing counts. A settled, unchanged error file needs no new read;
its retained error can still produce `scan_incomplete` with zero files seen and
zero new record rejections. Those reports describe the stored blocker, not a
new rejected source record. The normal parser-16 replay rechecks older
checkpoints that could have lost the rejected-prefix state.
It also resumes bounded discard of oversized lines through the next newline;
their fragments cannot count as new usage records.

Read `report.failure.area`, `code`, and the typed `context` first. Check
`report.firstOccurredAt`, `lastOccurredAt`, and `contextCapturedAt` before
the server `receivedAt`. The timestamps are UTC epoch milliseconds. A report
received now can describe a failure from an earlier day.

`report.app.version` is the app version at failure time. A parser or catalog
version in the context describes the relevant operation or evidence. A null
version is unknown. Do not infer it from the latest release or receipt time.

For Claude parser reports from the updated client, `context.rankingDay` is
the affected UTC usage day, when its timestamp can be read. `recordsAffected`
counts records with that reason on that day during the captured scan;
`recordsExcluded` counts those records whose tokens were excluded. An error
can have zero excluded records when known counters still contribute partially.
`filesSeen`, `recordsAccepted`, `recordsRejected`, and `sourceVersions` describe
the whole scan. Do not attribute those scan totals to one error or day. Do not
add record counts across reports as if they were unique records: rescans can
read the same record again. Repeated occurrences retain the latest captured
context; `occurrenceCount` is separate from these record counts.

The new fields are optional protocol extensions. Older clients and retained
reports remain valid without them. A missing date is unknown, not today's date.
Malformed timestamps cannot be assigned to a usage day. The backend must accept
these fields before an updated desktop client uploads them.

For missing API-Equivalent Cost:

1. Check parser reports for a rejected usage shape or read failure.
2. Check pricing reports for the defined calculation reason and catalog.
3. A `pricing_catalog_not_approved` report shows a local cost that was
   deliberately removed from outgoing usage because its basis was rejected.
4. If a Ranking Day and revision are present, compare that exact evidence
   with the device's `usageBuckets` record. A newer server revision is not
   proof that the older report was incorrect.

For a database failure, inspect the known module versions, stage, and backup
state. `present` does not mean a backup passed validation. Unknown observed
versions mean that the check could not establish a value. Reports never
contain a database dump and cannot authorize a repair.

`occurrenceCount` counts combined failure occurrences before the report was
frozen. An upload retry does not increase it. Similar failures can have
multiple immutable reports. Use `groupKey` to compare them.

## Evidence limits

Updated clients can include fixed `stage` and `durationBand` fields on Claude
`read_quota` failures. The stages distinguish session creation, cleanup,
directory preparation, process start, safe prompt input, `/usage` input,
waiting for output, the output limit, and closed output. A timeout with no
usable quota has reason `deadline_exceeded`. A valid partial quota stays quiet.
The duration is a monotonic elapsed-time band. No terminal text, command output,
process identifier, or local path is uploaded. Missing fields remain unknown.

Database operation failures can include optional `sqliteCategory`. The category
comes from the original SQLite error, before it is reduced to an unavailable
result. Fixed categories distinguish busy, locked, constraint, corrupt, I/O,
full, read-only, open, interrupted, and other errors. A diagnostic reread cannot
reconstruct a missing original category. No SQL or error message is uploaded.

A `doomerboard_read_failed` report records the selected audience, provider
scope, window, failed stage, fixed reason, and elapsed-time band. It records one
failed native read. It does not measure all successful reads or prove that the
interface displayed an error. Capture retains the authority epoch from the
start of the read.

Updated local queues combine exact unchanged `scan_incomplete` and database
failures for up to 30 minutes after a report. Counts and first/last occurrence
times remain available. A changed typed state can form a report without this
delay. Pending reports for different states remain separate. A report frozen
for upload never changes, including during a retry. The queue can still expire
or remove pending reports under its age and size limits.

Provider-access groups now include the operation and, when present, the quota
stage. Database groups include a known SQLite category. Doomerboard groups
include the stage and selection. Stored server group keys remain unchanged.
Compare fixed report fields when an investigation crosses older group keys;
the backend does not backfill immutable reports.

Optional `collectionLoss` fields give lower bounds for capture handoff drops,
queue eviction, queue expiry, a switch to memory after a storage failure, and
rejected submissions. These counts describe the collection pipeline, not the
cause of the report to which they are attached. Each count stops at 10,000;
that value means at least 10,000. Handoff drops count lost capture occurrences,
while eviction and expiry count lost queued reports. Do not add these values
to `occurrenceCount` as if they were unique failures.

Loss counters are attached only to a later failure report before its first
upload. They survive ordinary retry and queue restart when storage is usable.
They are discarded at a Profile or Active Mac generation change. They never
cause a report, health ping, or recursive delivery-failure report. Missing
counters are unknown. A process exit, inaccessible storage, or no later failure
can prevent their delivery.

A successful operation sends nothing. No reports can mean no captured
failure, a Linux computer, an older app, first registration not complete, inaccessible
Keychain, offline delivery, expired reports, or revoked report authority.
The bounded memory handoff can also discard reports when full or if the app
exits before the worker saves them. The disk queue removes old entries when
its size limit is reached. This is a support signal, not an exhaustive log.
Silence does not prove current health or recovery.

Normal usage data can separately prove that one provider/day value is now
present. There is no automatic recovery report and no remote command that
reads arbitrary files, logs, or SQL.

The local queue expires reports after seven days and has a 2 MiB storage
budget, including atomic replacement. The worker saves the first report in an
empty queue immediately and groups later captures before writing them to disk.
If the process stops before the next write, some recent captures can be lost.
The worker still saves a report before its first upload. Server records expire
14 days after receipt. An hourly internal cleanup deletes expired records in
bounded batches. Diagnostics are independent of normal usage synchronization.

## Release order

Deploy the validators for the new Doomerboard area and the optional quota
stage, duration, SQLite category, and collection loss fields before shipping
clients that send them. The fields are permanent protocol extensions. Old
reports and legacy local queues remain valid; no data backfill is required.

Deploy the backend validator that accepts the optional `scan` field and
`scan_incomplete` reason, and the new `refresh_provider` operation and
refresh failure reasons before publishing this desktop version. Existing
reports remain valid. Verify an updated client's failed scan arrives with
file counts and daily pricing evidence. A successful backend deployment
alone does not prove that the desktop report was delivered.

## Verification

Shared sanitized fixtures in
`packages/contracts/fixtures/diagnostic-reports-v1.json` must pass both the
TypeScript validator and native serialization checks. Native tests cover
queue persistence, immutable retries, size and age limits, and failure-only
capture. Backend tests cover credential authority, device revocation,
duplicate submissions, rate limits, private lookup, and retention.

A real local HTTP canary must also prove authenticated registration,
submission without a product session, an identical retry, and rejection of
an invalid diagnostic credential. Production verification is a separate
deployment step and requires authorization for that target.

The October 9, 2026 local HTTP rehearsal passed authenticated registration,
three submissions without a product session, three identical retries, and
rejection of an invalid diagnostic credential. The submissions covered the
new Doomerboard, Claude quota stage, SQLite category, and collection loss
fields. Cleanup removed three reports, one reporter, one device, one Profile,
and three authentication rows. The temporary cleanup function was removed
after use. This rehearsal does not prove production delivery or client adoption.

## Unknown model evidence

New clients include an optional `model` identifier on `unknown_model` pricing
failures for Codex and Claude. Capture and validation accept at most 96 ASCII
characters from provider model families (`gpt-` followed by a digit, `o` followed
by a digit, `codex-`, or `claude-`). Only lowercase letters, digits, dots,
underscores, and hyphens are accepted. The last character must be alphanumeric.
Values with spaces, paths, or other characters are omitted at capture.
This field contains model metadata, not prompts or provider source text.
Different names have separate failure groups within the existing queue bounds.

Old reports remain valid without this field. Their missing model names cannot
be recovered from uploaded counts. Deploy the optional backend validator before
shipping clients that emit the field. This is a permanent additive field; no
backfill or temporary compatibility path is required.

## Rejected Claude records

New clients separate malformed headers, assistant envelopes, frame identity,
timestamps, message metadata, content shape, input counters, output counters,
cache-read counters, cache-write counters, and remaining usage metadata into
fixed parser reason codes. Missing and invalid values share the relevant code.
No rejected value, free-text parser error, or source content leaves the Mac.
The existing affected/excluded counts and UTC day show the impact of each code.

On first use, the diagnostic replay marker resets only retained failed-file
cursors. The normal bounded scanner rereads those files and emits the more
specific reasons. Valid messages, complete-file cursors, daily totals, and
parser version stay unchanged. The operation commits its marker and cursor
changes together and does not repeat on later refreshes. A missing source file
cannot be recovered by this diagnostic pass.

## Claude message metadata rejection

New clients can attach optional `rejection` evidence to Claude
`parser_record_invalid` reports with reason `invalid_message_metadata`:

- `field`: `aborted`, `message`, `message_id`, `message_type`, `message_role`, or `model`;
- `problem`: `missing`, `null`, `wrong_type`, `unexpected_value`, or `invalid_format`;
- `tokenCounters`: `absent`, `invalid`, `partial`, `zero`, or `nonzero`.

The counter state inspects only input, output, cache-read, and cache-creation
counters. `absent` means no non-null counters were found, `invalid` means the
usage object or a present counter has an invalid type or range, and `partial`
means only some counters are present. `zero` and `nonzero` require all four
unsigned integer counters. No counter values or source fields are uploaded.
These are structural observations, not proof that a record is unique, billable,
or safe to count. A zero record is not by itself proof of an API error.

Capture reports the first failed metadata check. Other fields can also be
invalid. Different field, problem, and counter-state combinations remain
separate within the existing scan, queue, and upload limits. Old reports remain
valid without this field. No usage acceptance rule changes.

The `error_diagnostic_replay_v2` marker enabled one more scan of failed files
when the client added rejection evidence. For changes to that evidence, deploy
the additive backend validator before shipping the app. Check the app version,
rejection evidence, and daily token and cost totals after deployment.

## Claude synthetic notices

The `error_diagnostic_replay_v3` marker makes failed files eligible for one
bounded retry with the updated notice checks. This includes clients that
already ran v2. Complete files keep their checkpoints. The scanner preserves
stored messages and resumes an interrupted retry at its saved offset.
Coverage can improve when the scanner verifies a zero-usage notice. A
different invalid record still causes a failure. No quota values, notice
text, or new diagnostic fields enter the report.
