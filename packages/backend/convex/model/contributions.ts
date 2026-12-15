import { type Infer, v } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx } from "../_generated/server";
import { assertRankingDay, providerValidator, rankingDayAt, subtractRankingDays } from "./values";

export const contributionBatch = v.object({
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
  { provider, rankingDay, entries }: ContributionBatch,
  today: string,
) {
  assertRankingDay(rankingDay);
  const activation = rankingDayAt(device.createdAt);
  const firstDay = device.generation === 1 ? subtractRankingDays(activation, 29) : activation;
  if (rankingDay > today || rankingDay < firstDay) {
    throw new Error("Usage is outside this Mac's UTC window");
  }
  if (entries.length < 1 || entries.length > 256) {
    throw new Error("Expected between 1 and 256 usage contributions");
  }
  const { tokenmaxxerId } = device;
  const seen = new Set<string>();
  let accountDelta = 0;
  let localDelta = 0;
  for (const { account, key, tokens, superseded } of entries) {
    if (superseded && (provider !== "claude" || account || tokens !== 0)) {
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
    const previous = await ctx.db
      .query("usageContributions")
      .withIndex("by_tokenmaxxerId_provider_rankingDay_key", (q) =>
        q
          .eq("tokenmaxxerId", tokenmaxxerId)
          .eq("provider", provider)
          .eq("rankingDay", rankingDay)
          .eq("key", key),
      )
      .unique();
    if (previous && previous.account !== account) throw new Error("Conflicting usage contribution");
    // Only an explicit supersession stores a zero. A later replay must
    // not add the old message again, even if its original upload was late.
    if (previous?.tokens === 0) continue;
    const delta = tokens - (previous?.tokens ?? 0);
    if (!superseded && delta <= 0) continue;
    if (previous) {
      await ctx.db.patch(previous._id, { tokens });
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
  return accountDelta === 0 && localDelta === 0 ? null : { accountDelta, localDelta };
}
