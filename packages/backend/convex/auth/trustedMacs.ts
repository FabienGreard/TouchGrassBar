import { v } from "convex/values";

import { components } from "../_generated/api";
import { MAX_TRUSTED_MACS, recoveryBlocksSessions, trustedDevices } from "../model/profile";
import { freezeTransferDayUsage } from "../model/sync";
import { computerPlatformValidator as computerPlatform, rankingDayAt } from "../model/values";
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

async function rotateVerifiedKey(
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
  if (recoveryBlocksSessions(attempt)) return null;
  return { profile, devices, current, attempt };
}

// Record the operating system that a trusted computer reports, so Settings can
// tell computers apart without a computer name.
export const recordPlatform = internalMutation({
  args: { ...credentialFields, platform: computerPlatform },
  returns: v.null(),
  handler: async (ctx, { platform, ...credential }) => {
    const access = await authenticateMac(ctx, credential);
    if (access && access.current.platform !== platform) {
      await ctx.db.patch(access.current._id, { platform });
    }
    return null;
  },
});

export const macAccess = internalQuery({
  args: { ...credentialFields, listAt: v.union(v.number(), v.null()) },
  returns: v.union(
    v.null(),
    v.object({
      authSubject: v.string(),
      digest: v.union(v.null(), v.string()),
      platform: v.union(computerPlatform, v.null()),
      macs: v.array(
        v.object({
          platform: v.union(computerPlatform, v.null()),
          generation: v.number(),
          activatedAt: v.number(),
          current: v.boolean(),
          incomplete: v.boolean(),
          lastSyncedAt: v.union(v.number(), v.null()),
        }),
      ),
    }),
  ),
  handler: async (ctx, args) => {
    const access = await authenticateMac(ctx, args);
    if (!access) return null;
    const { profile, devices, current } = access;
    const now = args.listAt;
    const macs =
      now !== null
        ? await Promise.all(
            devices.map(async ({ createdAt, _id, linked, generation, platform }) => {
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
                activatedAt: createdAt,
                current: _id === current._id,
                generation,
                platform: platform ?? null,
                incomplete:
                  (linked === true && !settings) ||
                  reports.some(
                    (report) =>
                      !report ||
                      report.coverage === "partial" ||
                      report.observedAt < now - 5 * 60_000,
                  ),
                lastSyncedAt: lastSyncedAt ?? null,
              };
            }),
          )
        : [];
    const key = now !== null ? await savedKey(ctx, profile.authSubject) : null;
    return {
      authSubject: profile.authSubject,
      digest: key?.digest ?? null,
      platform: current.platform ?? null,
      macs,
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
    await ctx.db.patch(profile._id, { recoveryAttemptId: undefined, macPairing: undefined });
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
      await freezeTransferDayUsage(ctx, profile._id, [target], next._id, rankingDayAt(), "forget");
    }
    return true;
  },
});

export const claimLinkedMac = internalMutation({
  args: {
    installationDigest: v.string(),
    platform: v.optional(computerPlatform),
    pairingDigest: v.union(v.string(), v.null()),
    touchGrassId: v.string(),
  },
  returns: v.union(
    v.null(),
    v.object({
      activeMacActivatedAt: v.number(),
      activeMacGeneration: v.number(),
      authSubject: v.string(),
      displayName: v.string(),
      touchGrassId: v.string(),
    }),
  ),
  handler: async (ctx, args) => {
    if (!args.pairingDigest) return null;
    const profile = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
      .unique();
    if (!profile?.activeDeviceId) return null;
    const attempt = profile.recoveryAttemptId ? await ctx.db.get(profile.recoveryAttemptId) : null;
    if (attempt && attempt.authFinalizedAt === undefined) return null;
    const devices = await trustedDevices(ctx, profile);
    const primary = devices.find((device) => device._id === profile.activeDeviceId);
    if (!primary) return null;
    const existing = devices.find(
      (device) => device.installationCredentialDigest === args.installationDigest,
    );
    const result = {
      authSubject: profile.authSubject,
      displayName: profile.displayName,
      touchGrassId: profile.publicId,
    };
    if (existing) {
      // A retry after a lost reply must use the same installation secret.
      if (!existing.linked) return null;
      return {
        ...result,
        activeMacGeneration: existing.generation,
        activeMacActivatedAt: existing.createdAt,
      };
    }
    const now = Date.now();
    const pairing = profile.macPairing;
    const generation = (profile.lastIssuedGeneration ?? primary.generation) + 1;
    if (
      !pairing ||
      pairing.expiresAt <= now ||
      pairing.digest !== args.pairingDigest ||
      !devices.some((device) => device._id === pairing.issuer) ||
      devices.length >= MAX_TRUSTED_MACS ||
      !Number.isSafeInteger(generation)
    )
      return null;
    const deviceId = await ctx.db.insert("devices", {
      createdAt: now,
      generation,
      installationCredentialDigest: args.installationDigest,
      lastSeenAt: now,
      linked: true,
      ...(args.platform === undefined ? {} : { platform: args.platform }),
      tokenmaxxerId: profile._id,
      usageBackfillCompletedAt: null,
    });
    await ctx.db.patch(profile._id, {
      macPairing: undefined,
      lastIssuedGeneration: generation,
      linkedDeviceIds: [...(profile.linkedDeviceIds ?? []), deviceId],
    });
    return { ...result, activeMacGeneration: generation, activeMacActivatedAt: now };
  },
});
