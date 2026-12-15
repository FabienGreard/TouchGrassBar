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

The original Mac keeps its session, Recovery Key and pending uploads. The new
Mac starts its own generation one. A Profile can have up to 32 additional Macs
so recovery can revoke all sessions in a single transaction. An Active Mac can
remove another Mac. Removal stops its access and preserves accepted usage.
A saved Recovery Key still works after removal of the Mac that stored it.
Recovery rotates the key and revokes all previous Macs. Only the snapshot
after subtraction of the baseline can contribute on the day of recovery.
The recovered Mac starts sending keyed work on the next UTC day.

A new Mac cannot make a disabled provider visible until it sends its own
settings. Thereafter a provider contributes to public scores if any Active
Mac enables it.

## Keep accounts separate on each Mac

The original provider folder stays connected by default. Each additional
account uses a separate, signed-in provider folder. Rust sets the folder for
the child process only. It never requests a login or logout. A disconnected
account keeps its local history. A late probe cannot replace a result from a
later connection. Settings shows the quota for each account. The panel uses
the first connected account for each provider.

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
Withhold the cost if no snapshot covers the merged total.

Send up to 256 keys for one provider and day per request. Acknowledge only
the values that the server accepted. A changed value stays pending. Pending
uploads can outlive the 60-day display window. Adding an account or a Mac
does not change another installation's queue.
