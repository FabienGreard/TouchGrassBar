import { v } from "convex/values";

import type { Doc } from "./_generated/dataModel";
import { query, type QueryCtx } from "./_generated/server";
import { requireAuthUser } from "./auth";
import { doomerboard, type DoomerboardKey } from "./model/doomerboard";
import { rejectAuthority } from "./model/authority";
import { tokenmaxxerForAuthUser } from "./model/profile";
import {
  apiEquivalentCostValidator,
  assertRankingDay,
  boardKey,
  MAX_SAVED_TOKENMAXXERS,
  rankingDayAt,
  scoreScopeValidator,
  scoreWindowValidator,
  type ApiEquivalentCost,
} from "./model/values";

const doomerboardRow = v.object({
  apiEquivalentCost: apiEquivalentCostValidator,
  displayName: v.string(),
  rank: v.number(),
  tokenScore: v.number(),
  touchGrassId: v.string(),
});

const CURRENT_GLOBAL_SCAN_LIMIT = 640;
const MAX_GLOBAL_ROWS = 100;
const positiveScoreBounds = {
  lower: {
    inclusive: true,
    key: [-Number.MAX_SAFE_INTEGER, ""] as DoomerboardKey,
  },
  upper: {
    inclusive: true,
    // The first key is the negative Token Score. One is the smallest positive score.
    key: [-1, "\uffff"] as DoomerboardKey,
  },
};
export function rankRows<
  T extends {
    apiEquivalentCost: ApiEquivalentCost | null;
    displayName: string;
    tokenScore: number;
    touchGrassId: string;
  },
>(rows: T[]) {
  const orderedRows = rows
    .filter((row) => row.tokenScore > 0)
    .sort(
      (left, right) =>
        right.tokenScore - left.tokenScore || left.touchGrassId.localeCompare(right.touchGrassId),
    );
  return orderedRows.map((row, index) => ({
    apiEquivalentCost: row.apiEquivalentCost,
    displayName: row.displayName,
    rank: index + 1,
    tokenScore: row.tokenScore,
    touchGrassId: row.touchGrassId,
  }));
}

async function requireDoomerboardProfile(ctx: QueryCtx) {
  const authUser = await requireAuthUser(ctx);
  const tokenmaxxer = await tokenmaxxerForAuthUser(ctx, authUser);
  if (!tokenmaxxer) return rejectAuthority();
  return tokenmaxxer;
}

async function globalRows(
  ctx: QueryCtx,
  scope: Parameters<typeof boardKey>[0],
  windowDays: Parameters<typeof boardKey>[1],
  requestedLimit?: number,
  requiredComputedRankingDay?: string,
) {
  await requireDoomerboardProfile(ctx);
  const limit = Math.min(Math.max(Math.floor(requestedLimit ?? 50), 1), MAX_GLOBAL_ROWS);
  if (Number.isNaN(limit)) return [];
  const { page } = await doomerboard.paginate(ctx, {
    bounds: positiveScoreBounds,
    namespace: boardKey(scope, windowDays),
    order: "asc",
    pageSize: requiredComputedRankingDay === undefined ? limit : CURRENT_GLOBAL_SCAN_LIMIT,
  });
  const rowsById = new Map<Doc<"publicUsages">["_id"], Doc<"publicUsages">>();
  let batchSize = limit;
  let offset = 0;
  while (offset < page.length && rowsById.size < limit) {
    const batch = page.slice(offset, offset + batchSize);
    const candidates = await Promise.all(batch.map((item) => ctx.db.get(item.id)));
    for (const row of candidates) {
      if (
        row !== null &&
        row.tokenScore > 0 &&
        (requiredComputedRankingDay === undefined ||
          rankingDayAt(row.computedAt) === requiredComputedRankingDay)
      ) {
        rowsById.set(row._id, row);
      }
    }
    offset += batch.length;
    // At UTC rollover, many leading rows can still belong to the previous day.
    batchSize = Math.max(MAX_GLOBAL_ROWS, batchSize * 2);
  }
  return rankRows([...rowsById.values()]).slice(0, limit);
}

export const currentGlobal = query({
  args: {
    limit: v.optional(v.number()),
    rankingDay: v.string(),
    scope: v.optional(scoreScopeValidator),
    windowDays: v.optional(scoreWindowValidator),
  },
  returns: v.array(doomerboardRow),
  handler: (ctx, args) => {
    assertRankingDay(args.rankingDay);
    return globalRows(
      ctx,
      args.scope ?? "combined",
      args.windowDays ?? 1,
      args.limit,
      args.rankingDay,
    );
  },
});

export const global = query({
  args: {
    limit: v.optional(v.number()),
    scope: scoreScopeValidator,
    windowDays: scoreWindowValidator,
  },
  returns: v.array(doomerboardRow),
  handler: (ctx, args) => globalRows(ctx, args.scope, args.windowDays, args.limit),
});

async function myTokenmaxxerRows(
  ctx: QueryCtx,
  scope: Parameters<typeof boardKey>[0],
  windowDays: Parameters<typeof boardKey>[1],
  requiredComputedRankingDay?: string,
  includeSelf = false,
) {
  const authUser = await requireAuthUser(ctx);
  const owner = await tokenmaxxerForAuthUser(ctx, authUser);
  if (!owner) return rejectAuthority();
  const added = await ctx.db
    .query("addedTokenmaxxers")
    .withIndex("by_owner_id", (q) => q.eq("ownerId", owner._id))
    .take(MAX_SAVED_TOKENMAXXERS + 1);
  if (added.length > MAX_SAVED_TOKENMAXXERS) {
    throw new Error("My Tokenmaxxers limit exceeded");
  }
  const profileIds = added.map((edge) => edge.addedId);
  if (includeSelf && added.length > 0) profileIds.push(owner._id);
  const candidates = await Promise.all(
    [...new Set(profileIds)].map((tokenmaxxerId) =>
      ctx.db
        .query("publicUsages")
        .withIndex("by_tokenmaxxer_id_and_scope_and_window_days", (q) =>
          q.eq("tokenmaxxerId", tokenmaxxerId).eq("scope", scope).eq("windowDays", windowDays),
        )
        .unique(),
    ),
  );
  const rows = candidates.filter(
    (row): row is Doc<"publicUsages"> =>
      row !== null &&
      (requiredComputedRankingDay === undefined ||
        rankingDayAt(row.computedAt) === requiredComputedRankingDay),
  );
  return {
    rows: rankRows(rows),
    savedTokenmaxxerCount: added.length,
  };
}

export const currentMyTokenmaxxers = query({
  args: {
    includeSelf: v.optional(v.boolean()),
    rankingDay: v.string(),
    scope: scoreScopeValidator,
    windowDays: scoreWindowValidator,
  },
  returns: v.object({
    rows: v.array(doomerboardRow),
    savedTokenmaxxerCount: v.number(),
  }),
  handler: (ctx, args) => {
    assertRankingDay(args.rankingDay);
    return myTokenmaxxerRows(ctx, args.scope, args.windowDays, args.rankingDay, args.includeSelf);
  },
});

export const myTokenmaxxers = query({
  args: {
    scope: scoreScopeValidator,
    windowDays: scoreWindowValidator,
  },
  returns: v.array(doomerboardRow),
  handler: async (ctx, args) => (await myTokenmaxxerRows(ctx, args.scope, args.windowDays)).rows,
});
