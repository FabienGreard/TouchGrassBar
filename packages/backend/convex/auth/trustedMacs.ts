import { v } from "convex/values";

import { components } from "../_generated/api";
import { trustedDevices } from "../model/profile";
import { freezeTransferDayUsage } from "../model/sync";
import { rankingDayAt } from "../model/values";
import {
  internalMutation,
  internalQuery,
  type MutationCtx,
  type QueryCtx,
} from "../_generated/server";

export async function savedKey(ctx: MutationCtx | QueryCtx, authSubject: string) {
  return ctx.db
    .query("recoveryKeys")
    .withIndex("by_authSubject", (q) => q.eq("authSubject", authSubject))
    .unique();
}

export async function saveKey(
  ctx: MutationCtx,
  authSubject: string,
  digest: string,
  revokedGeneration?: number,
) {
  const prior = await savedKey(ctx, authSubject);
  if (prior) {
    await ctx.db.patch(prior._id, { digest, revokedGeneration });
  } else {
    await ctx.db.insert("recoveryKeys", {
      authSubject,
      digest,
      ...(revokedGeneration === undefined ? {} : { revokedGeneration }),
    });
  }
}

export async function rotateVerifiedKey(
  ctx: MutationCtx,
  authSubject: string,
  passwordHash: string,
  digest: string,
  revokedGeneration?: number,
) {
  const account = await ctx.runMutation(components.betterAuth.adapter.updateOne, {
    input: {
      model: "account",
      where: [
        { field: "userId", value: authSubject },
        { field: "providerId", value: "credential" },
      ],
      update: { password: passwordHash, updatedAt: Date.now() },
    },
  });
  if (!account) throw new Error("Profile credential unavailable");
  await saveKey(ctx, authSubject, digest, revokedGeneration);
}

// Only index credentials that Better Auth has verified. A late sign-in cannot
// overwrite a replacement after recovery.
export const rememberVerifiedKey = internalMutation({
  args: { authSubject: v.string(), digest: v.string() },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const current = await savedKey(ctx, args.authSubject);
    if (current) return current.digest === args.digest;
    await ctx.db.insert("recoveryKeys", args);
    return true;
  },
});

export const findRecoveryId = internalQuery({
  args: { digest: v.string() },
  returns: v.union(v.string(), v.null()),
  handler: async (ctx, { digest }) => {
    const matches = await ctx.db
      .query("recoveryKeys")
      .withIndex("by_digest", (q) => q.eq("digest", digest))
      .take(2);
    if (matches.length !== 1) return null;
    const profile = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_auth_subject", (q) => q.eq("authSubject", matches[0]!.authSubject))
      .unique();
    return profile?.publicId ?? null;
  },
});

const credentialFields = {
  touchGrassId: v.string(),
  installationCredentialDigest: v.string(),
};

export type MacCredential = { touchGrassId: string; installationCredentialDigest: string };

async function authenticateMac(ctx: QueryCtx | MutationCtx, args: MacCredential) {
  const profile = await ctx.db
    .query("tokenmaxxers")
    .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
    .unique();
  if (!profile) return null;
  const devices = await trustedDevices(ctx, profile);
  const current = devices.find(
    (device) => device.installationCredentialDigest === args.installationCredentialDigest,
  );
  if (!current) return null;
  const attempt = profile.recoveryAttemptId ? await ctx.db.get(profile.recoveryAttemptId) : null;
  if (
    attempt?.status === "committed" &&
    attempt.authFinalizedAt === undefined &&
    current._id === attempt.newDeviceId
  )
    return null;
  return { profile, devices, current, attempt };
}

export const macAccess = internalQuery({
  args: credentialFields,
  returns: v.union(
    v.null(),
    v.object({
      authSubject: v.string(),
      digest: v.union(v.null(), v.string()),
      macs: v.array(
        v.object({ generation: v.number(), activatedAt: v.number(), current: v.boolean() }),
      ),
    }),
  ),
  handler: async (ctx, args) => {
    const access = await authenticateMac(ctx, args);
    if (!access) return null;
    const { profile, devices, current } = access;
    const key = await savedKey(ctx, profile.authSubject);
    return {
      authSubject: profile.authSubject,
      digest: key?.digest ?? null,
      macs: devices.map((device) => ({
        generation: device.generation,
        activatedAt: device.createdAt,
        current: device._id === current._id,
      })),
    };
  },
});

export const authorizeMac = internalMutation({
  args: { ...credentialFields, sessionId: v.string(), authSubject: v.string() },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const access = await authenticateMac(ctx, args);
    if (!access || access.profile.authSubject !== args.authSubject) return false;
    const { profile, current } = access;
    if (current._id === profile.activeDeviceId) {
      await ctx.db.patch(profile._id, {
        activeAuthSessionId: args.sessionId,
        authSessionGeneration: current.generation,
      });
    } else {
      await ctx.db.patch(current._id, { linkedSessionId: args.sessionId });
    }
    return true;
  },
});

export const replaceKey = internalMutation({
  args: {
    ...credentialFields,
    newDigest: v.string(),
    passwordHash: v.string(),
    revokeGeneration: v.optional(v.number()),
  },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const access = await authenticateMac(ctx, args);
    if (!access) return false;
    const { profile, current, devices, attempt } = access;
    if (attempt && attempt.authFinalizedAt === undefined) return false;
    const prior = await savedKey(ctx, profile.authSubject);
    const target = devices.find((device) => device.generation === args.revokeGeneration);
    if (prior?.digest === args.newDigest) {
      return !target && prior.revokedGeneration === args.revokeGeneration;
    }
    if (args.revokeGeneration !== undefined && (!target || target._id === current._id))
      return false;

    await rotateVerifiedKey(
      ctx,
      profile.authSubject,
      args.passwordHash,
      args.newDigest,
      args.revokeGeneration,
    );
    await ctx.db.patch(profile._id, { recoveryAttemptId: undefined });
    if (target) {
      const remaining = devices.filter((device) => device._id !== target._id);
      const next = remaining[0]!;
      await ctx.db.patch(target._id, { revokedAt: Date.now(), linkedSessionId: undefined });
      await ctx.db.patch(profile._id, {
        linkedDeviceIds: remaining.slice(1).map((device) => device._id),
        activeDeviceId: next._id,
        authSessionGeneration: next.generation,
        activeAuthSessionId:
          next._id === profile.activeDeviceId
            ? profile.activeAuthSessionId
            : (next.linkedSessionId ?? null),
      });
      if (next.linkedSessionId) await ctx.db.patch(next._id, { linkedSessionId: undefined });
      await freezeTransferDayUsage(ctx, profile._id, [target], next._id, rankingDayAt());
    }
    return true;
  },
});
