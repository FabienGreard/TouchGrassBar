---
status: accepted
---

# Keep quota-only providers out of token scores

Kiro is a Coding Provider that reports monthly credits and no token counts. Its
local session files have token fields, but Kiro writes zero to them. The CLI
`/usage` reply gives only the plan credits used, the plan allowance, and the
reset date.

TouchGrassBar shows Kiro as a quota-only provider. Kiro has one credits Quota
Lane, and that lane contributes to Overall Quota Headroom, as
[ADR 0007](0007-keep-provider-limits-provider-native.md) permits for any
provider-native limit. Kiro has no Observed Usage, API-Equivalent Cost, usage
history, Token Score, or Doomerboard scope. Its usage is never synchronized.

TouchGrassBar does not estimate tokens from credits or from text length. An
estimate would be compared with authoritative tokens from other providers, so
it would distort the Doomerboard.

## Implementation

`CodingProvider::tracks_tokens` is the single native rule. Combined totals,
usage history, Daily Usage Aggregates, profile backfill, provider settings
synchronization, and snapshot validation skip a provider that does not track
tokens. Diagnostics reports for such a provider stay local, because the
diagnostics service accepts Codex and Claude only. `providerTracksTokens` in
`@touchgrass/contracts` is the same rule for the UI. The panel keeps the quota
card and removes the provider from the usage chart and the Doomerboard.

`CodingProvider::supports_accounts` rejects account management for Kiro, because
Kiro has one sign-in and no profile directory variable.

## Consequences

A quota-only provider can appear in the menu bar and the panel with a small
adapter and no usage index. If Kiro later reports real token counts, a new
decision can make it a token provider. That change needs a usage index, pricing,
and backend support for the provider identifier.
