---
status: superseded by ADR-0022
---

# Synchronization authority

[ADR 0022](0022-share-usage-across-macs.md) replaces the original restriction on concurrent synchronization. Each trusted Mac can synchronize the same Profile.

See [the backend guide](../backend.md) for the current upload time rules.
The server records each computer's latest upload in `deviceUsageSync`.
Routine usage and provider settings leave the Profile and device authority
unchanged. First-backfill completion and Active Mac transfer can still update
device authority. The provisioning time does not indicate current usage.
