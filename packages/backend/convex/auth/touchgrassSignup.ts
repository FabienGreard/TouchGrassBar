import type { BetterAuthPlugin } from "better-auth";
import { APIError, createAuthEndpoint, createAuthMiddleware, isAPIError } from "better-auth/api";
import { v } from "convex/values";

import { internal } from "../_generated/api";
import type { Id } from "../_generated/dataModel";
import { internalMutation } from "../_generated/server";
import { recomputeScores } from "../model/scores";
import { rankingDayAt } from "../model/values";
import {
  activeDevices,
  installationCredentialDigest,
  macPairingDigest,
  MAX_LINKED_MACS,
} from "../model/profile";
import { TOUCH_GRASS_ID_ALPHABET, validTouchGrassId } from "../model/touchGrassId";

const PREPARATION_LIFETIME_MS = 120_000;
const ATTEMPT_ID_PATTERN = /^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{32}$/;
const INSTALLATION_CREDENTIAL_PATTERN =
  /^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{52}$/;
const PROOF_HEADER = "x-touchgrass-signup-proof";
const RECOVERY_KEY_PATTERN = /^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{48}$/;
const DUMMY_RECOVERY_CREDENTIAL = "2".repeat(48);
const RECOVERY_FINALIZATION_WAIT_ATTEMPTS = 200;
const RECOVERY_FINALIZATION_WAIT_MS = 25;
const RECOVERY_SESSION_DELETE_BATCH = 64;
const RECOVERY_SESSION_DELETE_MAX_BATCHES = 2;

type PreparationPayload = {
  expiresAt: number;
  nonce: string;
  touchGrassId: string;
  version: 1;
};

type FailedCredentialKeys = {
  ipKey: string;
  touchGrassIdKey: string;
};

type RecoveryProofPayload = {
  attemptId: string;
  expectedGeneration: number;
  expiresAt: number;
  touchGrassId: string;
  version: 1;
};

type RecoveryCommitResult = {
  activeMacActivatedAt: number;
  activeMacGeneration: number;
  authFinalized: boolean;
  displayName: string;
  touchGrassId: string;
};

export type TouchGrassPolicyPort = {
  authorizeLinkedSession: (args: {
    deviceId: Id<"devices">;
    sessionId: string;
  }) => Promise<boolean>;
  claimLinkedMac: (args: {
    installationDigest: string;
    pairingDigest: string | null;
    touchGrassId: string;
  }) => Promise<{
    activeMacActivatedAt: number;
    activeMacGeneration: number;
    authSubject: string;
    deviceId: Id<"devices">;
    displayName: string;
    touchGrassId: string;
  } | null>;
  authorizeProfileSession: (args: {
    activeMacGeneration: number;
    authSubject: string;
    sessionId: string;
    touchGrassId: string;
  }) => Promise<boolean>;
  claimRecoveryAuthFinalization: (args: {
    attemptDigest: string;
    authSubject: string;
    claim: string;
  }) => Promise<boolean>;
  claimRecoveryAttempt: (args: {
    attemptDigest: string;
    authSubject: string;
    currentRecoveryKeyIsValid: boolean;
    installationCredentialDigest: string;
    replacementRecoveryKeyDigest: string;
    replacementReusesCurrentKey: boolean;
  }) => Promise<boolean>;
  commitRecoveryAttempt: (args: {
    attemptDigest: string;
    authSubject: string;
    installationCredential: string;
  }) => Promise<RecoveryCommitResult | null>;
  finalizeRecoveryAuth: (args: {
    attemptDigest: string;
    authSubject: string;
    claim: string;
  }) => Promise<boolean>;
  releaseRecoveryAuthFinalization: (args: {
    attemptDigest: string;
    authSubject: string;
    claim: string;
  }) => Promise<void>;
  consumeSignupProof: (args: { nonceDigest: string; touchGrassId: string }) => Promise<boolean>;
  finalizeCredentialAttempt: (args: {
    outcome: "failure" | "success";
    reservationId: Id<"recoveryKeyAttemptReservations">;
  }) => Promise<boolean>;
  issueSignupProof: (args: {
    expiresAt: number;
    nonceDigest: string;
    touchGrassId: string;
  }) => Promise<void>;
  limitProfilePreparation: (args: { ipKey: string }) => Promise<boolean>;
  requestIpAddress: () => Promise<string | null>;
  prepareRecoveryAttempt: (args: {
    attemptDigest: string;
    authSubject: string;
    touchGrassId: string;
  }) => Promise<{ expectedGeneration: number; expiresAt: number } | null>;
  profileAuthGeneration: (args: { touchGrassId: string }) => Promise<number | null>;
  profileSessionAuthorized: (args: { authSubject: string; sessionId: string }) => Promise<boolean>;
  recoveryAuthPending: (args: { touchGrassId: string }) => Promise<boolean>;
  reserveCredentialAttempt: (
    keys: FailedCredentialKeys,
  ) => Promise<Id<"recoveryKeyAttemptReservations"> | null>;
};

function bytesToBase64Url(bytes: Uint8Array) {
  let binary = "";
  for (const byte of bytes) binary += String.fromCharCode(byte);
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
}

function base64UrlToBytes(value: string) {
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return null;
  const normalized = value.replaceAll("-", "+").replaceAll("_", "/");
  const padded = normalized.padEnd(Math.ceil(normalized.length / 4) * 4, "=");
  try {
    return Uint8Array.from(atob(padded), (character) => character.charCodeAt(0));
  } catch {
    return null;
  }
}

function randomBytes(length: number) {
  return crypto.getRandomValues(new Uint8Array(length));
}

function createTouchGrassId() {
  const suffix = [...randomBytes(6)]
    .map((byte) => TOUCH_GRASS_ID_ALPHABET[byte % TOUCH_GRASS_ID_ALPHABET.length])
    .join("");
  return `TG-${suffix}`;
}

function syntheticEmail(touchGrassId: string) {
  return `${touchGrassId.toLowerCase()}@profile.touchgrass.invalid`;
}

async function hmacKey(secret: string) {
  return crypto.subtle.importKey(
    "raw",
    new TextEncoder().encode(secret),
    { hash: "SHA-256", name: "HMAC" },
    false,
    ["sign", "verify"],
  );
}

async function sha256Digest(value: string) {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return bytesToBase64Url(new Uint8Array(digest));
}

async function opaqueLimitKey(
  secret: string,
  scope: "ip" | "profile-preparation-ip" | "touchgrass-id",
  value: string,
) {
  const digest = await crypto.subtle.sign(
    "HMAC",
    await hmacKey(secret),
    new TextEncoder().encode(`${scope}\0${value}`),
  );
  return bytesToBase64Url(new Uint8Array(digest));
}

async function signPreparation(secret: string, payload: PreparationPayload) {
  const encodedPayload = bytesToBase64Url(new TextEncoder().encode(JSON.stringify(payload)));
  const signature = await crypto.subtle.sign(
    "HMAC",
    await hmacKey(secret),
    new TextEncoder().encode(encodedPayload),
  );
  return `${encodedPayload}.${bytesToBase64Url(new Uint8Array(signature))}`;
}

async function verifyPreparation(secret: string, proof: string, now: number) {
  if (proof.length > 1_024) return null;
  const [encodedPayload, encodedSignature, extra] = proof.split(".");
  if (!encodedPayload || !encodedSignature || extra !== undefined) return null;
  const payloadBytes = base64UrlToBytes(encodedPayload);
  const signature = base64UrlToBytes(encodedSignature);
  if (!payloadBytes || !signature) return null;
  const validSignature = await crypto.subtle.verify(
    "HMAC",
    await hmacKey(secret),
    signature,
    new TextEncoder().encode(encodedPayload),
  );
  if (!validSignature) return null;

  try {
    const value = JSON.parse(new TextDecoder().decode(payloadBytes)) as unknown;
    if (!value || typeof value !== "object") return null;
    const payload = value as Partial<PreparationPayload>;
    if (
      payload.version !== 1 ||
      typeof payload.expiresAt !== "number" ||
      !Number.isSafeInteger(payload.expiresAt) ||
      payload.expiresAt <= now ||
      typeof payload.nonce !== "string" ||
      payload.nonce.length < 20 ||
      typeof payload.touchGrassId !== "string" ||
      !validTouchGrassId(payload.touchGrassId)
    ) {
      return null;
    }
    return payload as PreparationPayload;
  } catch {
    return null;
  }
}

async function signRecoveryProof(secret: string, payload: RecoveryProofPayload) {
  const encodedPayload = bytesToBase64Url(new TextEncoder().encode(JSON.stringify(payload)));
  const signature = await crypto.subtle.sign(
    "HMAC",
    await hmacKey(secret),
    new TextEncoder().encode(encodedPayload),
  );
  return `${encodedPayload}.${bytesToBase64Url(new Uint8Array(signature))}`;
}

async function verifyRecoveryProof(secret: string, proof: string, now: number) {
  if (proof.length > 1_024) return null;
  const [encodedPayload, encodedSignature, extra] = proof.split(".");
  if (!encodedPayload || !encodedSignature || extra !== undefined) return null;
  const payloadBytes = base64UrlToBytes(encodedPayload);
  const signature = base64UrlToBytes(encodedSignature);
  if (!payloadBytes || !signature) return null;
  const validSignature = await crypto.subtle.verify(
    "HMAC",
    await hmacKey(secret),
    signature,
    new TextEncoder().encode(encodedPayload),
  );
  if (!validSignature) return null;

  try {
    const value = JSON.parse(new TextDecoder().decode(payloadBytes)) as unknown;
    if (!value || typeof value !== "object") return null;
    const payload = value as Partial<RecoveryProofPayload>;
    if (
      payload.version !== 1 ||
      typeof payload.attemptId !== "string" ||
      !ATTEMPT_ID_PATTERN.test(payload.attemptId) ||
      typeof payload.expectedGeneration !== "number" ||
      !Number.isSafeInteger(payload.expectedGeneration) ||
      payload.expectedGeneration < 1 ||
      typeof payload.expiresAt !== "number" ||
      !Number.isSafeInteger(payload.expiresAt) ||
      payload.expiresAt <= now ||
      typeof payload.touchGrassId !== "string" ||
      !validTouchGrassId(payload.touchGrassId)
    ) {
      return null;
    }
    return payload as RecoveryProofPayload;
  } catch {
    return null;
  }
}

function stringField(value: unknown, field: string) {
  if (!value || typeof value !== "object") return null;
  const candidate = Reflect.get(value, field);
  return typeof candidate === "string" ? candidate : null;
}

function boundedStringField(value: unknown, field: string, maximum: number) {
  const candidate = stringField(value, field);
  return candidate !== null && candidate.length <= maximum ? candidate : null;
}

async function verifyRecoveryCredentials(
  password: {
    hash: (value: string) => Promise<string>;
    verify: (args: { hash: string; password: string }) => Promise<boolean>;
  },
  accountHash: string | null,
  primaryCredential: string | null,
  replacementCredential: string | null,
) {
  const dummyHash = await password.hash(DUMMY_RECOVERY_CREDENTIAL);
  const comparisonHash = accountHash ?? dummyHash;
  const [primaryCredentialIsValid, replacementCredentialIsValid] = await Promise.all([
    password.verify({
      hash: comparisonHash,
      password: primaryCredential ?? DUMMY_RECOVERY_CREDENTIAL,
    }),
    password.verify({
      hash: comparisonHash,
      password: replacementCredential ?? DUMMY_RECOVERY_CREDENTIAL,
    }),
  ]);
  return {
    primaryCredentialIsValid: accountHash !== null && primaryCredentialIsValid,
    replacementCredentialIsValid: accountHash !== null && replacementCredentialIsValid,
  };
}

function recoveryUser(value: unknown) {
  if (!value || typeof value !== "object") return null;
  const id = Reflect.get(value, "id");
  return typeof id === "string" ? { id } : null;
}

function recoveryCredentialAccount(value: unknown) {
  if (!value || typeof value !== "object") return null;
  const id = Reflect.get(value, "id");
  const password = Reflect.get(value, "password");
  return typeof id === "string" && typeof password === "string" ? { id, password } : null;
}

function signupProofFromHeaders(context: {
  headers?: Headers | undefined;
  request?: { headers: Headers } | undefined;
}) {
  return context.request?.headers.get(PROOF_HEADER) ?? context.headers?.get(PROOF_HEADER) ?? null;
}

function rejectRateLimitedCredential(): never {
  throw new APIError("TOO_MANY_REQUESTS", {
    message: "Too many requests. Please try again later.",
  });
}

function rejectRecoveryCredential(): never {
  throw new APIError("UNAUTHORIZED", {
    message: "Profile recovery failed. Try again.",
  });
}

async function requestIpAddress(policy: TouchGrassPolicyPort) {
  const ipAddress = await policy.requestIpAddress().catch(() => null);
  if (!ipAddress) rejectRateLimitedCredential();
  return ipAddress;
}

function reservationIdFromHookContext(value: unknown): Id<"recoveryKeyAttemptReservations"> | null {
  if (!value || typeof value !== "object") return null;
  const reservationId = Reflect.get(value, "touchGrassRecoveryReservationId");
  return typeof reservationId === "string"
    ? (reservationId as Id<"recoveryKeyAttemptReservations">)
    : null;
}

function signInAuthorityFromHookContext(value: unknown) {
  if (!value || typeof value !== "object") return null;
  const generation = Reflect.get(value, "touchGrassSignInGeneration");
  const touchGrassId = Reflect.get(value, "touchGrassSignInId");
  return typeof generation === "number" && typeof touchGrassId === "string"
    ? { generation, touchGrassId }
    : null;
}

function touchGrassIdLimitInput(value: unknown) {
  if (typeof value !== "string" || value.length !== 9) {
    return "invalid-touchgrass-id";
  }
  const normalized = value.toUpperCase();
  return validTouchGrassId(normalized) ? normalized : "invalid-touchgrass-id";
}

async function failedCredentialKeys(
  secret: string,
  ipAddress: string,
  touchGrassId: unknown,
  scope: "" | "pair:" | "renew:" = "",
): Promise<FailedCredentialKeys> {
  const touchGrassIdInput = touchGrassIdLimitInput(touchGrassId);
  const [ipKey, touchGrassIdKey] = await Promise.all([
    opaqueLimitKey(secret, "ip", scope + ipAddress),
    opaqueLimitKey(secret, "touchgrass-id", scope + touchGrassIdInput),
  ]);
  return { ipKey, touchGrassIdKey };
}

export function touchGrassSignup(policy: TouchGrassPolicyPort): BetterAuthPlugin {
  return {
    id: "touchgrass-signup",
    endpoints: {
      connectMac: createAuthEndpoint("/touchgrass/mac", { method: "POST" }, async (ctx) => {
        const touchGrassId = boundedStringField(ctx.body, "touchGrassId", 9);
        const code = boundedStringField(ctx.body, "pairingCode", 24);
        const credential = boundedStringField(ctx.body, "installationCredential", 52);
        const keys = await failedCredentialKeys(
          ctx.context.secret,
          await requestIpAddress(policy),
          touchGrassId,
          stringField(ctx.body, "pairingCode") !== null ? "pair:" : "renew:",
        );
        const reservationId = await policy.reserveCredentialAttempt(keys).catch(() => null);
        if (!reservationId) rejectRateLimitedCredential();
        const claim =
          touchGrassId &&
          validTouchGrassId(touchGrassId) &&
          credential &&
          INSTALLATION_CREDENTIAL_PATTERN.test(credential)
            ? await policy.claimLinkedMac({
                installationDigest: await installationCredentialDigest(credential),
                pairingDigest: code ? await macPairingDigest(code).catch(() => null) : null,
                touchGrassId,
              })
            : null;
        const finalized = await policy.finalizeCredentialAttempt({
          outcome: claim ? "success" : "failure",
          reservationId,
        });
        if (!finalized) rejectRateLimitedCredential();
        if (!claim) throw new APIError("UNAUTHORIZED", { message: "Mac connection failed." });
        const { authSubject, deviceId, ...profile } = claim;
        const session = await ctx.context.internalAdapter.createSession(authSubject);
        const authorized = await policy
          .authorizeLinkedSession({ deviceId, sessionId: session.id })
          .catch(() => false);
        if (!authorized) {
          await ctx.context.internalAdapter.deleteSession(session.token);
          throw new APIError("UNAUTHORIZED", { message: "Mac connection failed." });
        }
        return ctx.json({ ...profile, token: session.token });
      }),
      prepareTouchGrassSignup: createAuthEndpoint(
        "/touchgrass/prepare",
        { method: "POST" },
        async (ctx) => {
          const ipAddress = await requestIpAddress(policy);
          const ipKey = await opaqueLimitKey(
            ctx.context.secret,
            "profile-preparation-ip",
            ipAddress,
          );
          const allowed = await policy.limitProfilePreparation({ ipKey }).catch(() => false);
          if (!allowed) rejectRateLimitedCredential();

          const touchGrassId = createTouchGrassId();
          const payload: PreparationPayload = {
            expiresAt: Date.now() + PREPARATION_LIFETIME_MS,
            nonce: bytesToBase64Url(randomBytes(16)),
            touchGrassId,
            version: 1,
          };
          const signupProof = await signPreparation(ctx.context.secret, payload);
          await policy.issueSignupProof({
            expiresAt: payload.expiresAt,
            nonceDigest: await sha256Digest(payload.nonce),
            touchGrassId,
          });
          return ctx.json({
            expiresAt: payload.expiresAt,
            signupProof,
            touchGrassId,
          });
        },
      ),
      prepareTouchGrassRecovery: createAuthEndpoint(
        "/touchgrass/recovery/prepare",
        { method: "POST" },
        async (ctx) => {
          const touchGrassId = boundedStringField(ctx.body, "touchGrassId", 9);
          const recoveryKey = boundedStringField(ctx.body, "recoveryKey", 48);
          const replacementRecoveryKey = boundedStringField(ctx.body, "replacementRecoveryKey", 48);
          const attemptId = boundedStringField(ctx.body, "attemptId", 32);
          const ipAddress = await requestIpAddress(policy);
          const keys = await failedCredentialKeys(ctx.context.secret, ipAddress, touchGrassId);
          const reservationId = await policy.reserveCredentialAttempt(keys).catch(() => null);
          if (!reservationId) rejectRateLimitedCredential();

          const validShape =
            touchGrassId !== null &&
            validTouchGrassId(touchGrassId) &&
            recoveryKey !== null &&
            RECOVERY_KEY_PATTERN.test(recoveryKey) &&
            replacementRecoveryKey !== null &&
            RECOVERY_KEY_PATTERN.test(replacementRecoveryKey) &&
            attemptId !== null &&
            ATTEMPT_ID_PATTERN.test(attemptId);
          const user = recoveryUser(
            validShape
              ? await ctx.context.adapter.findOne({
                  model: "user",
                  where: [{ field: "username", value: touchGrassId }],
                })
              : null,
          );
          const account = recoveryCredentialAccount(
            user
              ? await ctx.context.adapter.findOne({
                  model: "account",
                  where: [
                    { field: "userId", value: user.id },
                    { field: "providerId", value: "credential" },
                  ],
                })
              : null,
          );
          const { primaryCredentialIsValid, replacementCredentialIsValid } =
            await verifyRecoveryCredentials(
              ctx.context.password,
              account?.password ?? null,
              recoveryKey,
              replacementRecoveryKey,
            );
          if (
            (!primaryCredentialIsValid && !replacementCredentialIsValid) ||
            !user ||
            !touchGrassId ||
            !attemptId
          ) {
            await policy.finalizeCredentialAttempt({
              outcome: "failure",
              reservationId,
            });
            return rejectRecoveryCredential();
          }

          const attemptDigest = await sha256Digest(attemptId);
          const prepared = await policy.prepareRecoveryAttempt({
            attemptDigest,
            authSubject: user.id,
            touchGrassId,
          });
          if (!prepared) {
            await policy.finalizeCredentialAttempt({
              outcome: "failure",
              reservationId,
            });
            return rejectRecoveryCredential();
          }
          const finalized = await policy.finalizeCredentialAttempt({
            outcome: "success",
            reservationId,
          });
          if (!finalized) rejectRateLimitedCredential();
          const recoveryProof = await signRecoveryProof(ctx.context.secret, {
            attemptId,
            expectedGeneration: prepared.expectedGeneration,
            expiresAt: prepared.expiresAt,
            touchGrassId,
            version: 1,
          });
          return ctx.json({ expiresAt: prepared.expiresAt, recoveryProof });
        },
      ),
      commitTouchGrassRecovery: createAuthEndpoint(
        "/touchgrass/recovery/commit",
        { method: "POST" },
        async (ctx) => {
          const currentRecoveryKey = boundedStringField(ctx.body, "currentRecoveryKey", 48);
          const installationCredential = boundedStringField(ctx.body, "installationCredential", 52);
          const newRecoveryKey = boundedStringField(ctx.body, "newRecoveryKey", 48);
          const recoveryProof = boundedStringField(ctx.body, "recoveryProof", 1_024);
          const proof = recoveryProof
            ? await verifyRecoveryProof(ctx.context.secret, recoveryProof, Date.now())
            : null;
          const ipAddress = await requestIpAddress(policy);
          const keys = await failedCredentialKeys(
            ctx.context.secret,
            ipAddress,
            proof?.touchGrassId,
          );
          const reservationId = await policy.reserveCredentialAttempt(keys).catch(() => null);
          if (!reservationId) rejectRateLimitedCredential();

          const validShape =
            proof !== null &&
            currentRecoveryKey !== null &&
            RECOVERY_KEY_PATTERN.test(currentRecoveryKey) &&
            newRecoveryKey !== null &&
            RECOVERY_KEY_PATTERN.test(newRecoveryKey) &&
            installationCredential !== null &&
            INSTALLATION_CREDENTIAL_PATTERN.test(installationCredential);
          const user = recoveryUser(
            validShape
              ? await ctx.context.adapter.findOne({
                  model: "user",
                  where: [{ field: "username", value: proof.touchGrassId }],
                })
              : null,
          );
          const account = recoveryCredentialAccount(
            user
              ? await ctx.context.adapter.findOne({
                  model: "account",
                  where: [
                    { field: "userId", value: user.id },
                    { field: "providerId", value: "credential" },
                  ],
                })
              : null,
          );
          const {
            primaryCredentialIsValid: currentKeyIsValid,
            replacementCredentialIsValid: replacementKeyIsCurrent,
          } = await verifyRecoveryCredentials(
            ctx.context.password,
            account?.password ?? null,
            currentRecoveryKey,
            newRecoveryKey,
          );
          if (
            !validShape ||
            !proof ||
            !user ||
            !account ||
            (!currentKeyIsValid && !replacementKeyIsCurrent)
          ) {
            await policy.finalizeCredentialAttempt({
              outcome: "failure",
              reservationId,
            });
            return rejectRecoveryCredential();
          }

          const attemptDigest = await sha256Digest(proof.attemptId);
          const claimed = await policy.claimRecoveryAttempt({
            attemptDigest,
            authSubject: user.id,
            currentRecoveryKeyIsValid: currentKeyIsValid,
            installationCredentialDigest:
              await installationCredentialDigest(installationCredential),
            replacementRecoveryKeyDigest: await sha256Digest(newRecoveryKey),
            replacementReusesCurrentKey: currentRecoveryKey === newRecoveryKey,
          });
          if (!claimed) {
            await policy.finalizeCredentialAttempt({
              outcome: "failure",
              reservationId,
            });
            return rejectRecoveryCredential();
          }
          let committed = await policy.commitRecoveryAttempt({
            attemptDigest,
            authSubject: user.id,
            installationCredential,
          });
          if (!committed) {
            await policy.finalizeCredentialAttempt({
              outcome: "failure",
              reservationId,
            });
            return rejectRecoveryCredential();
          }
          let sessionCleanupPending = false;
          if (!committed.authFinalized) {
            const authFinalizationClaim = crypto.randomUUID();
            let authFinalizationClaimed = false;
            for (
              let waitAttempt = 0;
              waitAttempt < RECOVERY_FINALIZATION_WAIT_ATTEMPTS;
              waitAttempt += 1
            ) {
              authFinalizationClaimed = await policy.claimRecoveryAuthFinalization({
                attemptDigest,
                authSubject: user.id,
                claim: authFinalizationClaim,
              });
              if (authFinalizationClaimed) break;
              const replay = await policy.commitRecoveryAttempt({
                attemptDigest,
                authSubject: user.id,
                installationCredential,
              });
              if (replay?.authFinalized) {
                committed = replay;
                break;
              }
              await new Promise((resolve) => setTimeout(resolve, RECOVERY_FINALIZATION_WAIT_MS));
            }
            if (!authFinalizationClaimed && !committed.authFinalized) {
              await policy.finalizeCredentialAttempt({
                outcome: "success",
                reservationId,
              });
              return rejectRecoveryCredential();
            }
            if (authFinalizationClaimed) {
              try {
                if (!replacementKeyIsCurrent) {
                  const password = await ctx.context.password.hash(newRecoveryKey);
                  await ctx.context.internalAdapter.updateAccount(account.id, {
                    password,
                  });
                }
                let stillOwnsFinalization = await policy.claimRecoveryAuthFinalization({
                  attemptDigest,
                  authSubject: user.id,
                  claim: authFinalizationClaim,
                });
                let deletedSessionBatches = 0;
                while (
                  stillOwnsFinalization &&
                  deletedSessionBatches < RECOVERY_SESSION_DELETE_MAX_BATCHES
                ) {
                  const priorSessions = await ctx.context.adapter.findMany<{
                    token: string;
                  }>({
                    limit: RECOVERY_SESSION_DELETE_BATCH,
                    model: "session",
                    select: ["token"],
                    where: [{ field: "userId", value: user.id }],
                  });
                  stillOwnsFinalization = await policy.claimRecoveryAuthFinalization({
                    attemptDigest,
                    authSubject: user.id,
                    claim: authFinalizationClaim,
                  });
                  if (!stillOwnsFinalization || priorSessions.length === 0) {
                    break;
                  }
                  await ctx.context.internalAdapter.deleteSessions(
                    priorSessions.map((session) => session.token),
                  );
                  deletedSessionBatches += 1;
                }
                if (
                  stillOwnsFinalization &&
                  deletedSessionBatches === RECOVERY_SESSION_DELETE_MAX_BATCHES
                ) {
                  const remainingSessions = await ctx.context.adapter.findMany<{
                    token: string;
                  }>({
                    limit: 1,
                    model: "session",
                    select: ["token"],
                    where: [{ field: "userId", value: user.id }],
                  });
                  stillOwnsFinalization = await policy.claimRecoveryAuthFinalization({
                    attemptDigest,
                    authSubject: user.id,
                    claim: authFinalizationClaim,
                  });
                  sessionCleanupPending = stillOwnsFinalization && remainingSessions.length > 0;
                  if (sessionCleanupPending) {
                    await policy.releaseRecoveryAuthFinalization({
                      attemptDigest,
                      authSubject: user.id,
                      claim: authFinalizationClaim,
                    });
                  }
                }
                if (!stillOwnsFinalization) {
                  for (
                    let waitAttempt = 0;
                    waitAttempt < RECOVERY_FINALIZATION_WAIT_ATTEMPTS;
                    waitAttempt += 1
                  ) {
                    const replay = await policy.commitRecoveryAttempt({
                      attemptDigest,
                      authSubject: user.id,
                      installationCredential,
                    });
                    if (replay?.authFinalized) {
                      committed = replay;
                      break;
                    }
                    await new Promise((resolve) =>
                      setTimeout(resolve, RECOVERY_FINALIZATION_WAIT_MS),
                    );
                  }
                  if (!committed.authFinalized) {
                    await policy.finalizeCredentialAttempt({
                      outcome: "success",
                      reservationId,
                    });
                    return rejectRecoveryCredential();
                  }
                } else if (!sessionCleanupPending) {
                  const authFinalized = await policy.finalizeRecoveryAuth({
                    attemptDigest,
                    authSubject: user.id,
                    claim: authFinalizationClaim,
                  });
                  if (!authFinalized) {
                    throw new Error("Recovery finalization failed");
                  }
                }
              } catch {
                await policy.releaseRecoveryAuthFinalization({
                  attemptDigest,
                  authSubject: user.id,
                  claim: authFinalizationClaim,
                });
                await policy.finalizeCredentialAttempt({
                  outcome: "failure",
                  reservationId,
                });
                return rejectRecoveryCredential();
              }
            }
          }
          if (sessionCleanupPending) {
            await policy.finalizeCredentialAttempt({
              outcome: "success",
              reservationId,
            });
            return ctx.json({
              activeMacActivatedAt: committed.activeMacActivatedAt,
              activeMacGeneration: committed.activeMacGeneration,
              authFinalized: false,
              displayName: committed.displayName,
              touchGrassId: committed.touchGrassId,
            });
          }
          const finalized = await policy.finalizeCredentialAttempt({
            outcome: "success",
            reservationId,
          });
          if (!finalized) rejectRateLimitedCredential();
          return ctx.json({
            activeMacActivatedAt: committed.activeMacActivatedAt,
            activeMacGeneration: committed.activeMacGeneration,
            authFinalized: true,
            displayName: committed.displayName,
            touchGrassId: committed.touchGrassId,
          });
        },
      ),
    },
    hooks: {
      before: [
        {
          matcher: (context) => context.path === "/sign-up/email",
          handler: createAuthMiddleware(async (ctx) => {
            const proof = signupProofFromHeaders(ctx);
            const preparation = proof
              ? await verifyPreparation(ctx.context.secret, proof, Date.now())
              : null;
            if (
              !preparation ||
              ctx.body.username !== preparation.touchGrassId ||
              ctx.body.email !== syntheticEmail(preparation.touchGrassId)
            ) {
              throw new APIError("FORBIDDEN", {
                message: "Signup preparation is invalid or expired",
              });
            }
            const consumed = await policy.consumeSignupProof({
              nonceDigest: await sha256Digest(preparation.nonce),
              touchGrassId: preparation.touchGrassId,
            });
            if (!consumed) {
              throw new APIError("FORBIDDEN", {
                message: "Signup preparation is invalid or expired",
              });
            }
          }),
        },
        {
          matcher: (context) => context.path === "/sign-in/username",
          handler: createAuthMiddleware(async (ctx) => {
            const ipAddress = await requestIpAddress(policy);
            const keys = await failedCredentialKeys(
              ctx.context.secret,
              ipAddress,
              ctx.body.username,
            );
            const reservationId = await policy.reserveCredentialAttempt(keys).catch(() => null);
            if (!reservationId) rejectRateLimitedCredential();
            const touchGrassId =
              typeof ctx.body.username === "string" && ctx.body.username.length <= 9
                ? ctx.body.username.toUpperCase()
                : "";
            const signInGeneration = touchGrassId
              ? await policy.profileAuthGeneration({ touchGrassId })
              : null;
            if (touchGrassId && (await policy.recoveryAuthPending({ touchGrassId }))) {
              await policy.finalizeCredentialAttempt({
                outcome: "failure",
                reservationId,
              });
              return rejectRecoveryCredential();
            }
            return {
              context: {
                touchGrassRecoveryReservationId: reservationId,
                touchGrassSignInGeneration: signInGeneration,
                touchGrassSignInId: touchGrassId,
              },
            };
          }),
        },
      ],
      after: [
        {
          matcher: (context) => context.path === "/sign-in/username",
          handler: createAuthMiddleware(async (ctx) => {
            const reservationId = reservationIdFromHookContext(ctx);
            if (!reservationId) rejectRateLimitedCredential();
            const signInAuthority = signInAuthorityFromHookContext(ctx);
            if (!isAPIError(ctx.context.returned) && signInAuthority) {
              const newSession = ctx.context.newSession;
              const authorized =
                newSession &&
                (await policy
                  .authorizeProfileSession({
                    activeMacGeneration: signInAuthority.generation,
                    authSubject: newSession.user.id,
                    sessionId: newSession.session.id,
                    touchGrassId: signInAuthority.touchGrassId,
                  })
                  .catch(() => false));
              if (!authorized) {
                if (newSession) {
                  await ctx.context.internalAdapter
                    .deleteSession(newSession.session.token)
                    .catch(() => undefined);
                }
                await policy.finalizeCredentialAttempt({
                  outcome: "failure",
                  reservationId,
                });
                return rejectRecoveryCredential();
              }
            }
            const completed = await policy
              .finalizeCredentialAttempt({
                outcome: isAPIError(ctx.context.returned) ? "failure" : "success",
                reservationId,
              })
              .catch(() => false);
            if (!completed) rejectRateLimitedCredential();
          }),
        },
        {
          matcher: (context) => context.path === "/convex/token",
          handler: createAuthMiddleware(async (ctx) => {
            const session = ctx.context.session;
            if (!session) return;
            const authorized = await policy
              .profileSessionAuthorized({
                authSubject: session.user.id,
                sessionId: session.session.id,
              })
              .catch(() => false);
            if (!authorized) rejectRecoveryCredential();
          }),
        },
      ],
    },
  };
}

export const issueSignupProof = internalMutation({
  args: {
    expiresAt: v.number(),
    nonceDigest: v.string(),
    touchGrassId: v.string(),
  },
  returns: v.null(),
  handler: async (ctx, args): Promise<null> => {
    if (!Number.isSafeInteger(args.expiresAt) || args.expiresAt <= Date.now()) {
      throw new Error("Signup proof expiry must be in the future");
    }
    const existing = await ctx.db
      .query("signupProofs")
      .withIndex("by_nonce_digest", (query) => query.eq("nonceDigest", args.nonceDigest))
      .unique();
    if (existing) throw new Error("Signup proof nonce collision");

    const signupProofId = await ctx.db.insert("signupProofs", args);
    await ctx.scheduler.runAt(args.expiresAt, internal.auth.touchgrassSignup.expireSignupProof, {
      signupProofId,
    });
    return null;
  },
});

export const consumeSignupProof = internalMutation({
  args: { nonceDigest: v.string(), touchGrassId: v.string() },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const signupProof = await ctx.db
      .query("signupProofs")
      .withIndex("by_nonce_digest", (query) => query.eq("nonceDigest", args.nonceDigest))
      .unique();
    if (!signupProof) return false;
    if (signupProof.expiresAt <= Date.now()) {
      await ctx.db.delete(signupProof._id);
      return false;
    }
    if (signupProof.touchGrassId !== args.touchGrassId) return false;

    await ctx.db.delete(signupProof._id);
    return true;
  },
});

export const expireSignupProof = internalMutation({
  args: { signupProofId: v.id("signupProofs") },
  returns: v.null(),
  handler: async (ctx, args): Promise<null> => {
    const signupProof = await ctx.db.get(args.signupProofId);
    if (!signupProof) return null;
    if (signupProof.expiresAt > Date.now()) {
      await ctx.scheduler.runAt(
        signupProof.expiresAt,
        internal.auth.touchgrassSignup.expireSignupProof,
        args,
      );
      return null;
    }
    await ctx.db.delete(signupProof._id);
    return null;
  },
});

export const claimLinkedMac = internalMutation({
  args: {
    installationDigest: v.string(),
    pairingDigest: v.union(v.string(), v.null()),
    touchGrassId: v.string(),
  },
  returns: v.union(
    v.null(),
    v.object({
      activeMacActivatedAt: v.number(),
      activeMacGeneration: v.number(),
      authSubject: v.string(),
      deviceId: v.id("devices"),
      displayName: v.string(),
      touchGrassId: v.string(),
    }),
  ),
  handler: async (ctx, args) => {
    const profile = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", args.touchGrassId))
      .unique();
    if (!profile?.activeDeviceId) return null;
    const devices = await activeDevices(ctx, profile);
    const existing = devices.find(
      (device) => device.installationCredentialDigest === args.installationDigest,
    );
    const now = Date.now();
    const result = {
      activeMacGeneration: 1,
      authSubject: profile.authSubject,
      displayName: profile.displayName,
      touchGrassId: profile.publicId,
    };
    if (existing) {
      // A retry can follow a lost reply. The original installation secret is required.
      if (!existing.linked) return null;
      return { ...result, deviceId: existing._id, activeMacActivatedAt: existing.createdAt };
    }
    const pairing = profile.macPairing;
    if (
      !pairing ||
      pairing.expiresAt <= now ||
      pairing.digest !== args.pairingDigest ||
      !devices.some((device) => device._id === pairing.issuer) ||
      devices.filter((device) => device.linked).length >= MAX_LINKED_MACS
    ) {
      return null;
    }
    await ctx.db.patch(profile._id, { macPairing: undefined });
    const deviceId = await ctx.db.insert("devices", {
      createdAt: now,
      generation: 1,
      installationCredentialDigest: args.installationDigest,
      lastSeenAt: now,
      linked: true,
      tokenmaxxerId: profile._id,
      usageBackfillCompletedAt: null,
    });
    await ctx.db.insert("linkedMacs", { deviceId, sessionId: null, tokenmaxxerId: profile._id });
    await recomputeScores(ctx, profile._id, rankingDayAt(now));
    return { ...result, deviceId, activeMacActivatedAt: now };
  },
});

export const authorizeLinkedSession = internalMutation({
  args: { deviceId: v.id("devices"), sessionId: v.string() },
  returns: v.boolean(),
  handler: async (ctx, args) => {
    const link = await ctx.db
      .query("linkedMacs")
      .withIndex("by_deviceId", (q) => q.eq("deviceId", args.deviceId))
      .unique();
    if (!link) return false;
    await ctx.db.patch(link._id, { sessionId: args.sessionId });
    return true;
  },
});
