# Share usage across Macs and provider accounts

[Issue 117](https://github.com/FabienGreard/TouchGrassBar/issues/117) supersedes
the single Active Mac rule in [ADR 0006](0006-allow-one-active-sync-device.md).
It extends the privacy boundary in [ADR 0001](0001-keep-sensitive-provider-data-on-device.md)
and the usage rules in ADRs 0009, 0016 and 0018.

## Add a Mac without recovery

An Active Mac creates a random 24-character pairing code. Convex stores the
digest, its issuer and a five-minute expiry. The new Mac supplies the code and
TouchGrass ID. One transaction checks the issuer, consumes the code and registers
the installation credential. The new Mac gets its own session. A new code cancels the previous
code. The dialog keeps the code in memory. An explicit copy can leave it on
the system clipboard.

The original Mac keeps its session, Recovery Key and pending uploads. The
server assigns each Mac a separate generation. A Profile can have up to 32
additional Macs so recovery can revoke all sessions in a single transaction.
Each Mac can renew its session with its own installation credential. Pending
uploads stay with that generation. Only the original Mac can send a Profile
backfill. Other Macs start with the UTC day when they connected.

## Forget a Mac or recover the Profile

Settings shows the Mac number, connection time and last upload. The server
needs no computer name or hardware identifier. Any trusted Mac can forget
another Mac. One transaction stops its access and replaces the Recovery Key.
This prevents a forgotten Mac from using its copy of the old key. Synced
usage stays in the Profile. Pending uploads from the forgotten Mac cannot
reach the server. The affected day can have partial coverage.

A trusted Mac can replace a lost key. A verified key can identify a Profile
when the owner has forgotten the TouchGrass ID. An older installation can
register its key after verification in Profile Settings. Recovery rotates
the key and revokes all previous Macs. Pairing codes stop working after
recovery or a key change. Public Profile details cannot prove ownership.

A paired Mac sends private Usage Contributions from its activation day.
On a recovered Mac, only the change from the baseline can contribute on
the day of recovery. The recovered Mac starts sending individual Usage
Contributions on the next UTC day. The initial Mac uses generation one.
Later generations use the saved history permission to distinguish pairing
from recovery after a restart. The server checks its own pairing record
before it accepts contributions for that first day.

A new Mac cannot make a disabled provider visible until it sends its own
settings. Thereafter a provider contributes to public scores if any Active
Mac enables it.

## Keep accounts separate on each Mac

The original provider folder stays connected by default. Settings can connect
an existing folder or start an explicit sign-in. For a new sign-in, Rust creates
a private directory and sets `CLAUDE_CONFIG_DIR` or `CODEX_HOME` for the child
process only. The installed coding tool owns browser sign-in and credential
storage. TouchGrassBar checks the tool's exit status for login and verification.
It discards the output. Cancellation, timeout or failure discards the new
directory. A background refresh cannot start sign-in. Disconnecting keeps the
folder, sign-in and recorded history. A late probe cannot replace a result from
a later connection.

Only Settings can rename an account. Only an explicit copy action puts the
launch command and local folder path on the clipboard. The panel uses the
selected connected account for each provider. If there is no selection,
it uses the first connected account. The cached snapshot includes the local
names and slots for up to seven dots and the slots for the previous and next
accounts. Switching accounts updates the selected quota and menu bar meter
together. It leaves the provider sign-in and usage totals unchanged.

## Count shared work once

Two daily totals cannot show how much work they share. Each Mac also sends
private Usage Contributions. Rust hashes a stable work identifier or an account
identifier and scopes the digest to the Profile, provider and UTC day. The
request includes the digest, token count and source type. It can mark a
superseded Claude message. Paths, credentials, provider identifiers, raw events
and message content stay on the Mac. Public scores contain no contribution keys.

Some older Codex records have no session or turn identifier. Use the UTC
timestamp and cumulative token categories to identify matching records.
Count matching copies once and show partial coverage. Two distinct records
with identical times and counters can remain unresolved.

For each key, keep the highest proved count. Ignore repeats and smaller copies.
An explicit Claude replacement retires the old key, including on a later
replay. Sum distinct work separately from distinct account totals. Take the
largest of these two sums and the accepted snapshot total. Only consecutive
recovery segments can add to each other. Independent Macs can see the same
history. A snapshot from an older app still protects the recorded total.

When both Macs see 100 tokens and another account adds 40, the score is 140.
Distinct records of 30 and 20 more tokens increase it to 190 in either order.
If an account total can include local work, adding the two could count the
work twice. Keep the known lower bound and mark incomplete coverage when the
overlap is unresolved. The total can be low until more evidence arrives.
Keep the stored daily cost empty if no snapshot covers the merged total.
The leaderboard can still show a modeled estimate from the priced part of
the day. Add Claude prices only when all message batches are complete and
their counts sum to the distinct local work total. Otherwise use one priced
snapshot and report its share of the total. Never add overlapping account
reports or charge for the remaining tokens.

Send up to 256 keys for one provider and day per request. Acknowledge only
the values that the server accepted. A changed value stays pending. Pending
uploads can outlive the 60-day display window. Adding an account or a Mac
does not change another installation's queue.

## Show usage by computer

[Issue 140](https://github.com/FabienGreard/TouchGrassBar/issues/140) adds the
Profile total and one row for each connected computer to the panel. The server
already stores a daily snapshot for each computer. The app uploads nothing new.
Only a connected computer of the same Profile can read the rows. Public scores
stay at the provider and Profile level.

Each row is the uploaded snapshot total of one computer. The Profile total
counts shared work once, so the rows can add up to more than the total. They can
add up to less when a computer is forgotten. They can also add up to less for
the day when a computer was connected, because its snapshot starts at that time
and its Usage Contributions cover the full day. The panel shows this difference
as other usage. It does not change a row to make the sum match. If the rows
exceed the Profile total, the panel shows the counts and a note about shared
work. It omits the bar and percentages because the rows overlap.

Hourly detail, model names and accounts stay on each computer.
