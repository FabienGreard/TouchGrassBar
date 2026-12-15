import type { GenericId } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx } from "../_generated/server";
import { trustedDevices } from "./profile";
import { doomerboard, doomerboardKey } from "./doomerboard";
import {
  SCOPES,
  WINDOWS,
  boardKey,
  subtractRankingDays,
  type ApiEquivalentCost,
  type ScoreScope,
  type ScoreWindow,
} from "./values";

const MAX_DAYS_PER_PROVIDER = 30;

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
  const fromDay = subtractRankingDays(asOfDay, windowDays - 1);
  let tokenScore = 0;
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
    tokenScore = checkedAdd(tokenScore, row.observedTokens, "Token Score");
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
  const namespace = boardKey(scope, windowDays);
  const values = {
    boardKey: namespace,
    computedAt: Date.now(),
    displayName: tokenmaxxer.displayName,
    scope,
    tokenScore: score.tokenScore,
    touchGrassId: tokenmaxxer.publicId,
    windowDays,
  };

  if (existing) {
    await ctx.db.patch(existing._id, {
      ...values,
      apiEquivalentCost: score.apiEquivalentCost,
    });
    const key = doomerboardKey(score.tokenScore, tokenmaxxer.publicId);
    const rankUnchanged =
      existing.tokenScore === score.tokenScore &&
      existing.touchGrassId === tokenmaxxer.publicId &&
      existing.boardKey === namespace;
    // Check the exact entry so an unchanged projection can still repair a missing rank.
    const bound = { id: existing._id, inclusive: true, key };
    const indexed =
      rankUnchanged &&
      (await doomerboard.count(ctx, {
        bounds: { lower: bound, upper: bound },
        namespace,
      })) === 1;
    if (!indexed) {
      await doomerboard.replaceOrInsert(
        ctx,
        {
          id: existing._id,
          key: doomerboardKey(existing.tokenScore, existing.touchGrassId),
          namespace: existing.boardKey,
        },
        { key, namespace },
      );
    }
    return;
  }

  const publicUsageId = await ctx.db.insert("publicUsages", {
    ...values,
    apiEquivalentCost: score.apiEquivalentCost,
    tokenmaxxerId: tokenmaxxer._id,
  });
  await doomerboard.insert(ctx, {
    id: publicUsageId,
    key: doomerboardKey(score.tokenScore, tokenmaxxer.publicId),
    namespace,
  });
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
  const settings = await Promise.all(
    devices.map(async (device) => ({
      linked: device.linked,
      setting: await ctx.db
        .query("deviceProviderSettings")
        .withIndex("by_device_id", (q) => q.eq("deviceId", device._id))
        .unique(),
    })),
  );
  const enabledProviders = new Set<string>();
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
  const fromDay = subtractRankingDays(asOfDay, MAX_DAYS_PER_PROVIDER - 1);
  const dailyRows = (
    await Promise.all(
      (["codex", "claude"] as const)
        .filter((provider) => enabledProviders.has(provider))
        .map((provider) =>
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
