import type { GenericId } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx, QueryCtx } from "../_generated/server";
import { rejectAuthority } from "./authority";

const INSTALLATION_CREDENTIAL_PATTERN =
  /^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{52}$/;
const INITIAL_ACTIVE_MAC_GENERATION = 1;

export type AuthUserReference = {
  id: string;
  sessionId: string;
};

// Bound the work to revoke all access in one recovery transaction.
export const MAX_LINKED_MACS = 32;

export async function activeDevices(ctx: QueryCtx, profile: Doc<"tokenmaxxers">) {
  const links = await ctx.db
    .query("linkedMacs")
    .withIndex("by_tokenmaxxerId_and_sessionId", (q) => q.eq("tokenmaxxerId", profile._id))
    .take(MAX_LINKED_MACS);
  const ids = links.map((link) => link.deviceId);
  if (profile.activeDeviceId) ids.unshift(profile.activeDeviceId);
  const devices = await Promise.all(ids.map((id) => ctx.db.get(id)));
  return devices.filter(
    (device): device is Doc<"devices"> =>
      device?.tokenmaxxerId === profile._id && device.revokedAt === undefined,
  );
}

export async function revokeDevice(ctx: MutationCtx, device: Doc<"devices">) {
  if (device.linked) {
    const link = await ctx.db
      .query("linkedMacs")
      .withIndex("by_deviceId", (q) => q.eq("deviceId", device._id))
      .unique();
    if (link) await ctx.db.delete(link._id);
  }
  await ctx.db.patch(device._id, { revokedAt: Date.now() });
}

async function deviceForSession(ctx: QueryCtx, profile: Doc<"tokenmaxxers">, sessionId: string) {
  if (!sessionId) return null;
  if (profile.activeAuthSessionId === sessionId) {
    if (!profile.activeDeviceId) return null;
    const device = await ctx.db.get(profile.activeDeviceId);
    return device?.generation === profile.authSessionGeneration ? device : null;
  }
  const link = await ctx.db
    .query("linkedMacs")
    .withIndex("by_tokenmaxxerId_and_sessionId", (q) =>
      q.eq("tokenmaxxerId", profile._id).eq("sessionId", sessionId),
    )
    .unique();
  return link ? ctx.db.get(link.deviceId) : null;
}

export async function profileSessionIsAuthorized(
  ctx: QueryCtx | MutationCtx,
  authSubject: string,
  sessionId: string,
) {
  const tokenmaxxer = await ctx.db
    .query("tokenmaxxers")
    .withIndex("by_auth_subject", (query) => query.eq("authSubject", authSubject))
    .unique();
  if (!tokenmaxxer) {
    return true;
  }
  if (tokenmaxxer.recoveryAttemptId) {
    const recoveryAttempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
    if (recoveryAttempt?.status === "committed" && recoveryAttempt.authFinalizedAt === undefined) {
      return false;
    }
  }
  const device = await deviceForSession(ctx, tokenmaxxer, sessionId);
  return device?.tokenmaxxerId === tokenmaxxer._id && device.revokedAt === undefined;
}

function assertInstallationCredential(installationCredential: string) {
  if (!INSTALLATION_CREDENTIAL_PATTERN.test(installationCredential)) {
    rejectAuthority();
  }
}

export async function installationCredentialDigest(installationCredential: string) {
  assertInstallationCredential(installationCredential);
  return credentialDigest(installationCredential);
}

export async function macPairingDigest(code: string) {
  if (!/^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{24}$/.test(code)) {
    return rejectAuthority();
  }
  return credentialDigest(`mac-pairing:${code}`);
}

async function credentialDigest(installationCredential: string) {
  const digest = await crypto.subtle.digest(
    "SHA-256",
    new TextEncoder().encode(installationCredential),
  );
  return `sha256:${Array.from(new Uint8Array(digest), (byte) =>
    byte.toString(16).padStart(2, "0"),
  ).join("")}`;
}

export async function tokenmaxxerForAuthUser(
  ctx: QueryCtx | MutationCtx,
  authUser: AuthUserReference,
) {
  const tokenmaxxer = await ctx.db
    .query("tokenmaxxers")
    .withIndex("by_auth_subject", (q) => q.eq("authSubject", authUser.id))
    .unique();
  if (tokenmaxxer?.recoveryAttemptId) {
    const recoveryAttempt = await ctx.db.get(tokenmaxxer.recoveryAttemptId);
    if (recoveryAttempt?.status === "committed" && recoveryAttempt.authFinalizedAt === undefined) {
      return rejectAuthority();
    }
  }
  return tokenmaxxer;
}

export async function ensureTokenmaxxer(
  ctx: MutationCtx,
  authUser: AuthUserReference,
  displayName: string,
  publicId: string,
) {
  const existing = await tokenmaxxerForAuthUser(ctx, authUser);
  if (existing) {
    if (existing.publicId !== publicId) {
      throw new Error("TouchGrass Profile does not match the authenticated Profile");
    }
    return existing;
  }

  const collision = await ctx.db
    .query("tokenmaxxers")
    .withIndex("by_public_id", (q) => q.eq("publicId", publicId))
    .unique();
  if (collision) {
    throw new Error("TouchGrass Profile is unavailable");
  }

  const tokenmaxxerId = await ctx.db.insert("tokenmaxxers", {
    activeAuthSessionId: null,
    authSessionGeneration: 0,
    authSubject: authUser.id,
    createdAt: Date.now(),
    displayName,
    publicId,
  });
  const created = await ctx.db.get(tokenmaxxerId);
  if (!created) {
    throw new Error("failed to create Tokenmaxxer");
  }
  return created;
}

export async function claimActiveDevice(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  installationCredential: string,
  sessionId: string,
) {
  const installationCredentialDigestValue =
    await installationCredentialDigest(installationCredential);
  const tokenmaxxer = await ctx.db.get(tokenmaxxerId);
  if (!tokenmaxxer) {
    return rejectAuthority();
  }

  if (!tokenmaxxer.activeDeviceId) {
    const deviceId = await ctx.db.insert("devices", {
      createdAt: Date.now(),
      generation: INITIAL_ACTIVE_MAC_GENERATION,
      installationCredentialDigest: installationCredentialDigestValue,
      lastSeenAt: Date.now(),
      tokenmaxxerId,
      usageBackfillCompletedAt: null,
    });
    await ctx.db.patch(tokenmaxxerId, { activeDeviceId: deviceId });
    const device = await ctx.db.get(deviceId);
    if (!device) return rejectAuthority();
    return device;
  }

  const device = await deviceForSession(ctx, tokenmaxxer, sessionId);
  if (!device || device.tokenmaxxerId !== tokenmaxxerId || device.revokedAt !== undefined) {
    return rejectAuthority();
  }

  if (
    !Number.isSafeInteger(device.generation) ||
    device.generation < INITIAL_ACTIVE_MAC_GENERATION ||
    device.installationCredentialDigest !== installationCredentialDigestValue
  ) {
    return rejectAuthority();
  }
  await ctx.db.patch(device._id, { lastSeenAt: Date.now() });
  return device;
}

export async function requireActiveDevice(
  ctx: MutationCtx,
  authUser: AuthUserReference,
  installationCredential: string,
  activeMacGeneration: number,
) {
  if (
    !Number.isSafeInteger(activeMacGeneration) ||
    activeMacGeneration < INITIAL_ACTIVE_MAC_GENERATION
  ) {
    return rejectAuthority();
  }
  const installationCredentialDigestValue =
    await installationCredentialDigest(installationCredential);
  const tokenmaxxer = await tokenmaxxerForAuthUser(ctx, authUser);
  if (!tokenmaxxer?.activeDeviceId) {
    return rejectAuthority();
  }
  const device = await deviceForSession(ctx, tokenmaxxer, authUser.sessionId);
  if (
    !device ||
    device.tokenmaxxerId !== tokenmaxxer._id ||
    device.revokedAt !== undefined ||
    device.generation !== activeMacGeneration ||
    device.installationCredentialDigest !== installationCredentialDigestValue
  ) {
    return rejectAuthority();
  }
  return { device, tokenmaxxer };
}
