import { v } from "convex/values";

import { internal } from "../_generated/api";
import { internalMutation, internalQuery, type MutationCtx } from "../_generated/server";
import {
  installationCredentialDigest,
  profileSessionIsAuthorized,
  trustedDevices,
  MAX_TRUSTED_MACS,
} from "../model/profile";
import { rateLimiter } from "../model/rateLimits";
import { freezeTransferDayUsage } from "../model/sync";
import { rotateVerifiedKey, saveKey, savedKey } from "./trustedMacs";
import { rankingDayAt } from "../model/values";

const RECOVERY_ATTEMPT_LIFETIME_MS = 5 * 60 * 1_000;
const RECOVERY_COMMIT_GRACE_MS = 60 * 1_000;
const RECOVERY_AUTH_FINALIZATION_LEASE_MS = 60 * 1_000;
const MAX_SAFE_GENERATION = Number.MAX_SAFE_INTEGER;

const recoveryCommitResult = v.object({
  activeMacActivatedAt: v.number(),
  activeMacGeneration: v.number(),
  authFinalized: v.boolean(),
  preserveSessions: v.boolean(),
  displayName: v.string(),
  touchGrassId: v.string(),
});
const recoveryAttemptArgs = v.object({
  attemptDigest: v.string(),
  authSubject: v.string(),
});
const recoveryAuthFinalizationArgs = recoveryAttemptArgs.extend({ claim: v.string() });

async function recoveryAttemptByDigest(ctx: MutationCtx, attemptDigest: string) {
  return ctx.db
    .query("profileRecoveryAttempts")
    .withIndex("by_attempt_digest", (query) => query.eq("attemptDigest", attemptDigest))
    .unique();
}

export const prepareRecoveryAttempt = internalMutation({
  args: recoveryAttemptArgs.extend({
    mode: v.optional(v.union(v.literal("add"), v.literal("recover"))),
    touchGrassId: v.string(),
  }).fields,
  returns: v.union(v.object({ expectedGeneration: v.number(), expiresAt: v.number() }), v.null()),
  handler: async (ctx, args) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_auth_subject", (query) => query.eq("authSubject", args.authSubject))
      .unique();
    if (!tokenmaxxer?.activeDeviceId || tokenmaxxer.publicId !== args.touchGrassId) {
      return null;
    }
    const activeDevice = await ctx.db.get(tokenmaxxer.activeDeviceId);
    if (
      !activeDevice ||
      activeDevice.tokenmaxxerId !== tokenmaxxer._id ||
      activeDevice.revokedAt !== undefined
    ) {
      return null;
    }
    const generation = tokenmaxxer.lastIssuedGeneration ?? activeDevice.generation;
    const existing = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (
      existing &&
      ((existing.mode ?? "recover") !== (args.mode ?? "recover") ||
        existing.tokenmaxxerId !== tokenmaxxer._id)
    )
      return null;
    if (tokenmaxxer.recoveryAttemptId !== undefined) {
      const activeAttempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
      if (
        activeAttempt?.status === "committed" &&
        activeAttempt.authFinalizedAt === undefined &&
        existing?._id !== activeAttempt._id
      ) {
        return null;
      }
    }
    if (existing) {
      if (existing.status === "committed" && tokenmaxxer.recoveryAttemptId === existing._id) {
        const expiresAt = Date.now() + RECOVERY_ATTEMPT_LIFETIME_MS;
        await ctx.db.patch(existing._id, { expiresAt });
        await ctx.scheduler.runAt(expiresAt, internal.auth.profileRecovery.expireRecoveryAttempt, {
          recoveryAttemptId: existing._id,
        });
        return {
          expectedGeneration: existing.expectedGeneration,
          expiresAt,
        };
      }
      if (
        ((existing.status === "prepared" && existing.expiresAt <= Date.now()) ||
          (existing.status === "committing" && tokenmaxxer.recoveryAttemptId === existing._id)) &&
        existing.expectedDeviceId === activeDevice._id &&
        existing.expectedGeneration === generation
      ) {
        const expiresAt = Date.now() + RECOVERY_ATTEMPT_LIFETIME_MS;
        await ctx.db.patch(existing._id, { expiresAt });
        await ctx.scheduler.runAt(expiresAt, internal.auth.profileRecovery.expireRecoveryAttempt, {
          recoveryAttemptId: existing._id,
        });
        return { expectedGeneration: existing.expectedGeneration, expiresAt };
      }
      if (
        existing.tokenmaxxerId !== tokenmaxxer._id ||
        existing.expectedDeviceId !== activeDevice._id ||
        existing.expectedGeneration !== generation ||
        existing.status !== "prepared" ||
        existing.expiresAt <= Date.now()
      ) {
        return null;
      }
      return {
        expectedGeneration: existing.expectedGeneration,
        expiresAt: existing.expiresAt,
      };
    }

    if (args.mode === "add" && (tokenmaxxer.linkedDeviceIds?.length ?? 0) + 1 >= MAX_TRUSTED_MACS)
      return null;
    const expiresAt = Date.now() + RECOVERY_ATTEMPT_LIFETIME_MS;
    const recoveryAttemptId = await ctx.db.insert("profileRecoveryAttempts", {
      attemptDigest: args.attemptDigest,
      expectedDeviceId: activeDevice._id,
      expectedGeneration: generation,
      mode: args.mode ?? "recover",
      expiresAt,
      status: "prepared",
      tokenmaxxerId: tokenmaxxer._id,
    });
    await ctx.scheduler.runAt(expiresAt, internal.auth.profileRecovery.expireRecoveryAttempt, {
      recoveryAttemptId,
    });
    return { expectedGeneration: generation, expiresAt };
  },
});

export const claimRecoveryAttempt = internalMutation({
  args: recoveryAttemptArgs.extend({
    currentRecoveryKeyIsValid: v.boolean(),
    currentRecoveryKeyDigest: v.string(),
    installationCredentialDigest: v.string(),
    replacementRecoveryKeyDigest: v.string(),
    replacementReusesCurrentKey: v.boolean(),
  }).fields,
  returns: v.union(v.boolean(), v.literal("rate-limited")),
  handler: async (ctx, args) => {
    const attempt = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (!attempt) return false;
    const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
    if (
      !tokenmaxxer ||
      tokenmaxxer.authSubject !== args.authSubject ||
      !tokenmaxxer.activeDeviceId
    ) {
      return false;
    }
    if (attempt.status === "committed") {
      return (
        tokenmaxxer.recoveryAttemptId === attempt._id &&
        attempt.installationCredentialDigest === args.installationCredentialDigest &&
        attempt.replacementRecoveryKeyDigest === args.replacementRecoveryKeyDigest
      );
    }
    if (!args.currentRecoveryKeyIsValid || args.replacementReusesCurrentKey) return false;
    const key = await savedKey(ctx, args.authSubject);
    if (key && key.digest !== args.currentRecoveryKeyDigest) return false;
    const devices = await trustedDevices(ctx, tokenmaxxer);
    if (
      devices.some(
        (device) => device.installationCredentialDigest === args.installationCredentialDigest,
      ) ||
      (attempt.mode === "add" && devices.length >= MAX_TRUSTED_MACS)
    )
      return false;
    if (
      attempt.expiresAt <= Date.now() ||
      tokenmaxxer.activeDeviceId !== attempt.expectedDeviceId
    ) {
      return false;
    }
    const activeDevice = await ctx.db.get(tokenmaxxer.activeDeviceId);
    if (
      !activeDevice ||
      activeDevice.revokedAt !== undefined ||
      (tokenmaxxer.lastIssuedGeneration ?? activeDevice.generation) !== attempt.expectedGeneration
    ) {
      return false;
    }
    if (tokenmaxxer.recoveryAttemptId) {
      if (tokenmaxxer.recoveryAttemptId === attempt._id) {
        return (
          attempt.installationCredentialDigest === args.installationCredentialDigest &&
          attempt.replacementRecoveryKeyDigest === args.replacementRecoveryKeyDigest
        );
      }
      const previousAttempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
      if (
        !previousAttempt ||
        previousAttempt.status !== "committed" ||
        previousAttempt.authFinalizedAt === undefined ||
        previousAttempt.expectedGeneration >= attempt.expectedGeneration
      ) {
        return false;
      }
    }
    const limit = await rateLimiter.limit(ctx, "successfulProfileRecovery", {
      key: String(tokenmaxxer._id),
    });
    if (!limit.ok) return "rate-limited" as const;
    await ctx.db.patch(attempt._id, {
      installationCredentialDigest: args.installationCredentialDigest,
      replacementRecoveryKeyDigest: args.replacementRecoveryKeyDigest,
      status: "committing",
    });
    await ctx.db.patch(tokenmaxxer._id, { recoveryAttemptId: attempt._id });
    return true;
  },
});

export const commitRecoveryAttempt = internalMutation({
  args: recoveryAttemptArgs.extend({
    installationCredential: v.string(),
    passwordHash: v.optional(v.string()),
  }).fields,
  returns: v.union(recoveryCommitResult, v.null()),
  handler: async (ctx, args) => {
    const attempt = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (!attempt) return null;
    const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
    if (
      !tokenmaxxer ||
      tokenmaxxer.authSubject !== args.authSubject ||
      tokenmaxxer.recoveryAttemptId !== attempt._id ||
      attempt.installationCredentialDigest !==
        (await installationCredentialDigest(args.installationCredential))
    ) {
      return null;
    }
    if (attempt.status === "committed") {
      if (attempt.activatedAt === undefined || attempt.newDeviceId === undefined) {
        return null;
      }
      return {
        activeMacActivatedAt: attempt.activatedAt,
        activeMacGeneration: attempt.expectedGeneration + 1,
        authFinalized: attempt.authFinalizedAt !== undefined,
        preserveSessions: attempt.mode === "add",
        displayName: tokenmaxxer.displayName,
        touchGrassId: tokenmaxxer.publicId,
      };
    }
    if (
      attempt.status !== "committing" ||
      tokenmaxxer.activeDeviceId !== attempt.expectedDeviceId ||
      attempt.expectedGeneration >= MAX_SAFE_GENERATION
    ) {
      return null;
    }
    const oldDevice = await ctx.db.get(attempt.expectedDeviceId);
    if (
      !oldDevice ||
      oldDevice.revokedAt !== undefined ||
      (tokenmaxxer.lastIssuedGeneration ?? oldDevice.generation) !== attempt.expectedGeneration
    ) {
      return null;
    }
    // Adding a Mac has no old sessions to delete. Rotate the key in this
    // transaction so losing the new Mac cannot block the remaining owners.
    if (attempt.mode === "add") {
      if (!args.passwordHash || !attempt.replacementRecoveryKeyDigest) return null;
      await rotateVerifiedKey(
        ctx,
        args.authSubject,
        args.passwordHash,
        attempt.replacementRecoveryKeyDigest,
      );
    }
    const activatedAt = Date.now();
    const generation = attempt.expectedGeneration + 1;
    const newDeviceId = await ctx.db.insert("devices", {
      createdAt: activatedAt,
      generation,
      ...(attempt.mode === "add"
        ? { sharedGeneration: oldDevice.sharedGeneration ?? oldDevice.generation }
        : {}),
      installationCredentialDigest: await installationCredentialDigest(args.installationCredential),
      lastSeenAt: activatedAt,
      tokenmaxxerId: tokenmaxxer._id,
      usageBackfillCompletedAt: null,
    });
    const preserveSessions = attempt.mode === "add";
    const devices = await trustedDevices(ctx, tokenmaxxer);
    if (preserveSessions) {
      await ctx.db.patch(oldDevice._id, {
        linkedSessionId: tokenmaxxer.activeAuthSessionId ?? undefined,
      });
    } else {
      for (const device of devices) {
        await ctx.db.patch(device._id, { revokedAt: activatedAt, linkedSessionId: undefined });
      }
    }
    await ctx.db.patch(tokenmaxxer._id, {
      linkedDeviceIds: preserveSessions ? devices.map((device) => device._id) : undefined,
      lastIssuedGeneration: generation,
      activeAuthSessionId: null,
      activeDeviceId: newDeviceId,
      authSessionGeneration: generation,
    });
    if (!preserveSessions)
      await freezeTransferDayUsage(
        ctx,
        tokenmaxxer._id,
        devices,
        newDeviceId,
        rankingDayAt(activatedAt),
      );
    await ctx.db.patch(attempt._id, {
      activatedAt,
      committedAt: activatedAt,
      ...(preserveSessions ? { authFinalizedAt: activatedAt } : {}),
      newDeviceId,
      status: "committed",
    });
    return {
      activeMacActivatedAt: activatedAt,
      activeMacGeneration: generation,
      authFinalized: preserveSessions,
      preserveSessions,
      displayName: tokenmaxxer.displayName,
      touchGrassId: tokenmaxxer.publicId,
    };
  },
});

export const claimRecoveryAuthFinalization = internalMutation({
  args: recoveryAuthFinalizationArgs.fields,
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const attempt = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (!attempt || attempt.status !== "committed") return false;
    const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
    if (
      !tokenmaxxer ||
      tokenmaxxer.authSubject !== args.authSubject ||
      tokenmaxxer.recoveryAttemptId !== attempt._id ||
      attempt.authFinalizedAt !== undefined ||
      (attempt.authFinalizationLeaseExpiresAt !== undefined &&
        attempt.authFinalizationLeaseExpiresAt > Date.now() &&
        attempt.authFinalizationClaim !== args.claim)
    ) {
      return false;
    }
    await ctx.db.patch(attempt._id, {
      authFinalizationClaim: args.claim,
      authFinalizationLeaseExpiresAt: Date.now() + RECOVERY_AUTH_FINALIZATION_LEASE_MS,
    });
    return true;
  },
});

export const finalizeRecoveryAuth = internalMutation({
  args: recoveryAuthFinalizationArgs.fields,
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const attempt = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (!attempt || attempt.status !== "committed") return false;
    const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
    if (
      !tokenmaxxer ||
      tokenmaxxer.authSubject !== args.authSubject ||
      tokenmaxxer.recoveryAttemptId !== attempt._id ||
      attempt.authFinalizationClaim !== args.claim
    ) {
      return false;
    }
    if (attempt.authFinalizedAt === undefined) {
      if (!attempt.replacementRecoveryKeyDigest) return false;
      await saveKey(ctx, args.authSubject, attempt.replacementRecoveryKeyDigest);
      await ctx.db.patch(attempt._id, {
        authFinalizationClaim: undefined,
        authFinalizationLeaseExpiresAt: undefined,
        authFinalizedAt: Date.now(),
      });
    }
    return true;
  },
});

export const releaseRecoveryAuthFinalization = internalMutation({
  args: recoveryAuthFinalizationArgs.fields,
  returns: v.null(),
  handler: async (ctx, args) => {
    const attempt = await recoveryAttemptByDigest(ctx, args.attemptDigest);
    if (!attempt || attempt.status !== "committed") return null;
    const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
    if (
      tokenmaxxer?.authSubject === args.authSubject &&
      tokenmaxxer.recoveryAttemptId === attempt._id &&
      attempt.authFinalizedAt === undefined &&
      attempt.authFinalizationClaim === args.claim
    ) {
      await ctx.db.patch(attempt._id, {
        authFinalizationClaim: undefined,
        authFinalizationLeaseExpiresAt: undefined,
      });
    }
    return null;
  },
});

export const recoveryAuthPending = internalQuery({
  args: { touchGrassId: v.string() },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (query) => query.eq("publicId", args.touchGrassId))
      .unique();
    if (!tokenmaxxer?.recoveryAttemptId) return false;
    const attempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
    return attempt?.status === "committed" && attempt.authFinalizedAt === undefined;
  },
});

export const authorizeProfileSession = internalMutation({
  args: {
    digest: v.string(),
    activeMacGeneration: v.number(),
    authSubject: v.string(),
    sessionId: v.string(),
    touchGrassId: v.string(),
  },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (query) => query.eq("publicId", args.touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId || tokenmaxxer.authSubject !== args.authSubject) {
      return false;
    }
    if (tokenmaxxer.recoveryAttemptId) {
      const attempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
      if (attempt?.status === "committed" && attempt.authFinalizedAt === undefined) {
        return false;
      }
    }
    const activeDevice = await ctx.db.get(tokenmaxxer.activeDeviceId);
    if (
      activeDevice?.tokenmaxxerId !== tokenmaxxer._id ||
      activeDevice.revokedAt !== undefined ||
      activeDevice.generation !== args.activeMacGeneration
    ) {
      return false;
    }
    const key = await savedKey(ctx, args.authSubject);
    if (key && key.digest !== args.digest) return false;
    if (!key) await saveKey(ctx, args.authSubject, args.digest);
    await ctx.db.patch(tokenmaxxer._id, {
      activeAuthSessionId: args.sessionId,
      authSessionGeneration: args.activeMacGeneration,
    });
    return true;
  },
});

export const profileSessionAuthorized = internalQuery({
  args: { authSubject: v.string(), sessionId: v.string() },
  returns: v.boolean(),
  handler: (ctx, args) => profileSessionIsAuthorized(ctx, args.authSubject, args.sessionId),
});

export const profileAuthGeneration = internalQuery({
  args: { touchGrassId: v.string() },
  returns: v.union(v.number(), v.null()),
  handler: async (ctx, args) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (query) => query.eq("publicId", args.touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId) return null;
    const device = await ctx.db.get(tokenmaxxer.activeDeviceId);
    return device?.tokenmaxxerId === tokenmaxxer._id && device.revokedAt === undefined
      ? device.generation
      : null;
  },
});

export const expireRecoveryAttempt = internalMutation({
  args: { recoveryAttemptId: v.id("profileRecoveryAttempts") },
  returns: v.null(),
  handler: async (ctx, args): Promise<null> => {
    const attempt = await ctx.db.get(args.recoveryAttemptId);
    if (!attempt || attempt.status === "committed") return null;
    const removeAt =
      attempt.status === "committing"
        ? attempt.expiresAt + RECOVERY_COMMIT_GRACE_MS
        : attempt.expiresAt;
    if (removeAt > Date.now()) {
      await ctx.scheduler.runAt(
        removeAt,
        internal.auth.profileRecovery.expireRecoveryAttempt,
        args,
      );
      return null;
    }
    if (attempt.status === "committing") {
      const tokenmaxxer = await ctx.db.get(attempt.tokenmaxxerId);
      if (tokenmaxxer?.recoveryAttemptId === attempt._id) {
        await ctx.db.patch(tokenmaxxer._id, {
          recoveryAttemptId: undefined,
        });
      }
    }
    await ctx.db.delete(attempt._id);
    return null;
  },
});
