---
status: superseded by ADR-0022
---

# Synchronization authority

[ADR 0022](0022-connect-and-forget-macs.md) replaces the original restriction on concurrent synchronization. Each trusted Mac can synchronize the same Profile.

Routine usage and Provider Enablement synchronization update the Profile's
`lastSyncedAt`. They do not rewrite the device authority document to record
the same contact. `lastSeenAt` records device provisioning contact; it is not a
usage freshness or online-status signal. First-backfill completion and Active
Mac transfer still update device authority when their rules require it. This
keeps diagnostic authority reads independent of routine device heartbeat
writes without a new table or data migration.
