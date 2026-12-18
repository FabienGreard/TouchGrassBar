# Check local token counts and prices

Use this check after a Codex or Claude Code update, a price change, or a parser change.
It compares TouchGrassBar with ccusage, Tokscale, and a separate calculation for each request.
The amount in USD is an estimate at API rates. A subscription, credits, and the provider invoice can differ.

## Run the comparison on a Mac

Use a development checkout with Bun, Node.js, Cargo, the macOS development tools, and `zstd`.
The source and the temporary folder must support file clones on the same volume.
Run from the root of the repository.

```sh
bun run audit:usage
```

The command shows today, seven days, and 30 days. Each period includes the current UTC day.
The first scan can take several minutes. To get the data for each day and model, use a private file outside the repository.

```sh
umask 077
report=$(mktemp)
bun run audit:usage --json > "$report"
```

Use `--home /path/to/private/home` for an existing local copy with the same folder structure.
Use the same copy and UTC date for a before and after test. Keep the original file modification times.
The command stops if the UTC date changes during the scan. Each new run can fetch new public prices.
Compare the tool versions, catalog names, and Tokscale price cache hashes in the JSON file.

### Compare CodexBar and ccstats

Use either option or both. Each tool reads the same fixed files as the main check.

```sh
bun run audit:usage --codexbar --ccstats
```

- `--codexbar` uses the installed [CodexBar CLI](https://github.com/steipete/CodexBar/blob/main/docs/cli.md). The first tested version is 0.87.0. It requests a public price list with an empty home before the snapshot. During the audit it reads only native provider logs. A large Codex history can need many passes. The command stops when CodexBar confirms coverage, the count stays the same for four passes, or it reaches 100 passes. A stable count can still have incomplete coverage.
- `--ccstats` downloads the [ccstats 0.12.0 Apple silicon CLI](https://github.com/majiayu000/ccstats/releases/tag/v0.12.0) to the temporary folder. It checks the archive SHA-256 digest and downloads the public LiteLLM price list before the snapshot. The scan uses offline mode and strict pricing. A missing price leaves the dollar total blank.

See `additional30Days` for each provider. CodexBar can use the Mac calendar even when the process requests UTC. Compare the dates at both ends of the period before you interpret a difference. ccstats does not confirm full coverage. These reports do not determine the `--check` exit code.

The command preserves the original session file formats. Check for unsupported compressed files first. For a separate control, use `--home` with a private copy where each compressed file has been replaced by its decoded JSONL file. Never unpack files into the original session folder. Next check compaction records, the final response in each session, cache rates, and the evidence for Priority pricing.

### Scope and privacy

- The command builds the native debug programs. It installs ccusage 20.1.3 and Tokscale 4.26.1 in a temporary folder with install scripts disabled. It downloads public Tokscale prices before it copies any sessions.
- It makes a private copy of regular JSONL files from `~/.claude/projects`, `~/.codex/sessions`, and `~/.codex/archived_sessions`. It includes Codex `.jsonl.zst` files. It selects files modified in the last 60 UTC days and filters requests by event time. The copy is fixed for all four readers. Active files can change between file copies.
- It uses empty local databases. It excludes credentials, other profile folders, account reports, network traces, and synced data. The panel can include sources outside this check. A thread setting alone does not prove a Fast request.
- During the scan, macOS blocks network access for the native programs, the external tools, and the archive decoder. The reference calculation runs in the local Bun process. The report excludes paths, request IDs, messages, and unknown model names.
- The command removes its temporary folder on normal exit, failure, or a handled interrupt. A forced stop can leave a private `usage-audit-*` folder in the system temporary directory. Treat reports as private and remove them after review. Never add personal files or reports to Git or CI.

## Read the results

Check the token counts first. Each delta is the source value minus the app value.
Open `results.codex.modelDays` or `results.claude.modelDays` to find differences that cancel in the total.
A missing row is different from zero. The native scan must finish and give the same period totals on a second pass.

| Price label   | Meaning                                                                                  |
| ------------- | ---------------------------------------------------------------------------------------- |
| `full`        | The source priced all observed tokens.                                                   |
| `modeled`     | The app used the average cost per priced token to estimate a period with missing detail. |
| `partial`     | The amount covers only the priced tokens. Do not compare it with a full period price.    |
| `unavailable` | There is no usable price for this row. ccusage omits per-model Codex dollars.            |

Add `--check` to return exit code 2 for a reference difference or incomplete evidence.
This includes rejected records, conflicting copies, legacy files with only notifications,
lines over 4 MiB, partial final lines, missing reference requests, and incomplete price coverage.
The comparison checks each model on each day. It flags any token difference and price differences
of at least one cent on fully priced rows. A failed command returns 1.
An absent provider has no result. A third-party difference alone does not fail this check.

### Investigate a difference

1. Check dates, source folders, file counts, archive counts, and `referenceChecks`. The app accepts closed Codex archives with a single Zstandard frame and a declared decoded size. A damaged or unsupported archive prevents a complete scan.
2. For Codex, the reference counts each owned response ID once. It checks that input plus output equals total tokens. Cache reads and writes are part of input. Reasoning is part of output. The reference uses the response model, then the turn model if necessary. It uses Standard prices and the full input length to select the context rate. A final response can precede its usage notification. Never add both.
3. For Claude, the reference counts a message ID and request ID pair once. It adds input, output, cache reads, and cache creation. It checks the split between five-minute and one-hour writes. It uses outer totals as a control even when the app lacks detail for an iteration. Unknown rates or unsupported modifiers can leave tokens unpriced.
4. ccusage uses offline Standard Codex prices and recalculates Claude cost. Tokscale uses its own offline graph and tier rules. Check model coverage and request tier evidence before you change a rate. Compare [OpenAI pricing](https://developers.openai.com/api/docs/pricing) and [Anthropic pricing](https://platform.claude.com/docs/en/about-claude/pricing) with the [dated catalogs](../apps/desktop/src-tauri/pricing/README.md).
5. The reference uses separate arithmetic and the same dated catalogs as the app. It cannot verify the catalog by itself. Run `bun run audit:providers -- --format json` to compare public sources. Keep any review flags until the evidence supports a change.

The `holdout` test hides the price of each fully priced model on one UTC day in turn.
It estimates that amount from the combined cost per token of the other rows.
The weighted error is the sum of absolute dollar errors divided by the known total cost, as a percentage.
The test measures the risk of missing prices. It does not measure invoice error.

## Test without personal data

```sh
bun run test:release
cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --lib compressed_rollout
```

The first command includes synthetic usage records and provider price checks.
The second tests archive replay, copied responses, incomplete data, and parent sessions.
For a new defect, add a small synthetic case that fails before the fix. Run it again after the fix.
Use `bun run test:native` for the full native suite.
