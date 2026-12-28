import { v } from "convex/values";

import type { Doc } from "./_generated/dataModel";
import { query, type QueryCtx } from "./_generated/server";
import { requireAuthUser } from "./auth";
import { rejectAuthority } from "./model/authority";
import { deviceObservations } from "./model/deviceUsage";
import { tokenmaxxerForAuthUser, trustedDeviceForSession } from "./model/profile";
import { calculateObservedScore, publicProviders } from "./model/scores";
import {
  apiEquivalentCostValidator,
  assertRankingDay,
  computerPlatformValidator,
  rankingDayAt,
  SCOPES,
  scoreScopeValidator,
  scoreWindowValidator,
  WINDOWS,
  type Provider,
} from "./model/values";

const selection = v.object({
  scope: scoreScopeValidator,
  windowDays: scoreWindowValidator,
});

async function deviceUsage(
  ctx: QueryCtx,
  device: Doc<"devices">,
  providers: Provider[],
  rankingDay: string,
) {
  const buckets = (await deviceObservations(ctx, device._id, providers, rankingDay))
    // Only tokens appear for each computer. The price belongs to the merged total.
    .map((bucket) => ({
      apiEquivalentCost: null,
      observedTokens: bucket.observedTokens,
      provider: bucket.provider,
      rankingDay: bucket.rankingDay,
    }));
  return SCOPES.flatMap((scope) =>
    WINDOWS.map((windowDays) => ({
      observedTokens:
        calculateObservedScore(buckets, scope, windowDays, rankingDay)?.tokenScore ?? null,
      scope,
      windowDays,
    })),
  );
}

// The private breakdown behind the caller's own public scores. It returns null
// when there is nothing to break down: one computer, or no score for the day.
export const current = query({
  args: { rankingDay: v.string() },
  returns: v.union(
    v.null(),
    v.object({
      computers: v.array(
        v.object({
          current: v.boolean(),
          generation: v.number(),
          platform: v.union(computerPlatformValidator, v.null()),
          usage: v.array(selection.extend({ observedTokens: v.union(v.number(), v.null()) })),
        }),
      ),
      total: v.array(
        selection.extend({
          observedTokens: v.number(),
          apiEquivalentCost: apiEquivalentCostValidator,
        }),
      ),
    }),
  ),
  handler: async (ctx, { rankingDay }) => {
    assertRankingDay(rankingDay);
    const authUser = await requireAuthUser(ctx);
    const profile = await tokenmaxxerForAuthUser(ctx, authUser);
    if (!profile) return rejectAuthority();
    const { current: caller, devices } = await trustedDeviceForSession(
      ctx,
      profile,
      authUser.sessionId,
    );
    if (!caller) return rejectAuthority();
    if (devices.length < 2) return null;

    const scores = await ctx.db
      .query("publicUsages")
      .withIndex("by_tokenmaxxer_id", (q) => q.eq("tokenmaxxerId", profile._id))
      .take(SCOPES.length * WINDOWS.length);
    if (
      scores.length < SCOPES.length * WINDOWS.length ||
      scores.some((score) => rankingDayAt(score.computedAt) !== rankingDay)
    ) {
      return null;
    }

    const providers = await publicProviders(ctx, profile._id, devices);
    return {
      computers: await Promise.all(
        [...devices]
          .sort((left, right) => left.generation - right.generation)
          .map(async (device) => ({
            current: device._id === caller._id,
            generation: device.generation,
            platform: device.platform ?? null,
            usage: await deviceUsage(ctx, device, providers, rankingDay),
          })),
      ),
      total: scores.map(({ apiEquivalentCost, scope, tokenScore, windowDays }) => ({
        apiEquivalentCost,
        observedTokens: tokenScore,
        scope,
        windowDays,
      })),
    };
  },
});
