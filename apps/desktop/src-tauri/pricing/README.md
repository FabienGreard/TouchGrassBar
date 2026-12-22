# Bundled API pricing

`openai-standard.json` and `anthropic-standard.json` are the offline price
sources for API-equivalent cost. The application embeds these files at compile
time. It does not download price updates.

To update prices, edit the manifest, change its `basis`, test the effective
date ranges, and release a new application version. On the first run of that
version, TouchGrassBar reprices retained private SQLite cost details. It does
not parse provider content again for a price-only change.

A live pricing page proves the current rate but does not always prove when that
rate began. Each new price period requires a dated first-party release note,
announcement, or change record for its inclusive start. Keep the current price
page as supporting evidence. A statement that a rate is available at least
through a date is not an exclusive end date. Leave the period open until a
first-party source publishes the next effective change.

The index stores a semantic fingerprint of the validated manifest to detect an
update even if the basis was not changed by mistake. Each private priced detail
also stores the fingerprint of its applicable pricing rule. A manifest update
changes only aggregates whose applicable rule changed. The basis remains the
readable price-book version that the application can show in sanitized output.

The Rust parsers reject invalid manifests. They also reject unknown billing
fields or mark the related usage partial and unpriced. Keep each format suitable
for a future signed remote manifest. Do not add remote updates as part of the
local usage work.

## OpenAI rules

The `2026-12-15-v1` catalog adds `gpt-6.3-astra` from its
[December 11 launch](https://developers.openai.com/api/docs/changelog#dec-11).
The [OpenAI price table](https://developers.openai.com/api/docs/pricing.md)
gives the same Standard and Fast rates as GPT-6.2 Astra in both context bands.
The [model page](https://developers.openai.com/api/docs/models/gpt-6.3-astra)
confirms that the long-context rates apply to the full request above
272,000 input tokens. The catalog uses the 30-minute cache write rate.

The `2026-11-18-v1` review adds `gpt-6.2-astra` and `gpt-6.2-sol` from
their [November 17 launch](https://learn.chatgpt.com/docs/whats-new/gpt-62-astra-sol).
The [OpenAI price table](https://developers.openai.com/api/docs/pricing) lists
these Standard rates in USD per million tokens.

| Model         | Input | Cache read | 30-minute cache write | Output |
| ------------- | ----: | ---------: | --------------------: | -----: |
| GPT-6.2 Astra |  8.00 |       0.40 |                 10.00 |  40.00 |
| GPT-6.2 Sol   |  2.00 |       0.10 |                  2.50 |  10.00 |

Above 272,000 input tokens, input and cache rates double and output costs 1.5
times the short-context rate for the full request. Fast costs twice Standard
in each context band. Both price periods start on 2026-11-17 and remain open.
OpenAI also publishes Ultrafast prices. The local estimate supports Standard
and Fast. Fast requires a recorded request tier. The default Codex CLI
0.170.0 logs lack that evidence, so those requests use the Standard estimate.

The same catalog adds `gpt-6.1-terra` from its
[October 26 launch](https://developers.openai.com/api/docs/changelog#oct-26).
The [model page](https://developers.openai.com/api/docs/models/gpt-6.1-terra)
and [price table](https://developers.openai.com/api/docs/pricing) list Standard
rates per million tokens of USD 1 input, 0.05 cache read, 1.25 for a 30-minute
cache write, and 5 output. Above 272,000 input tokens, input and cache rates
double and output costs 1.5 times the short-context rate for the full request.
Fast costs twice Standard in both context bands. The periods start on
2026-10-26 and remain open. The catalog uses the 30-minute cache write rate
because the local usage counters do not distinguish retention durations.

The official price table now gives November 30, 2026 as the last day of the
GPT-5.6 Sol offer. The catalog keeps the current rate open until OpenAI
publishes the next rate and its effective date.

The `2026-09-30-v1` review adds `gpt-6.1-sol` from its
[September 29 launch](https://developers.openai.com/api/docs/changelog#sep-29).
The [model page](https://developers.openai.com/api/docs/models/gpt-6.1-sol)
and [price table](https://developers.openai.com/api/docs/pricing) define Standard
rates per million tokens: USD 2 input, 0.10 cache read, 2.50 cache write, and
10 output. Above 272,000 input tokens, input and cache rates double and output
rates increase by 1.5 for the full request. Fast prices are twice Standard
prices in both context bands. Both periods start on 2026-09-29 and remain open.
The older `gpt-6-sol` keeps its own cache-read rate. No alias is added.
This model review keeps the full provider review date and the broader rule
window hashes unchanged. Issue #99 still owns the other audit findings,
including Astra Ultrafast pricing and provider protocol changes.

The `2026-09-24-v1` review adds `gpt-6-sol` and `gpt-6-luna` from their
[September 22 launch](https://developers.openai.com/api/docs/changelog#sep-22).
The [price table](https://developers.openai.com/api/docs/pricing) confirms
Standard input, cache read, cache write, and output rates per million tokens:
Sol uses USD 2, 0.20, 2.50, and 10; Luna uses USD 0.10, 0.01, 0.125, and 0.50.
Above 272,000 input tokens, input and cache rates double and output rates
increase by 1.5. Fast rates are twice the corresponding Standard rates.
Both periods start on 2026-09-22 and remain open. No aliases are added.
EU data residency is available only with Standard processing for these models.
This price-only review does not advance the full provider review date.

The `2026-09-05-v1` review adds `gpt-6-astra` from its
[September 3 launch](https://developers.openai.com/api/docs/changelog#sep-3).
The [model page](https://developers.openai.com/api/docs/models/gpt-6-astra)
and [price table](https://developers.openai.com/api/docs/pricing) define these
rates per million tokens. The periods start on 2026-09-03 and remain open.

| Usage       | Standard, up to 272K input | Standard, above 272K input | Fast, up to 272K input | Fast, above 272K input |
| ----------- | -------------------------: | -------------------------: | ---------------------: | ---------------------: |
| Input       |                     $10.00 |                     $20.00 |                 $20.00 |                 $40.00 |
| Cache read  |                      $1.00 |                      $2.00 |                  $2.00 |                  $4.00 |
| Cache write |                     $12.50 |                     $25.00 |                 $25.00 |                 $50.00 |
| Output      |                     $50.00 |                     $75.00 |                $100.00 |                $150.00 |

The full request uses the long-context rate when input exceeds 272,000 tokens.
The model has no additional reviewed alias. Fast mode is unavailable with EU
data residency. The audit checks that restriction. These are public Codex
usage estimates; this change does not add regional endpoint billing.

The same review checks Codex `0.153.4` against its
[tagged protocol source](https://github.com/openai/codex/blob/rust-v0.153.4/codex-rs/protocol/src/protocol.rs).
The account and thread usage schemas and API token mapping match the earlier
snapshot. Two new authentication-recovery events have no token counters. The
new optional `forked_from_ordinal_exclusive` field identifies the logical fork
boundary; the scanner retains its existing explicit-boundary and parent
resolution checks. Synthetic root and child fixtures cover CLI minors 152 and
153, contiguous ordinals, ignored recovery events, and repeated indexing.
Parser 20 reparses earlier rejected files and promotes only complete, safe
parser-18 and parser-19 rows.

When the local debug report finds an unknown model, check the official OpenAI
API pricing page, model catalog, Codex rate card, and official Codex source.
Add a manifest entry only when those sources define every applicable input,
cached-input, cache-write, output, effective-date, and long-context rule. Add
an alias only when an official source defines it.

An unqualified official price row can cover every context size. The audit may
use its short-context cells for the long-context comparison only when all four
long-context cells are `-` and the manifest input and output multipliers are
both `1.0`. A row that names a context band stays qualified to that band. A
missing long-context price in such a row fails closed.

If any required price or alias is missing, leave the model out of the manifest.
That model's local tokens stay unpriced. A period can still show a modeled best
estimate when other priced local evidence supplies a defensible rate; its
coverage reports how much local detail was priced. If the period has no usable
priced evidence, API-equivalent cost stays unavailable while account Observed
Tokens remain visible. Updating the manifest and releasing the application are
manual operations.

The Codex scanner uses Standard prices unless an exact `response.create`
request proves that a matching turn used the `priority` or `fast` service
tier. A trusted provider submission can also prove this tier. A completed
response can refine the request model. For short context, the
scanner uses `fastMultiplier` when the selected model supports it. For requests
with more than 272,000 input tokens, GPT-5.6 Sol, Terra, and Luna use the dated
`fastLongContext` rates from August 5, 2026. GPT-5.5 has no published Fast
long-context rates. Its Fast long-context cost stays unpriced.

This rule intentionally differs from the current CodexBar implementation.
CodexBar uses Standard long-context rates as a fallback for Fast requests.
The official OpenAI pricing page and API changelog take precedence over that
fallback. The scanner stores only the private turn classification in its local
index. No turn identifier enters the sanitized state or sync payload.

A stable fingerprint of the retained Fast evidence invalidates old local
classifications when trace evidence arrives after a rollout was indexed. The
scanner then rebuilds the private retained usage index. Regional processing
also stays Standard unless a future reviewed local source reports the exact
region. Do not infer a regional uplift from the user location or account.

The audit also snapshots the bounded OpenAI token and tool pricing region. A
tool-price change requires review even though the token manifest has no
tool-rate fields.

Use these primary sources for an OpenAI update:

- [OpenAI API pricing](https://developers.openai.com/api/docs/pricing)
- [OpenAI Fast mode](https://developers.openai.com/api/docs/guides/fast-mode)
- [OpenAI API changelog](https://developers.openai.com/api/docs/changelog)
- [OpenAI model catalog](https://developers.openai.com/api/docs/models)
- [GPT-5.6 Sol](https://developers.openai.com/api/docs/models/gpt-5.6-sol)

The `2026-08-26-v2` review used these dated first-party changes:

- OpenAI released
  [GPT-5.2 on 2025-12-11](https://developers.openai.com/api/docs/changelog).
  The current price table lists USD 1.75 input, USD 0.175 cached input, no
  cache-write price, and USD 14 output per million tokens. Its unqualified row
  has no separate long-context rates, so the same token rates apply above the
  272,000-token threshold.
- OpenAI changed GPT-5.6 Terra and Luna rates on
  [2026-07-30](https://openai.com/index/advancing-the-price-performance-frontier-with-gpt-5-6/).
  Terra changed to USD 2 input, USD 0.20 cached input, USD 2.50 cache
  write, and USD 12 output per million tokens. Luna changed to USD 0.20,
  USD 0.02, USD 0.25, and USD 1.20.
- OpenAI changed GPT-5.6 Sol rates on
  [2026-08-21](https://openai.com/index/gpt-5-6/). Sol changed to USD 4
  input, USD 0.40 cached input, USD 5 cache write, and USD 20 output per
  million tokens.
- The [current OpenAI price table](https://developers.openai.com/api/docs/pricing)
  confirms these Standard and Fast short-context and long-context rates.
  OpenAI states that GPT-5.6 Fast mode costs two times its Standard rate. The
  Sol offer is valid at least through 2026-11-21. That date is not an exclusive
  end date.

## Anthropic rules

The `2026-12-22-v1` catalog adds `claude-opus-5-6` and `claude-sonnet-5-6`.
Both price periods start on [December 21, 2026](https://platform.claude.com/docs/en/release-notes/overview#december-21-2026).
The [Claude API price table](https://platform.claude.com/docs/en/about-claude/pricing)
gives these rates in USD per million tokens.

| Model      | Input | Five-minute cache write | One-hour cache write | Cache read | Output |
| ---------- | ----: | ----------------------: | -------------------: | ---------: | -----: |
| Opus 5.6   |  4.00 |                    5.00 |                 8.00 |       0.20 |  20.00 |
| Sonnet 5.6 |  2.00 |                    2.50 |                 4.00 |       0.10 |  10.00 |

Batch uses a factor of 0.5. US inference uses a factor of 1.1. Neither model
has a Claude API Fast rate. Anthropic lists [Fast mode for Opus 5.6](https://platform.claude.com/docs/en/build-with-claude/fast-mode#feature-availability)
only on Google Cloud. The audit excludes that price while the pricing page
specifies this restriction.

The `2026-11-13-v1` review adds `claude-fable-5-2` and `claude-mythos-5-2`
from the [November 9 launch](https://www.anthropic.com/claude-fable-and-mythos-5-2).
Both models use the same rates across the full context window. The
[Claude API price table](https://platform.claude.com/docs/en/about-claude/pricing)
lists these rates in USD per million tokens.

| Token category          | Standard |  Fast |
| ----------------------- | -------: | ----: |
| Input                   |     8.00 | 16.00 |
| Five-minute cache write |    10.00 | 20.00 |
| One-hour cache write    |    16.00 | 32.00 |
| Cache read              |     0.20 |  0.40 |
| Output                  |    40.00 | 80.00 |

Both price periods start on 2026-11-09. US inference applies a factor of 1.1
to either speed. Batch applies a factor of 0.5 to Standard prices. The catalog
uses the published model IDs.

The `2026-10-09-v1` review adds `claude-haiku-5-5`, released on
[October 7](https://www.anthropic.com/claude-haiku-5-5). Its
[model page](https://platform.claude.com/docs/en/models/haiku-5-5/overview)
defines two price tiers, in USD per million tokens:

| Token category          | Prompt up to 100,000 tokens | Prompt over 100,000 tokens |
| ----------------------- | --------------------------- | -------------------------- |
| Input                   | 0.10                        | 0.50                       |
| Five-minute cache write | 0.125                       | 0.625                      |
| One-hour cache write    | 0.20                        | 1.00                       |
| Cache read              | 0.01                        | 0.05                       |
| Output                  | 0.50                        | 2.50                       |

The period starts on 2026-10-07. `longPrompt.abovePromptTokens` selects the
higher rates only above 100,000 tokens. The
[pricing rules](https://platform.claude.com/docs/en/about-claude/pricing#long-context-pricing)
count uncached input, cache creation, and cache reads in the prompt length.
Output does not select the tier. Each request uses its own prompt length,
including its cache hits; an earlier request keeps its own tier. Cache
creation is counted once, through its outer total, rather than again through
the duration split. Both tiers use the normal Batch and US inference factors.
Haiku 5.5 has no reviewed alias or Fast price.

The same
[dated announcement](https://www.anthropic.com/claude-haiku-5-5)
changes Sonnet 5.5 cache reads from USD 0.20 to USD 0.10 per million tokens on
2026-10-07. The earlier period ends on that exclusive date. Input, both cache
write prices, and output retain their launch rates. The new period declares
the documented 0.05 cache-read multiplier. The catalog keeps all older model
dates and rates. This partial pricing review does not advance the full provider
contract review date; issue #99 owns the remaining evidence and modifier review.

The `2026-09-30-v1` review adds `claude-sonnet-5-5` from its
[September 28 launch](https://platform.claude.com/docs/en/release-notes/overview#september-28-2026).
The [model page](https://platform.claude.com/docs/en/models/sonnet-5-5/overview)
and [price table](https://platform.claude.com/docs/en/about-claude/pricing)
define rates per million tokens: USD 2 input, 2.50 for a five-minute cache
write, 4 for a one-hour cache write, 0.20 cache read, and 10 output.
The launch period starts on 2026-09-28. Batch uses the 50% discount;
US inference uses the 1.1 multiplier. Sonnet 5.5 has no published Fast price
and no reviewed alias. This model review keeps the broader evidence and rule
window hashes unchanged; issue #99 owns their remaining review.

`anthropic-standard.json` contains public Claude API list prices. It does not
contain private offers, volume discounts, partner cloud prices, or Priority
Tier commitments. The result is an API-equivalent estimate, not an invoice.

Each price period has an inclusive start date and an exclusive end date. The
manifest stores separate rates for input, 5-minute cache writes, 1-hour cache
writes, cache reads, and output. The Rust parser checks the published cache
factors. It also checks that date ranges do not overlap and that each fast-mode
period is inside a standard price period.

Cache writes are always 1.25 times base input for 5 minutes and 2 times base
input for 1 hour. Anthropic prices a cache read at 0.1 times base input, with
published exceptions of 0.025 for Fable and Mythos versions 5.1 and 5.2, and
0.05 for Opus and Sonnet versions 5.5 and 5.6. A period that uses an exception
must declare `cacheReadMultiplier`. The default multiplier is 0.1. The Rust
parser rejects any other multiplier and rejects a cache read rate that does not
match the multiplier the period declares. The audit compares the declared set
against the models the pricing page names in that exception. Do not add another
multiplier without an official Anthropic source.

The `2026-09-23-v2` catalog keeps all published rates and effective dates.
It changes one estimate rule: missing `speed` uses the standard rate, marked
as modeled when the model also has a fast rate on that day. Explicit fast
usage still uses the fast rate. An unknown speed remains unpriced. The
per-message fingerprint records the standard-speed assumption; explicit-speed
records keep their existing fingerprint and daily pricing basis.

Claude parser 15 also removes the CLI version gate from validated usage and
pricing. It replaces an earlier response snapshot only when the later output
count grows and the input, cache, model, and pricing fields agree. It keeps
incompatible copies partial and unpriced. Missing cache-write duration leaves
its known tokens complete but unpriced. Retained older checkpoints are replayed
through the normal bounded scan. This changes no SQLite schema.

The pricing code applies these supported modifiers:

- Batch uses 0.5 times the token rates.
- US inference uses 1.1 times the token rates for supported models.
- Fast mode uses its dated rate for a supported model.
- Web search adds USD 10 for 1,000 successful searches.
- Web fetch has no charge in addition to its token cost.

The factors stack, except that fast mode and Batch cannot be used together.
The reviewed usage schema does not include a code-execution counter. The
scanner detects a code-execution server-tool block from its bounded type and
name metadata. The pricing code omits cost for that block or for a future
nonzero code-execution count because neither contains the time-based charge.
The absence of both does not block token pricing. Missing required paid-tool or cache-duration metadata also omits cost.
Unknown price modifiers remain unpriced.

Do not add a model, alias, price, modifier, or effective date without an
official Anthropic source. Do not apply this manifest to Amazon Bedrock or
Google Cloud model IDs. Unknown models and provider-specific prices remain
unpriced.

Use these primary sources for a Claude update:

- [Claude pricing](https://platform.claude.com/docs/en/about-claude/pricing)
- [Claude model IDs and lifecycle](https://platform.claude.com/docs/en/about-claude/model-deprecations)
- [Claude release notes](https://platform.claude.com/docs/en/release-notes/overview)
- [Anthropic TypeScript SDK usage types](https://github.com/anthropics/anthropic-sdk-typescript/blob/3b45cd3b69c956ac63384fdb09ce1d8109f3fa80/src/resources/beta/messages/messages.ts#L4053-L4105)

The earlier Claude Code reviews checked four pairs. Claude Code
`2.1.223` pairs with `@anthropic-ai/claude-agent-sdk` `0.3.223`. Claude Code
`2.1.224` pairs with SDK version `0.3.224`. Claude Code `2.1.241` pairs with SDK
version `0.3.241`. Claude Code `2.1.258` pairs with SDK version `0.3.258`.

The 2026-09-08 review adds Claude Code `2.1.263`. Its channel matrix was:

| Channel | Claude Code | Agent SDK |
| ------- | ----------- | --------- |
| Stable  | `2.1.236`   | `0.3.236` |
| Latest  | `2.1.263`   | `0.3.263` |

npm published no `2.1.262`. Thus the reviewed set does not contain it. The
Rust tests use `2.1.262` as their unreviewed-version fixture. Do not add it.

Exact npm version records supply these integrity values:

| Package                                  | Version   | `dist.integrity`                                                                                  |
| ---------------------------------------- | --------- | ------------------------------------------------------------------------------------------------- |
| `@anthropic-ai/claude-code`              | `2.1.263` | `sha512-kvvBK6/69iTRYnq0TKVyxVZs1CxYCJGojshQSP+2qaDb66A2xtI4zbCuqkZUWLkFGmHSRqhFf/ATpzH2UNKcwg==` |
| `@anthropic-ai/claude-code-darwin-arm64` | `2.1.263` | `sha512-yLv8MtgulGMGCWTwDUSmlEL0+94sxKP3vJm0SAXZX+0qVQ09PrjVSRC0ibtVeW7xymyhvP1JaUimOyp+t2wO5g==` |
| `@anthropic-ai/claude-agent-sdk`         | `0.3.263` | `sha512-0QWoHgWWlSmgXfEqZRbVYRoXT9p4tx/yKaZ4eLJ8l1MR65SIvMGR+cd5ZXUpGYZpj9RzbYiYU9LoFg90mdIjmw==` |

The exact `2.1.263` package ran in a synthetic project. The run used an
isolated `CLAUDE_CONFIG_DIR`, a synthetic API key, and a localhost Messages
stream. It used no provider credential and no private transcript.

The assistant records carry the reviewed usage field set exactly. The fields
are `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`,
`output_tokens`, `cache_creation` with the two ephemeral buckets,
`server_tool_use` with the two counters, `service_tier`, `inference_geo`,
`speed`, `iterations`, and `output_tokens_details.thinking_tokens`. The record
has no new field. Thus `RawClaudeTokenUsage` does not change. The envelope
keeps `apiBlockIndex`.

The first localhost run omits `requestId` and `session_id` and writes an empty
`iterations` array. An empty array is not the reviewed one-matching-iteration
shape. It keeps its day partial. Do not change that check without a first-party
source.

The 2026-09-10 fixture check repeats the exact native `2.1.263` package with
two controlled localhost streams. Its archive integrity matches the npm
package record. The empty-iteration stream has no request header. Its
transcript omits `requestId`. The other stream supplies a request header and
one matching iteration. Its transcript includes `requestId` and the matching
iteration. Both transcripts omit `session_id`, so the request header does not
explain that field's absence. Both keep `apiBlockIndex` and the reviewed usage
field set.

The Rust fixtures replace the raw values and preserve both observed shapes.
They check that the empty-iteration record keeps known tokens partial and
unpriced, while the matching-iteration record receives complete coverage and
a cost estimate. A direct parser 10 to 11 checkpoint test checks that retained
`2.1.263` records gain coverage and cost without changing their token count.
The daily revision advances once, and a repeated scan keeps that revision.

The Agent SDK `0.3.263` public usage type contains the same field set. This
compares the transcript run against a published type.

The transcript parser goes to version 11. A retained `2.1.263` record that was
indexed before this review stays partial until the parser reads it again. The
new parser version starts that reparse.

This review checked the Claude parser only. It did not check Claude pricing or
a Codex area. Thus the `reviewedAt` checkpoint keeps its previous date.

The 2026-09-05 review adds Claude Code `2.1.236`, `2.1.259`, `2.1.260`, and
`2.1.261`. The current channel matrix is:

| Channel | Claude Code | Agent SDK |
| ------- | ----------- | --------- |
| Stable  | `2.1.236`   | `0.3.236` |
| Latest  | `2.1.261`   | `0.3.261` |

Exact npm version records supply these integrity values:

| Package                          | Version   | `dist.integrity`                                                                                  |
| -------------------------------- | --------- | ------------------------------------------------------------------------------------------------- |
| `@anthropic-ai/claude-code`      | `2.1.236` | `sha512-sz+7GLMhFcwkN2tZHJIXGgon/g/29WMMV5UNYog9sl4OvdX5q3evM1mcXVQnasP4obP6ueItECMCpSk1MPhTDg==` |
| `@anthropic-ai/claude-code`      | `2.1.259` | `sha512-kzhz+R36GgL5aouAkeMO9nI1BEIVaRx1NGu0wTTn/H315l61uiLRo13yvva7H10Pfv0PGgzqJ4m+EKv9BzIRXQ==` |
| `@anthropic-ai/claude-code`      | `2.1.260` | `sha512-Arqg8BvlOehmC3QdACN2WKshqqWQVMo+5NwG22aiJbw7M6S1LM7E2pA2MjD8BS5P5EwZVkh2eKUmC6k7pVUqSQ==` |
| `@anthropic-ai/claude-code`      | `2.1.261` | `sha512-j6+AkfCl6/UJBcx66nlZUmWc4XGK3TscvW19Tiat+oDwkz3WqQfKzjvHO5FhR+shXTtktqs6vqSBrJmeSWpU3Q==` |
| `@anthropic-ai/claude-agent-sdk` | `0.3.236` | `sha512-6SX3gLk4z4cOuixRRILC3QPcVxudJJU6oWm142PFnPADpXS0wYAukGcLueox9AoTZryuGw/JDa9h0yXBOcF8iQ==` |
| `@anthropic-ai/claude-agent-sdk` | `0.3.261` | `sha512-CDG9z14JVKYRHjpp/g6zJ2k8xM5uSoRgjGdpTiK9woLDZxXtXcxV93ipCh55jQ3REj7M7H3GieMsETGZXB/ydw==` |

Each exact Code package ran in `--bare` mode with an isolated
`CLAUDE_CONFIG_DIR`, no tools or MCP servers, a synthetic API key, and a
localhost Messages stream. This checks transcript serialization without an
account request. It does not prove live provider responses. The stable package
omits `apiBlockIndex`; the three later packages include it. Their usage fields
match the reviewed shape, including cache buckets, one matching iteration,
and inclusive thinking-token detail. The Rust fixtures replace all values
and test duplicate records, repeated scans, aborted records, unknown counters,
and invalid breakdowns. Parser 10 reparses retained records to restore complete
coverage and cost for these versions.

The normal usage debug command also read the generated `2.1.261` transcript:
100 observed tokens, 100 priced tokens, complete daily coverage, and no pending
or error files. Its second pass read zero bytes and kept the same totals.

The public usage type signatures and token meanings still match. Claude Fable
5.1 and Mythos 5.1 prices already match the current table. Their September 1
release section now contains more API guidance; its price and cache rules are
unchanged. The review refreshes that section and window evidence.
The full public-source audit checks both providers' parser and pricing areas
and passes with 15 sources, so `reviewedAt` advances to 2026-09-05.

The reviewed set supplies diagnostics only. A version outside it uses the
same structural checks and can produce complete Observed Usage and priced
detail. Unknown usage fields leave known counters partial and unpriced for
all versions. Invalid required fields, invalid counter types, and overflow
exclude a record.

The public package review on 2026-08-26 resolved each moving channel to an
exact package record and checked its npm `dist.integrity` value:

| Channel     | Package                          | Version   | Integrity                                                                                         |
| ----------- | -------------------------------- | --------- | ------------------------------------------------------------------------------------------------- |
| Stable      | `@anthropic-ai/claude-code`      | `2.1.231` | `sha512-1VG6CYH/x3M58L0wNYV2yLI3IPTCic+SXFrIw9IV2OrXA4EsMFAdXArWG87GpLZMkCCLculmrtDuJlwKLsysxg==` |
| Stable pair | `@anthropic-ai/claude-agent-sdk` | `0.3.231` | `sha512-tazYrn34/p9tNpzt2v5lkjQMO4ypnm52tQFFd2rUIFsmDfeaRZZp7laO6WeujFCenxAoDotFPlzr+y6uxwb0Ew==` |
| Latest      | `@anthropic-ai/claude-code`      | `2.1.246` | `sha512-E2PEKkal9D05dWnsc2fcPclJpEbJbnIE3D1vp33aPrsFbmdbqyNzEcc9/SeFIj53hvP/M5BuHygOFbeoBWEAOg==` |
| Latest pair | `@anthropic-ai/claude-agent-sdk` | `0.3.246` | `sha512-FtR0HoHHNqeqJWjZN8qLUAzZVFUI9ztXYNPPwv98Ecmv9qq2QTauI8IzkY26CC0mleWAqb9RQEW2C0OtiUliug==` |

The partial transcript review on 2026-09-02 also resolved the current latest
pair and checked its npm `dist.integrity` value:

| Channel     | Package                          | Version   | Integrity                                                                                         |
| ----------- | -------------------------------- | --------- | ------------------------------------------------------------------------------------------------- |
| Latest      | `@anthropic-ai/claude-code`      | `2.1.258` | `sha512-Zis1AYrHuCcK4V1tXJUkzJdklFsTvvqIcj7gk4K8lyEeJOW99ZoQH/E+WxugMqDEO7xncYZ41gydxlkSTmj/2Q==` |
| Latest pair | `@anthropic-ai/claude-agent-sdk` | `0.3.258` | `sha512-RxJ5fSPCGCxX5qO/b4IPXhldvtLHeYBAzTUJ4eOzO+gTrepZQSDmwSlQD6nnoEquKGJzOMHCjhdEtBfDjbDWUg==` |

This partial review updates only the Claude latest-package checkpoints. It
does not review the stable channel or any Codex area, so the shared
`reviewedAt` date does not change.

These public package records do not prove a private transcript shape. They do
not add a Claude Code version to the reviewed set.

The scanner ignores a synthetic API-error record in either of two reviewed
shapes: the earlier shape that carries no HTTP status, error details, or request
identifier, and the later shape that carries all three. The record must match a
reviewed shape exactly. This check
includes the wrapper, message, content, zero-token counters, zero paid-tool
counters, and null extended usage fields. The later reviewed shape also requires
an HTTP error status, non-empty error details, and a non-empty request
identifier. A different API-error shape fails closed. The CLI version does not gate
validated top-level counters. Unknown usage fields keep those counters
partial and unpriced.

The `2026-09-23-v1` review adds Claude Opus 5.5 (`claude-opus-5-5`).
Anthropic
[launched it on 2026-09-22](https://platform.claude.com/docs/en/release-notes/overview).
That release note supplies the inclusive start date for the Standard and Fast
periods. The periods stay open. The
[pricing page](https://platform.claude.com/docs/en/about-claude/pricing)
prices a cache read on this model at 0.05 times the base input price. This is a
second documented exception to the 0.1 times rule. The manifest validator
accepts only documented multiplier values. The audit checks each exception
against the models that the page names. Caching multipliers apply on top of Fast prices, so the Fast cache
read is also 0.05 times the Fast input price. The model supports
`inference_geo`, so the 1.1 times US inference modifier applies. These rates
apply to one million tokens:

| Usage                | Standard USD | Fast USD |
| -------------------- | -----------: | -------: |
| Input                |         4.00 |     8.00 |
| 5-minute cache write |         5.00 |    10.00 |
| 1-hour cache write   |         8.00 |    16.00 |
| Cache read           |         0.20 |     0.40 |
| Output               |        20.00 |    40.00 |

A local Claude Code `2.1.280` transcript with Opus 5.5 records supplied the
reviewed usage shape. Retained `2.1.278` records also match the preceding
reviewed shape and are included, so usage before the CLI update stays priced.
Controlled synthetic fixtures verify Standard and Fast
cost, both cache-write durations, cache reads, inclusive output and thinking,
iteration totals, duplicate records, and repeated scans. Parser 14 reparses
retained older checkpoints so previously unpriced Opus 5.5 usage gains the
reviewed estimate without changing its token count.

The public Claude Agent SDK `0.3.280` still emits a `BetaMessage` in assistant
messages. Its thinking counter is part of output. The API iteration model
field now permits null. The parser accepts null or absent model metadata and
requires a supplied model to match the outer message before it prices usage.
This review covers the latest CLI and Claude pricing.
The stable CLI checkpoint and full `reviewedAt` date stay unchanged.

The `2026-09-02-v1` review added Claude Fable 5.1 and Claude Mythos 5.1.
Anthropic
[launched both on 2026-09-01](https://platform.claude.com/docs/en/release-notes/overview).
That release note supplies the inclusive start date and states the reduced cache
read price. The periods stay open because no first-party source publishes a next
effective change. Claude Mythos 5.1 has limited availability through Project
Glasswing. Its public list price is the same and it is priced from the same
public table. Neither model appears in the Fast mode table, so both carry no
fast period. Both support `inference_geo`, so the 1.1 times US inference
modifier applies. These rates apply to one million tokens:

| Usage                |   USD |
| -------------------- | ----: |
| Input                | 10.00 |
| 5-minute cache write | 12.50 |
| 1-hour cache write   | 20.00 |
| Cache read           |  0.25 |
| Output               | 50.00 |

This review checked Claude pricing only. It did not review the reviewed Claude
Code version set, the Claude parser fixtures, or any Codex area, so the
`reviewedAt` checkpoint stays at its previous date.

The `2026-08-26-v1` review removed the planned Sonnet 5 increase. Anthropic
[canceled it on 2026-08-10](https://platform.claude.com/docs/en/release-notes/overview).
The Sonnet 5 period that began on 2026-06-30 remains open. These rates apply to
one million tokens:

| Usage                |   USD |
| -------------------- | ----: |
| Input                |  2.00 |
| 5-minute cache write |  2.50 |
| 1-hour cache write   |  4.00 |
| Cache read           |  0.20 |
| Output               | 10.00 |

### Empty iteration arrays in Claude Code 2.1.345

Keep a message with `iterations: []` partial and unpriced. Count its known
outer tokens once. An empty array does not prove that the response had no
other billable work. Anthropic excludes
[compaction usage](https://platform.claude.com/docs/en/build-with-claude/compaction-threshold#understanding-usage)
and [advisor tokens](https://platform.claude.com/docs/en/agents-and-tools/tool-use/advisor-tool#usage-and-billing)
from the outer totals.

On 2026-12-17, a controlled localhost test used the signed
[2.1.345 native package](https://registry.npmjs.org/@anthropic-ai%2fclaude-code-darwin-arm64/2.1.345)
in bare mode. Its npm integrity value was
`sha512-fE5Cd9hVACGUHwWNV8/x1f94Zvxo7yyqc+ikFK/1cJ2yrgXVxtZGk6QjjMMaCDb2MdoM4BB8GTpIWzIrbM0Bfw==`.
The test kept the request header, positive outer counters, and a single
thinking block constant. An omitted, null, or empty breakdown produced an
empty array. A final list with a compaction and a message kept both entries.
When the test supplied both entries at the start and an empty array in the
last update, the saved record lost both entries. This last case tests how
the CLI handles conflicting input. It does not establish how often the
service sends that input.

A request ID and `end_turn` cannot resolve this ambiguity. A separate frame
with the same message ID, compatible metadata and matching counters can
restore coverage and pricing without increasing the token total. See
`empty_iterations_need_an_independent_complete_copy_even_on_end_turn`.

### Claude parser fixture review

The 2026-09-21 parser review adds Claude Code 2.1.272, 2.1.273, 2.1.274,
and 2.1.276. Structural inspection of records from each version confirmed
the existing usage fields and matching per-iteration counters. A new 2.1.276
session confirmed the standard-speed record with a one-hour cache write.
The local calculation matched its main-model cost. The CLI's total also
included a helper request that was not in the inspected transcript.

The same review accepts three zero-token synthetic notice formats without
the redundant `session_id`: a plain notice, an HTTP quota error, and an HTTP
error with `apiError` and `apiErrorCode`. The parser checks their known field
types, the synthetic message shape, and every zero counter. Unknown fields
and nonzero counters still fail those checks. Error text and quota metadata
are discarded. These notices previously made the scan unavailable and could
prevent an existing daily aggregate from receiving a recovered cost.

Parser revision 13 rescans revision-12 checkpoints. Tests verify cost
recovery, stable token totals, duplicate suppression, and an unchanged
revision on the second scan.

Claude Code deletes old transcripts (`cleanupPeriodDays`, 30 days by
default). The index keeps a file record for 60 days. Before this change, a
missing transcript made each scan unavailable until its record expired. The
daily totals then kept their earlier values and did not receive a new cost.
Now a missing transcript does not block the scan. If the current parser read
the complete file, the index keeps all of its evidence. If an earlier parser
or a partial read indexed the file, the scan cannot recover it. Each day
through that file's last modification day stays partial and keeps its known
tokens. A parser correction cannot lower that day. This review does not approve other CLI versions,
the Agent SDK, new nested usage forms, or missing speed where both Standard
and Fast prices apply. The full `reviewedAt` date stays unchanged.

Exact package records used to verify these version identifiers and integrity
values are available from the official npm registry:
[2.1.272](https://registry.npmjs.org/@anthropic-ai%2fclaude-code/2.1.272),
[2.1.273](https://registry.npmjs.org/@anthropic-ai%2fclaude-code/2.1.273),
[2.1.274](https://registry.npmjs.org/@anthropic-ai%2fclaude-code/2.1.274), and
[2.1.276](https://registry.npmjs.org/@anthropic-ai%2fclaude-code/2.1.276).
The [official usage types](https://github.com/anthropics/anthropic-sdk-typescript/blob/main/src/resources/beta/messages/messages.ts)
remain the reference for additive input categories and inclusive output.

The parser keeps non-null `fallback_credit` partial and unpriced. It accepts
one `iterations` entry only when its counters match the top-level counters.
It accepts `output_tokens_details.thinking_tokens` only when that value does
not exceed the inclusive output total. Other nested shapes keep known
top-level counters partial and unpriced. Review their billing meaning before
you extend these checks.

Use this process when the audit reports a new Claude Code or Agent SDK version:

1. Record the exact package version and `dist.integrity` value from the npm
   version record. Do this for Claude Code and the Agent SDK. Do not review a
   moving `latest` or `stable` tag as if it were an exact package.

   ```sh
   curl --fail --silent --show-error \
     "https://registry.npmjs.org/@anthropic-ai%2fclaude-code/${claude_code_version}" \
     | jq -er --arg version "$claude_code_version" \
       'select(.version == $version) | {version, integrity: .dist.integrity}'
   curl --fail --silent --show-error \
     "https://registry.npmjs.org/@anthropic-ai%2fclaude-agent-sdk/${claude_agent_sdk_version}" \
     | jq -er --arg version "$claude_agent_sdk_version" \
       'select(.version == $version) | {version, integrity: .dist.integrity}'
   ```

2. Use a dedicated macOS test account and a new temporary directory. Set
   `CLAUDE_CONFIG_DIR` to that directory before the test. Use a synthetic
   project with no user files or private prompt text.

   ```sh
   claude_fixture_dir="$(mktemp -d)"
   export CLAUDE_CONFIG_DIR="$claude_fixture_dir"
   ```

3. Run the exact Claude Code package. Make a short request and a repeated
   request. The repeated request can create and read a prompt cache. Make an
   extended-thinking request, an available server-tool request, and an aborted
   turn. Keep the raw JSONL only in the temporary directory.

   ```sh
   bunx "@anthropic-ai/claude-code@${claude_code_version}"
   ```

4. Export structure, not values, from each assistant record. This `jq` filter
   keeps the version plus usage key and value types. It omits content, IDs,
   paths, timestamps, models, and counter values. Set `claude_fixture_file` to
   the exact JSONL file inside the temporary config directory:

   ```sh
   jq -c '
     def shape:
       if type == "object" then with_entries(.value |= shape)
       elif type == "array" then {type: "array", items: ([.[] | shape] | unique)}
       else type
       end;
     select(.type == "assistant")
     | {version, usage: (.message.usage | shape)}
   ' "$claude_fixture_file"
   ```

5. Compare the structural export with `RawClaudeTokenUsage`, the reviewed field
   signatures, and the token-meaning markers. Classify every new field as an
   inclusive total, additive counter, pricing modifier, paid-tool count, or
   ignored metadata. An unclassified field must stay partial and unpriced.
6. Build a minimal synthetic Rust fixture. Replace all raw values. Test normal,
   missing, null, unknown, oversized, and aborted cases. Confirm that unknown
   counters cannot enter debug output or SQLite.
7. On macOS, run the Claude usage tests and the provider audit:

   ```sh
   cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml \
     providers::claude::usage::tests
   bun run audit:providers -- --format markdown
   ```

8. Add the exact Claude Code version to the reviewed set only after every
   fixture passes. The set is diagnostic evidence; counter structure and price
   metadata determine coverage and cost. Update the reviewed package versions,
   signatures, semantic markers,
   and full-review date as applicable. Delete the temporary config and raw
   JSONL. Never commit or attach them.

## Provider contract audit

Run the public-source audit with this command:

```sh
bun run audit:providers -- --format markdown
```

The audit checks the documented Codex and Claude usage contracts and pricing
sources. It does not update a parser, fixture, dependency, or pricing manifest.
For OpenAI, it compares the Standard and Fast tables and checks the reviewed
Fast-mode and regional-processing statements. Bounded rule-window hashes cover
the related token and tool pricing sections. An added surcharge or modifier
requires review.

The audit binds each reviewed pricing change to dated first-party changelog or
release-note evidence. Every manifest start and end must have a section
checkpoint or an explicit legacy exemption. The audit hashes each dated
section and the bounded release-note window. A later correction requires review
even when the old statement remains.

The audit reports one of these states:

- `pass`: The available public evidence matches the reviewed contract.
- `review-required`: Public evidence changed or no longer proves part of the
  reviewed contract. A maintainer must review the affected parser, fixtures,
  token categories, aliases, effective dates, and prices.
- `unavailable`: The audit could not retrieve or interpret all required public
  evidence. This state is not a pass. A maintainer must check the source and
  run the audit again.

The command exits with code `0` for `pass`, `2` for `review-required`, and `3`
for `unavailable`.

All contract and price changes require manual review. Do not make an automatic
parser or pricing change from this report. Confirm each change with an official
provider source. Add controlled fixtures. Run the applicable parser and pricing
tests before release.

After the review is complete, update only the affected values and semantic
hashes in `provider-contracts/reviewed.json`. Advance `reviewedAt` only after
one review checks every Codex and Claude parser and pricing area. A price-only
or provider-only review must keep the existing date. Do not change the snapshot
only to clear an issue. Run the audit again and confirm that no accepted change
remains in the report.

The Markdown report is safe for a GitHub issue and workflow summary. It must
contain only public contract evidence and sanitized audit details. It must not
contain provider credentials, authorization headers, account data, local file
paths, transcript content, or raw provider responses. The workflow publishes
only the Markdown standard output. It does not publish diagnostic standard
error and does not receive provider credentials.

The `Provider contract audit` GitHub Actions workflow runs each week and can
also run manually. A `review-required` or `unavailable` result creates or
updates the open `Provider contract audit needs review` issue and applies the
`needs-triage` label. A later `pass` result closes that generated issue.
