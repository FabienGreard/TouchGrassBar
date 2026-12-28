import { type Infer, v } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx } from "../_generated/server";
import { assertRankingDay, providerValidator, rankingDayAt, subtractRankingDays } from "./values";

export const contributionBatch = v.object({
  completedTotal: v.optional(v.number()),
  provider: providerValidator,
  rankingDay: v.string(),
  entries: v.array(
    v.object({
      account: v.boolean(),
      key: v.string(),
      tokens: v.number(),
      superseded: v.optional(v.literal(true)),
    }),
  ),
});

export type ContributionBatch = Infer<typeof contributionBatch>;

// Each key represents either one cumulative account day or one piece of local
// work. Only the increase over the largest copy can change the daily total.
export async function mergeContributions(
  ctx: MutationCtx,
  device: Doc<"devices">,
  { provider, rankingDay, entries, completedTotal }: ContributionBatch,
  today: string,
) {
  assertRankingDay(rankingDay);
  const activation = rankingDayAt(device.createdAt);
  // On recovery day only the baseline-adjusted snapshot can separate old work.
  const beforeWindow =
    device.generation === 1
      ? rankingDay < subtractRankingDays(activation, 29)
      : rankingDay < activation || (rankingDay === activation && !device.linked);
  if (rankingDay > today || beforeWindow) {
    throw new Error("Usage is outside this Mac's UTC window");
  }
  if (entries.length < 1 || entries.length > 256) {
    throw new Error("Expected between 1 and 256 usage contributions");
  }
  const { tokenmaxxerId } = device;
  const seen = new Set<string>();
  let accountDelta = 0;
  let localDelta = 0;
  let retiredDelta = 0;
  for (const { account, key, tokens, superseded } of entries) {
    if (superseded && (account || tokens !== 0)) {
      throw new Error("Invalid message replacement");
    }
    if (
      !/^[0-9a-f]{64}$/.test(key) ||
      seen.has(key) ||
      !Number.isSafeInteger(tokens) ||
      tokens < 0
    ) {
      throw new Error("Invalid usage contribution");
    }
    seen.add(key);
  }
  // Each key is unique in this batch (at most 256). Read them together so
  // another computer has less time to change a bucket during this mutation.
  const previousEntries = await Promise.all(
    entries.map(({ key }) =>
      ctx.db
        .query("usageContributions")
        .withIndex("by_tokenmaxxerId_provider_rankingDay_key", (q) =>
          q
            .eq("tokenmaxxerId", tokenmaxxerId)
            .eq("provider", provider)
            .eq("rankingDay", rankingDay)
            .eq("key", key),
        )
        .unique(),
    ),
  );
  for (const [index, { account, key, tokens, superseded }] of entries.entries()) {
    const previous = previousEntries[index];
    if (previous && previous.account !== account) throw new Error("Conflicting usage contribution");
    // Both providers can retire a local key. A late copy cannot restore it.
    // Only Claude uses retired tokens to correct a fully keyed snapshot.
    // Codex keeps the snapshot as a floor when a legacy count is retired.
    if (previous?.tokens === 0) {
      const known = previous.retiredTokens ?? 0;
      if (provider === "claude" && tokens > known) {
        retiredDelta += tokens - known;
        await ctx.db.patch(previous._id, { retiredTokens: tokens });
      }
      continue;
    }
    const delta = tokens - (previous?.tokens ?? 0);
    if (!superseded && delta <= 0) continue;
    if (previous) {
      const retiredTokens = superseded && provider === "claude" ? previous.tokens : undefined;
      retiredDelta += retiredTokens ?? 0;
      await ctx.db.patch(previous._id, { tokens, retiredTokens });
    } else {
      await ctx.db.insert("usageContributions", {
        tokenmaxxerId,
        provider,
        rankingDay,
        account,
        key,
        tokens,
      });
    }
    if (account) accountDelta += delta;
    else localDelta += delta;
    if (!Number.isSafeInteger(accountDelta) || !Number.isSafeInteger(localDelta)) {
      throw new Error("Daily usage exceeds the safe integer range");
    }
  }
  if (completedTotal !== undefined) {
    if (
      provider !== "claude" ||
      entries.some((entry) => entry.account) ||
      !Number.isSafeInteger(completedTotal) ||
      completedTotal < 0
    ) {
      throw new Error("Invalid completed Claude total");
    }
    const bucket = await ctx.db
      .query("usageBuckets")
      .withIndex("by_device_id_and_provider_and_ranking_day", (q) =>
        q.eq("deviceId", device._id).eq("provider", provider).eq("rankingDay", rankingDay),
      )
      .unique();
    if (bucket && !bucket.keyed && bucket.observedTokens === completedTotal) {
      await ctx.db.patch(bucket._id, { keyed: true });
      return { accountDelta, localDelta, retiredDelta };
    }
  }
  return accountDelta === 0 && localDelta === 0 && retiredDelta === 0
    ? null
    : { accountDelta, localDelta, retiredDelta };
}
