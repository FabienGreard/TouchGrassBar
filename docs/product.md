# Product Definition

## Primary users

TouchGrassBar is for people who use Codex or Claude for coding and enjoy comparing their activity with other Tokenmaxxers. Colleagues can add each other as Tokenmaxxers; their shared employer has no meaning in the product. The primary user is motivated by playful competition—tokenmaxxing—not organizational oversight.

Engineering managers and technical leaders may find the rankings interesting, but employee monitoring and productivity management are not product goals.

## Core problem

AI coding activity is mostly invisible and solitary. People can lose track of their own provider limits, and Tokenmaxxers have no lightweight, privacy-preserving way to compare activity with people they know.

TouchGrassBar makes personal limits glanceable and daily usage aggregates public. It must not imply that higher usage means higher productivity, better engineering, or stronger job performance.

## Intended behavior

A Tokenmaxxer should be able to glance at the menu bar to understand current availability, then open the panel to compare recent activity with other Tokenmaxxers. The experience should feel playfully bleak rather than managerial.

Each Tokenmaxxer has a unique public TouchGrass ID. Another Tokenmaxxer can use that ID to add them to My Tokenmaxxers without a request or approval. Adding is unilateral: the added Tokenmaxxer does not automatically add the other Tokenmaxxer back.

My Tokenmaxxers is synchronized with the owner's Profile so it follows a Profile recovery. Removing someone only changes the owner's set and requires no notification or approval.

## Product surfaces

The desktop app owns all interactive product behavior: onboarding, provider status, usage history, Doomerboards, Profile recovery, My Tokenmaxxers management, and settings.

The landing site is a static marketing and distribution surface containing product explanation, screenshots, supported providers, the privacy boundary, installation links, and a GitHub link. It exposes no live Doomerboard, Tokenmaxxer Profile, Profile recovery, My Tokenmaxxers management, or authentication.

## Updates and recovery

TouchGrassBar uses one stable update channel. When automatic checks are enabled, it checks quietly when the panel opens, at most once each hour. The Tokenmaxxer can disable automatic checks without disabling the separate **Check now** action in Settings. An available update uses the existing compact download icon in the panel header and the existing version row in Settings. Ignoring the icon leaves it available after restart. Only selecting the icon or the compact **Install & Relaunch** Settings action can download, verify, install, and immediately restart the app. TouchGrassBar does not silently install or restart.

The native core owns update checks and installation. React receives only a bounded update state. After the Tauri signature is valid, the native core pauses and flushes owned work before it replaces the app. The app bundle update does not reset the Rust-owned SQLite database or macOS Keychain items.

A validated minimum version can pause only incompatible online or public work. Local provider utility, Settings, update controls, and DMG recovery stay available. Network, download, signature, interruption, low-disk, permission, or replacement failure gives the Tokenmaxxer **Retry** and **Download latest DMG** without exposing raw failure detail. Recovery moves forward to a higher SemVer. The product does not promise automatic rollback or downgrade.

## Ranking score

Doomerboards order Tokenmaxxers only by observed tokens. A Provider Doomerboard totals one provider; a Combined Doomerboard adds Codex and Claude tokens without weighting for model, price, plan, or quota percentage.

Each row has a unique rank. When Token Scores are equal, the Doomerboard sorts the rows by TouchGrass ID in ascending order.

API-equivalent cost may appear beside token totals as supporting context but never affects rank. It is always marked as approximate and labeled “API equivalent,” for example: `10.2M tokens · ≈ $31.40 API equivalent`. It must never be presented as money spent or billed. Neither number represents productivity or work quality.

The usage summary shows **Usage** as its section title. When recognized model evidence exists, the same line shows **Most used · Model name** as supporting context. TouchGrassBar ranks Codex and Claude model evidence from the current UTC Ranking Day, combines aliases under one catalog display name, and excludes disabled providers. The supporting context is `—` when today's model evidence is absent or the winning evidence has no recognized model. Yesterday's model and Today total do not carry into the new Ranking Day. The interface does not show the ranking period in this line.

An estimate uses an immutable, effective-dated pricing-catalog version applicable on the usage date and records that basis. A semantic catalog change recomputes only affected model-days still retained locally and records the new basis; it never changes Observed Tokens or rank. An unknown model or token-category price leaves only that local detail unpriced. When other priced local evidence supplies a defensible average rate, TouchGrassBar can apply that rate to the authoritative token total and report the priced-detail coverage as a Modeled estimate. Combined shows the sum of valid provider estimates as soon as they are available. An unpriced provider does not hide another provider's valid estimate, and TouchGrassBar does not use one provider's rate to invent the other provider's cost. The Combined estimate reports priced-token coverage as Modeled until all contributing provider tokens have valid price evidence. Without usable priced evidence, it shows the tokens without a monetary estimate.

The 7-day and 30-day views add the available daily prices. Days without a price still contribute tokens. Doomerboard periods use UTC boundaries. “Today” is the current UTC day; 7-day and 30-day rankings include the current Ranking Day and the preceding 6 or 29 complete Ranking Days. Every Tokenmaxxer is therefore measured over the same interval. Provider quota reset times remain provider-defined and are displayed in the Mac's local time.

## Provider limits

TouchGrassBar mirrors each supported active limit reported by Codex or Claude using that provider's own lanes, labels, units, remaining values, and reset times. It does not collapse or convert those provider-native values. The Codex `GPT-5.3-Codex-Spark` weekly limit and the Codex `gpt-reserve` fallback limit are excluded because they do not represent account-wide advanced-model headroom. The Codex provider card shows the account weekly limit and the account five-hour limit when Codex reports them.

Settings lists Codex and Claude with an enabled-by-default control. The panel hides the quota card for a disabled provider. If an enabled provider has no quota data, the card shows the check status or the reason the data is missing. TouchGrassBar does not start later refresh or probe work for it. Its Provider Quota Headroom is excluded from Overall Quota Headroom and does not make that result incomplete. Its Observed Usage and API-Equivalent Cost are excluded from Combined totals. Its local history is retained so a later re-enable can restore the last-known Quota Lanes, Observed Usage, and API-Equivalent Cost immediately. The cached row stays steady while the fresh read runs. Expired cached lanes remain visible but do not contribute to Provider Quota Headroom. A re-enabled provider without history shows the loading row and pulses, but it does not replace another enabled provider's valid Combined value with an indexing state. The loading pulse stops when a Quota Snapshot or Observed Usage becomes available.

For an at-a-glance summary, Provider Quota Headroom is the lowest remaining percentage among one provider's active Quota Lanes. A lane that genuinely does not exist is ignored, but an active lane without a calculable remaining percentage makes that provider's headroom unavailable rather than allowing another lane to overstate it. At reset, the old lane leaves the active set until the provider reports the next window. Overall Quota Headroom is the equal-weighted mean of the calculable headroom values from enabled providers: Codex at 8% and Claude at 60% produce 34%. A still-valid stale value remains in the calculation and makes the overall result stale. An unavailable enabled provider is excluded and makes the result incomplete rather than contributing zero; if no enabled provider has calculable headroom, Overall Quota Headroom is unavailable. TouchGrassBar keeps full precision through both reductions. It rounds only the final label to the nearest whole percentage, with an exact half rounded up. This index does not sum allowances, estimate remaining tokens, or replace the underlying Quota Lanes.

The menu-bar item keeps the current compact app-bar mark intact and places a wide rounded headroom meter beneath it. The onboarding preview uses the same mark-to-meter proportions and rounded pill shape. The bright portion represents Overall Quota Headroom remaining, so the meter is full at 100% and empty at 0%; the mark itself does not progressively disappear. Every calculated result uses one continuous fill, including stale or incomplete results. The opened panel shows the precise freshness and completeness condition. Calculated 0% retains the empty meter track. Unavailable headroom hides the meter entirely and leaves the mark-only item, with both its visible hover label and VoiceOver label set to `TouchGrassBar`. When headroom is calculable, both labels contain only the app name and rounded current percentage, for example `TouchGrassBar — 34%`; they do not announce freshness or completeness.

Provider limits, historical Token Scores, and API-equivalent cost are independent displays. No value is converted into another.

A full provider observation is required to initialize a Quota Snapshot. A sparse provider notification may update an existing snapshot but cannot create one. A successfully observed Quota Lane is current for five minutes. A restored or old Quota Snapshot is stale until a full provider observation replaces it. At reset, the old lane leaves the active set, but its last-known allowance, remaining value, and reset time remain visible. A failed refresh or Mac wake preserves the last-known stale value rather than turning it into zero.

## Usage evidence and corrections

Observed Usage records three independent facts: its evidence basis is provider-reported or locally derived; its coverage is complete or partial; and current-day availability is current, stale, or unavailable. A period is mixed when its selected Ranking Days use both evidence bases. Complete means the selected evidence proves its declared provider scope and supported token categories through the observation time. Any known gap makes it partial. Partial Observed Tokens still contribute their known value to Token Score, with no imputation. Missing usage is unavailable, never zero or estimated. Completed historical days remain available with their recorded coverage rather than becoming stale with age.

In **Settings → Providers**, select **Manage accounts** for Claude or Codex. Select **Add Claude account** or **Add Codex account**.

- For a new sign-in, give the account a name. Select **Continue in Claude Code** or **Continue in Codex**. Sign in through the coding tool in your browser. The new account appears after the tool confirms the sign-in. Your default account stays connected. To work in the new profile, select **Copy launch command** and paste the command in Terminal in your project folder.
- If you already use another signed-in profile, select **Connect an existing profile**. Give it a name and choose its `CLAUDE_CONFIG_DIR` or `CODEX_HOME` folder. This option includes its local history.

In Settings, click an account name to edit it on this Mac. Click outside the name or press Return to save. Press Escape to cancel. **Disconnect** stops refreshes for that account and keeps its history and sign-in. If you disconnect the selected account, the first remaining connected account supplies the quota.

If a provider has more than one connected account, the menu bar panel shows dots below its quota. Select a dot or swipe horizontally on the provider card to change accounts. With a dot in focus, use the left and right arrow keys. The panel remembers one selection per provider on this Mac. This changes the quota in the panel and the menu bar meter. The coding tool keeps its current sign-in. The chart includes every account connected on this Mac. The selection only changes the quota. Disconnecting an account removes its activity from the chart. Reconnecting the account restores the activity that the Mac can still verify.

The leaderboard includes recorded work from all accounts and Macs on your Profile. It counts shared work once. A disconnect keeps work that the Profile already recorded. This can make the leaderboard total higher than the chart total.

If your Profile has two or more connected computers, the usage section shows the same total as the leaderboard for the selected provider and period. Each row shows the tokens that one computer uploaded. A dash means that the computer has no upload for the selected provider and period. An upload can report zero. The names match **Settings → Profile → Connected computers**. Only your connected computers can read these rows. The chart below them shows only this computer. The total counts shared work once. If the rows add up to more than the total, the panel explains this and hides the shares. Otherwise, the bar and percentages show each share of a positive Profile total. **Other usage** is usage from a forgotten computer, or usage that the server cannot assign to one computer. With one computer, or when the server is unavailable, the section shows only the records on this computer.

During sync, the leaderboard keeps the previous price until a new estimate is available. For your row, it can use an estimate from this Mac when the UTC day, provider selection, period and token count match.

Settings shows the available limits for each account. If Claude Code reports only one limit, Settings identifies the other limit as unavailable. A missing limit does not indicate a failed sign-in. A quota reset leaves recorded usage unchanged.

TouchGrassBar counts each distinct piece of local work once across accounts and Macs. It also keeps the largest reported daily total for each identified account. It compares the sum of account totals with the local total and the accepted snapshots. The largest proved total wins. When the overlap is unknown, the result can be low. Incomplete data stays visible. Missing data never proves zero usage.

Copied Codex history uses one trusted parent and the last safe parent snapshot at or before the fork. TouchGrassBar subtracts that snapshot per token category. Missing, ambiguous, cyclic, or unstable lineage contributes no local tokens and makes local coverage partial.

Local Codex accounting uses cumulative deltas. It does not add cached-input or reasoning subsets again. The pricing tier uses the input size of each request. Claude sums input, cache-creation input, cache-read input, and output. Thinking is already included in Claude output. Claude groups message copies across main and subagent transcripts before it calculates totals. Superseded copies do not contribute. An incomplete message keeps only its proved lower bound and is partial. Unknown schemas fail closed as partial or unavailable.

Each Mac sends revisions of its own Usage Snapshots. A decrease requires an explicit correction. Missing logs and older reports cannot erase known usage. When Claude replaces a message, the old message stays excluded on replay.

Usage synchronization includes Daily Usage Aggregates and private Usage Contributions. The latter use a digest for one Profile, provider and UTC day. Public scores show provider and Combined totals. Raw logs, provider identifiers, credentials and file paths stay on the Mac.

When a supported native operation fails, TouchGrassBar sends a bounded
Failure Report for private support access. It contains defined error codes,
app and relevant parser or catalog versions, and approved technical context.
Database reports can include known schema versions, the failed migration
stage, and backup presence. Reports contain no raw logs, source records,
credentials, or paths. Successful operations and low pricing coverage alone
send nothing. Reports can arrive after reconnection, so a past failure does
not establish current health. Local reports expire after seven days; server
reports expire after 14 days. See
[ADR-0021](adr/0021-send-bounded-failure-diagnostics.md).

## Offline behavior

Provider detection, Quota Snapshots, local usage history, and API-Equivalent Cost remain usable without Convex. Profile creation, synchronization, My Tokenmaxxers, and Doomerboards report an honest unavailable or stale state until connectivity returns.

Offline operation is temporary local-first behavior, not a private Profile mode. Pending Daily Usage Aggregates synchronize after connectivity returns and only while the Mac remains connected to the Profile.

TouchGrassBar retains 60 UTC Ranking Days of sanitized aggregate history for corrections, trends, and synchronization. Its provider-private cost-detail indexes retain only the current UTC Ranking Day and the preceding 29 days. A pricing-manifest update reprices retained details without changing Observed Tokens. Creating a Profile queues only the approved 30-day backfill. Each Mac keeps pending uploads until delivery or revocation, even after 60 days. Adding a Mac leaves the other queues in place. A disconnected Mac cannot upload its queue. Its local history stays on that Mac.

## Public by design

Every Tokenmaxxer appears in public Doomerboards; there is no private-account or ranking-opt-out mode. Adding someone to My Tokenmaxxers does not grant access to otherwise private usage—it only filters already-public ranking data into a personal audience.

Public-by-design applies only to the Tokenmaxxer Profile and Daily Usage Aggregates. Prompts, conversations, credentials, cookies, raw logs, and local file paths remain device-private and prohibited from synchronization.

## Profile and recovery

TouchGrassBar creates a Profile without asking for an email address, social login, or user-selected password. The Tokenmaxxer receives a permanent public TouchGrass ID and a generated private Recovery Key. They may choose and later edit a non-unique public Display Name.

Install TouchGrassBar on each supported computer. Use the same Profile to build up your Doomerboard score across your computers. Provider credentials, Quota, settings and local charts stay on each computer.

Open **Settings → Profile**. Save your TouchGrass ID and Recovery Key in a password manager you can open on another computer.

### Add a computer

1. On a connected computer, open **Settings → Profile → Connected computers**. Select **Add a computer**.
2. On the new computer, select **I have a Profile** during setup. Enter your TouchGrass ID and the pairing code within five minutes. Select **Add this computer**. The code works once.
3. Connect Claude and Codex accounts on the new computer. Pairing keeps the other sessions and their pending uploads. Your Recovery Key stays on the computer that holds it.

### Forget a computer

To disconnect one computer, open **Settings → Profile → Connected computers** on another trusted computer. Check the operating system, number, connection time and last upload. Select **Forget computer** and confirm. Save the replacement key. Other trusted computers can continue to sync.

### Recover a Profile

On the new computer, select **I have a Profile → Use a Recovery Key** during setup or **Enter Recovery Key** in Profile Settings. Enter the current key. If you forgot the ID, leave it blank. An older key can require the ID until you open Profile Settings online on a trusted computer. You can also ask someone who added you to My Tokenmaxxers for your public ID.

Select **Recover Profile** to end all previous sessions. Check the effect on pending uploads before you confirm. Save the new Recovery Key from Profile Settings on this computer. The previous key no longer works.

If you lose the key, select **Replace key** on a trusted computer. If you lose all trusted computers and the current key, you cannot recover the Profile. A public TouchGrass ID or Display Name cannot prove ownership.

Recovery keeps your TouchGrass ID, Display Name, My Tokenmaxxers, Doomerboard identity and synchronized daily usage. A forgotten computer or a computer signed out by recovery cannot send pending uploads. Usage can be partial if the server never received those uploads.

## Explicit non-goals

- Employee monitoring or productivity scoring
- Manager dashboards or workforce reporting
- Companies, team spaces, organization membership, and organization roles
- Business-to-business administration or reporting
- Private accounts or a ranking visibility setting
- Email, social-login, or user-selected-password onboarding
- Web Doomerboards, public profile pages, or browser-based account management
- Evaluating the quality, value, or content of a Tokenmaxxer's work
- Ranking by price, subscription tier, quota percentage, or a normalized productivity score
- Uploading source material used to derive usage aggregates
