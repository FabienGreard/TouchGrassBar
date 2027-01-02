import type { Doc, Id } from "../_generated/dataModel";
import type { MutationCtx, QueryCtx } from "../_generated/server";
import { MAX_DAYS_PER_PROVIDER } from "./scores";
import { rankingDayAt, subtractRankingDays, type Provider, type UsageSnapshot } from "./values";

type DailyTokens = NonNullable<Doc<"deviceUsageSync">["dailyTokens"]>;
type Observation = Pick<UsageSnapshot, "provider" | "rankingDay" | "observedTokens">;
const providers = ["codex", "claude"] as const;

function lastUpload(ctx: QueryCtx, deviceId: Id<"devices">) {
  return ctx.db
    .query("deviceUsageSync")
    .withIndex("by_deviceId", (q) => q.eq("deviceId", deviceId))
    .unique();
}

async function bucketRows(
  ctx: QueryCtx,
  deviceId: Id<"devices">,
  enabled: readonly Provider[],
  day: string,
): Promise<Observation[]> {
  const first = subtractRankingDays(day, MAX_DAYS_PER_PROVIDER - 1);
  const rows = await Promise.all(
    enabled.map((provider) =>
      ctx.db
        .query("usageBuckets")
        .withIndex("by_device_id_and_provider_and_ranking_day", (q) =>
          q
            .eq("deviceId", deviceId)
            .eq("provider", provider)
            .gte("rankingDay", first)
            .lte("rankingDay", day),
        )
        .take(MAX_DAYS_PER_PROVIDER),
    ),
  );
  return rows.flat();
}

function validHistory(upload: Doc<"deviceUsageSync"> | null, day: string) {
  const history = upload?.dailyTokens;
  // An older writer can advance lastSyncedAt without updating the token arrays.
  if (
    !history ||
    history.syncedAt !== upload.lastSyncedAt ||
    rankingDayAt(history.syncedAt) > day ||
    providers.some((p) => history[p].length !== MAX_DAYS_PER_PROVIDER)
  )
    return null;
  return history;
}

export async function deviceObservations(
  ctx: QueryCtx,
  deviceId: Id<"devices">,
  enabled: Provider[],
  day: string,
): Promise<Observation[]> {
  const history = validHistory(await lastUpload(ctx, deviceId), day);
  if (!history) return bucketRows(ctx, deviceId, enabled, day);
  const anchor = rankingDayAt(history.syncedAt);
  const rows: Observation[] = [];
  for (const provider of enabled) {
    for (const [offset, observedTokens] of history[provider].entries()) {
      if (observedTokens !== null) {
        rows.push({ provider, rankingDay: subtractRankingDays(anchor, offset), observedTokens });
      }
    }
  }
  return rows;
}

// Keep the last 30 UTC days on the existing per-device upload record. No extra
// writes or provider filtering. The public totals still use the merged facts.
export async function recordDeviceUpload(
  ctx: MutationCtx,
  deviceId: Id<"devices">,
  paired: boolean,
  committed: Observation[],
  now: number,
) {
  const previous = await lastUpload(ctx, deviceId);
  let dailyTokens: DailyTokens | undefined;
  let initializedHistory = false;
  if (paired) {
    const today = rankingDayAt(now);
    const history = validHistory(previous, today);
    initializedHistory = !history;
    const daysSince = (day: string) => (Date.parse(today) - Date.parse(day)) / 86_400_000;
    const shift = history ? daysSince(rankingDayAt(history.syncedAt)) : 0;
    const advance = (provider: Provider) =>
      Array.from(
        { length: MAX_DAYS_PER_PROVIDER },
        (_, i) => history?.[provider][i - shift] ?? null,
      );
    dailyTokens = { syncedAt: now, codex: advance("codex"), claude: advance("claude") };
    // On the first paired upload, include earlier solo uploads. The indexed
    // reads see the bucket writes from this transaction, including corrections.
    const rows = history ? committed : await bucketRows(ctx, deviceId, providers, today);
    for (const row of rows) {
      const offset = daysSince(row.rankingDay);
      if (offset >= 0 && offset < MAX_DAYS_PER_PROVIDER) {
        dailyTokens[row.provider][offset] = row.observedTokens;
      }
    }
  }
  // A solo upload must discard any old history before the next pairing.
  const values = { deviceId, lastSyncedAt: now, ...(dailyTokens && { dailyTokens }) };
  if (previous) await ctx.db.replace("deviceUsageSync", previous._id, values);
  else await ctx.db.insert("deviceUsageSync", values);
  return { initializedHistory };
}
