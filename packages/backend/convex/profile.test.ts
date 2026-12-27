/// <reference types="vite/client" />

import betterAuthTest from "@convex-dev/better-auth/test";
import doomerboardIndexTest from "@convex-dev/aggregate/test";
import rateLimiterTest from "@convex-dev/rate-limiter/test";
import { convexTest } from "convex-test";
import { afterEach, expect, test, vi } from "vitest";

import { api, components, internal } from "./_generated/api";
import {
  authFetch,
  bearer,
  DEFAULT_PLATFORM_IP,
  json,
  jwtPayload,
  macPairing,
} from "../tests/mac-pairing";
import { installationCredentialDigest } from "./model/profile";
import { touchGrassAuthPolicy } from "./model/rateLimits";
import schema from "./schema";

const modules = import.meta.glob("./**/*.ts");
const INSTALLATION_CREDENTIAL = "A".repeat(52);

function testBackend() {
  const t = convexTest(schema, modules);
  betterAuthTest.register(t);
  doomerboardIndexTest.register(t, "doomerboard");
  rateLimiterTest.register(t);
  return t;
}

async function createRecoverableProfile(
  t: ReturnType<typeof testBackend>,
  displayName = "Fabien",
  recoveryKey = "R".repeat(48),
) {
  const preparation = await authFetch(t, "/api/auth/touchgrass/prepare", {
    method: "POST",
  });
  const prepared = await json(preparation);
  const touchGrassId = String(prepared.touchGrassId);
  const signup = await authFetch(t, "/api/auth/sign-up/email", {
    body: JSON.stringify({
      email: `${touchGrassId.toLowerCase()}@profile.touchgrass.invalid`,
      name: displayName,
      password: recoveryKey,
      username: touchGrassId,
    }),
    headers: {
      "content-type": "application/json",
      "x-touchgrass-signup-proof": String(prepared.signupProof),
    },
    method: "POST",
  });
  expect(signup.status).toBe(200);
  const user = (await json(signup)).user as { id: string };
  const signIn = await authFetch(t, "/api/auth/sign-in/username", {
    body: JSON.stringify({ password: recoveryKey, username: touchGrassId }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(signIn.status).toBe(200);
  const session = String((await json(signIn)).token);
  const tokenResponse = await authFetch(t, "/api/auth/convex/token", {
    headers: bearer(session),
  });
  expect(tokenResponse.status).toBe(200);
  const payload = jwtPayload(String((await json(tokenResponse)).token));
  const authenticated = t.withIdentity({
    sessionId: payload.sessionId as string,
    subject: user.id,
    tokenIdentifier: `touchgrass|${user.id}`,
  });
  await authenticated.mutation(api.tokenmaxxers.ensureProfile, {
    displayName,
    expectedTouchGrassId: touchGrassId,
    installationCredential: INSTALLATION_CREDENTIAL,
  });
  return {
    authenticated,
    displayName,
    recoveryKey,
    session,
    sessionId: String(payload.sessionId),
    touchGrassId,
    user,
  };
}

function recoveryAttemptId(character: string) {
  return character.repeat(32);
}

function replacementRecoveryKey(character: string) {
  return character.repeat(48);
}

async function recoveryDigest(value: string) {
  const digest = new Uint8Array(
    await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value)),
  );
  const binary = Array.from(digest, (byte) => String.fromCharCode(byte)).join("");
  return btoa(binary).replaceAll("+", "-").replaceAll("/", "_").replaceAll("=", "");
}

async function prepareRecovery(
  t: ReturnType<typeof testBackend>,
  profile: Awaited<ReturnType<typeof createRecoverableProfile>>,
  attemptId: string,
  stagedRecoveryKey: string,
  platformIp = DEFAULT_PLATFORM_IP,
) {
  const response = await authFetch(
    t,
    "/api/auth/touchgrass/recovery/prepare",
    {
      body: JSON.stringify({
        attemptId,
        recoveryKey: profile.recoveryKey,
        replacementRecoveryKey: stagedRecoveryKey,
        touchGrassId: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    },
    platformIp,
  );
  expect(response.status).toBe(200);
  return String((await json(response)).recoveryProof);
}

afterEach(() => {
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

test("Recovery Key signup is short-lived, hashed, and session-validating", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-05T00:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();

  const expiredPreparation = await authFetch(t, "/api/auth/touchgrass/prepare", { method: "POST" });
  expect(expiredPreparation.status).toBe(200);
  const expired = await json(expiredPreparation);
  vi.advanceTimersByTime(121_000);

  const recoveryKey = `${crypto.randomUUID()}${crypto.randomUUID()}`;
  const expiredSignup = await authFetch(t, "/api/auth/sign-up/email", {
    body: JSON.stringify({
      email: `${String(expired.touchGrassId).toLowerCase()}@profile.touchgrass.invalid`,
      name: "Fabien",
      password: recoveryKey,
      username: expired.touchGrassId,
    }),
    headers: {
      "content-type": "application/json",
      "x-touchgrass-signup-proof": String(expired.signupProof),
    },
    method: "POST",
  });
  expect(expiredSignup.status).toBe(403);

  const preparation = await authFetch(t, "/api/auth/touchgrass/prepare", {
    method: "POST",
  });
  const prepared = await json(preparation);
  expect(prepared.touchGrassId).toMatch(/^TG-[A-HJ-NP-Z2-9]{6}$/);
  expect(typeof prepared.signupProof).toBe("string");

  const signupBody = {
    email: `${String(prepared.touchGrassId).toLowerCase()}@profile.touchgrass.invalid`,
    name: "Fabien",
    password: recoveryKey,
    username: prepared.touchGrassId,
  };
  const missingProof = await authFetch(t, "/api/auth/sign-up/email", {
    body: JSON.stringify(signupBody),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(missingProof.status).toBe(403);

  const signupRequest = () =>
    authFetch(t, "/api/auth/sign-up/email", {
      body: JSON.stringify(signupBody),
      headers: {
        "content-type": "application/json",
        "x-touchgrass-signup-proof": String(prepared.signupProof),
      },
      method: "POST",
    });
  const concurrentSignups = await Promise.all([signupRequest(), signupRequest()]);
  expect(concurrentSignups.map(({ status }) => status).sort()).toEqual([200, 403]);
  const signup = concurrentSignups.find(({ status }) => status === 200);
  expect(signup).toBeDefined();
  if (!signup) throw new Error("Concurrent signup did not succeed");
  const replay = await signupRequest();
  expect(replay.status).toBe(403);
  const signupResult = await json(signup);
  const user = signupResult.user as { id: string };

  const emailSignIn = await authFetch(t, "/api/auth/sign-in/email", {
    body: JSON.stringify({
      email: signupBody.email,
      password: recoveryKey,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(emailSignIn.status).toBe(404);

  const credential = await t.run((ctx) =>
    ctx.runQuery(components.betterAuth.adapter.findOne, {
      model: "account",
      where: [
        { field: "userId", value: user.id },
        { field: "providerId", value: "credential" },
      ],
    }),
  );
  expect(credential?.password).not.toBe(recoveryKey);
  expect(credential?.password).toMatch(/^[0-9a-f]{32}:[0-9a-f]{128}$/);

  const signIn = await authFetch(t, "/api/auth/sign-in/username", {
    body: JSON.stringify({
      password: recoveryKey,
      username: prepared.touchGrassId,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(signIn.status).toBe(200);
  const { token: sessionToken } = (await json(signIn)) as { token: string };

  const updateTouchGrassId = await authFetch(t, "/api/auth/update-user", {
    body: JSON.stringify({ username: "TG-ZZZZ22" }),
    headers: {
      ...bearer(sessionToken),
      "content-type": "application/json",
    },
    method: "POST",
  });
  expect(updateTouchGrassId.status).toBe(404);

  const tokenResponse = await authFetch(t, "/api/auth/convex/token", {
    headers: bearer(sessionToken),
  });
  expect(tokenResponse.status).toBe(200);
  const { token: convexJwt } = (await json(tokenResponse)) as { token: string };
  const payload = jwtPayload(convexJwt);
  expect(payload.sub).toBe(user.id);
  expect(typeof payload.sessionId).toBe("string");

  const authenticated = t.withIdentity({
    sessionId: payload.sessionId as string,
    subject: user.id,
    tokenIdentifier: `touchgrass|${user.id}`,
  });
  await expect(
    authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: "Fabien",
      expectedTouchGrassId: String(prepared.touchGrassId),
      installationCredential: "0".repeat(52),
    }),
  ).rejects.toMatchObject({
    data: { code: "authority-rejected" },
    name: "ConvexError",
  });
  expect(
    await t.run(async (ctx) => ({
      devices: await ctx.db.query("devices").collect(),
      tokenmaxxers: await ctx.db.query("tokenmaxxers").collect(),
    })),
  ).toEqual({ devices: [], tokenmaxxers: [] });
  const activeMacActivatedAt = await t.query(async () => Date.now());
  await expect(
    authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: "Fabien",
      expectedTouchGrassId: String(prepared.touchGrassId),
      installationCredential: INSTALLATION_CREDENTIAL,
    }),
  ).resolves.toEqual({
    activeMacActivatedAt,
    activeMacGeneration: 1,
    displayName: "Fabien",
    touchGrassId: prepared.touchGrassId,
  });
  await expect(
    authenticated.mutation(api.tokenmaxxers.updateDisplayName, {
      displayName: "New name",
    }),
  ).resolves.toEqual({
    displayName: "New name",
    touchGrassId: prepared.touchGrassId,
  });

  const signOut = await authFetch(t, "/api/auth/sign-out", {
    headers: bearer(sessionToken),
    method: "POST",
  });
  expect(signOut.status).toBe(200);
  await expect(
    authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: "Fabien",
      expectedTouchGrassId: String(prepared.touchGrassId),
      installationCredential: INSTALLATION_CREDENTIAL,
    }),
  ).rejects.toThrow("authority-rejected");
});

test("failed Recovery Keys use independent opaque limits", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();

  async function createCredential() {
    const recoveryKey = `${crypto.randomUUID()}${crypto.randomUUID()}`;
    const preparation = await authFetch(t, "/api/auth/touchgrass/prepare", {
      method: "POST",
    });
    const prepared = await json(preparation);
    const signup = await authFetch(t, "/api/auth/sign-up/email", {
      body: JSON.stringify({
        email: `${String(prepared.touchGrassId).toLowerCase()}@profile.touchgrass.invalid`,
        name: "Fabien",
        password: recoveryKey,
        username: prepared.touchGrassId,
      }),
      headers: {
        "content-type": "application/json",
        "x-touchgrass-signup-proof": String(prepared.signupProof),
      },
      method: "POST",
    });
    expect(signup.status).toBe(200);
    return { recoveryKey, touchGrassId: String(prepared.touchGrassId) };
  }

  async function signIn(
    touchGrassId: string,
    recoveryKey: string,
    platformIp: string,
    forwardedIp = "198.18.0.1",
  ) {
    return authFetch(
      t,
      "/api/auth/sign-in/username",
      {
        body: JSON.stringify({ password: recoveryKey, username: touchGrassId }),
        headers: {
          "content-type": "application/json",
          "x-forwarded-for": forwardedIp,
        },
        method: "POST",
      },
      platformIp,
    );
  }

  const byIpCredential = await createCredential();
  const byIdCredential = await createCredential();
  const wrongRecoveryKey = `${crypto.randomUUID()}${crypto.randomUUID()}`;
  const attempts = touchGrassAuthPolicy.failedRecoveryKey.attempts;

  const successfulBeforeFailures = await signIn(
    byIpCredential.touchGrassId,
    byIpCredential.recoveryKey,
    "192.0.2.1",
  );
  expect(successfulBeforeFailures.status).toBe(200);

  const sameIpFailures: Response[] = [];
  for (let attempt = 0; attempt < attempts - 1; attempt += 1) {
    sameIpFailures.push(
      await signIn(
        `TG-AAAA${22 + attempt}`,
        wrongRecoveryKey,
        "192.0.2.1",
        `198.18.0.${attempt + 1}`,
      ),
    );
  }
  const successfulAtBoundary = await signIn(
    byIpCredential.touchGrassId,
    byIpCredential.recoveryKey,
    "192.0.2.1",
  );
  expect(successfulAtBoundary.status).toBe(200);
  sameIpFailures.push(
    await signIn(`TG-AAAA${21 + attempts}`, wrongRecoveryKey, "192.0.2.1", "198.18.0.100"),
  );
  expect(sameIpFailures.every(({ status }) => status === 401)).toBe(true);
  const blockedByIp = await signIn(
    byIpCredential.touchGrassId,
    byIpCredential.recoveryKey,
    "192.0.2.1",
    "198.18.0.200",
  );
  expect(blockedByIp.status).toBe(429);

  const distinctIpFailures: Response[] = [];
  for (let attempt = 0; attempt < attempts; attempt += 1) {
    distinctIpFailures.push(
      await signIn(byIdCredential.touchGrassId, wrongRecoveryKey, `198.51.100.${attempt + 1}`),
    );
  }
  expect(distinctIpFailures.every(({ status }) => status === 401)).toBe(true);
  const blockedById = await signIn(
    byIdCredential.touchGrassId,
    byIdCredential.recoveryKey,
    "198.51.100.200",
  );
  expect(blockedById.status).toBe(429);
});

test("Recovery Key attempt admission is atomic and resets at the typed boundary", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-05T00:00:00.000Z"));

  const t = testBackend();
  const keys = {
    ipKey: crypto.randomUUID(),
    touchGrassIdKey: crypto.randomUUID(),
  };
  const attempts = touchGrassAuthPolicy.failedRecoveryKey.attempts;
  const admitted = await Promise.all(
    Array.from({ length: attempts + 1 }, () =>
      t.mutation(internal.auth.credentialAttempts.reserveCredentialAttempt, keys),
    ),
  );
  const reservationIds = admitted.filter((reservationId) => reservationId !== null);
  expect(reservationIds).toHaveLength(attempts);

  await t.mutation(internal.auth.credentialAttempts.finalizeCredentialAttempt, {
    outcome: "success",
    reservationId: reservationIds[0]!,
  });
  const replacementId = await t.mutation(
    internal.auth.credentialAttempts.reserveCredentialAttempt,
    keys,
  );
  expect(replacementId).not.toBeNull();
  if (!replacementId) throw new Error("Replacement reservation is missing");

  for (const reservationId of [...reservationIds.slice(1, attempts), replacementId]) {
    await t.mutation(internal.auth.credentialAttempts.finalizeCredentialAttempt, {
      outcome: "failure",
      reservationId,
    });
  }
  await expect(
    t.mutation(internal.auth.credentialAttempts.reserveCredentialAttempt, keys),
  ).resolves.toBeNull();

  vi.advanceTimersByTime(touchGrassAuthPolicy.failedRecoveryKey.windowMs + 1);
  await expect(
    t.mutation(internal.auth.credentialAttempts.reserveCredentialAttempt, keys),
  ).resolves.not.toBeNull();
});

test("Profile preparation uses the typed IP boundary and reset window", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-05T00:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const policy = touchGrassAuthPolicy.profilePreparation;
  const attempts = await Promise.all(
    Array.from({ length: policy.attempts }, () =>
      authFetch(t, "/api/auth/touchgrass/prepare", { method: "POST" }),
    ),
  );
  expect(attempts.every(({ status }) => status === 200)).toBe(true);
  await expect(
    authFetch(t, "/api/auth/touchgrass/prepare", { method: "POST" }),
  ).resolves.toMatchObject({ status: 429 });

  vi.advanceTimersByTime(policy.windowMs + 1);
  await expect(
    authFetch(t, "/api/auth/touchgrass/prepare", { method: "POST" }),
  ).resolves.toMatchObject({ status: 200 });
});

test("Profile recovery is idempotent and revokes previous sessions only at commit", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-09T12:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const attemptId = recoveryAttemptId("A");
  const newRecoveryKey = replacementRecoveryKey("B");
  const firstProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const repeatedProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  expect(repeatedProof).toBe(firstProof);

  await expect(
    profile.authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: profile.displayName,
      expectedTouchGrassId: profile.touchGrassId,
      installationCredential: INSTALLATION_CREDENTIAL,
    }),
  ).resolves.toMatchObject({ activeMacGeneration: 1 });
  await expect(
    authFetch(t, "/api/auth/convex/token", {
      headers: bearer(profile.session),
    }),
  ).resolves.toMatchObject({ status: 200 });
  await t.run(async (ctx) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (query) => query.eq("publicId", profile.touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId) throw new Error("Active Mac is missing");
    for (let index = 0; index < 121; index += 1) {
      await ctx.db.insert("usageBuckets", {
        apiEquivalentCost: null,
        correctionReason: null,
        correctionRevision: null,
        coverage: "complete",
        deviceId: tokenmaxxer.activeDeviceId,
        evidenceBasis: "locally-derived",
        observedAt: Date.now(),
        observedTokens: index + 1,
        provider: index % 2 === 0 ? "codex" : "claude",
        rankingDay: new Date(Date.UTC(2026, 0, index + 1)).toISOString().slice(0, 10),
        revision: 1,
        syncedAt: Date.now(),
        tokenmaxxerId: tokenmaxxer._id,
      });
    }
  });
  await profile.authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: INSTALLATION_CREDENTIAL,
    profileBackfillAnchor: null,
    snapshots: [
      {
        apiEquivalentCost: null,
        correctionReason: null,
        correctionRevision: null,
        coverage: "complete",
        evidenceBasis: "locally-derived",
        observedAt: Date.now(),
        observedTokens: 100,
        provider: "codex",
        rankingDay: "2026-08-09",
        revision: 1,
      },
    ],
  });

  const newInstallationCredential = "C".repeat(52);
  const commitBody = {
    currentRecoveryKey: profile.recoveryKey,
    installationCredential: newInstallationCredential,
    newRecoveryKey,
    recoveryProof: firstProof,
  };
  const commit = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify(commitBody),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(commit.status).toBe(200);
  const committed = await json(commit);
  expect(committed).toMatchObject({
    activeMacActivatedAt: await t.query(async () => Date.now()),
    activeMacGeneration: 2,
    displayName: profile.displayName,
    touchGrassId: profile.touchGrassId,
  });
  expect(committed).not.toHaveProperty("token");

  await expect(
    authFetch(t, "/api/auth/convex/token", {
      headers: bearer(profile.session),
    }),
  ).resolves.toMatchObject({ status: 401 });
  await expect(
    authFetch(t, "/api/auth/sign-in/username", {
      body: JSON.stringify({
        password: profile.recoveryKey,
        username: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 401 });
  await expect(
    profile.authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: profile.displayName,
      expectedTouchGrassId: profile.touchGrassId,
      installationCredential: INSTALLATION_CREDENTIAL,
    }),
  ).rejects.toThrow("authority-rejected");

  const mismatchedReplay = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      ...commitBody,
      currentRecoveryKey: newRecoveryKey,
      installationCredential: "D".repeat(52),
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(mismatchedReplay.status).toBe(401);

  const newSignIn = await authFetch(t, "/api/auth/sign-in/username", {
    body: JSON.stringify({
      password: newRecoveryKey,
      username: profile.touchGrassId,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(newSignIn.status).toBe(200);
  const newSession = String((await json(newSignIn)).token);

  vi.advanceTimersByTime(5 * 60 * 1_000 + 1);
  const refreshedProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const retry = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      ...commitBody,
      currentRecoveryKey: newRecoveryKey,
      recoveryProof: refreshedProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(retry.status).toBe(200);
  expect(await json(retry)).toMatchObject({
    activeMacActivatedAt: committed.activeMacActivatedAt,
    activeMacGeneration: 2,
    displayName: profile.displayName,
    touchGrassId: profile.touchGrassId,
  });
  await expect(
    authFetch(t, "/api/auth/convex/token", {
      headers: bearer(newSession),
    }),
  ).resolves.toMatchObject({ status: 200 });

  const stored = await t.run(async (ctx) => ({
    devices: await ctx.db.query("devices").collect(),
    recoveryAttempts: await ctx.db.query("profileRecoveryAttempts").collect(),
    transferBoundaries: await ctx.db.query("usageTransferBoundaries").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
  }));
  expect(stored.devices).toHaveLength(2);
  expect(stored.devices).toContainEqual(
    expect.objectContaining({
      generation: 1,
      revokedAt: committed.activeMacActivatedAt,
    }),
  );
  expect(stored.devices).toContainEqual(
    expect.objectContaining({
      generation: 2,
      installationCredentialDigest: expect.stringMatching(/^sha256:/),
    }),
  );
  expect(stored.devices.find(({ generation }) => generation === 2)).not.toHaveProperty("revokedAt");
  const oldDevice = stored.devices.find(({ generation }) => generation === 1);
  expect(stored.recoveryAttempts).toContainEqual(
    expect.objectContaining({
      authFinalizedAt: committed.activeMacActivatedAt,
      status: "committed",
    }),
  );
  expect(stored.transferBoundaries).toEqual(
    expect.arrayContaining([
      expect.objectContaining({
        previousDeviceId: oldDevice?._id,
        provider: "codex",
        rankingDay: "2026-08-09",
      }),
      expect.objectContaining({
        previousDeviceId: oldDevice?._id,
        provider: "claude",
        rankingDay: "2026-08-09",
      }),
    ]),
  );
  expect(stored.usageBuckets).toContainEqual(
    expect.objectContaining({
      coverage: "partial",
      deviceId: oldDevice?._id,
      observedTokens: 100,
    }),
  );
  expect(JSON.stringify(stored)).not.toContain(profile.recoveryKey);
  expect(JSON.stringify(stored)).not.toContain(newRecoveryKey);
  expect(JSON.stringify(stored)).not.toContain(newInstallationCredential);
  expect(JSON.stringify(stored)).not.toContain(attemptId);
});

test("a new recovery requires current-key authentication and a distinct replacement", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const recoveryProof = await prepareRecovery(
    t,
    profile,
    recoveryAttemptId("E"),
    profile.recoveryKey,
  );
  const commit = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      currentRecoveryKey: profile.recoveryKey,
      installationCredential: "F".repeat(52),
      newRecoveryKey: profile.recoveryKey,
      recoveryProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(commit.status).toBe(401);
  const replacementFieldProof = await prepareRecovery(
    t,
    profile,
    recoveryAttemptId("G"),
    replacementRecoveryKey("H"),
  );
  const replacementFieldCommit = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      currentRecoveryKey: replacementRecoveryKey("J"),
      installationCredential: "K".repeat(52),
      newRecoveryKey: profile.recoveryKey,
      recoveryProof: replacementFieldProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(replacementFieldCommit.status).toBe(401);
  expect(replacementFieldCommit.headers.get("x-touchgrass-commit")).toBe("rejected");

  const authority = await t.run(async (ctx) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (query) => query.eq("publicId", profile.touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId) throw new Error("Active Mac is missing");
    const device = await ctx.db.get(tokenmaxxer.activeDeviceId);
    return {
      generation: device?.generation,
      recoveryAttemptId: tokenmaxxer.recoveryAttemptId,
    };
  });
  expect(authority.generation).toBe(1);
  expect(authority.recoveryAttemptId).toBeUndefined();
  await expect(
    authFetch(t, "/api/auth/sign-in/username", {
      body: JSON.stringify({
        password: profile.recoveryKey,
        username: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 200 });
});

test("concurrent identical recovery commits finalize authentication once", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const attemptId = recoveryAttemptId("J");
  const newRecoveryKey = replacementRecoveryKey("K");
  const installationCredential = "M".repeat(52);
  const recoveryProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const attemptDigest = await recoveryDigest(attemptId);
  await expect(
    t.query(internal.auth.profileRecovery.profileAuthGeneration, {
      touchGrassId: profile.touchGrassId,
    }),
  ).resolves.toBe(1);
  await t.mutation(internal.auth.profileRecovery.claimRecoveryAttempt, {
    attemptDigest,
    authSubject: profile.user.id,
    currentRecoveryKeyIsValid: true,
    currentRecoveryKeyDigest: await recoveryDigest(profile.recoveryKey),
    installationCredentialDigest: await installationCredentialDigest(installationCredential),
    replacementRecoveryKeyDigest: await recoveryDigest(newRecoveryKey),
    replacementReusesCurrentKey: false,
  });
  await expect(
    t.mutation(internal.auth.profileRecovery.commitRecoveryAttempt, {
      attemptDigest,
      authSubject: profile.user.id,
      installationCredential,
    }),
  ).resolves.toMatchObject({ authFinalized: false });
  await expect(
    t.query(internal.auth.profileRecovery.profileAuthGeneration, {
      touchGrassId: profile.touchGrassId,
    }),
  ).resolves.toBe(2);

  const claims = await Promise.all(
    ["first-concurrent-claim", "second-concurrent-claim"].map((claim) =>
      t.mutation(internal.auth.profileRecovery.claimRecoveryAuthFinalization, {
        attemptDigest,
        authSubject: profile.user.id,
        claim,
      }),
    ),
  );
  expect(claims.filter(Boolean)).toHaveLength(1);
  const winningClaim = claims[0] ? "first-concurrent-claim" : "second-concurrent-claim";
  await t.run(async (ctx) => {
    const attempt = await ctx.db
      .query("profileRecoveryAttempts")
      .withIndex("by_attempt_digest", (query) => query.eq("attemptDigest", attemptDigest))
      .unique();
    if (!attempt) throw new Error("Recovery attempt is missing");
    await ctx.db.patch(attempt._id, {
      authFinalizationLeaseExpiresAt: Date.now() - 1,
    });
  });
  const replacementClaim = "replacement-after-expired-lease";
  await expect(
    t.mutation(internal.auth.profileRecovery.claimRecoveryAuthFinalization, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: replacementClaim,
    }),
  ).resolves.toBe(true);
  await expect(
    t.mutation(internal.auth.profileRecovery.claimRecoveryAuthFinalization, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: winningClaim,
    }),
  ).resolves.toBe(false);

  const overlappingReplay = authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      currentRecoveryKey: profile.recoveryKey,
      installationCredential,
      newRecoveryKey,
      recoveryProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  await new Promise((resolve) => setTimeout(resolve, 50));
  await expect(
    t.mutation(internal.auth.profileRecovery.finalizeRecoveryAuth, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: replacementClaim,
    }),
  ).resolves.toBe(true);
  await expect(overlappingReplay).resolves.toMatchObject({ status: 200 });
  await expect(
    t.mutation(internal.auth.profileRecovery.claimRecoveryAuthFinalization, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: "late-replay-claim",
    }),
  ).resolves.toBe(false);
});

// This test creates 641 sessions and checks six sequential cleanup batches.
// Allow shared CI runners to complete the full scenario.
test("bounded cleanup retries do not consume the Profile credential limit", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  await t.run(async (ctx) => {
    for (let index = 0; index < 641; index += 1) {
      await ctx.runMutation(components.betterAuth.adapter.create, {
        input: {
          data: {
            createdAt: Date.now(),
            expiresAt: Date.now() + 60_000,
            token: `bounded-recovery-session-${index}`,
            updatedAt: Date.now(),
            userId: profile.user.id,
          },
          model: "session",
        },
      });
    }
  });
  const attemptId = recoveryAttemptId("S");
  const newRecoveryKey = replacementRecoveryKey("T");
  const installationCredential = "U".repeat(52);
  const recoveryProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const commit = (currentRecoveryKey: string) =>
    authFetch(t, "/api/auth/touchgrass/recovery/commit", {
      body: JSON.stringify({
        currentRecoveryKey,
        installationCredential,
        newRecoveryKey,
        recoveryProof,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    });
  const finalizationStates: boolean[] = [];
  let currentRecoveryKey = profile.recoveryKey;
  for (let attempt = 0; attempt < 6; attempt += 1) {
    const response = await commit(currentRecoveryKey);
    expect(response.status).toBe(200);
    const body = await json(response);
    const authFinalized = body.authFinalized === true;
    finalizationStates.push(authFinalized);
    currentRecoveryKey = newRecoveryKey;
    if (authFinalized) break;
  }
  expect(finalizationStates).toEqual([false, false, false, false, false, true]);
  await expect(
    t.run((ctx) =>
      ctx.runQuery(components.betterAuth.adapter.findMany, {
        model: "session",
        paginationOpts: { cursor: null, numItems: 700 },
        where: [{ field: "userId", value: profile.user.id }],
      }),
    ),
  ).resolves.toMatchObject({ isDone: true, page: [] });

  await expect(
    t.mutation(internal.auth.profileRecovery.authorizeProfileSession, {
      digest: await recoveryDigest(profile.recoveryKey),
      activeMacGeneration: 1,
      authSubject: profile.user.id,
      sessionId: profile.sessionId,
      touchGrassId: profile.touchGrassId,
    }),
  ).resolves.toBe(false);
  await expect(
    t.query(internal.auth.profileRecovery.profileSessionAuthorized, {
      authSubject: profile.user.id,
      sessionId: profile.sessionId,
    }),
  ).resolves.toBe(false);

  await expect(
    t.mutation(internal.auth.profileRecovery.authorizeProfileSession, {
      digest: await recoveryDigest(newRecoveryKey),
      activeMacGeneration: 2,
      authSubject: profile.user.id,
      sessionId: "recovered-session-id",
      touchGrassId: profile.touchGrassId,
    }),
  ).resolves.toBe(true);
  await expect(
    t.query(internal.auth.profileRecovery.profileSessionAuthorized, {
      authSubject: profile.user.id,
      sessionId: "recovered-session-id",
    }),
  ).resolves.toBe(true);
}, 15_000);

test("concurrent Profile recoveries are first-valid-commit-wins", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const attempts = await Promise.all(
    ["D", "E"].map(async (character, index) => ({
      installationCredential: character.repeat(52),
      newRecoveryKey: replacementRecoveryKey(character),
      proof: await prepareRecovery(
        t,
        profile,
        recoveryAttemptId(character),
        replacementRecoveryKey(character),
        `198.51.100.${index + 1}`,
      ),
    })),
  );
  const commits = await Promise.all(
    attempts.map((attempt, index) =>
      authFetch(
        t,
        "/api/auth/touchgrass/recovery/commit",
        {
          body: JSON.stringify({
            currentRecoveryKey: profile.recoveryKey,
            ...attempt,
            proof: undefined,
            recoveryProof: attempt.proof,
          }),
          headers: { "content-type": "application/json" },
          method: "POST",
        },
        `203.0.113.${index + 1}`,
      ),
    ),
  );
  expect(commits.map(({ status }) => status).sort()).toEqual([200, 401]);
  const winner = commits.findIndex(({ status }) => status === 200);
  const loser = winner === 0 ? 1 : 0;
  await expect(
    authFetch(t, "/api/auth/sign-in/username", {
      body: JSON.stringify({
        password: attempts[winner]!.newRecoveryKey,
        username: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 200 });
  await expect(
    authFetch(t, "/api/auth/sign-in/username", {
      body: JSON.stringify({
        password: attempts[loser]!.newRecoveryKey,
        username: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 401 });
});

test("an expired in-flight recovery can refresh its proof and commit", async () => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-09T12:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const attemptId = recoveryAttemptId("P");
  const newRecoveryKey = replacementRecoveryKey("M");
  const installationCredential = "N".repeat(52);
  await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  await expect(
    t.mutation(internal.auth.profileRecovery.claimRecoveryAttempt, {
      attemptDigest: await recoveryDigest(attemptId),
      authSubject: profile.user.id,
      currentRecoveryKeyIsValid: true,
      currentRecoveryKeyDigest: await recoveryDigest(profile.recoveryKey),
      installationCredentialDigest: await installationCredentialDigest(installationCredential),
      replacementRecoveryKeyDigest: await recoveryDigest(newRecoveryKey),
      replacementReusesCurrentKey: false,
    }),
  ).resolves.toBe(true);

  vi.advanceTimersByTime(5 * 60 * 1_000 + 1);
  const refreshedProof = await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const committed = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      currentRecoveryKey: profile.recoveryKey,
      installationCredential,
      newRecoveryKey,
      recoveryProof: refreshedProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(committed.status).toBe(200);
  expect(await json(committed)).toMatchObject({ activeMacGeneration: 2 });
});

test("an unfinalized recovery blocks the new Active Mac and Profile sign-in", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const attemptId = recoveryAttemptId("U");
  const newRecoveryKey = replacementRecoveryKey("V");
  const installationCredential = "W".repeat(52);
  await prepareRecovery(t, profile, attemptId, newRecoveryKey);
  const attemptDigest = await recoveryDigest(attemptId);
  await t.mutation(internal.auth.profileRecovery.claimRecoveryAttempt, {
    attemptDigest,
    authSubject: profile.user.id,
    currentRecoveryKeyIsValid: true,
    currentRecoveryKeyDigest: await recoveryDigest(profile.recoveryKey),
    installationCredentialDigest: await installationCredentialDigest(installationCredential),
    replacementRecoveryKeyDigest: await recoveryDigest(newRecoveryKey),
    replacementReusesCurrentKey: false,
  });
  await expect(
    t.mutation(internal.auth.profileRecovery.commitRecoveryAttempt, {
      attemptDigest,
      authSubject: profile.user.id,
      installationCredential,
    }),
  ).resolves.toMatchObject({ activeMacGeneration: 2, authFinalized: false });

  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 2,
      installationCredential,
      profileBackfillAnchor: null,
      snapshots: [
        {
          apiEquivalentCost: null,
          correctionReason: null,
          correctionRevision: null,
          coverage: "partial",
          evidenceBasis: "locally-derived",
          observedAt: Date.now(),
          observedTokens: 1,
          provider: "codex",
          rankingDay: new Date().toISOString().slice(0, 10),
          revision: 1,
        },
      ],
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    profile.authenticated.mutation(api.tokenmaxxers.updateDisplayName, {
      displayName: "Blocked while recovery is incomplete",
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    authFetch(t, "/api/auth/sign-in/username", {
      body: JSON.stringify({
        password: profile.recoveryKey,
        username: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 401 });
  await expect(
    authFetch(t, "/api/auth/touchgrass/recovery/prepare", {
      body: JSON.stringify({
        attemptId: recoveryAttemptId("X"),
        recoveryKey: profile.recoveryKey,
        replacementRecoveryKey: replacementRecoveryKey("Y"),
        touchGrassId: profile.touchGrassId,
      }),
      headers: { "content-type": "application/json" },
      method: "POST",
    }),
  ).resolves.toMatchObject({ status: 401 });
  const authFinalizationClaim = "unfinalized-recovery-test";
  await expect(
    t.mutation(internal.auth.profileRecovery.claimRecoveryAuthFinalization, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: authFinalizationClaim,
    }),
  ).resolves.toBe(true);
  await expect(
    t.mutation(internal.auth.profileRecovery.finalizeRecoveryAuth, {
      attemptDigest,
      authSubject: profile.user.id,
      claim: authFinalizationClaim,
    }),
  ).resolves.toBe(true);
});

test("Profile recovery credential failures are indistinguishable and rate-limited", async () => {
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");

  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const wrongRecoveryKey = replacementRecoveryKey("Z");
  const failures = await Promise.all(
    [
      {},
      {
        attemptId: recoveryAttemptId("F"),
        recoveryKey: wrongRecoveryKey,
        replacementRecoveryKey: replacementRecoveryKey("F"),
        touchGrassId: "invalid",
      },
      {
        attemptId: recoveryAttemptId("G"),
        recoveryKey: wrongRecoveryKey,
        replacementRecoveryKey: replacementRecoveryKey("G"),
        touchGrassId: "TG-ZZZZ22",
      },
      {
        attemptId: recoveryAttemptId("H"),
        recoveryKey: wrongRecoveryKey,
        replacementRecoveryKey: replacementRecoveryKey("H"),
        touchGrassId: profile.touchGrassId,
      },
      {
        attemptId: "A".repeat(10_000),
        recoveryKey: "R".repeat(10_000),
        replacementRecoveryKey: "S".repeat(10_000),
        touchGrassId: "T".repeat(10_000),
      },
    ].map((body, index) =>
      authFetch(
        t,
        "/api/auth/touchgrass/recovery/prepare",
        {
          body: JSON.stringify(body),
          headers: { "content-type": "application/json" },
          method: "POST",
        },
        `192.0.2.${index + 1}`,
      ),
    ),
  );
  expect(failures.every(({ status }) => status === 401)).toBe(true);
  expect(new Set(await Promise.all(failures.map((failure) => failure.text())))).toHaveLength(1);

  for (let attempt = 1; attempt < touchGrassAuthPolicy.failedRecoveryKey.attempts; attempt += 1) {
    await authFetch(
      t,
      "/api/auth/touchgrass/recovery/prepare",
      {
        body: JSON.stringify({
          attemptId: recoveryAttemptId(String(attempt)),
          recoveryKey: wrongRecoveryKey,
          replacementRecoveryKey: replacementRecoveryKey("W"),
          touchGrassId: profile.touchGrassId,
        }),
        headers: { "content-type": "application/json" },
        method: "POST",
      },
      "203.0.113.200",
    );
  }
  await expect(
    authFetch(
      t,
      "/api/auth/touchgrass/recovery/prepare",
      {
        body: JSON.stringify({
          attemptId: recoveryAttemptId("Q"),
          recoveryKey: profile.recoveryKey,
          replacementRecoveryKey: replacementRecoveryKey("Q"),
          touchGrassId: profile.touchGrassId,
        }),
        headers: { "content-type": "application/json" },
        method: "POST",
      },
      "203.0.113.200",
    ),
  ).resolves.toMatchObject({ status: 429 });
});

function profilePost(
  t: ReturnType<typeof testBackend>,
  path: string,
  body: Record<string, unknown>,
) {
  return authFetch(t, `/api/auth/touchgrass/${path}`, {
    body: JSON.stringify(body),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
}

function recoveryBackend() {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-09T12:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", crypto.randomUUID() + crypto.randomUUID());
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");
  return testBackend();
}

test("a saved key finds the right Profile without an ID or a unique Display Name", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t, "River");
  const second = await createRecoverableProfile(t, "River", replacementRecoveryKey("S"));
  const request = {
    attemptId: recoveryAttemptId("E"),
    recoveryKey: second.recoveryKey,
    replacementRecoveryKey: replacementRecoveryKey("F"),
    touchGrassId: "",
  };
  for (const invalid of [
    { ...request, recoveryKey: second.displayName },
    { ...request, recoveryKey: second.touchGrassId },
    { ...request, touchGrassId: first.touchGrassId },
  ]) {
    expect((await profilePost(t, "recovery/prepare", invalid)).status).toBe(401);
  }
  const prepared = await profilePost(t, "recovery/prepare", request);
  expect(prepared.status).toBe(200);
  expect(await json(prepared)).toMatchObject({ touchGrassId: second.touchGrassId });
  // Cancelling after preparation must leave both sessions intact.
  for (const profile of [first, second]) {
    expect(
      (await authFetch(t, "/api/auth/convex/token", { headers: bearer(profile.session) })).status,
    ).toBe(200);
  }
});

async function pairMac(
  t: ReturnType<typeof testBackend>,
  first: Awaited<ReturnType<typeof createRecoverableProfile>>,
  letter: string,
) {
  const pairingCode = letter.repeat(24);
  await first.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    installationCredential: INSTALLATION_CREDENTIAL,
    activeMacGeneration: 1,
    pairingCode,
  });
  const mac = { installationCredential: letter.repeat(52), touchGrassId: first.touchGrassId };
  const connected = await profilePost(t, "mac", { ...mac, pairingCode });
  expect(connected.status).toBe(200);
  const result = await json(connected);
  expect(result).not.toHaveProperty("recoveryKey");
  return { ...mac, generation: Number(result.activeMacGeneration) };
}

async function recoverMac(
  t: ReturnType<typeof testBackend>,
  profile: { touchGrassId: string; recoveryKey: string },
  letter: string,
) {
  const newRecoveryKey = replacementRecoveryKey(letter);
  const installationCredential = letter.repeat(52);
  const prepare = await profilePost(t, "recovery/prepare", {
    touchGrassId: profile.touchGrassId,
    recoveryKey: profile.recoveryKey,
    attemptId: recoveryAttemptId(letter),
    replacementRecoveryKey: newRecoveryKey,
  });
  expect(prepare.status).toBe(200);
  const { recoveryProof, touchGrassId: resolvedId } = await json(prepare);
  const commit = await profilePost(t, "recovery/commit", {
    recoveryProof,
    newRecoveryKey,
    installationCredential,
    currentRecoveryKey: profile.recoveryKey,
  });
  expect(commit.status).toBe(200);
  const { activeMacGeneration, touchGrassId } = await json(commit);
  expect(touchGrassId).toBe(profile.touchGrassId || resolvedId);
  return {
    touchGrassId: String(touchGrassId),
    installationCredential,
    recoveryKey: newRecoveryKey,
    generation: Number(activeMacGeneration),
  };
}

test("adding a Mac preserves the first session and its pending uploads", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const second = await pairMac(t, first, "B");
  expect(second.generation).toBe(2);
  expect(
    (await authFetch(t, "/api/auth/convex/token", { headers: bearer(first.session) })).status,
  ).toBe(200);
  await expect(
    first.authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      installationCredential: INSTALLATION_CREDENTIAL,
      revision: 1,
      enabledProviders: ["claude", "codex"],
    }),
  ).resolves.toMatchObject({ outcome: "committed" });
  const list = await profilePost(t, "mac/list", second);
  expect(list.status).toBe(200);
  const activatedAt = await t.query(async () => Date.now());
  expect((await json(list)).macs).toMatchObject([
    { generation: 1, activatedAt, current: false, hasCurrentKey: false },
    {
      generation: 2,
      activatedAt,
      current: true,
      hasCurrentKey: false,
      incomplete: true,
      lastSyncedAt: null,
    },
  ]);
});

test("trusted computers report their operating system", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const second = await pairMac(t, first, "B");
  const owner = {
    touchGrassId: second.touchGrassId,
    installationCredential: INSTALLATION_CREDENTIAL,
  };
  const platforms = async (body: Record<string, unknown>) => {
    const { macs } = await json(await profilePost(t, "mac/list", body));
    return (macs as { platform: string }[]).map(({ platform }) => platform);
  };
  expect(await platforms(second)).toEqual(["unknown", "unknown"]);
  expect((await profilePost(t, "mac/session", { ...second, platform: "linux" })).status).toBe(200);
  expect(await platforms(owner)).toEqual(["unknown", "linux"]);
  await platforms({ ...owner, platform: "macos" });
  expect(await platforms(second)).toEqual(["macos", "linux"]);
  // An unknown or missing value keeps the last known platform.
  await platforms({ ...owner, platform: "my-computer-name" });
  expect(await platforms(owner)).toEqual(["macos", "linux"]);
  // A rejected credential cannot change a label.
  const rejected = { ...owner, installationCredential: "Z".repeat(52), platform: "linux" };
  expect((await profilePost(t, "mac/list", rejected)).status).toBe(401);
  expect(await platforms(owner)).toEqual(["macos", "linux"]);
});

async function openMac(
  t: ReturnType<typeof testBackend>,
  mac: { touchGrassId: string; installationCredential: string },
) {
  const session = await profilePost(t, "mac/session", {
    touchGrassId: mac.touchGrassId,
    installationCredential: mac.installationCredential,
  });
  expect(session.status).toBe(200);
  const token = String((await json(session)).token);
  const response = await authFetch(t, "/api/auth/convex/token", { headers: bearer(token) });
  expect(response.status).toBe(200);
  const payload = jwtPayload(String((await json(response)).token));
  return t.withIdentity({
    subject: String(payload.sub),
    sessionId: String(payload.sessionId),
    tokenIdentifier: `touchgrass|${payload.sub}`,
  });
}

test("a trusted Mac can forget the newest Mac and replace the key without interrupting the others", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const second = await pairMac(t, first, "B");
  const secondClient = await openMac(t, second);
  const third = await pairMac(t, first, "C");
  const thirdClient = await openMac(t, third);
  const owner = {
    touchGrassId: first.touchGrassId,
    installationCredential: INSTALLATION_CREDENTIAL,
  };
  const replacement = {
    ...owner,
    newRecoveryKey: replacementRecoveryKey("D"),
    revokeGeneration: 3,
  };
  for (const invalid of [
    { ...replacement, revokeGeneration: 1 },
    { ...replacement, installationCredential: "Z".repeat(52) },
  ]) {
    expect((await profilePost(t, "mac/replace-key", invalid)).status).toBe(401);
  }
  for (let i = 0; i < 2; i++) {
    expect((await profilePost(t, "mac/replace-key", replacement)).status).toBe(200);
  }
  expect((await profilePost(t, "mac/session", third)).status).toBe(401);
  await expect(
    thirdClient.mutation(api.sync.providerSettings, {
      activeMacGeneration: 3,
      installationCredential: third.installationCredential,
      enabledProviders: ["codex"],
      revision: 1,
    }),
  ).rejects.toThrow("authority-rejected");
  expect(
    (
      await profilePost(t, "recovery/prepare", {
        touchGrassId: first.touchGrassId,
        attemptId: recoveryAttemptId("E"),
        recoveryKey: first.recoveryKey,
        replacementRecoveryKey: replacementRecoveryKey("F"),
      })
    ).status,
  ).toBe(401);
  for (const [client, mac] of [
    [first.authenticated, owner],
    [secondClient, second],
  ] as const) {
    await expect(
      client.mutation(api.tokenmaxxers.ensureProfile, {
        displayName: first.displayName,
        expectedTouchGrassId: first.touchGrassId,
        installationCredential: mac.installationCredential,
      }),
    ).resolves.toMatchObject({ touchGrassId: first.touchGrassId });
  }
  const recovered = await recoverMac(
    t,
    { touchGrassId: "", recoveryKey: replacement.newRecoveryKey },
    "G",
  );
  expect(recovered.generation).toBe(4);
  await openMac(t, recovered);
  expect((await profilePost(t, "mac/session", owner)).status).toBe(401);
  expect((await profilePost(t, "mac/session", second)).status).toBe(401);
});

const upload = (
  client: Awaited<ReturnType<typeof openMac>>,
  mac: { installationCredential: string; generation: number },
  codex: number,
  claude: number,
  revision: number,
) => {
  const common = {
    apiEquivalentCost: null,
    correctionReason: null,
    correctionRevision: null,
    coverage: "complete" as const,
    observedAt: Date.now(),
    rankingDay: new Date().toISOString().slice(0, 10),
    revision,
  };
  return client.mutation(api.sync.dailyUsage, {
    contributions: {
      provider: "claude",
      rankingDay: common.rankingDay,
      entries: [
        {
          key: mac.installationCredential[0]!.toLowerCase().repeat(64),
          tokens: claude,
          account: false,
        },
      ],
    },
    activeMacGeneration: mac.generation,
    installationCredential: mac.installationCredential,
    profileBackfillAnchor: null,
    snapshots: [
      {
        ...common,
        provider: "codex",
        evidenceBasis: "provider-reported",
        observedTokens: codex,
      },
      { ...common, provider: "claude", evidenceBasis: "locally-derived", observedTokens: claude },
    ],
  });
};
const board = (client: Awaited<ReturnType<typeof openMac>>, windowDays: 1 | 7 | 30) =>
  client.query(api.doomerboards.global, { scope: "combined", windowDays });

test("linked Macs build one daily score across retries, overlapping account totals and recovery", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const friend = await createRecoverableProfile(t, first.displayName, replacementRecoveryKey("S"));
  await first.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: friend.touchGrassId,
  });
  const firstMac = { installationCredential: INSTALLATION_CREDENTIAL, generation: 1 };
  await upload(first.authenticated, firstMac, 100, 10, 1);
  const second = await pairMac(t, first, "B");
  const secondClient = await openMac(t, second);
  // Observe the first upload after the pairing transaction commits.
  vi.advanceTimersByTime(1_000);
  await upload(secondClient, second, 120, 15, 1);
  expect(await upload(secondClient, second, 120, 15, 1)).toMatchObject([
    { outcome: "idempotent" },
    { outcome: "idempotent" },
  ]);
  await upload(first.authenticated, firstMac, 140, 12, 2);
  expect(await board(first.authenticated, 1)).toMatchObject([
    { tokenScore: 167, touchGrassId: first.touchGrassId },
  ]);
  vi.advanceTimersByTime(86_400_000);
  const currentFirst = await openMac(t, { ...firstMac, touchGrassId: first.touchGrassId });
  const currentSecond = await openMac(t, second);
  await upload(currentFirst, firstMac, 60, 30, 1);
  await upload(currentSecond, second, 60, 20, 1);
  const restored = await recoverMac(t, first, "C");
  const current = await openMac(t, restored);
  for (const days of [1, 7, 30] as const) {
    expect(await board(current, days)).toEqual([
      {
        displayName: first.displayName,
        touchGrassId: first.touchGrassId,
        rank: 1,
        apiEquivalentCost: null,
        tokenScore: days === 1 ? 110 : 277,
      },
    ]);
  }
  expect(
    await current.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: "2026-08-10",
      scope: "combined",
      windowDays: 1,
    }),
  ).toMatchObject({ savedTokenmaxxerCount: 1 });
  // Both earlier Macs contributed to the frozen day. After recovery,
  // only the delta above the new Mac's activation baseline can upload.
  vi.advanceTimersByTime(1_000);
  const afterRecovery = {
    activeMacGeneration: restored.generation,
    installationCredential: restored.installationCredential,
    profileBackfillAnchor: null,
    snapshots: [
      {
        provider: "claude" as const,
        rankingDay: "2026-08-10",
        observedAt: Date.now(),
        observedTokens: 10,
        evidenceBasis: "locally-derived" as const,
        coverage: "partial" as const,
        correctionReason: null,
        correctionRevision: null,
        revision: 1,
        apiEquivalentCost: null,
      },
    ],
  };
  await current.mutation(api.sync.dailyUsage, afterRecovery);
  await current.mutation(api.sync.dailyUsage, afterRecovery);
  expect(await board(current, 1)).toMatchObject([{ tokenScore: 120 }]);
  expect(await board(current, 30)).toMatchObject([{ tokenScore: 287 }]);
  const next = await recoverMac(t, restored, "D");
  const latest = await openMac(t, next);
  vi.advanceTimersByTime(1_000);
  await latest.mutation(api.sync.dailyUsage, {
    ...afterRecovery,
    activeMacGeneration: next.generation,
    installationCredential: next.installationCredential,
    snapshots: [{ ...afterRecovery.snapshots[0]!, observedAt: Date.now() }],
  });
  expect(await board(latest, 1)).toMatchObject([{ tokenScore: 130 }]);
});

test("the hourly recovery limit gives a definite refusal and leaves current Macs working", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const second = await recoverMac(t, first, "B");
  const third = await recoverMac(t, second, "C");
  const fourth = await recoverMac(t, third, "D");
  const request = {
    touchGrassId: first.touchGrassId,
    attemptId: recoveryAttemptId("E"),
    recoveryKey: fourth.recoveryKey,
    replacementRecoveryKey: replacementRecoveryKey("F"),
  };
  const prepare = await profilePost(t, "recovery/prepare", request);
  const commit = await profilePost(t, "recovery/commit", {
    recoveryProof: (await json(prepare)).recoveryProof,
    currentRecoveryKey: fourth.recoveryKey,
    newRecoveryKey: request.replacementRecoveryKey,
    installationCredential: "F".repeat(52),
  });
  expect(commit.headers.get("x-touchgrass-commit")).toBe("rejected");
  expect(commit.status).toBe(429);
  await openMac(t, fourth);
});

test("every connected Mac can retry an in-day observation after midnight across the retention boundary", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const added = await pairMac(t, first, "B");
  const observedAt = Date.parse("2026-08-10T23:59:59Z");
  const snapshot = {
    apiEquivalentCost: null,
    correctionReason: null,
    correctionRevision: null,
    coverage: "complete" as const,
    observedAt,
    rankingDay: "2026-08-10",
    revision: 1,
    provider: "codex" as const,
    observedTokens: 40,
    evidenceBasis: "provider-reported" as const,
  };
  const batch = {
    activeMacGeneration: added.generation,
    installationCredential: added.installationCredential,
    profileBackfillAnchor: null,
    snapshots: [snapshot],
  };
  vi.setSystemTime(new Date("2026-08-11T00:00:00Z"));
  const client = await openMac(t, added);
  await expect(client.mutation(api.sync.dailyUsage, batch)).resolves.toMatchObject([
    { outcome: "committed" },
  ]);
  expect(await board(client, 7)).toMatchObject([{ tokenScore: 40 }]);
  await expect(
    client.mutation(api.sync.dailyUsage, {
      ...batch,
      snapshots: [{ ...snapshot, observedAt: Date.now(), revision: 2 }],
    }),
  ).rejects.toThrow("observedAt");
  vi.setSystemTime(observedAt + 59 * 86_400_000);
  await expect(
    (await openMac(t, added)).mutation(api.sync.dailyUsage, batch),
  ).resolves.toMatchObject([{ outcome: "idempotent" }]);
  vi.setSystemTime(observedAt + 60 * 86_400_000);
  await expect(
    (await openMac(t, added)).mutation(api.sync.dailyUsage, batch),
  ).resolves.toMatchObject([{ outcome: "idempotent" }]);
  const current = await openMac(t, added);
  await current.mutation(api.sync.dailyUsage, {
    ...batch,
    snapshots: [
      {
        ...snapshot,
        rankingDay: new Date().toISOString().slice(0, 10),
        observedAt: Date.now(),
        observedTokens: 7,
      },
    ],
  });
  expect(await board(current, 30)).toMatchObject([{ tokenScore: 7 }]);
});

async function pairingFixture() {
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-08-05T00:00:00.000Z"));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");
  const t = testBackend();
  const profile = await createRecoverableProfile(t);
  const first = { activeMacGeneration: 1, installationCredential: INSTALLATION_CREDENTIAL };
  return { ...macPairing(t, profile.touchGrassId), first, profile, t };
}

test("pairing keeps the original session, binds each credential, and revokes one Mac", async () => {
  const { connect, session, first, second, pairingCode, profile, t } = await pairingFixture();
  await profile.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    ...first,
    pairingCode,
  });
  vi.advanceTimersByTime(301_000);
  expect((await connect(second.installationCredential, pairingCode)).status).toBe(401);
  await profile.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    ...first,
    pairingCode,
  });
  const result = await connect(second.installationCredential, pairingCode);
  expect(result.status).toBe(200);
  const linked = await json(result);
  expect(linked).toMatchObject({
    activeMacGeneration: 2,
    displayName: "Fabien",
    touchGrassId: profile.touchGrassId,
  });
  expect((await connect("C".repeat(52), pairingCode)).status).toBe(401);
  const other = await session(linked.token);
  const ensure = { displayName: "Fabien", expectedTouchGrassId: profile.touchGrassId };
  await expect(
    other.mutation(api.tokenmaxxers.ensureProfile, {
      ...ensure,
      installationCredential: INSTALLATION_CREDENTIAL,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    other.mutation(api.tokenmaxxers.ensureProfile, {
      ...ensure,
      installationCredential: second.installationCredential,
    }),
  ).resolves.toMatchObject({ activeMacGeneration: 2 });
  const owner = {
    touchGrassId: profile.touchGrassId,
    installationCredential: first.installationCredential,
  };
  const retry = await connect(second.installationCredential, pairingCode);
  expect(await json(retry)).toMatchObject({ activeMacGeneration: 2 });
  expect(
    (
      await profilePost(t, "mac/replace-key", {
        ...owner,
        revokeGeneration: 2,
        newRecoveryKey: replacementRecoveryKey("D"),
      })
    ).status,
  ).toBe(200);
  expect((await connect(second.installationCredential)).status).toBe(401);
  expect((await json(await profilePost(t, "mac/list", owner))).macs).toMatchObject([
    { current: true, generation: 1 },
  ]);
});

test("the added Mac can renew, remove the first Mac, and keep recovery separate", async () => {
  const { connect, session, first, second, pairingCode, profile, t } = await pairingFixture();
  await profile.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    ...first,
    pairingCode,
  });
  const result = await connect(second.installationCredential, pairingCode);
  expect(result.status).toBe(200);
  const renewed = await json(await connect(second.installationCredential));
  const other = await session(renewed.token);
  await other.mutation(api.tokenmaxxers.createMacPairing, {
    ...second,
    pairingCode: "C".repeat(24),
  });
  const owner = {
    touchGrassId: profile.touchGrassId,
    installationCredential: second.installationCredential,
  };
  const saved = replacementRecoveryKey("D");
  expect(
    (
      await profilePost(t, "mac/replace-key", {
        ...owner,
        revokeGeneration: 1,
        newRecoveryKey: saved,
      })
    ).status,
  ).toBe(200);
  expect((await connect(first.installationCredential)).status).toBe(401);
  expect((await json(await profilePost(t, "mac/list", owner))).macs).toMatchObject([
    { current: true, lastSyncedAt: null, incomplete: true },
  ]);
  const newRecoveryKey = replacementRecoveryKey("F");
  const recoveryProof = await prepareRecovery(
    t,
    { ...profile, recoveryKey: saved },
    recoveryAttemptId("E"),
    newRecoveryKey,
  );
  const committed = await authFetch(t, "/api/auth/touchgrass/recovery/commit", {
    body: JSON.stringify({
      currentRecoveryKey: saved,
      installationCredential: "C".repeat(52),
      newRecoveryKey,
      recoveryProof,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(committed.status).toBe(200);
  expect((await connect(second.installationCredential)).status).toBe(401);
});

test("failed pairing attempts cannot block a Mac session renewal or recovery", async () => {
  const { connect, first, second, pairingCode, profile, t } = await pairingFixture();
  await profile.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    ...first,
    pairingCode,
  });
  expect((await connect(second.installationCredential, pairingCode)).status).toBe(200);
  for (let index = 0; index < touchGrassAuthPolicy.failedRecoveryKey.attempts; index++) {
    expect((await connect("C".repeat(52), pairingCode)).status).toBe(401);
  }
  expect((await connect("C".repeat(52), pairingCode)).status).toBe(429);
  expect((await connect(second.installationCredential)).status).toBe(200);
  await prepareRecovery(t, profile, recoveryAttemptId("E"), replacementRecoveryKey("F"));
});

test("a paired Mac can replace a lost key and invalidate a pending code without signing anyone out", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const mac = await pairMac(t, first, "B");
  const second = await openMac(t, mac);
  const owner = {
    touchGrassId: first.touchGrassId,
    installationCredential: INSTALLATION_CREDENTIAL,
  };
  const pairingCode = "J".repeat(24);
  await first.authenticated.mutation(api.tokenmaxxers.createMacPairing, {
    activeMacGeneration: 1,
    installationCredential: INSTALLATION_CREDENTIAL,
    pairingCode,
  });
  const newRecoveryKey = replacementRecoveryKey("F");
  const replace = { ...mac, newRecoveryKey };
  for (let i = 0; i < 2; i++)
    expect((await profilePost(t, "mac/replace-key", replace)).status).toBe(200);
  expect(
    (
      await profilePost(t, "mac", {
        touchGrassId: first.touchGrassId,
        installationCredential: "G".repeat(52),
        pairingCode,
      })
    ).status,
  ).toBe(401);
  const originalList = await json(
    await profilePost(t, "mac/list", { ...owner, recoveryKey: first.recoveryKey }),
  );
  const currentList = await json(
    await profilePost(t, "mac/list", { ...mac, recoveryKey: newRecoveryKey }),
  );
  expect(originalList.macs).toMatchObject([
    { current: true, hasCurrentKey: false },
    { current: false, hasCurrentKey: false },
  ]);
  expect(currentList.macs).toMatchObject([
    { current: false, hasCurrentKey: false },
    { current: true, hasCurrentKey: true },
  ]);
  expect(JSON.stringify(currentList)).not.toContain(newRecoveryKey);
  for (const [client, credential, generation] of [
    [first.authenticated, owner, 1],
    [second, mac, 2],
  ] as const) {
    await expect(
      client.mutation(api.sync.providerSettings, {
        activeMacGeneration: generation,
        installationCredential: credential.installationCredential,
        revision: 1,
        enabledProviders: ["codex"],
      }),
    ).resolves.toMatchObject({ outcome: "committed" });
  }
  const attempt = {
    touchGrassId: "",
    attemptId: recoveryAttemptId("E"),
    replacementRecoveryKey: replacementRecoveryKey("H"),
  };
  expect(
    (await profilePost(t, "recovery/prepare", { ...attempt, recoveryKey: first.recoveryKey }))
      .status,
  ).toBe(401);
  const access = await profilePost(t, "recovery/prepare", {
    ...attempt,
    recoveryKey: newRecoveryKey,
  });
  expect(await json(access)).toMatchObject({ touchGrassId: first.touchGrassId });
});

test("failed renewals on a forgotten Mac cannot block the other Macs on the same network", async () => {
  const t = recoveryBackend();
  const first = await createRecoverableProfile(t);
  const lost = await pairMac(t, first, "B");
  const owner = {
    touchGrassId: first.touchGrassId,
    installationCredential: INSTALLATION_CREDENTIAL,
  };
  expect(
    (
      await profilePost(t, "mac/replace-key", {
        ...owner,
        revokeGeneration: 2,
        newRecoveryKey: replacementRecoveryKey("C"),
      })
    ).status,
  ).toBe(200);
  for (let i = 0; i < touchGrassAuthPolicy.failedRecoveryKey.attempts; i++) {
    expect((await profilePost(t, "mac/session", lost)).status).toBe(401);
  }
  expect((await profilePost(t, "mac/session", lost)).status).toBe(429);
  await openMac(t, owner);
  expect((await profilePost(t, "mac/list", owner)).status).toBe(200);
  expect(
    (
      await profilePost(t, "mac/replace-key", {
        ...owner,
        newRecoveryKey: replacementRecoveryKey("D"),
      })
    ).status,
  ).toBe(200);
  expect((await profilePost(t, "mac/session", lost)).status).toBe(429);
});
