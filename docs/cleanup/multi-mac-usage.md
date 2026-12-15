# Verify the upgrade for multiple Macs and provider accounts

- **Status:** rehearsed
- **Owner issue:** [#117](https://github.com/FabienGreard/TouchGrassBar/issues/117)
- **Implementation:** [commit b343fcf9](https://github.com/FabienGreard/TouchGrassBar/commit/b343fcf99ab14c3f16e6201703df736b9605fa50) and [review fixes 96308b0b](https://github.com/FabienGreard/TouchGrassBar/commit/96308b0b05a268bc81436884c2bb44a5a530c5e0) (local candidates)
- **Lifecycle version 7** uses [commit 0f7a0e6a](https://github.com/FabienGreard/TouchGrassBar/commit/0f7a0e6aa8e706dbf5d580b395c203e79b42ed28) (local candidate).

## Scope

Only local Convex and disposable SQLite fixtures are in scope for this
rehearsal. No cloud deployment or app release has authorization here.

SQLite format 10 adds the default provider accounts in lifecycle version 6.
Codex index 12 and Claude index 8 store private Usage Contributions. The
parser versions are 27 and 17 respectively. Convex adds device links, `recoveryKeys`,
`deviceUsageSync`, `usageContributions`, optional pairing and usage fields,
and a daily bucket index that separates paired Macs from recovery segments. Existing Profiles
and snapshots need no server backfill.

Lifecycle version 7 adds local account names, the managed profile flag and
the menu bar selection. The upgrade keeps each folder, quota and connection
state. The first connected account supplies the quota until the user selects
another account. These fields stay on the Mac.

## Execution plan

1. For an authorized release, install the matching backend first. Verify
   that an earlier client can still send an existing pending snapshot.
2. Upgrade a Mac with recorded usage and a pending upload. Reopen it twice.
   Check the Profile, default accounts and queue before the next refresh.
3. Pair a second Mac. Let both scans finish. Retry interrupted uploads with
   the same installation credentials. Compare daily and rolling scores.
4. Remove one Mac. Verify that only the remaining Mac can sync and that
   the Profile retains all accepted usage. Record counts and outcomes only.
5. Upgrade a Mac from 0.3.1 with several connected accounts. Check that the
   same account supplies the menu bar quota. Rename an account and select
   it. Restart the app and check that both choices persist.

## Verification

On 2026-12-15, all 63 database fixtures passed local validation. The native
upgrade and reopen suite passed for the tagged 0.2.0 database and the
0.2.1 candidate. A waiting upload from version 0.1.3 survived
the upgrade and 65 offline days. Simulated paired Macs produced 140 tokens
per provider for shared and distinct usage. In both reconnect orders the
total increased to 190 once. The 1-, 7- and 30-day scores matched. All 66
backend sync tests passed. Release verification on two Macs remains open.

The [#64 integration](https://github.com/FabienGreard/TouchGrassBar/commit/4192f44a)
uses distinct generations, stores the connected device references on the
Profile and changes the Recovery Key when the owner forgets a Mac. The
integrated checkout passed all 63 fixture checks and all 66 backend sync
tests. Native tests verified the difference between pairing and recovery
after restart and after upgrade from the 0.2.0 database.

The 0.3.0 candidate replaced the unpublished 0.2.1 fixture. All 62 published
fixtures and the new candidate passed the upgrade and reopen test. The bytes
of the published fixtures did not change.

On 2026-12-15, the lifecycle version 7 upgrade and reopen test passed for
all 63 published fixtures through 0.3.1 and the 0.3.2 candidate. Local tests
verified account names, menu bar selection, reconnection and rejection of
redirected managed folders. Step 5 still needs verification on a Mac with
existing accounts after an authorized release.

## Recovery

Stop the rollout if a check fails. Preserve the SQLite database, its backup,
the Keychain and pending uploads. Resume with a corrected forward version.
Do not reset a Profile, run recovery to pair a Mac or clear provider data.

## Cleanup targets

The schema, upgrade steps, optional snapshot fields and regression tests
remain in use. Remove only `docs/cleanup/multi-mac-usage.md` after verification.

## Exit condition

The owner issue links to release evidence that all five steps passed for the
approved backend and desktop version with no lost or duplicate tokens.
