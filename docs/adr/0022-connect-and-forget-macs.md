---
status: accepted
---

# Connect and forget Macs

This decision supersedes [ADR 0006](0006-allow-one-active-sync-device.md).
It extends the recovery dialog in [ADR 0019](0019-use-the-shared-react-profile-recovery-dialog.md)
and the delivery rules in [ADR 0018](0018-separate-pending-usage-synchronization-from-profile-provisioning.md).

## Access

A Profile can have several trusted Macs. The owner selects **Add this Mac**
for normal setup or **Recover Profile** to end all previous sessions. The
server binds this choice to the recovery attempt. Each installation uses
its own credential and session. A trusted Mac can replace a lost key or
select **Forget Mac** to revoke another installation. Each operation replaces
the Recovery Key. The installation credential lets the other trusted Macs
renew their sessions without a copy of the replacement key.

The server can find a Profile from a verified Recovery Key. Public Profile
details cannot prove ownership. Settings shows the Mac number and connection
time. The server needs no computer name, hardware identifier or provider
account identifier.

## Usage

Keep each Mac's queue bound to its generation. A revoked generation cannot
upload again. Preserve its synchronized contributions and record a partial
day when pending uploads can be missing. See the [backend rules](../backend.md#snapshot-invariant)
for cumulative account reports and activation intervals.

The native indexes identify duplicate Claude messages and Codex sessions
on the same Mac. The server receives daily aggregates. If local summaries
have the same count, observation time and cost, it counts them once. It
keeps that shared count when each Mac sends more work. Other local totals
add together. Overlapping account reports count once.

Daily summaries can coincide by chance. They cannot identify each copied
record in different summaries or prove that two account totals cover
separate work. The app keeps provider identities and activity records on
each Mac.
