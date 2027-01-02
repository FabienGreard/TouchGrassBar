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

// Limit the work in a single transaction that revokes every Mac.
export const MAX_TRUSTED_MACS = 33;

export async function trustedDevices(ctx: QueryCtx | MutationCtx, profile: Doc<"tokenmaxxers">) {
  if (!profile.activeDeviceId) return [];
  const devices = await Promise.all(
    [profile.activeDeviceId, ...(profile.linkedDeviceIds ?? [])].map((id) => ctx.db.get(id)),
  );
  return devices.filter(
    (device): device is Doc<"devices"> =>
      !!device && device.tokenmaxxerId === profile._id && device.revokedAt === undefined,
  );
}

function deviceSession(profile: Doc<"tokenmaxxers">, device: Doc<"devices">) {
  if (device._id !== profile.activeDeviceId) return device.linkedSessionId;
  return device.generation === profile.authSessionGeneration ? profile.activeAuthSessionId : null;
}

export async function trustedDeviceForSession(
  ctx: QueryCtx | MutationCtx,
  profile: Doc<"tokenmaxxers">,
  sessionId: string,
) {
  const devices = await trustedDevices(ctx, profile);
  return {
    current: devices.find((device) => deviceSession(profile, device) === sessionId),
    devices,
  };
}

export function recoveryBlocksSessions(attempt: Doc<"profileRecoveryAttempts"> | null) {
  return attempt?.status === "committed" && attempt.authFinalizedAt === undefined;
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
    if (recoveryBlocksSessions(recoveryAttempt)) {
      return false;
    }
  }
  return (await trustedDevices(ctx, tokenmaxxer)).some(
    (device) => deviceSession(tokenmaxxer, device) === sessionId,
  );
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
    if (recoveryBlocksSessions(recoveryAttempt)) {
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
  tokenmaxxer: Doc<"tokenmaxxers">,
  installationCredential: string,
  sessionId: string,
) {
  const tokenmaxxerId = tokenmaxxer._id;
  const installationCredentialDigestValue =
    await installationCredentialDigest(installationCredential);

  if (!tokenmaxxer.activeDeviceId) {
    const deviceId = await ctx.db.insert("devices", {
      createdAt: Date.now(),
      generation: INITIAL_ACTIVE_MAC_GENERATION,
      installationCredentialDigest: installationCredentialDigestValue,
      lastSeenAt: Date.now(),
      tokenmaxxerId,
      usageBackfillCompletedAt: null,
    });
    await ctx.db.patch(tokenmaxxerId, {
      activeDeviceId: deviceId,
      activeAuthSessionId: sessionId,
      authSessionGeneration: INITIAL_ACTIVE_MAC_GENERATION,
    });
    const device = await ctx.db.get(deviceId);
    if (!device) return rejectAuthority();
    return device;
  }

  const device = (await trustedDevices(ctx, tokenmaxxer)).find(
    (candidate) => deviceSession(tokenmaxxer, candidate) === sessionId,
  );
  if (
    !device ||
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
  const devices = await trustedDevices(ctx, tokenmaxxer);
  const device = devices.find((candidate) => candidate.generation === activeMacGeneration);
  if (
    !device ||
    deviceSession(tokenmaxxer, device) !== authUser.sessionId ||
    device.installationCredentialDigest !== installationCredentialDigestValue
  ) {
    return rejectAuthority();
  }
  return { device, devices, tokenmaxxer };
}
