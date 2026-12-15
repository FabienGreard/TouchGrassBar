import { v } from "convex/values";

import { mutation, query, type MutationCtx } from "./_generated/server";
import { requireAuthUser } from "./auth";
import { rejectAuthority } from "./model/authority";
import {
  activeDevices,
  claimActiveDevice,
  ensureTokenmaxxer,
  macPairingDigest,
  requireActiveDevice,
  revokeDevice,
  tokenmaxxerForAuthUser,
} from "./model/profile";
import { validTouchGrassId } from "./model/touchGrassId";
import { recomputeScores } from "./model/scores";
import { MAX_SAVED_TOKENMAXXERS, rankingDayAt } from "./model/values";

const publicTokenmaxxer = v.object({
  displayName: v.string(),
  touchGrassId: v.string(),
});
const ensuredTokenmaxxer = publicTokenmaxxer.extend({
  activeMacActivatedAt: v.number(),
  activeMacGeneration: v.number(),
});
const addTokenmaxxerOutcome = v.object({
  status: v.union(
    v.literal("added"),
    v.literal("already-added"),
    v.literal("invalid"),
    v.literal("limit-reached"),
    v.literal("not-found"),
    v.literal("self"),
  ),
});

function cleanDisplayName(displayName: string) {
  const cleaned = displayName.trim();
  if (cleaned.length < 1 || cleaned.length > 40) {
    throw new Error("displayName must contain 1-40 characters");
  }
  return cleaned;
}

function touchGrassIdForAuthUser(user: { username?: unknown }) {
  if (typeof user.username !== "string" || !validTouchGrassId(user.username)) {
    return rejectAuthority();
  }
  return user.username;
}

export const ensureProfile = mutation({
  args: {
    displayName: v.string(),
    expectedTouchGrassId: v.string(),
    installationCredential: v.string(),
  },
  returns: ensuredTokenmaxxer,
  handler: async (ctx, args) => {
    const authUser = await requireAuthUser(ctx);
    const touchGrassId = touchGrassIdForAuthUser(authUser);
    if (args.expectedTouchGrassId !== touchGrassId) {
      return rejectAuthority();
    }
    const tokenmaxxer = await ensureTokenmaxxer(
      ctx,
      authUser,
      cleanDisplayName(args.displayName),
      touchGrassId,
    );
    const activeDevice = await claimActiveDevice(
      ctx,
      tokenmaxxer._id,
      args.installationCredential,
      authUser.sessionId,
    );
    if (!activeDevice.linked) {
      await ctx.db.patch(tokenmaxxer._id, {
        activeAuthSessionId: authUser.sessionId,
        authSessionGeneration: activeDevice.generation,
      });
    }
    if (!Number.isSafeInteger(activeDevice.createdAt) || activeDevice.createdAt < 0) {
      return rejectAuthority();
    }
    return {
      activeMacActivatedAt: activeDevice.createdAt,
      activeMacGeneration: activeDevice.generation,
      displayName: tokenmaxxer.displayName,
      touchGrassId: tokenmaxxer.publicId,
    };
  },
});

export const updateDisplayName = mutation({
  args: { displayName: v.string() },
  returns: publicTokenmaxxer,
  handler: async (ctx, args) => {
    const authUser = await requireAuthUser(ctx);
    const tokenmaxxer = await tokenmaxxerForAuthUser(ctx, authUser);
    if (!tokenmaxxer) {
      throw new Error("TouchGrass Profile not found");
    }
    const displayName = cleanDisplayName(args.displayName);
    const publicUsages = await ctx.db
      .query("publicUsages")
      .withIndex("by_tokenmaxxer_id", (q) => q.eq("tokenmaxxerId", tokenmaxxer._id))
      .take(20);
    await ctx.db.patch(tokenmaxxer._id, { displayName });
    for (const publicUsage of publicUsages) {
      await ctx.db.patch(publicUsage._id, { displayName });
    }
    return { displayName, touchGrassId: tokenmaxxer.publicId };
  },
});

export const findByTouchGrassId = query({
  args: { touchGrassId: v.string() },
  returns: v.union(publicTokenmaxxer, v.null()),
  handler: async (ctx, args) => {
    const authUser = await requireAuthUser(ctx);
    if (!(await tokenmaxxerForAuthUser(ctx, authUser))) {
      return rejectAuthority();
    }
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
      .unique();
    return tokenmaxxer
      ? { displayName: tokenmaxxer.displayName, touchGrassId: tokenmaxxer.publicId }
      : null;
  },
});

export const addToMyTokenmaxxers = mutation({
  args: { touchGrassId: v.string() },
  returns: addTokenmaxxerOutcome,
  handler: async (ctx, args) => {
    const authUser = await requireAuthUser(ctx);
    const owner = await tokenmaxxerForAuthUser(ctx, authUser);
    if (!owner) {
      return rejectAuthority();
    }
    if (!validTouchGrassId(args.touchGrassId)) {
      return { status: "invalid" as const };
    }
    const added = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
      .unique();
    if (!added) return { status: "not-found" as const };
    if (added._id === owner._id) return { status: "self" as const };
    const existing = await ctx.db
      .query("addedTokenmaxxers")
      .withIndex("by_owner_id_and_added_id", (q) =>
        q.eq("ownerId", owner._id).eq("addedId", added._id),
      )
      .unique();
    if (existing) return { status: "already-added" as const };
    const saved = await ctx.db
      .query("addedTokenmaxxers")
      .withIndex("by_owner_id", (q) => q.eq("ownerId", owner._id))
      .take(MAX_SAVED_TOKENMAXXERS);
    if (saved.length >= MAX_SAVED_TOKENMAXXERS) {
      return { status: "limit-reached" as const };
    }
    await ctx.db.insert("addedTokenmaxxers", {
      addedId: added._id,
      createdAt: Date.now(),
      ownerId: owner._id,
    });
    return { status: "added" as const };
  },
});

export const removeFromMyTokenmaxxers = mutation({
  args: { touchGrassId: v.string() },
  returns: v.null(),
  handler: async (ctx, args) => {
    const authUser = await requireAuthUser(ctx);
    const owner = await tokenmaxxerForAuthUser(ctx, authUser);
    if (!owner) {
      throw new Error("TouchGrass Profile not found");
    }
    const added = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
      .unique();
    if (!added) {
      return null;
    }
    const edge = await ctx.db
      .query("addedTokenmaxxers")
      .withIndex("by_owner_id_and_added_id", (q) =>
        q.eq("ownerId", owner._id).eq("addedId", added._id),
      )
      .unique();
    if (edge) {
      await ctx.db.delete(edge._id);
    }
    return null;
  },
});

const macCredentials = v.object({
  activeMacGeneration: v.number(),
  installationCredential: v.string(),
});

async function currentMac(ctx: MutationCtx, args: typeof macCredentials.type) {
  return requireActiveDevice(
    ctx,
    await requireAuthUser(ctx),
    args.installationCredential,
    args.activeMacGeneration,
  );
}

export const createMacPairing = mutation({
  args: macCredentials.extend({ pairingCode: v.string() }).fields,
  returns: v.null(),
  handler: async (ctx, args) => {
    const { device, tokenmaxxer } = await currentMac(ctx, args);
    await ctx.db.patch(tokenmaxxer._id, {
      macPairing: {
        digest: await macPairingDigest(args.pairingCode),
        expiresAt: Date.now() + 5 * 60_000,
        issuer: device._id,
      },
    });
    return null;
  },
});

export const listMacs = mutation({
  args: macCredentials.fields,
  returns: v.array(
    v.object({
      createdAt: v.number(),
      current: v.boolean(),
      deviceId: v.id("devices"),
      incomplete: v.boolean(),
      lastSyncedAt: v.union(v.number(), v.null()),
      linked: v.boolean(),
    }),
  ),
  handler: async (ctx, args) => {
    const { device, tokenmaxxer } = await currentMac(ctx, args);
    const devices = await activeDevices(ctx, tokenmaxxer);
    const now = Date.now();
    return Promise.all(
      devices.map(async ({ createdAt, _id, linked }) => {
        const [settings, upload] = await Promise.all([
          ctx.db
            .query("deviceProviderSettings")
            .withIndex("by_device_id", (q) => q.eq("deviceId", _id))
            .unique(),
          ctx.db
            .query("deviceUsageSync")
            .withIndex("by_deviceId", (q) => q.eq("deviceId", _id))
            .unique(),
        ]);
        const reports = await Promise.all(
          (["codex", "claude"] as const)
            .filter((provider) => settings?.[`${provider}Enabled`] !== false)
            .map((provider) =>
              ctx.db
                .query("usageBuckets")
                .withIndex("by_device_id_and_provider_and_ranking_day", (q) =>
                  q
                    .eq("deviceId", _id)
                    .eq("provider", provider)
                    .eq("rankingDay", rankingDayAt(now)),
                )
                .unique(),
            ),
        );
        const lastSyncedAt =
          upload?.lastSyncedAt ??
          (
            await ctx.db
              .query("usageBuckets")
              .withIndex("by_deviceId_syncedAt", (q) => q.eq("deviceId", _id))
              .order("desc")
              .first()
          )?.syncedAt;
        return {
          createdAt,
          current: _id === device._id,
          deviceId: _id,
          incomplete:
            (linked === true && !settings) ||
            reports.some(
              (report) =>
                !report || report.coverage === "partial" || report.observedAt < now - 5 * 60_000,
            ),
          lastSyncedAt: lastSyncedAt ?? null,
          linked: linked ?? false,
        };
      }),
    );
  },
});

export const revokeMac = mutation({
  args: macCredentials.extend({ deviceId: v.id("devices") }).fields,
  returns: v.null(),
  handler: async (ctx, args) => {
    const { device, tokenmaxxer } = await currentMac(ctx, args);
    const target = await ctx.db.get(args.deviceId);
    if (!target || target.tokenmaxxerId !== tokenmaxxer._id || target._id === device._id) {
      return rejectAuthority();
    }
    if (target.revokedAt !== undefined) return null;
    await revokeDevice(ctx, target);
    await ctx.db.patch(tokenmaxxer._id, {
      ...(tokenmaxxer.activeDeviceId === target._id ? { activeAuthSessionId: null } : {}),
      ...(tokenmaxxer.macPairing?.issuer === target._id ? { macPairing: undefined } : {}),
    });
    await recomputeScores(ctx, tokenmaxxer._id, rankingDayAt(Date.now()));
    return null;
  },
});
