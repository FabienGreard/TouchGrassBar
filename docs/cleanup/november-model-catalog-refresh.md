# November and December model catalog rollout

- **Status:** running
- **Owner issue:** [#142](https://github.com/FabienGreard/TouchGrassBar/issues/142)
- **Implementation:** [November pricing catalogs](https://github.com/FabienGreard/TouchGrassBar/commit/dd456226ed42e79cb5bbf7ab481c7effe491232c),
  [GPT-6.2 pricing](https://github.com/FabienGreard/TouchGrassBar/commit/0fa120456a1f360fea47c956a7828a015e60627d),
  [GPT-6.3 pricing](https://github.com/FabienGreard/TouchGrassBar/commit/7505aa2b23667ee222688886253667688000852e),
  and [Claude 5.6 pricing](https://github.com/FabienGreard/TouchGrassBar/commit/b7703dfc2b687e3fd80f8424e489cb355e54a7aa).

## Scope

Add GPT-6.1 Terra, GPT-6.2 Astra, GPT-6.2 Sol, Claude Fable 5.2, and Claude
Mythos 5.2 to local API-Equivalent Cost. The new bases are
`openai-standard-2026-11-18-v1` and
`anthropic-standard-2026-11-13-v1`. Keep `openai-standard-2026-09-30-v1` and
`anthropic-standard-2026-10-09-v1` approved for older clients and retained
rows. The normal scan recalculates cost from retained token counts.
Codex parser 26 also reads the current task and token-count metadata. The
normal scan replays retained Codex logs when a stored checkpoint uses an
earlier parser.

The [December catalog](../../apps/desktop/src-tauri/pricing/openai-standard.json)
adds GPT-6.3 Astra. Keep `openai-standard-2026-11-18-v1` approved for older
clients and retained rows. Deploy support for `openai-standard-2026-12-15-v1`
before the desktop release. Use the same execution plan for this update.

The [Claude catalog](../../apps/desktop/src-tauri/pricing/anthropic-standard.json)
adds Opus 5.6 and Sonnet 5.6 from 2026-12-21. Keep
`anthropic-standard-2026-11-13-v1` for older clients and retained rows.
Deploy support for `anthropic-standard-2026-12-22-v1` before the desktop
release.

## Execution plan

1. Run the native price and recovery tests and the Usage Snapshot sync suite.
2. Deploy the additive pricing bases and verify production sync and reads.
3. Publish the desktop release and verify the stable update feed.
4. In issue #142, record aggregate evidence from an updated client that
   synchronized recovered pricing. Include priced token coverage and confirm
   that observed token totals stay the same.
5. Remove the prior bases after supported clients and retained 60-day history
   no longer use them.

## Verification

Local rehearsal on 2026-11-13 passed 808 native library tests, including the
launch prices and retained-cost recovery. The recovery tests verified the
parse checkpoint, observed token totals, recovered cost, and a repeated
repricing pass. All 55 Usage Snapshot sync tests passed, including sync with
each approved pricing basis.

The live audit on 2026-11-18 compared the new models with current provider
prices and launch dates. Issue #99 tracks the remaining provider contract
findings.

On 2026-11-18, candidate
[`c8a9a22a`](https://github.com/FabienGreard/TouchGrassBar/commit/c8a9a22a540e0d4cb1620491d8d73a7efcfba97e)
passed [main CI](https://github.com/FabienGreard/TouchGrassBar/actions/runs/44284635073).
The dry deployment and production deployment to `next-pig-820` passed.
The production check found a successful sync and 10 leaderboard rows,
including three with cost.

Apple rejected [the v0.0.63 build](https://github.com/FabienGreard/TouchGrassBar/actions/runs/44287614196)
at notarization because a required agreement was missing or expired. The
account holder accepted the updated agreement. The v0.0.63 tag stays in place.

The v0.0.64 candidate
[`e9597a49`](https://github.com/FabienGreard/TouchGrassBar/commit/e9597a496be8eb2dcad7d94ffc69667253822ff3)
passed [main CI](https://github.com/FabienGreard/TouchGrassBar/actions/runs/44289528892).
The dry deployment and production deployment to `next-pig-820` passed.
The post-deployment check verified a successful sync and a read with 10
populated leaderboard rows, including three with cost.

The [release workflow](https://github.com/FabienGreard/TouchGrassBar/actions/runs/44292685366)
verified 57 SQLite fixtures, signing, notarization, and the updater signature.
The [v0.0.64 release](https://github.com/FabienGreard/TouchGrassBar/releases/tag/v0.0.64)
is public. The stable update feed names its signed Apple silicon archive.
Record released-client recovery evidence in the owner issue.

On 2026-12-15, the local check returned a model name and a cost for all ten
observed hours. The token total stayed the same. All 55 sync tests passed,
including the test for each approved pricing basis. Production verification
for the December catalog is pending.

On 2026-12-22, 953 native library tests passed and one was ignored. The
Claude 5.6 test recovered a cost of USD 0.90 for 220,000 saved tokens.
The token total and file offset stayed the same. A second pass kept the
same revision. All 80 sync tests passed.

The v0.5.2 candidate
[`315bf088`](https://github.com/FabienGreard/TouchGrassBar/commit/315bf0882240f28d66e6f9c1fa1f73051c303c31)
passed [main CI](https://github.com/FabienGreard/TouchGrassBar/actions/runs/51129265805).
The dry deployment and production deployment to `next-pig-820` passed.
The post-deployment check found one successful sync and four successful
leaderboard reads. The production data had 54 positive scores, including
49 with cost.

The [release workflow](https://github.com/FabienGreard/TouchGrassBar/actions/runs/51136373457)
verified 77 SQLite fixtures, signing, notarization, and the updater signature.
GitHub had no macOS runner available, so CI and the signed build used a
temporary runner on the owner's Mac.
The [v0.5.2 release](https://github.com/FabienGreard/TouchGrassBar/releases/tag/v0.5.2)
is public. The stable update feed names its signed Apple silicon archive.
Record released-client recovery evidence in the owner issue.

## Recovery

Keep retained detail, the local index, and the approved prior bases. An
interrupted repricing pass resumes during the normal scan. If synchronization
rejects a new basis, verify the backend deployment before retrying.

## Cleanup targets

Remove `openai-standard-2026-09-30-v1`, `openai-standard-2026-11-18-v1`,
`anthropic-standard-2026-10-09-v1`, and `anthropic-standard-2026-11-13-v1`
from the retained basis lists in
`apps/desktop/src-tauri/src/providers/mod.rs`. Regenerate
`packages/contracts/src/native.generated.ts` and remove this entry.

## Exit condition

All updates are public, issue #142 contains client recovery evidence for
each update, and no supported client or retained row needs a prior basis.
