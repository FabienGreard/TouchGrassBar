import type { GenericId } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx, QueryCtx } from "../_generated/server";
import { MAX_TRUSTED_MACS, trustedDevices } from "./profile";
import {
  SCOPES,
  WINDOWS,
  boardKey,
  rankingDayAt,
  sameApiEquivalentCost,
  subtractRankingDays,
  type ApiEquivalentCost,
  type Provider,
  type ScoreScope,
  type ScoreWindow,
} from "./values";

export const MAX_DAYS_PER_PROVIDER = 30;

type CalculatedScore = {
  apiEquivalentCost: ApiEquivalentCost | null;
  tokenScore: number;
};

type DailyUsageRow = {
  apiEquivalentCost: ApiEquivalentCost | null;
  observedTokens: number;
  provider: string;
  rankingDay: string;
};

function checkedAdd(left: number, right: number, field: string) {
  const sum = left + right;
  if (!Number.isSafeInteger(sum)) {
    throw new Error(`${field} exceeds the safe integer range`);
  }
  return sum;
}

function weakestQuality(
  left: ApiEquivalentCost["quality"],
  right: ApiEquivalentCost["quality"],
): ApiEquivalentCost["quality"] {
  if (left === "modeled" || right === "modeled") return "modeled";
  if (left === "local-only" || right === "local-only") return "local-only";
  return "reconciled";
}

export function calculateScore(
  rows: DailyUsageRow[],
  scope: ScoreScope,
  windowDays: ScoreWindow,
  asOfDay: string,
): CalculatedScore {
  return (
    calculateObservedScore(rows, scope, windowDays, asOfDay) ?? {
      apiEquivalentCost: null,
      tokenScore: 0,
    }
  );
}

// A computer with no upload for this selection has no measured token count.
export function calculateObservedScore(
  rows: DailyUsageRow[],
  scope: ScoreScope,
  windowDays: ScoreWindow,
  asOfDay: string,
): CalculatedScore | null {
  const fromDay = subtractRankingDays(asOfDay, windowDays - 1);
  let tokenScore: number | null = null;
  let costMicros = 0;
  let coveredTokenPercent = 0;
  let quality: ApiEquivalentCost["quality"] = "reconciled";
  let hasPricedEvidence = false;
  let hasUnpricedTokens = false;
  const pricingBases = new Set<string>();

  for (const row of rows) {
    if (row.rankingDay < fromDay || row.rankingDay > asOfDay) {
      continue;
    }
    if (scope !== "combined" && row.provider !== scope) {
      continue;
    }
    tokenScore = checkedAdd(tokenScore ?? 0, row.observedTokens, "Token Score");
    const cost = row.apiEquivalentCost;
    if (!cost) {
      hasUnpricedTokens ||= row.observedTokens > 0;
      continue;
    }
    if (row.observedTokens === 0) {
      continue;
    }
    hasPricedEvidence = true;
    costMicros = checkedAdd(costMicros, cost.micros, "API-equivalent cost");
    pricingBases.add(cost.pricingBasis);
    quality = weakestQuality(quality, cost.quality);
    const coveragePercent = cost.quality === "modeled" ? cost.coveragePercent : 100;
    if (coveragePercent === null) {
      throw new Error("Modeled cost is missing its coverage");
    }
    coveredTokenPercent += coveragePercent * row.observedTokens;
  }

  if (tokenScore === null) return null;
  if (!hasPricedEvidence) {
    return {
      apiEquivalentCost: null,
      tokenScore,
    };
  }
  if (hasUnpricedTokens) quality = "modeled";
  const coveragePercent =
    quality === "modeled"
      ? tokenScore > 0
        ? Math.min(Math.max(coveredTokenPercent / tokenScore, 0), 100)
        : 100
      : null;
  const apiEquivalentCost: ApiEquivalentCost = {
    coveragePercent,
    micros: costMicros,
    pricingBasis: [...pricingBases].sort().join(" + "),
    quality,
  };

  return {
    apiEquivalentCost,
    tokenScore,
  };
}

type DayForPricing = Omit<Doc<"userDailyUsage">, "_id" | "_creationTime" | "mergedPrice">;

// Keep the stored daily amount strict for recovery. A public estimate can also
// show the priced part of a merged day, including days recorded by older apps.
export async function estimateMergedPrice(
  ctx: MutationCtx,
  day: DayForPricing,
  devices: Doc<"devices">[],
) {
  if (day.apiEquivalentCost || !day.observedTokens || day.recoveryBaseline || day.retiredTokens)
    return;
  if (!day.localTokens && !day.accountTokens && devices.length < 2) return;
  return {
    cost: await calculateMergedDayCost(ctx, day, devices),
    deviceIds: devices.map((device) => device._id),
    updatedAt: day.updatedAt,
  };
}

async function mergedDayCost(
  ctx: MutationCtx,
  day: Doc<"userDailyUsage">,
  devices: Doc<"devices">[],
): Promise<ApiEquivalentCost | null> {
  // Reuse a day's estimate (including no price) only while both the
  // source row and the set of trusted computers are unchanged.
  const previous = day.mergedPrice;
  if (
    previous &&
    previous.updatedAt === day.updatedAt &&
    previous.deviceIds.length === devices.length &&
    previous.deviceIds.every((id, i) => id === devices[i]?._id)
  ) {
    return previous.cost;
  }
  const mergedPrice = await estimateMergedPrice(ctx, day, devices);
  if (!mergedPrice) return null;
  await ctx.db.patch(day._id, { mergedPrice });
  return mergedPrice.cost;
}

async function calculateMergedDayCost(
  ctx: MutationCtx,
  day: DayForPricing,
  devices: Doc<"devices">[],
): Promise<ApiEquivalentCost | null> {
  const total = day.observedTokens;
  const copies = await ctx.db
    .query("usageBuckets")
    .withIndex("by_tokenmaxxerId_provider_rankingDay_linked_keyed_observedTokens", (q) =>
      q
        .eq("tokenmaxxerId", day.tokenmaxxerId)
        .eq("provider", day.provider)
        .eq("rankingDay", day.rankingDay),
    )
    .take(MAX_TRUSTED_MACS + 1);
  // Skip truncated sets, recovery segments and late transfers.
  if (copies.length > MAX_TRUSTED_MACS || copies.filter((b) => !b.linked).length > 1) return null;
  for (const copy of copies) {
    const device = devices.find((d) => d._id === copy.deviceId);
    if (
      !device ||
      (device.generation > 1 &&
        rankingDayAt(device.createdAt) === day.rankingDay &&
        rankingDayAt(copy.syncedAt) !== day.rankingDay)
    ) {
      return null;
    }
  }

  // An unpriced primary can tie a priced copy of the same work.
  for (const copy of copies) {
    if (copy.observedTokens !== total) continue;
    const cost = copy.apiEquivalentCost ?? copy.retainedApiEquivalentCost;
    if (cost) return cost;
  }

  // Completed Claude batches confirm the per-Mac totals. Combine them only
  // when their sum reconciles with the distinct message count for this day.
  if (
    day.provider === "claude" &&
    day.localTokens === total &&
    !day.accountTokens &&
    copies.length > 1 &&
    copies.every((b) => b.keyed) &&
    copies.reduce((sum, b) => sum + b.observedTokens, 0) === total
  ) {
    // Keys are scoped to the Profile. The server cannot prove which Mac
    // owned each message, so a sum across Macs is still an estimate.
    const cost = calculateScore(copies, day.provider, 1, day.rankingDay).apiEquivalentCost;
    return cost && { ...cost, quality: "modeled", coveragePercent: cost.coveragePercent ?? 100 };
  }

  // Copies can overlap. Use one current price, without charging for the gap.
  let best: Doc<"usageBuckets"> | undefined;
  for (const copy of copies) {
    if (
      copy.apiEquivalentCost &&
      copy.observedTokens < total &&
      copy.observedTokens > (best?.observedTokens ?? 0)
    ) {
      best = copy;
    }
  }
  if (!best?.apiEquivalentCost) return null;
  const cost = best.apiEquivalentCost;
  return {
    ...cost,
    quality: "modeled",
    coveragePercent: ((cost.coveragePercent ?? 100) * best.observedTokens) / total,
  };
}

async function upsertPublicUsage(
  ctx: MutationCtx,
  tokenmaxxer: {
    _id: GenericId<"tokenmaxxers">;
    displayName: string;
    publicId: string;
  },
  scope: ScoreScope,
  windowDays: ScoreWindow,
  score: CalculatedScore,
  publicUsages: Doc<"publicUsages">[],
) {
  const existing = publicUsages.find((row) => row.scope === scope && row.windowDays === windowDays);

  const values = {
    apiEquivalentCost: score.apiEquivalentCost,
    boardKey: boardKey(scope, windowDays),
    computedAt: Date.now(),
    displayName: tokenmaxxer.displayName,
    scope,
    tokenScore: score.tokenScore,
    tokenmaxxerId: tokenmaxxer._id,
    touchGrassId: tokenmaxxer.publicId,
    windowDays,
  };

  if (existing) {
    // Readers check the UTC day. Keep unchanged scores stable until rollover.
    if (
      existing.tokenScore === values.tokenScore &&
      sameApiEquivalentCost(existing.apiEquivalentCost, values.apiEquivalentCost) &&
      existing.boardKey === values.boardKey &&
      existing.displayName === values.displayName &&
      existing.touchGrassId === values.touchGrassId &&
      rankingDayAt(existing.computedAt) === rankingDayAt(values.computedAt)
    ) {
      return;
    }
    await ctx.db.replace("publicUsages", existing._id, values);
  } else {
    await ctx.db.insert("publicUsages", values);
  }
}

// A provider contributes to the public scores while any trusted computer enables it.
export async function publicProviders(
  ctx: MutationCtx | QueryCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  devices: Doc<"devices">[],
): Promise<Provider[]> {
  const settings = await Promise.all(
    devices.map(async (device) => ({
      linked: device.linked,
      setting: await ctx.db
        .query("deviceProviderSettings")
        .withIndex("by_device_id", (q) => q.eq("deviceId", device._id))
        .unique(),
    })),
  );
  const enabledProviders = new Set<Provider>();
  for (const { linked, setting } of settings) {
    // Only the original Mac can use the default settings from older versions.
    if (linked && !setting) continue;
    if (setting && setting.tokenmaxxerId !== tokenmaxxerId) {
      throw new Error("provider settings owner is invalid");
    }
    if (setting?.codexEnabled !== false) enabledProviders.add("codex");
    if (setting?.claudeEnabled !== false) enabledProviders.add("claude");
  }
  if (devices.length === 0) {
    enabledProviders.add("codex");
    enabledProviders.add("claude");
  }
  return [...enabledProviders];
}

export async function recomputeScores(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  asOfDay: string,
) {
  const tokenmaxxer = await ctx.db.get(tokenmaxxerId);
  if (!tokenmaxxer) {
    throw new Error("Tokenmaxxer no longer exists");
  }
  const devices = await trustedDevices(ctx, tokenmaxxer);
  return recomputeProfileScores(ctx, tokenmaxxer, devices, asOfDay);
}

export async function recomputeProfileScores(
  ctx: MutationCtx,
  tokenmaxxer: Doc<"tokenmaxxers">,
  devices: Doc<"devices">[],
  asOfDay: string,
) {
  const tokenmaxxerId = tokenmaxxer._id;
  const enabledProviders = await publicProviders(ctx, tokenmaxxerId, devices);
  const fromDay = subtractRankingDays(asOfDay, MAX_DAYS_PER_PROVIDER - 1);
  const dailyRows = (
    await Promise.all(
      enabledProviders.map((provider) =>
        ctx.db
          .query("userDailyUsage")
          .withIndex("by_tokenmaxxer_id_and_provider_and_ranking_day", (q) =>
            q
              .eq("tokenmaxxerId", tokenmaxxerId)
              .eq("provider", provider)
              .gte("rankingDay", fromDay)
              .lte("rankingDay", asOfDay),
          )
          .take(MAX_DAYS_PER_PROVIDER),
      ),
    )
  ).flat();
  await Promise.all(
    dailyRows.map(async (row) => {
      row.apiEquivalentCost ??= await mergedDayCost(ctx, row, devices);
    }),
  );
  const publicUsages = await ctx.db
    .query("publicUsages")
    .withIndex("by_tokenmaxxer_id", (q) => q.eq("tokenmaxxerId", tokenmaxxer._id))
    .take(20);
  const overview = [];
  for (const scope of SCOPES) {
    for (const windowDays of WINDOWS) {
      const score = calculateScore(dailyRows, scope, windowDays, asOfDay);
      await upsertPublicUsage(ctx, tokenmaxxer, scope, windowDays, score, publicUsages);
      overview.push({
        apiEquivalentCost: score.apiEquivalentCost,
        scope,
        tokenScore: score.tokenScore,
        windowDays,
      });
    }
  }

  return overview;
}
