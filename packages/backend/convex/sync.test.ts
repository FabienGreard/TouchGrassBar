/// <reference types="vite/client" />

import betterAuthTest from "@convex-dev/better-auth/test";
import migrationsTest from "@convex-dev/migrations/test";
import rateLimiterTest from "@convex-dev/rate-limiter/test";
import { APPROVED_PRICING_BASES_BY_PROVIDER } from "@touchgrass/contracts";
import { convexTest } from "convex-test";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { api, internal } from "./_generated/api";
import { authFetch, bearer, json, jwtPayload, macPairing } from "../tests/mac-pairing";
import { installationCredentialDigest } from "./model/profile";
import type { UsageSnapshot } from "./model/values";
import schema from "./schema";

const modules = import.meta.glob("./**/*.ts");
const TODAY = "2026-08-08";
const NOW = new Date(`${TODAY}T12:00:00.000Z`);
const TOUCH_GRASS_ID_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ";

function publicIdFor(index: number) {
  let remaining = index;
  let suffix = "";
  for (let position = 0; position < 6; position += 1) {
    suffix = TOUCH_GRASS_ID_ALPHABET[remaining % TOUCH_GRASS_ID_ALPHABET.length] + suffix;
    remaining = Math.floor(remaining / TOUCH_GRASS_ID_ALPHABET.length);
  }
  return `TG-${suffix}`;
}

function testBackend() {
  const t = convexTest(schema, modules);
  betterAuthTest.register(t);
  migrationsTest.register(t);
  rateLimiterTest.register(t);
  return t;
}

function installationCredential(character: string) {
  return character.repeat(52);
}

async function authenticateProfile(t: ReturnType<typeof testBackend>, displayName: string) {
  const preparation = await authFetch(t, "/api/auth/touchgrass/prepare", {
    method: "POST",
  });
  expect(preparation.status).toBe(200);
  const prepared = await json(preparation);
  const recoveryKey = `${crypto.randomUUID()}${crypto.randomUUID()}`;
  const signup = await authFetch(t, "/api/auth/sign-up/email", {
    body: JSON.stringify({
      email: `${String(prepared.touchGrassId).toLowerCase()}@profile.touchgrass.invalid`,
      name: displayName,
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
  const user = (await json(signup)).user as { id: string };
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
  const tokenResponse = await authFetch(t, "/api/auth/convex/token", {
    headers: bearer(sessionToken),
  });
  expect(tokenResponse.status).toBe(200);
  const { token: convexJwt } = (await json(tokenResponse)) as { token: string };
  const payload = jwtPayload(convexJwt);
  const authenticated = t.withIdentity({
    sessionId: payload.sessionId as string,
    subject: user.id,
    tokenIdentifier: `touchgrass|${user.id}`,
  });
  return {
    authenticated,
    sessionToken,
    touchGrassId: String(prepared.touchGrassId),
  };
}

async function createProfile(
  t: ReturnType<typeof testBackend>,
  credential: string,
  displayName: string,
) {
  const profile = await authenticateProfile(t, displayName);
  await expect(
    profile.authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName,
      expectedTouchGrassId: profile.touchGrassId,
      installationCredential: credential,
    }),
  ).resolves.toEqual({
    activeMacActivatedAt: NOW.getTime(),
    activeMacGeneration: 1,
    displayName,
    touchGrassId: profile.touchGrassId,
  });
  return profile;
}

async function transferActiveDevice(
  t: ReturnType<typeof testBackend>,
  touchGrassId: string,
  credential: string,
  generation: number,
) {
  const credentialDigest = await installationCredentialDigest(credential);
  return t.run(async (ctx) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId) {
      throw new Error("Active Mac missing");
    }
    await ctx.db.patch(tokenmaxxer.activeDeviceId, { revokedAt: Date.now() });
    const activeMacActivatedAt = Date.now();
    const deviceId = await ctx.db.insert("devices", {
      createdAt: activeMacActivatedAt,
      generation,
      installationCredentialDigest: credentialDigest,
      lastSeenAt: Date.now(),
      tokenmaxxerId: tokenmaxxer._id,
      usageBackfillCompletedAt: null,
    });
    await ctx.db.patch(tokenmaxxer._id, {
      activeDeviceId: deviceId,
      authSessionGeneration: generation,
    });
    return activeMacActivatedAt;
  });
}

function usageSnapshot(overrides: Partial<UsageSnapshot> = {}): UsageSnapshot {
  const evidenceBasis = overrides.evidenceBasis ?? "locally-derived";
  const provider = overrides.provider ?? "codex";
  return {
    apiEquivalentCost: {
      coveragePercent: null,
      micros: 1_000,
      pricingBasis:
        provider === "codex" ? "openai-api-2026-08-09-v3" : "anthropic-standard-2026-08-07-v1",
      quality: evidenceBasis === "provider-reported" ? "reconciled" : "local-only",
    },
    correctionReason: null,
    correctionRevision: null,
    coverage: "complete",
    evidenceBasis,
    observedAt: NOW.getTime(),
    observedTokens: 100,
    provider,
    rankingDay: TODAY,
    revision: 1,
    ...overrides,
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  // With a frozen clock, convex-test rounds the authentication commits up to
  // the next millisecond. Start one tick early so sync runs at exactly NOW.
  vi.setSystemTime(NOW.getTime() - 1);
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

test("a snapshot and its contributions use one daily write and match separate uploads", async () => {
  const snapshots = [usageSnapshot({ observedTokens: 160 })];
  const contributions = {
    provider: "codex" as const,
    rankingDay: TODAY,
    entries: Array.from({ length: 16 }, (_, index) => ({
      account: false,
      key: index.toString(16).repeat(64),
      tokens: 10,
    })),
  };
  const run = async (together: boolean) => {
    const t = testBackend();
    const credential = installationCredential("A");
    const { authenticated } = await createProfile(t, credential, "River");
    const send = (rows: UsageSnapshot[], keys?: typeof contributions) =>
      authenticated.run(async (ctx) => {
        const result = await ctx.runMutation(api.sync.dailyUsage, {
          activeMacGeneration: 1,
          installationCredential: credential,
          profileBackfillAnchor: null,
          snapshots: rows,
          ...(keys ? { contributions: keys } : {}),
        });
        const metrics = await ctx.meta.getTransactionMetrics();
        return {
          result,
          writes: metrics.documentsWritten.used,
          bytes: metrics.bytesRead.used + metrics.bytesWritten.used,
        };
      });
    const first = await send(snapshots, together ? contributions : undefined);
    const second = together ? null : await send([], contributions);
    const scores = await t.query(async (ctx) =>
      (await ctx.db.query("publicUsages").take(10)).map(
        ({ boardKey, tokenScore, apiEquivalentCost }) => ({
          boardKey,
          tokenScore,
          apiEquivalentCost,
        }),
      ),
    );
    return { ...first, scores, bytes: first.bytes + (second?.bytes ?? 0) };
  };
  const separate = await run(false);
  const combined = await run(true);
  expect(combined.result).toMatchObject([{ outcome: "committed", revision: 1 }]);
  expect(combined.result).toEqual(separate.result);
  expect(combined.scores).toHaveLength(9);
  expect(combined.scores).toEqual(separate.scores);
  expect(combined.scores).toContainEqual({
    boardKey: "tokens-v1:combined:1d",
    tokenScore: 160,
    apiEquivalentCost: snapshots[0]!.apiEquivalentCost,
  });
  expect(combined.bytes).toBeLessThan(separate.bytes);
  // Only the new keys require writes beyond those of the snapshot.
  expect(combined.writes).toBe(separate.writes + contributions.entries.length);
});

test("a fresh snapshot still updates the score when its contribution keys repeat", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "River");
  const batch = {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: null,
    contributions: {
      provider: "codex" as const,
      rankingDay: TODAY,
      entries: [{ account: false, key: "a".repeat(64), tokens: 100 }],
    },
  };
  await authenticated.mutation(api.sync.dailyUsage, { ...batch, snapshots: [usageSnapshot()] });
  const updated = usageSnapshot({ revision: 2, observedTokens: 110 });
  const retry = { ...batch, snapshots: [updated] };
  expect(await authenticated.mutation(api.sync.dailyUsage, retry)).toMatchObject([
    { outcome: "committed", revision: 2 },
  ]);
  expect(await authenticated.mutation(api.sync.dailyUsage, retry)).toMatchObject([
    { outcome: "idempotent", revision: 2 },
  ]);
  expect(
    await authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY }),
  ).toMatchObject([{ tokenScore: 110, apiEquivalentCost: updated.apiEquivalentCost }]);
});

test("first Profile accepts a thirty UTC day backfill atomically", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const snapshots = Array.from({ length: 30 }, (_, offset) => {
    const rankingDay = new Date(NOW.getTime() - offset * 24 * 60 * 60 * 1_000)
      .toISOString()
      .slice(0, 10);
    return [
      usageSnapshot({
        evidenceBasis: "provider-reported",
        observedAt: NOW.getTime(),
        observedTokens: 100,
        provider: "codex",
        rankingDay,
      }),
      usageSnapshot({
        evidenceBasis: "locally-derived",
        observedAt: NOW.getTime(),
        observedTokens: 200,
        provider: "claude",
        rankingDay,
      }),
    ];
  }).flat();

  const first = await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots,
  });
  expect(first).toHaveLength(60);
  expect(first.every(({ outcome }) => outcome === "committed")).toBe(true);

  const stored = await t.run(async (ctx) => ({
    buckets: await ctx.db.query("usageBuckets").collect(),
    daily: await ctx.db.query("userDailyUsage").collect(),
    device: await ctx.db.query("devices").first(),
    scores: await ctx.db.query("publicUsages").collect(),
  }));
  expect(stored.buckets).toHaveLength(60);
  expect(stored.daily).toHaveLength(60);
  expect(stored.device?.usageBackfillCompletedAt).toBe(NOW.getTime());
  expect(stored.scores).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: expect.objectContaining({ micros: 60_000 }),
      scope: "combined",
      tokenScore: 9_000,
      windowDays: 30,
    }),
  );

  const retry = await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots,
  });
  expect(retry).toHaveLength(60);
  expect(retry.every(({ outcome }) => outcome === "idempotent")).toBe(true);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual(
    stored.buckets,
  );

  const historicalCorrection = {
    ...snapshots.find(
      (snapshot) => snapshot.provider === "claude" && snapshot.rankingDay !== TODAY,
    )!,
    correctionReason: "parser-correction" as const,
    correctionRevision: 2,
    observedAt: NOW.getTime() + 1_000,
    observedTokens: 180,
    revision: 2,
  };
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [historicalCorrection],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "claude",
      rankingDay: historicalCorrection.rankingDay,
      revision: 2,
    },
  ]);
});

test("a completed sparse Profile backfill accepts recovered original-window days", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const oldestDay = new Date(NOW.getTime() - 29 * 24 * 60 * 60 * 1_000).toISOString().slice(0, 10);
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [usageSnapshot(), usageSnapshot({ rankingDay: oldestDay })],
  });
  const missingDay = new Date(NOW.getTime() - 1 * 24 * 60 * 60 * 1_000).toISOString().slice(0, 10);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot({ rankingDay: missingDay })],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 1 }]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toHaveLength(3);
});

test("an empty Profile backfill completes once and permits recovered history", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [],
    }),
  ).resolves.toEqual([]);
  expect(
    await t.run(async (ctx) => (await ctx.db.query("devices").first())?.usageBackfillCompletedAt),
  ).toBe(NOW.getTime());

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [],
    }),
  ).resolves.toEqual([]);

  const previousDay = new Date(NOW.getTime() - 24 * 60 * 60 * 1_000).toISOString().slice(0, 10);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot({ rankingDay: previousDay })],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 1 }]);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot()],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 1 }]);
});

test("a Profile backfill completion rolls back with one invalid row", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const outsideProfileWindow = new Date(NOW.getTime() - 30 * 24 * 60 * 60 * 1_000)
    .toISOString()
    .slice(0, 10);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [usageSnapshot(), usageSnapshot({ rankingDay: outsideProfileWindow })],
    }),
  ).rejects.toThrow("outside the Profile window");

  await expect(
    t.run(async (ctx) => ({
      buckets: await ctx.db.query("usageBuckets").collect(),
      completedAt: (await ctx.db.query("devices").first())?.usageBackfillCompletedAt,
    })),
  ).resolves.toEqual({ buckets: [], completedAt: null });
});

test("a normal sync cannot use an empty batch or an invalid Profile anchor", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [],
    }),
  ).rejects.toThrow("between 1 and 62");
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: "2026-08-07",
      snapshots: [],
    }),
  ).rejects.toThrow("must match the Active Mac creation UTC day");
});

test("a marked Profile batch cannot join the next current UTC day", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const nextDay = "2026-08-09";
  const nextObservedAt = Date.parse(`${nextDay}T00:01:00.000Z`);
  vi.setSystemTime(nextObservedAt);
  const nextDaySnapshot = usageSnapshot({
    observedAt: nextObservedAt,
    rankingDay: nextDay,
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [nextDaySnapshot],
    }),
  ).rejects.toThrow("marked Profile backfill snapshot is outside");
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [nextDaySnapshot],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 1 }]);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [nextDaySnapshot],
    }),
  ).rejects.toThrow("marked Profile backfill snapshot is outside");
});

test("a marked Profile retry admits the latest anchor-day revision", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  vi.setSystemTime(new Date("2026-08-09T00:01:00.000Z"));
  const latestAnchorSnapshot = usageSnapshot({
    observedAt: Date.parse(`${TODAY}T23:59:30.000Z`),
    observedTokens: 120,
    revision: 2,
  });
  const args = {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [latestAnchorSnapshot],
  };

  await expect(authenticated.mutation(api.sync.dailyUsage, args)).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 2,
    },
  ]);
  await expect(authenticated.mutation(api.sync.dailyUsage, args)).resolves.toEqual([
    {
      outcome: "idempotent",
      provider: "codex",
      rankingDay: TODAY,
      revision: 2,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").first())).toMatchObject({
    observedTokens: 120,
    revision: 2,
  });
});

test("a completed Profile accepts only in-day delayed post-anchor rows", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const secondRollover = Date.parse("2026-08-10T00:01:00.000Z");
  vi.setSystemTime(secondRollover);
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [],
  });

  const delayedDay = "2026-08-09";
  const delayed = usageSnapshot({
    observedAt: Date.parse(`${delayedDay}T23:59:00.000Z`),
    observedTokens: 120,
    rankingDay: delayedDay,
    revision: 2,
  });
  const delayedArgs = {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: null,
    snapshots: [delayed],
  };
  await expect(authenticated.mutation(api.sync.dailyUsage, delayedArgs)).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: delayedDay,
      revision: 2,
    },
  ]);
  await expect(authenticated.mutation(api.sync.dailyUsage, delayedArgs)).resolves.toEqual([
    {
      outcome: "idempotent",
      provider: "codex",
      rankingDay: delayedDay,
      revision: 2,
    },
  ]);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [usageSnapshot({ rankingDay: "2026-08-07" })],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 1 }]);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [
        usageSnapshot({
          observedAt: secondRollover,
          provider: "claude",
          rankingDay: delayedDay,
          revision: 2,
        }),
      ],
    }),
  ).rejects.toThrow("must use in-day observation evidence");
});

test("a marked Profile backfill rejects more than sixty total snapshots", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const snapshots = Array.from({ length: 31 }, (_, offset) => {
    const rankingDay = new Date(NOW.getTime() - offset * 24 * 60 * 60 * 1_000)
      .toISOString()
      .slice(0, 10);
    return [
      usageSnapshot({ provider: "codex", rankingDay }),
      usageSnapshot({ provider: "claude", rankingDay }),
    ];
  })
    .flat()
    .slice(0, 61);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots,
    }),
  ).rejects.toThrow("at most 60 Daily Usage Snapshots");
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual([]);
});

test("a first Active Mac corrects a later current day after UTC rollover", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot()],
  });
  const laterDay = "2026-08-09";
  const laterObservedAt = Date.parse(`${laterDay}T12:00:00.000Z`);
  vi.setSystemTime(laterObservedAt);
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({
        apiEquivalentCost: {
          coveragePercent: null,
          micros: 2_000,
          pricingBasis: "openai-api-2026-08-09-v3",
          quality: "local-only",
        },
        observedAt: laterObservedAt,
        observedTokens: 200,
        rankingDay: laterDay,
      }),
    ],
  });

  const correctionObservedAt = Date.parse("2026-08-10T12:00:00.000Z");
  vi.setSystemTime(correctionObservedAt);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          apiEquivalentCost: {
            coveragePercent: null,
            micros: 1_500,
            pricingBasis: "openai-api-2026-08-09-v3",
            quality: "local-only",
          },
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedAt: correctionObservedAt,
          observedTokens: 150,
          rankingDay: laterDay,
          revision: 2,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: laterDay,
      revision: 2,
    },
  ]);

  const corrected = await t.run(async (ctx) => ({
    bucket: (await ctx.db.query("usageBuckets").collect()).find(
      (row) => row.rankingDay === laterDay,
    ),
    daily: (await ctx.db.query("userDailyUsage").collect()).find(
      (row) => row.rankingDay === laterDay,
    ),
    score: (await ctx.db.query("publicUsages").collect()).find(
      (row) => row.scope === "combined" && row.windowDays === 30,
    ),
  }));
  expect(corrected.bucket).toMatchObject({
    observedTokens: 150,
    revision: 2,
  });
  expect(corrected.daily).toMatchObject({ observedTokens: 150 });
  expect(corrected.score).toMatchObject({ tokenScore: 250 });
});

test("newer Codex local usage replaces the account total on every leaderboard exactly once", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated, touchGrassId } = await createProfile(t, credential, "Fabien");
  const send = (snapshots: UsageSnapshot[]) =>
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots,
    });
  await send([
    usageSnapshot({ evidenceBasis: "provider-reported", observedTokens: 22_640_561 }),
    usageSnapshot({ provider: "claude", observedTokens: 463_435 }),
  ]);
  const local = usageSnapshot({
    observedAt: NOW.getTime(),
    observedTokens: 551_176_193,
    revision: 2,
  });
  expect(await send([local])).toMatchObject([{ outcome: "committed", revision: 2 }]);
  expect(await send([local])).toMatchObject([{ outcome: "idempotent", revision: 2 }]);
  for (const windowDays of [1, 7, 30] as const) {
    for (const scope of ["codex", "combined"] as const) {
      const rows = await authenticated.query(api.doomerboards.currentGlobal, {
        rankingDay: TODAY,
        scope,
        windowDays,
      });
      expect(rows.find((row) => row.touchGrassId === touchGrassId)).toMatchObject({
        tokenScore: local.observedTokens + (scope === "combined" ? 463_435 : 0),
      });
    }
  }
  // A later explicit account bucket remains authoritative, even when lower.
  const returnedAccount = usageSnapshot({
    correctionReason: "provider-replacement",
    correctionRevision: 3,
    evidenceBasis: "provider-reported",
    observedAt: NOW.getTime() + 2000,
    observedTokens: 500_000_000,
    revision: 3,
  });
  expect(await send([returnedAccount])).toMatchObject([{ outcome: "committed" }]);
  expect(await send([local])).toMatchObject([{ outcome: "stale" }]);
  expect(await send([returnedAccount])).toMatchObject([{ outcome: "idempotent" }]);
  const rows = await authenticated.query(api.doomerboards.currentGlobal, {
    rankingDay: TODAY,
    scope: "combined",
    windowDays: 1,
  });
  expect(rows.find((row) => row.touchGrassId === touchGrassId)?.tokenScore).toBe(500_463_435);
  expect(await t.run(async (ctx) => ctx.db.query("usageCorrectionAudits").collect())).toHaveLength(
    1,
  );
});

test("a completed Codex replay keeps correction provenance when it exceeds an account bucket", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const send = (snapshots: UsageSnapshot[]) =>
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots,
    });
  await send([usageSnapshot({ evidenceBasis: "provider-reported", observedTokens: 190_199_978 })]);
  for (const observedTokens of [190_199_978, 100_000_000]) {
    await expect(
      send([
        usageSnapshot({
          observedTokens,
          revision: 2,
          correctionReason: "parser-correction",
          correctionRevision: 2,
        }),
      ]),
    ).resolves.toMatchObject([{ outcome: "stale", revision: 2 }]);
  }
  const replay = usageSnapshot({
    observedTokens: 686_369_197,
    revision: 2,
    correctionReason: "parser-correction",
    correctionRevision: 2,
  });
  expect(await send([replay])).toMatchObject([{ outcome: "committed", revision: 2 }]);
  expect(await send([replay])).toMatchObject([{ outcome: "idempotent", revision: 2 }]);
  await expect(send([{ ...replay, revision: 3, observedTokens: 680_000_000 }])).rejects.toThrow();
  const correction = { ...replay, revision: 3, correctionRevision: 3, observedTokens: 680_000_000 };
  expect(await send([correction])).toMatchObject([{ outcome: "committed", revision: 3 }]);
});

test("provider-reported evidence rejects local totals without newer usage", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const providerSnapshot = usageSnapshot({
    evidenceBasis: "provider-reported",
    observedTokens: 100,
  });
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [providerSnapshot],
  });

  for (const [observedTokens, offset] of [
    [80, 100],
    [100, 100],
  ] as const) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 1,
        installationCredential: credential,
        snapshots: [
          usageSnapshot({
            observedAt: NOW.getTime() + offset,
            observedTokens,
            revision: 2,
          }),
        ],
      }),
    ).resolves.toEqual([
      {
        outcome: "stale",
        provider: "codex",
        rankingDay: TODAY,
        revision: 2,
      },
    ]);
  }

  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").first())).toMatchObject({
    evidenceBasis: "provider-reported",
    observedTokens: 100,
    revision: 1,
  });
});

test("a retained Codex correction keeps an approved prior pricing basis", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const previousDay = new Date(NOW.getTime() - 24 * 60 * 60 * 1_000).toISOString().slice(0, 10);
  const priorCost = {
    coveragePercent: null,
    micros: 1_000,
    pricingBasis: "openai-standard-2026-08-06-v1",
    quality: "local-only" as const,
  };
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [
      usageSnapshot({
        apiEquivalentCost: priorCost,
        rankingDay: previousDay,
      }),
    ],
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          apiEquivalentCost: priorCost,
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedAt: NOW.getTime() + 1_000,
          observedTokens: 90,
          rankingDay: previousDay,
          revision: 2,
        }),
      ],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 2 }]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").first())).toMatchObject({
    apiEquivalentCost: priorCost,
    observedTokens: 90,
    revision: 2,
  });
});

test("a Claude pricing catalog correction accepts the new basis without changing tokens", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Claude pricing recovery");
  const previousCost = {
    coveragePercent: null,
    micros: 1_000,
    pricingBasis: "anthropic-standard-2026-09-30-v1",
    quality: "local-only" as const,
  };
  const previous = usageSnapshot({ apiEquivalentCost: previousCost, provider: "claude" });
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [previous],
  });
  const tokenScore = await t.run(async (ctx) => {
    const board = await ctx.db
      .query("publicUsages")
      .withIndex("by_boardKey_tokenScore_touchGrassId", (q) =>
        q.eq("boardKey", "tokens-v1:claude:1d"),
      )
      .first();
    return board?.tokenScore;
  });
  expect(tokenScore).toBe(previous.observedTokens);
  const correctedCost = {
    ...previousCost,
    micros: 500,
    pricingBasis: "anthropic-standard-2026-10-09-v1",
  };
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [
        {
          ...previous,
          apiEquivalentCost: correctedCost,
          observedAt: NOW.getTime() + 1_000,
          revision: 2,
        },
      ],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 2 }]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").first())).toMatchObject({
    apiEquivalentCost: correctedCost,
    observedTokens: previous.observedTokens,
    revision: 2,
  });
  expect(
    await t.run(async (ctx) => {
      const board = await ctx.db
        .query("publicUsages")
        .withIndex("by_boardKey_tokenScore_touchGrassId", (q) =>
          q.eq("boardKey", "tokens-v1:claude:1d"),
        )
        .first();
      return board?.tokenScore;
    }),
  ).toBe(tokenScore);
});

// This test creates and syncs one independent Profile per supported pricing basis.
// Allow shared CI runners to complete the full scenario.
test("every native pricing basis is accepted by Usage Snapshot sync", async () => {
  for (const [provider, pricingBases] of Object.entries(APPROVED_PRICING_BASES_BY_PROVIDER) as [
    "claude" | "codex",
    readonly string[],
  ][]) {
    for (const pricingBasis of pricingBases) {
      const t = testBackend();
      const credential = installationCredential("A");
      const { authenticated } = await createProfile(t, credential, `Profile ${pricingBasis}`);

      await expect(
        authenticated.mutation(api.sync.dailyUsage, {
          activeMacGeneration: 1,
          installationCredential: credential,
          profileBackfillAnchor: TODAY,
          snapshots: [
            usageSnapshot({
              apiEquivalentCost: {
                coveragePercent: null,
                micros: 1_000,
                pricingBasis,
                quality: "local-only",
              },
              provider,
            }),
          ],
        }),
      ).resolves.toMatchObject([{ outcome: "committed" }]);
    }
  }
}, 15_000);

test("both providers commit atomically and retries report exact revision outcomes", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const snapshots = [
    usageSnapshot(),
    usageSnapshot({
      apiEquivalentCost: null,
      evidenceBasis: "provider-reported",
      observedAt: NOW.getTime() + 5 * 60 * 1_000,
      observedTokens: 200,
      provider: "claude",
    }),
  ];

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots,
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
    {
      outcome: "committed",
      provider: "claude",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  const beforeRetry = await t.run(async (ctx) => ctx.db.query("usageBuckets").collect());
  expect(beforeRetry).toHaveLength(2);
  expect(await t.run(async (ctx) => ctx.db.query("publicUsages").collect())).toHaveLength(9);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots,
    }),
  ).resolves.toEqual([
    {
      outcome: "idempotent",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
    {
      outcome: "idempotent",
      provider: "claude",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual(beforeRetry);

  const higherSnapshots = snapshots.map((snapshot) =>
    Object.assign({}, snapshot, {
      observedTokens: snapshot.observedTokens + 1,
    }),
  );
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: higherSnapshots,
    }),
  ).resolves.toEqual([
    {
      outcome: "stale",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
    {
      outcome: "stale",
      provider: "claude",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual(beforeRetry);

  const lowerSnapshots = snapshots.map((snapshot) =>
    Object.assign({}, snapshot, {
      observedTokens: snapshot.observedTokens - 1,
    }),
  );
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: lowerSnapshots,
    }),
  ).resolves.toEqual([
    {
      outcome: "conflict",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
    {
      outcome: "conflict",
      provider: "claude",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual(beforeRetry);

  const olderObservations = snapshots.map((snapshot) =>
    Object.assign({}, snapshot, {
      observedAt: snapshot.observedAt - 1,
      observedTokens: snapshot.observedTokens + 1,
      revision: 2,
    }),
  );
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: olderObservations,
    }),
  ).resolves.toEqual([
    {
      outcome: "conflict",
      provider: "codex",
      rankingDay: TODAY,
      revision: 2,
    },
    {
      outcome: "conflict",
      provider: "claude",
      rankingDay: TODAY,
      revision: 2,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual(beforeRetry);

  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot({ observedTokens: 110, revision: 3 })],
  });
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot({ revision: 2 })],
    }),
  ).resolves.toEqual([
    {
      outcome: "stale",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);
});

test("provider settings exclude accepted usage and restore retained history", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({ observedTokens: 100 }),
      usageSnapshot({ observedTokens: 200, provider: "claude" }),
    ],
  });

  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex"],
      installationCredential: credential,
      revision: 1,
    }),
  ).resolves.toEqual({ outcome: "committed", revision: 1 });
  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex"],
      installationCredential: credential,
      revision: 1,
    }),
  ).resolves.toEqual({ outcome: "idempotent", revision: 1 });
  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex", "claude"],
      installationCredential: credential,
      revision: 1,
    }),
  ).resolves.toEqual({ outcome: "stale", revision: 1 });

  const disabled = await t.run(async (ctx) => ({
    daily: await ctx.db.query("userDailyUsage").collect(),
    scores: await ctx.db.query("publicUsages").collect(),
    settings: await ctx.db.query("deviceProviderSettings").collect(),
  }));
  expect(disabled.daily).toHaveLength(2);
  expect(disabled.settings).toMatchObject([
    { claudeEnabled: false, codexEnabled: true, revision: 1 },
  ]);
  expect(
    disabled.scores.find((row) => row.scope === "combined" && row.windowDays === 1),
  ).toMatchObject({ tokenScore: 100 });
  expect(
    disabled.scores.find((row) => row.scope === "claude" && row.windowDays === 1),
  ).toMatchObject({ tokenScore: 0 });

  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex", "claude"],
      installationCredential: credential,
      revision: 2,
    }),
  ).resolves.toEqual({ outcome: "committed", revision: 2 });
  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex"],
      installationCredential: credential,
      revision: 1,
    }),
  ).resolves.toEqual({ outcome: "stale", revision: 2 });

  let combined = await t.run(async (ctx) =>
    (await ctx.db.query("publicUsages").collect()).find(
      (row) => row.scope === "combined" && row.windowDays === 1,
    ),
  );
  expect(combined).toMatchObject({ tokenScore: 300 });

  await authenticated.mutation(api.sync.providerSettings, {
    activeMacGeneration: 1,
    enabledProviders: [],
    installationCredential: credential,
    revision: 3,
  });
  combined = await t.run(async (ctx) =>
    (await ctx.db.query("publicUsages").collect()).find(
      (row) => row.scope === "combined" && row.windowDays === 1,
    ),
  );
  expect(combined).toMatchObject({ tokenScore: 0 });

  await authenticated.mutation(api.sync.providerSettings, {
    activeMacGeneration: 1,
    enabledProviders: ["claude"],
    installationCredential: credential,
    revision: 4,
  });
  combined = await t.run(async (ctx) =>
    (await ctx.db.query("publicUsages").collect()).find(
      (row) => row.scope === "combined" && row.windowDays === 1,
    ),
  );
  expect(combined).toMatchObject({ tokenScore: 200 });
});

test("provider settings require exact Active Mac authority and values", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");

  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["codex"],
      installationCredential: installationCredential("B"),
      revision: 1,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    authenticated.mutation(api.sync.providerSettings, {
      activeMacGeneration: 1,
      enabledProviders: ["claude", "claude"],
      installationCredential: credential,
      revision: 1,
    }),
  ).rejects.toThrow("duplicate provider");
  expect(await t.run(async (ctx) => ctx.db.query("deviceProviderSettings").collect())).toEqual([]);
});

test("modeled cost metadata reaches daily, score, and Doomerboard rows", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const apiEquivalentCost = {
    coveragePercent: 62.5,
    micros: 1_694_478,
    pricingBasis: "anthropic-standard-2026-08-07-v1",
    quality: "modeled" as const,
  };

  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({
        apiEquivalentCost,
        observedTokens: 1_458_285,
        provider: "claude",
      }),
    ],
  });

  const stored = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  expect(stored.userDailyUsage).toHaveLength(1);
  expect(stored.userDailyUsage[0]).toMatchObject({
    apiEquivalentCost,
  });
  expect(
    stored.publicUsages.find((row) => row.scope === "claude" && row.windowDays === 1),
  ).toMatchObject({
    apiEquivalentCost,
  });

  await expect(
    authenticated.query(api.doomerboards.global, {
      limit: 10,
      scope: "claude",
      windowDays: 1,
    }),
  ).resolves.toEqual([
    {
      apiEquivalentCost,
      displayName: "Fabien",
      rank: 1,
      tokenScore: 1_458_285,
      touchGrassId: expect.any(String),
    },
  ]);
});

test("Display Name changes immediately update Public Usage projections", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot()],
  });

  await authenticated.mutation(api.tokenmaxxers.updateDisplayName, {
    displayName: "Updated Fabien",
  });

  const publicUsages = await t.run(async (ctx) => ctx.db.query("publicUsages").collect());
  expect(publicUsages).toHaveLength(9);
  expect(publicUsages.every((row) => row.displayName === "Updated Fabien")).toBe(true);
  await expect(
    authenticated.query(api.doomerboards.global, {
      limit: 10,
      scope: "combined",
      windowDays: 1,
    }),
  ).resolves.toMatchObject([{ displayName: "Updated Fabien" }]);
});

test("the current Global Doomerboard selects its provider and period", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({ observedTokens: 100, provider: "codex" }),
      usageSnapshot({ observedTokens: 250, provider: "claude" }),
    ],
  });

  await expect(
    authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: TODAY,
      scope: "claude",
      windowDays: 7,
    }),
  ).resolves.toMatchObject([{ tokenScore: 250 }]);
});

test("adding a Tokenmaxxer returns bounded added and duplicate outcomes", async () => {
  const t = testBackend();
  const owner = await createProfile(t, installationCredential("A"), "Owner");
  const added = await createProfile(t, installationCredential("B"), "Added");

  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: added.touchGrassId,
    }),
  ).resolves.toEqual({ status: "added" });
  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: added.touchGrassId,
    }),
  ).resolves.toEqual({ status: "already-added" });
});

test("adding a Tokenmaxxer contains invalid, missing, and self outcomes", async () => {
  const t = testBackend();
  const owner = await createProfile(t, installationCredential("A"), "Owner");

  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: "private-input",
    }),
  ).resolves.toEqual({ status: "invalid" });
  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: "TG-222222",
    }),
  ).resolves.toEqual({ status: "not-found" });
  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: owner.touchGrassId,
    }),
  ).resolves.toEqual({ status: "self" });
});

test("Tokenmaxxer lookup and add require authenticated Profile authority", async () => {
  const t = testBackend();
  const target = await createProfile(t, installationCredential("A"), "Target");

  await expect(
    t.query(api.tokenmaxxers.findByTouchGrassId, {
      touchGrassId: target.touchGrassId,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    t.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: target.touchGrassId,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    t.mutation(api.tokenmaxxers.removeFromMyTokenmaxxers, {
      touchGrassId: target.touchGrassId,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    t.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    target.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      ownerId: "hostile-client-identity",
      touchGrassId: target.touchGrassId,
    } as never),
  ).rejects.toThrow();
  await expect(t.run(async (ctx) => ctx.db.query("addedTokenmaxxers").take(1))).resolves.toEqual(
    [],
  );
});

test("My Tokenmaxxers reads require authenticated Profile authority", async () => {
  const t = testBackend();
  const profilePending = await authenticateProfile(t, "Profile Pending");

  await expect(
    profilePending.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    profilePending.authenticated.query(api.doomerboards.myTokenmaxxers, {
      scope: "combined",
      windowDays: 1,
    }),
  ).rejects.toThrow("authority-rejected");
});

test("the current Doomerboards select their provider and period and omit zero scores", async () => {
  const t = testBackend();
  const owner = await createProfile(t, installationCredential("A"), "Owner");
  const addedCredential = installationCredential("B");
  const added = await createProfile(t, addedCredential, "Added");
  const waiting = await createProfile(t, installationCredential("C"), "Waiting");
  const zeroCredential = installationCredential("D");
  const zero = await createProfile(t, zeroCredential, "Zero");
  await added.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: addedCredential,
    snapshots: [
      usageSnapshot({ observedTokens: 100, provider: "codex" }),
      usageSnapshot({ observedTokens: 250, provider: "claude" }),
    ],
  });
  await zero.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: zeroCredential,
    snapshots: [usageSnapshot({ observedTokens: 0, provider: "claude" })],
  });
  await owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: added.touchGrassId,
  });
  await owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: waiting.touchGrassId,
  });
  await owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: zero.touchGrassId,
  });

  await expect(
    owner.authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: TODAY,
      scope: "claude",
      windowDays: 30,
    }),
  ).resolves.toMatchObject([
    {
      displayName: "Added",
      tokenScore: 250,
      touchGrassId: added.touchGrassId,
    },
  ]);

  await expect(
    owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "claude",
      windowDays: 30,
    }),
  ).resolves.toMatchObject({
    rows: [
      {
        displayName: "Added",
        tokenScore: 250,
        touchGrassId: added.touchGrassId,
      },
    ],
    savedTokenmaxxerCount: 3,
  });
});

test("the current My Tokenmaxxers Doomerboard gives equal scores unique ranks", async () => {
  const t = testBackend();
  const owner = await createProfile(t, installationCredential("A"), "Owner");
  const firstCredential = installationCredential("B");
  const secondCredential = installationCredential("C");
  const first = await createProfile(t, firstCredential, "First");
  const second = await createProfile(t, secondCredential, "Second");

  await first.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: firstCredential,
    snapshots: [usageSnapshot({ observedTokens: 100 })],
  });
  await second.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: secondCredential,
    snapshots: [usageSnapshot({ observedTokens: 100 })],
  });
  await owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: first.touchGrassId,
  });
  await owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
    touchGrassId: second.touchGrassId,
  });

  await expect(
    owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).resolves.toMatchObject({
    rows: [
      { rank: 1, tokenScore: 100 },
      { rank: 2, tokenScore: 100 },
    ],
    savedTokenmaxxerCount: 2,
  });
});

test("Friends includes the current Profile after the first friend and removal affects only its owner", async () => {
  const t = testBackend();
  const ownerCredential = installationCredential("A");
  const friendCredential = installationCredential("B");
  const owner = await createProfile(t, ownerCredential, "Owner");
  const friend = await createProfile(t, friendCredential, "Friend");
  const other = await createProfile(t, installationCredential("C"), "Other");
  for (const [profile, credential, score] of [
    [owner, ownerCredential, 500],
    [friend, friendCredential, 250],
  ] as const) {
    await profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({ observedTokens: score, provider: "codex" }),
        usageSnapshot({ observedTokens: score, provider: "claude" }),
      ],
    });
  }
  const selection = {
    includeSelf: true,
    rankingDay: TODAY,
    scope: "combined",
    windowDays: 1,
  } as const;
  const read = () => owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, selection);
  await expect(read()).resolves.toEqual({ rows: [], savedTokenmaxxerCount: 0 });
  for (const profile of [owner, other]) {
    await profile.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: friend.touchGrassId,
    });
  }
  for (const scope of ["combined", "claude", "codex"] as const) {
    for (const windowDays of [1, 7, 30] as const) {
      await expect(
        owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
          ...selection,
          scope,
          windowDays,
        }),
      ).resolves.toMatchObject({
        rows: [
          { rank: 1, touchGrassId: owner.touchGrassId },
          { rank: 2, touchGrassId: friend.touchGrassId },
        ],
        savedTokenmaxxerCount: 1,
      });
    }
  }
  await expect(
    owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      ...selection,
      includeSelf: false,
    }),
  ).resolves.toMatchObject({
    rows: [{ touchGrassId: friend.touchGrassId }],
    savedTokenmaxxerCount: 1,
  });
  for (let attempt = 0; attempt < 2; attempt += 1) {
    await expect(
      owner.authenticated.mutation(api.tokenmaxxers.removeFromMyTokenmaxxers, {
        touchGrassId: friend.touchGrassId,
      }),
    ).resolves.toBeNull();
  }
  await expect(read()).resolves.toEqual({ rows: [], savedTokenmaxxerCount: 0 });
  await expect(
    other.authenticated.query(api.doomerboards.currentMyTokenmaxxers, selection),
  ).resolves.toMatchObject({
    rows: [{ touchGrassId: friend.touchGrassId }],
    savedTokenmaxxerCount: 1,
  });
  await expect(
    owner.authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).resolves.toHaveLength(2);
});

test("My Tokenmaxxers rejects a new entry at its 100-entry limit", async () => {
  const t = testBackend();
  const owner = await createProfile(t, installationCredential("A"), "Owner");
  const targetTouchGrassId = publicIdFor(100);
  await t.run(async (ctx) => {
    const ownerProfile = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", owner.touchGrassId))
      .unique();
    if (!ownerProfile) throw new Error("Owner Profile missing");
    for (let index = 0; index <= 100; index += 1) {
      const touchGrassId = publicIdFor(index);
      const addedId = await ctx.db.insert("tokenmaxxers", {
        activeAuthSessionId: null,
        authSessionGeneration: 0,
        authSubject: `saved-limit-${index}`,
        createdAt: NOW.getTime(),
        displayName: `Saved ${index}`,
        publicId: touchGrassId,
      });
      if (index < 100) {
        await ctx.db.insert("addedTokenmaxxers", {
          addedId,
          createdAt: NOW.getTime(),
          ownerId: ownerProfile._id,
        });
      }
    }
  });

  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.addToMyTokenmaxxers, {
      touchGrassId: targetTouchGrassId,
    }),
  ).resolves.toEqual({ status: "limit-reached" });

  await t.run(async (ctx) => {
    const [ownerProfile, targetProfile] = await Promise.all([
      ctx.db
        .query("tokenmaxxers")
        .withIndex("by_public_id", (q) => q.eq("publicId", owner.touchGrassId))
        .unique(),
      ctx.db
        .query("tokenmaxxers")
        .withIndex("by_public_id", (q) => q.eq("publicId", targetTouchGrassId))
        .unique(),
    ]);
    if (!ownerProfile || !targetProfile) throw new Error("Profile missing");
    await ctx.db.insert("addedTokenmaxxers", {
      addedId: targetProfile._id,
      createdAt: NOW.getTime(),
      ownerId: ownerProfile._id,
    });
  });
  await expect(
    owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).rejects.toThrow("My Tokenmaxxers limit exceeded");
  await expect(
    owner.authenticated.mutation(api.tokenmaxxers.removeFromMyTokenmaxxers, {
      touchGrassId: targetTouchGrassId,
    }),
  ).resolves.toBeNull();
  await expect(
    owner.authenticated.query(api.doomerboards.currentMyTokenmaxxers, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays: 1,
    }),
  ).resolves.toEqual({ rows: [], savedTokenmaxxerCount: 100 });
});

async function seedGlobalRows(
  t: ReturnType<typeof testBackend>,
  rows: { displayName: string; tokenScore: number; touchGrassId: string }[],
  computedAt: number,
) {
  for (let offset = 0; offset < rows.length; offset += 50) {
    await t.run(async (ctx) => {
      for (const row of rows.slice(offset, offset + 50)) {
        const tokenmaxxerId = await ctx.db.insert("tokenmaxxers", {
          activeAuthSessionId: null,
          authSessionGeneration: 0,
          authSubject: `seed-${row.touchGrassId}`,
          createdAt: NOW.getTime(),
          displayName: row.displayName,
          publicId: row.touchGrassId,
        });
        await ctx.db.insert("publicUsages", {
          ...row,
          apiEquivalentCost: null,
          boardKey: "tokens-v1:combined:1d",
          computedAt,
          scope: "combined",
          tokenmaxxerId,
          windowDays: 1,
        });
      }
    });
  }
}

test("Global breaks ties by ascending TouchGrass ID at the result and Ranking Day scan limits", async () => {
  const t = testBackend();
  const { authenticated } = await createProfile(t, installationCredential("A"), "River");
  const tie = (index: number) => ({
    displayName: `Tokenmaxxer ${index}`,
    tokenScore: 100,
    touchGrassId: publicIdFor(index),
  });
  const winner = { ...tie(700), tokenScore: 200 };
  await seedGlobalRows(t, [winner, ...[1, 3, 638, 639, 640, 641].map(tie)], NOW.getTime());
  const stale = Array.from({ length: 638 }, (_, index) => index).filter(
    (index) => index !== 1 && index !== 3,
  );
  await seedGlobalRows(t, stale.map(tie), NOW.getTime() - 86_400_000);

  const board = { scope: "combined", windowDays: 1 } as const;
  const all = await authenticated.query(api.doomerboards.global, { ...board, limit: 3 });
  expect(all.map((row) => row.touchGrassId)).toEqual([700, 0, 1].map(publicIdFor));
  const current = (limit: number) =>
    authenticated.run(async (ctx) => {
      const rows = await ctx.runQuery(api.doomerboards.currentGlobal, {
        ...board,
        limit,
        rankingDay: TODAY,
      });
      const metrics = await ctx.meta.getTransactionMetrics();
      return { rows, reads: metrics.documentsRead.used };
    });
  const top = await current(3);
  expect(top.rows.map((row) => row.touchGrassId)).toEqual([700, 1, 3].map(publicIdFor));
  expect(top.reads).toBeLessThan(20);
  // The winner leaves 639 positions for the tie. Stale rows also use a position.
  const rollover = await current(100);
  expect(rollover.rows.map((row) => row.touchGrassId)).toEqual([700, 1, 3, 638].map(publicIdFor));
  expect(rollover.reads).toBeLessThan(660);
});

test("the current Global Doomerboard is authenticated, current, bounded, deterministic, and public-only", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const expected = Array.from({ length: 105 }, (_, index) => ({
    displayName: `Tokenmaxxer ${index}`,
    tokenScore: 500_000 - Math.floor(index / 3),
    touchGrassId: publicIdFor(104 - index),
  })).sort(
    (left, right) =>
      right.tokenScore - left.tokenScore || left.touchGrassId.localeCompare(right.touchGrassId),
  );
  const staleRows = Array.from({ length: 639 }, (_, index) => ({
    displayName: `Stale Tokenmaxxer ${index}`,
    tokenScore: 1_000_000 - index,
    touchGrassId: publicIdFor(105 + index),
  }));
  const yesterday = NOW.getTime() - 24 * 60 * 60 * 1_000;

  const readBoard = () =>
    authenticated.run(async (ctx) => {
      const rows = await ctx.runQuery(api.doomerboards.currentGlobal, { rankingDay: TODAY });
      const metrics = await ctx.meta.getTransactionMetrics();
      return { rows, reads: metrics.documentsRead.used };
    });

  const lowScores = Array.from({ length: 60 }, (_, index) => ({
    displayName: `Low score ${index}`,
    tokenScore: index === 0 ? 1 : 0,
    touchGrassId: publicIdFor(800 + index),
  }));
  await seedGlobalRows(t, lowScores, NOW.getTime());
  const low = await readBoard();
  expect(low.rows).toMatchObject([{ rank: 1, tokenScore: 1 }]);
  expect(low.reads).toBeLessThan(30);

  await seedGlobalRows(t, expected, NOW.getTime());
  const fresh = await readBoard();
  expect(fresh.rows).toHaveLength(50);
  // Allow for authentication and a tie at the edge of the 50 requested scores.
  expect(fresh.reads).toBeLessThan(90);

  await seedGlobalRows(t, staleRows.slice(0, 205), yesterday);

  await expect(
    t.query(api.doomerboards.currentGlobal, {
      limit: 10,
      rankingDay: TODAY,
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    authenticated.query(api.doomerboards.currentGlobal, {
      limit: 10,
      rankingDay: TODAY,
      tokenmaxxerId: "hostile-client-identity",
    } as never),
  ).rejects.toThrow();
  await expect(
    authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: "2026-02-30",
    }),
  ).rejects.toThrow("rankingDay is not a real UTC calendar day");

  const { rows: defaultPage } = await readBoard();
  const cappedPage = await authenticated.query(api.doomerboards.currentGlobal, {
    limit: 500,
    rankingDay: TODAY,
  });
  expect(defaultPage).toEqual(fresh.rows);
  expect(cappedPage).toHaveLength(100);
  expect(cappedPage).toEqual(
    expected.slice(0, 100).map((row, index) => ({
      apiEquivalentCost: null,
      displayName: row.displayName,
      rank: index + 1,
      tokenScore: row.tokenScore,
      touchGrassId: row.touchGrassId,
    })),
  );
  expect(Object.keys(cappedPage[0] ?? {}).sort()).toEqual([
    "apiEquivalentCost",
    "displayName",
    "rank",
    "tokenScore",
    "touchGrassId",
  ]);
  expect(JSON.stringify(cappedPage)).not.toMatch(
    /authSubject|boardKey|computedAt|tokenmaxxerId|usageBucket|provider|path|prompt|session/,
  );

  // The first current score is at position 640. The next current score is outside the limit.
  await seedGlobalRows(t, staleRows.slice(205), yesterday);
  expect((await readBoard()).rows).toEqual(fresh.rows.slice(0, 1));
  await seedGlobalRows(
    t,
    [{ displayName: "Stale", tokenScore: 2_000_000, touchGrassId: publicIdFor(999) }],
    yesterday,
  );
  const allStale = await readBoard();
  expect(allStale.rows).toEqual([]);
  expect(allStale.reads).toBeLessThan(660);
}, 10_000);

test("the device completion migration preserves pending Profile authority", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await t.run(async (ctx) => {
    const device = await ctx.db.query("devices").unique();
    if (!device) throw new Error("Active Mac missing");
    const {
      _creationTime,
      _id,
      usageBackfillCompletedAt: _usageBackfillCompletedAt,
      ...legacyDevice
    } = device;
    expect(_creationTime).toBeGreaterThan(0);
    await ctx.db.replace(_id, legacyDevice);
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          rankingDay: "2026-08-07",
          observedAt: Date.parse("2026-08-07T12:00:00.000Z"),
        }),
      ],
    }),
  ).rejects.toThrow("new Profile history requires an explicit backfill completion marker");

  const args = { cursor: null, dryRun: false, oneBatchOnly: true };
  await t.mutation(internal.internal.migrations.backfillDeviceUsageCompletion, args);
  await t.mutation(internal.internal.migrations.backfillDeviceUsageCompletion, args);
  expect(
    await t.run(async (ctx) => (await ctx.db.query("devices").unique())?.usageBackfillCompletedAt),
  ).toBeNull();

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: TODAY,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [],
    }),
  ).resolves.toEqual([]);
});

test("Active Mac authority is isolated by Profile, credential, generation, and revocation", async () => {
  const t = testBackend();
  const aliceCredential = installationCredential("A");
  const bobCredential = installationCredential("B");
  const alice = await createProfile(t, aliceCredential, "Alice");
  const bob = await createProfile(t, bobCredential, "Bob");
  const snapshot = usageSnapshot();

  for (const attempt of [
    alice.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: bobCredential,
      snapshots: [snapshot],
    }),
    alice.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: aliceCredential,
      snapshots: [snapshot],
    }),
    bob.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: aliceCredential,
      snapshots: [snapshot],
    }),
  ]) {
    await expect(attempt).rejects.toThrow("authority-rejected");
  }

  await t.run(async (ctx) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", alice.touchGrassId))
      .unique();
    if (!tokenmaxxer?.activeDeviceId) throw new Error("Active Mac missing");
    await ctx.db.patch(tokenmaxxer.activeDeviceId, { revokedAt: Date.now() });
  });
  await expect(
    alice.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: aliceCredential,
      snapshots: [snapshot],
    }),
  ).rejects.toThrow("authority-rejected");
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual([]);
});

test("same-day Active Mac transfer freezes and adds both provider segments", async () => {
  const t = testBackend();
  const oldCredential = installationCredential("A");
  const newCredential = installationCredential("B");
  const profile = await createProfile(t, oldCredential, "Fabien");

  await profile.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: oldCredential,
    snapshots: [
      usageSnapshot({ observedTokens: 100 }),
      usageSnapshot({
        apiEquivalentCost: {
          coveragePercent: null,
          micros: 2_000,
          pricingBasis: "anthropic-standard-2026-08-07-v1",
          quality: "reconciled",
        },
        evidenceBasis: "provider-reported",
        observedTokens: 200,
        provider: "claude",
      }),
    ],
  });
  const activeMacActivatedAt = await transferActiveDevice(
    t,
    profile.touchGrassId,
    newCredential,
    2,
  );
  await expect(
    profile.authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: "Fabien",
      expectedTouchGrassId: profile.touchGrassId,
      installationCredential: newCredential,
    }),
  ).resolves.toEqual({
    activeMacActivatedAt,
    activeMacGeneration: 2,
    displayName: "Fabien",
    touchGrassId: profile.touchGrassId,
  });

  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: oldCredential,
      snapshots: [usageSnapshot({ observedTokens: 150, revision: 2 })],
    }),
  ).rejects.toThrow("authority-rejected");

  await profile.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 2,
    installationCredential: newCredential,
    snapshots: [
      usageSnapshot({
        apiEquivalentCost: {
          coveragePercent: 50,
          micros: 500,
          pricingBasis: "openai-api-2026-08-09-v3",
          quality: "modeled",
        },
        observedTokens: 50,
      }),
      usageSnapshot({
        apiEquivalentCost: null,
        observedTokens: 75,
        provider: "claude",
      }),
    ],
  });

  const stored = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  expect(stored.usageBuckets).toHaveLength(4);
  expect(
    stored.usageBuckets
      .filter((row) => row.observedTokens === 50 || row.observedTokens === 75)
      .every((row) => row.coverage === "partial"),
  ).toBe(true);
  expect(
    stored.usageBuckets
      .filter((row) => row.provider === "codex")
      .map((row) => row.observedTokens)
      .sort((left, right) => left - right),
  ).toEqual([50, 100]);
  expect(
    stored.usageBuckets
      .filter((row) => row.provider === "claude")
      .map((row) => row.observedTokens)
      .sort((left, right) => left - right),
  ).toEqual([75, 200]);
  expect(stored.userDailyUsage).toHaveLength(2);

  const codexDaily = stored.userDailyUsage.find((row) => row.provider === "codex");
  const claudeDaily = stored.userDailyUsage.find((row) => row.provider === "claude");
  expect(codexDaily).toMatchObject({
    apiEquivalentCost: {
      micros: 1_500,
      pricingBasis: "openai-api-2026-08-09-v3",
      quality: "modeled",
    },
    observedTokens: 150,
  });
  expect(codexDaily?.apiEquivalentCost?.coveragePercent).toBeCloseTo(83.333_333);
  expect(claudeDaily).toMatchObject({
    apiEquivalentCost: {
      micros: 2_000,
      pricingBasis: "anthropic-standard-2026-08-07-v1",
      quality: "modeled",
    },
    observedTokens: 275,
  });
  expect(claudeDaily?.apiEquivalentCost?.coveragePercent).toBeCloseTo(72.727_273);

  const combinedUsage = stored.publicUsages.find(
    (row) => row.scope === "combined" && row.windowDays === 1,
  );
  expect(combinedUsage).toMatchObject({
    apiEquivalentCost: {
      micros: 3_500,
      pricingBasis: "anthropic-standard-2026-08-07-v1 + openai-api-2026-08-09-v3",
      quality: "modeled",
    },
    tokenScore: 425,
  });
  expect(combinedUsage?.apiEquivalentCost?.coveragePercent).toBeCloseTo(76.470_588);
});

test("a rollover accepts a zero transfer carryover after activation", async () => {
  const t = testBackend();
  const oldCredential = installationCredential("A");
  const newCredential = installationCredential("B");
  const profile = await createProfile(t, oldCredential, "Fabien");

  const transferTime = new Date(`${TODAY}T23:59:00.000Z`);
  vi.setSystemTime(transferTime);
  await profile.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: oldCredential,
    snapshots: [
      usageSnapshot({
        observedAt: transferTime.getTime() - 60_000,
        observedTokens: 100,
      }),
    ],
  });
  const activeMacActivatedAt = await transferActiveDevice(
    t,
    profile.touchGrassId,
    newCredential,
    2,
  );

  vi.setSystemTime(new Date("2026-08-09T00:01:00.000Z"));
  const marker = usageSnapshot({
    apiEquivalentCost: null,
    coverage: "partial",
    observedAt: activeMacActivatedAt + 30_000,
    observedTokens: 0,
    rankingDay: TODAY,
  });
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: oldCredential,
      snapshots: [marker],
    }),
  ).rejects.toThrow("authority-rejected");
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: newCredential,
      snapshots: [marker],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: newCredential,
      snapshots: [marker],
    }),
  ).resolves.toEqual([
    {
      outcome: "idempotent",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);

  const stored = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  expect(stored.usageBuckets).toHaveLength(2);
  expect(stored.usageBuckets).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: expect.objectContaining({ micros: 1_000 }),
      observedTokens: 100,
      provider: "codex",
      rankingDay: TODAY,
    }),
  );
  expect(stored.usageBuckets).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: null,
      coverage: "partial",
      observedAt: activeMacActivatedAt + 30_000,
      observedTokens: 0,
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    }),
  );
  expect(stored.userDailyUsage).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: null,
      observedTokens: 100,
      provider: "codex",
      rankingDay: TODAY,
    }),
  );
  const affectedPublicUsages = stored.publicUsages.filter((usage) => usage.tokenScore === 100);
  expect(affectedPublicUsages).toHaveLength(4);
  expect(affectedPublicUsages.every((usage) => usage.apiEquivalentCost === null)).toBe(true);

  const currentDay = "2026-08-09";
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: newCredential,
      snapshots: [
        usageSnapshot({
          observedAt: Date.now(),
          observedTokens: 25,
          rankingDay: currentDay,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: currentDay,
      revision: 1,
    },
  ]);
});

test("a rollover commits and retries a partial transfer-day segment", async () => {
  const t = testBackend();
  const oldCredential = installationCredential("A");
  const newCredential = installationCredential("B");
  const profile = await createProfile(t, oldCredential, "Fabien");

  const acceptedTime = new Date(`${TODAY}T23:57:00.000Z`);
  vi.setSystemTime(acceptedTime);
  await profile.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: oldCredential,
    snapshots: [
      usageSnapshot({
        observedAt: acceptedTime.getTime(),
        observedTokens: 100,
      }),
    ],
  });
  const transferTime = new Date(`${TODAY}T23:58:00.000Z`);
  vi.setSystemTime(transferTime);
  const activeMacActivatedAt = await transferActiveDevice(
    t,
    profile.touchGrassId,
    newCredential,
    2,
  );
  const segment = usageSnapshot({
    coverage: "partial",
    observedAt: activeMacActivatedAt + 60_000,
    observedTokens: 50,
    rankingDay: TODAY,
    revision: 3,
  });

  vi.setSystemTime(new Date("2026-08-09T00:01:00.000Z"));
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: newCredential,
      snapshots: [segment],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);
  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 2,
      installationCredential: newCredential,
      snapshots: [segment],
    }),
  ).resolves.toEqual([
    {
      outcome: "idempotent",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);

  const stored = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  expect(stored.usageBuckets).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: expect.objectContaining({ micros: 1_000 }),
      coverage: "partial",
      observedAt: activeMacActivatedAt + 60_000,
      observedTokens: 50,
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    }),
  );
  expect(stored.userDailyUsage).toContainEqual(
    expect.objectContaining({
      apiEquivalentCost: null,
      observedTokens: 150,
      provider: "codex",
      rankingDay: TODAY,
    }),
  );
  const affectedPublicUsages = stored.publicUsages.filter((usage) => usage.tokenScore === 150);
  expect(affectedPublicUsages).toHaveLength(4);
  expect(affectedPublicUsages.every((usage) => usage.apiEquivalentCost === null)).toBe(true);
});

test("the first Active Mac can backfill its creation day after UTC rollover", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const profile = await createProfile(t, credential, "Fabien");
  vi.setSystemTime(new Date("2026-08-09T00:01:00.000Z"));

  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: TODAY,
      snapshots: [
        usageSnapshot({
          apiEquivalentCost: null,
          coverage: "partial",
          observedAt: NOW.getTime(),
          observedTokens: 0,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 1,
    },
  ]);
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toHaveLength(1);
});

test("historical usage rejects every value outside a transfer carryover", async () => {
  const t = testBackend();
  const oldCredential = installationCredential("A");
  const newCredential = installationCredential("B");
  const profile = await createProfile(t, oldCredential, "Fabien");
  const transferTime = new Date(`${TODAY}T23:59:00.000Z`);
  vi.setSystemTime(transferTime);
  const activeMacActivatedAt = await transferActiveDevice(
    t,
    profile.touchGrassId,
    newCredential,
    2,
  );
  vi.setSystemTime(new Date("2026-08-09T00:01:00.000Z"));

  const validMarker = usageSnapshot({
    apiEquivalentCost: null,
    coverage: "partial",
    observedAt: activeMacActivatedAt,
    observedTokens: 0,
    rankingDay: TODAY,
  });
  const validSegment = usageSnapshot({
    coverage: "partial",
    observedAt: activeMacActivatedAt + 1,
    observedTokens: 1,
    rankingDay: TODAY,
    revision: 2,
  });
  const hostileSnapshots: UsageSnapshot[] = [
    { ...validSegment, rankingDay: "2026-08-07" },
    { ...validSegment, observedAt: activeMacActivatedAt - 1 },
    { ...validSegment, coverage: "complete" },
    {
      ...validMarker,
      apiEquivalentCost: {
        coveragePercent: null,
        micros: 1,
        pricingBasis: "openai-api-2026-08-09-v3",
        quality: "local-only",
      },
    },
    {
      ...validMarker,
      correctionReason: "parser-correction",
      correctionRevision: 1,
    },
    { ...validMarker, revision: 2 },
  ];

  for (const snapshot of hostileSnapshots) {
    await expect(
      profile.authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 2,
        installationCredential: newCredential,
        snapshots: [snapshot],
      }),
    ).rejects.toThrow("transfer");
  }
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual([]);
});

test("score recomputation ignores more than 1000 old rows", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const profile = await createProfile(t, credential, "Fabien");
  const tokenmaxxerId = await t.run(async (ctx) => {
    const tokenmaxxer = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", profile.touchGrassId))
      .unique();
    if (!tokenmaxxer) throw new Error("Tokenmaxxer missing");
    return tokenmaxxer._id;
  });
  const oldRows = Array.from({ length: 501 }, (_, dayOffset) =>
    (["codex", "claude"] as const).map((provider) => ({
      apiEquivalentCost: null,
      observedTokens: 10_000 + dayOffset,
      provider,
      rankingDay: new Date(Date.UTC(2020, 0, dayOffset + 1)).toISOString().slice(0, 10),
      tokenmaxxerId,
      updatedAt: NOW.getTime(),
    })),
  ).flat();
  for (let offset = 0; offset < oldRows.length; offset += 200) {
    const rows = oldRows.slice(offset, offset + 200);
    await t.run(async (ctx) => {
      for (const row of rows) {
        await ctx.db.insert("userDailyUsage", row);
      }
    });
  }
  await t.run(async (ctx) => {
    await ctx.db.insert("userDailyUsage", {
      apiEquivalentCost: null,
      observedTokens: 101,
      provider: "codex",
      rankingDay: TODAY,
      tokenmaxxerId,
      updatedAt: NOW.getTime(),
    });
    await ctx.db.insert("userDailyUsage", {
      apiEquivalentCost: null,
      observedTokens: 202,
      provider: "claude",
      rankingDay: TODAY,
      tokenmaxxerId,
      updatedAt: NOW.getTime(),
    });
  });

  await t.mutation(internal.internal.recompute.one, { tokenmaxxerId });

  const scores = await t.run(async (ctx) =>
    ctx.db
      .query("publicUsages")
      .withIndex("by_tokenmaxxer_id", (q) => q.eq("tokenmaxxerId", tokenmaxxerId))
      .take(9),
  );
  expect(scores).toHaveLength(9);
  for (const windowDays of [1, 7, 30] as const) {
    expect(
      scores.find((row) => row.scope === "codex" && row.windowDays === windowDays),
    ).toMatchObject({ tokenScore: 101 });
    expect(
      scores.find((row) => row.scope === "claude" && row.windowDays === windowDays),
    ).toMatchObject({ tokenScore: 202 });
    expect(
      scores.find((row) => row.scope === "combined" && row.windowDays === windowDays),
    ).toMatchObject({ tokenScore: 303 });
  }
});

test("daily score recomputation drains every Tokenmaxxer", async () => {
  const t = testBackend();
  const tokenmaxxerIds = await t.run(async (ctx) => {
    const ids = [];
    for (let index = 0; index < 202; index += 1) {
      ids.push(
        await ctx.db.insert("tokenmaxxers", {
          activeAuthSessionId: null,
          authSessionGeneration: 0,
          authSubject: `rollover-${index}`,
          createdAt: NOW.getTime(),
          displayName: `Tokenmaxxer ${index}`,
          ...(index === 200
            ? { lastSyncedAt: NOW.getTime() - 46 * 24 * 60 * 60 * 1_000 }
            : index === 201
              ? {}
              : { lastSyncedAt: NOW.getTime() }),
          publicId: `TG-${String(index).padStart(6, "0")}`,
        }),
      );
    }
    return ids;
  });

  await t.mutation(internal.internal.recompute.scheduleAll, {});
  await t.finishAllScheduledFunctions(vi.runAllTimers);

  for (const tokenmaxxerId of tokenmaxxerIds.slice(-2)) {
    const finalScores = await t.run(async (ctx) =>
      ctx.db
        .query("publicUsages")
        .withIndex("by_tokenmaxxer_id", (q) => q.eq("tokenmaxxerId", tokenmaxxerId))
        .take(9),
    );
    expect(finalScores).toHaveLength(9);
  }
  await expect(
    t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique()),
  ).resolves.toMatchObject({
    pagesCompleted: 41,
    profilesCompleted: 202,
    status: "complete",
  });
}, 10_000);

test("a sync between daily score pages does not count the same Profile twice", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "First");
  await t.run(async (ctx) => {
    for (let index = 0; index < 5; index += 1) {
      await ctx.db.insert("tokenmaxxers", {
        activeAuthSessionId: null,
        authSessionGeneration: 0,
        authSubject: `other-${index}`,
        createdAt: NOW.getTime(),
        displayName: `Other ${index}`,
        lastSyncedAt: NOW.getTime(),
        publicId: publicIdFor(index),
      });
    }
  });
  await t.mutation(internal.internal.recompute.scheduleAll, {});
  const drain = await t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique());
  if (!drain) throw new Error("Score recomputation drain missing");
  await t.mutation(internal.internal.recompute.schedulePage, {
    cursor: null,
    generation: drain.generation,
  });
  vi.setSystemTime(NOW.getTime() + 1_000);
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot()],
  });
  await t.finishAllScheduledFunctions(vi.runAllTimers);
  await expect(
    t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique()),
  ).resolves.toMatchObject({ pagesCompleted: 2, profilesCompleted: 6, status: "complete" });
});

test("the daily score watchdog resumes a stalled persisted cursor", async () => {
  const t = testBackend();
  await t.run(async (ctx) => {
    for (let index = 0; index < 12; index += 1) {
      await ctx.db.insert("tokenmaxxers", {
        activeAuthSessionId: null,
        authSessionGeneration: 0,
        authSubject: `watchdog-${index}`,
        createdAt: NOW.getTime(),
        displayName: `Watchdog Tokenmaxxer ${index}`,
        lastSyncedAt: NOW.getTime(),
        publicId: `TG-WD${String(index).padStart(4, "0")}`,
      });
    }
  });

  await t.mutation(internal.internal.recompute.scheduleAll, {});
  const started = await t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique());
  if (!started) throw new Error("Score recomputation drain missing");
  await t.mutation(internal.internal.recompute.schedulePage, {
    cursor: null,
    generation: started.generation,
  });
  const persisted = await t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique());
  expect(persisted).toMatchObject({
    pagesCompleted: 1,
    profilesCompleted: 5,
    status: "running",
  });
  expect(persisted?.cursor).toEqual(expect.any(String));

  vi.setSystemTime(NOW.getTime() + 16 * 60 * 1_000);
  const error = vi.spyOn(console, "error").mockImplementation(() => undefined);
  try {
    await t.mutation(internal.internal.recompute.monitor, {});
    expect(error).toHaveBeenCalledWith(
      "Daily score recomputation drain stalled",
      expect.objectContaining({
        generation: started.generation,
        pagesCompleted: 1,
        profilesCompleted: 5,
      }),
    );
  } finally {
    error.mockRestore();
  }
  await t.finishAllScheduledFunctions(vi.runAllTimers);

  await expect(
    t.run(async (ctx) => ctx.db.query("scoreRecomputeDrains").unique()),
  ).resolves.toMatchObject({
    pagesCompleted: 3,
    profilesCompleted: 12,
    status: "complete",
  });
});

test("a delayed daily recomputation uses its execution Ranking Day", async () => {
  const t = testBackend();
  const beforeMidnight = new Date("2026-08-08T23:59:59.900Z");
  const afterMidnight = new Date("2026-08-09T00:00:00.100Z");
  const tokenmaxxerId = await t.run(async (ctx) => {
    const id = await ctx.db.insert("tokenmaxxers", {
      activeAuthSessionId: null,
      authSessionGeneration: 0,
      authSubject: "delayed-rollover",
      createdAt: beforeMidnight.getTime(),
      displayName: "Delayed Tokenmaxxer",
      lastSyncedAt: beforeMidnight.getTime(),
      publicId: "TG-DELAY2",
    });
    await ctx.db.insert("userDailyUsage", {
      apiEquivalentCost: null,
      observedTokens: 100,
      provider: "codex",
      rankingDay: "2026-08-08",
      tokenmaxxerId: id,
      updatedAt: beforeMidnight.getTime(),
    });
    await ctx.db.insert("userDailyUsage", {
      apiEquivalentCost: null,
      observedTokens: 200,
      provider: "codex",
      rankingDay: "2026-08-09",
      tokenmaxxerId: id,
      updatedAt: afterMidnight.getTime(),
    });
    return id;
  });

  vi.setSystemTime(beforeMidnight);
  await t.mutation(internal.internal.recompute.scheduleAll, {});
  vi.setSystemTime(afterMidnight);
  await t.finishAllScheduledFunctions(vi.runAllTimers);

  const currentScore = await t.run(async (ctx) =>
    ctx.db
      .query("publicUsages")
      .withIndex("by_tokenmaxxer_id_and_scope_and_window_days", (q) =>
        q.eq("tokenmaxxerId", tokenmaxxerId).eq("scope", "combined").eq("windowDays", 1),
      )
      .unique(),
  );
  expect(currentScore).toMatchObject({
    computedAt: afterMidnight.getTime(),
    tokenScore: 200,
  });
});

test("a mismatched live session cannot create or change Active Mac authority", async () => {
  const t = testBackend();
  const aliceCredential = installationCredential("A");
  const alice = await createProfile(t, aliceCredential, "Alice");
  const bob = await authenticateProfile(t, "Bob");
  expect(bob.touchGrassId).not.toBe(alice.touchGrassId);
  const before = await t.run(async (ctx) => ({
    devices: await ctx.db.query("devices").collect(),
    tokenmaxxers: await ctx.db.query("tokenmaxxers").collect(),
  }));

  await expect(
    bob.authenticated.mutation(api.tokenmaxxers.ensureProfile, {
      displayName: "Hostile change",
      expectedTouchGrassId: alice.touchGrassId,
      installationCredential: aliceCredential,
    }),
  ).rejects.toMatchObject({
    data: { code: "authority-rejected" },
    name: "ConvexError",
  });

  const after = await t.run(async (ctx) => ({
    devices: await ctx.db.query("devices").collect(),
    tokenmaxxers: await ctx.db.query("tokenmaxxers").collect(),
  }));
  expect(after).toEqual(before);
  expect(after.tokenmaxxers).toHaveLength(1);
  expect(after.tokenmaxxers[0]).toMatchObject({
    displayName: "Alice",
    publicId: alice.touchGrassId,
  });
  expect(after.devices).toHaveLength(1);
});

test("two Profiles commit both providers without crossing usage or score ownership", async () => {
  const t = testBackend();
  const aliceCredential = installationCredential("A");
  const bobCredential = installationCredential("B");
  const alice = await createProfile(t, aliceCredential, "Alice");
  const bob = await createProfile(t, bobCredential, "Bob");

  await alice.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: aliceCredential,
    snapshots: [
      usageSnapshot({ observedTokens: 101 }),
      usageSnapshot({ observedTokens: 102, provider: "claude" }),
    ],
  });
  await bob.authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: bobCredential,
    snapshots: [
      usageSnapshot({ observedTokens: 201 }),
      usageSnapshot({ observedTokens: 202, provider: "claude" }),
    ],
  });

  const stored = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    tokenmaxxers: await ctx.db.query("tokenmaxxers").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  const owner = (touchGrassId: string) => {
    const tokenmaxxer = stored.tokenmaxxers.find(
      (candidate) => candidate.publicId === touchGrassId,
    );
    if (!tokenmaxxer) throw new Error("Profile missing");
    return tokenmaxxer._id;
  };
  const aliceId = owner(alice.touchGrassId);
  const bobId = owner(bob.touchGrassId);
  expect(
    stored.usageBuckets
      .filter((row) => row.tokenmaxxerId === aliceId)
      .map((row) => row.observedTokens)
      .sort((left, right) => left - right),
  ).toEqual([101, 102]);
  expect(
    stored.usageBuckets
      .filter((row) => row.tokenmaxxerId === bobId)
      .map((row) => row.observedTokens)
      .sort((left, right) => left - right),
  ).toEqual([201, 202]);
  expect(stored.userDailyUsage).toHaveLength(4);
  expect(stored.publicUsages).toHaveLength(18);
  const serialized = JSON.stringify(stored);
  expect(serialized).not.toContain(aliceCredential);
  expect(serialized).not.toContain(bobCredential);
});

test("a revoked Better Auth session cannot synchronize", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const profile = await createProfile(t, credential, "Fabien");
  const signOut = await authFetch(t, "/api/auth/sign-out", {
    headers: bearer(profile.sessionToken),
    method: "POST",
  });
  expect(signOut.status).toBe(200);

  await expect(
    profile.authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot()],
    }),
  ).rejects.toThrow("authority-rejected");
});

test("an unproved decrease rolls back the whole batch and an explicit correction commits", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot()],
  });
  const beforeRollback = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({ observedTokens: 90, revision: 2 }),
        usageSnapshot({ provider: "claude" }),
      ],
    }),
  ).rejects.toThrow("correction provenance");
  const afterRollback = await t.run(async (ctx) => ({
    publicUsages: await ctx.db.query("publicUsages").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  expect(afterRollback).toEqual(beforeRollback);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedTokens: 90,
          revision: 2,
        }),
      ],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 2 }]);
});

test("a corrected revision can be the first server insert", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");

  for (const snapshot of [
    usageSnapshot({
      correctionReason: "parser-correction",
      correctionRevision: 2,
      evidenceBasis: "provider-reported",
      revision: 2,
    }),
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 2,
      revision: 2,
    }),
  ]) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 1,
        installationCredential: credential,
        snapshots: [snapshot],
      }),
    ).rejects.toThrow("final evidence");
  }
  expect(await t.run(async (ctx) => ctx.db.query("usageBuckets").collect())).toEqual([]);

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedTokens: 90,
          revision: 3,
        }),
        usageSnapshot({
          correctionReason: "provider-replacement",
          correctionRevision: 2,
          evidenceBasis: "provider-reported",
          observedTokens: 190,
          provider: "claude",
          revision: 3,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
    {
      outcome: "committed",
      provider: "claude",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);

  const buckets = await t.run(async (ctx) => ctx.db.query("usageBuckets").collect());
  expect(
    buckets.map((bucket) => ({
      lastCorrectionReason: bucket.lastCorrectionReason,
      lastCorrectionRevision: bucket.lastCorrectionRevision,
      provider: bucket.provider,
      revision: bucket.revision,
    })),
  ).toEqual([
    {
      lastCorrectionReason: "parser-correction",
      lastCorrectionRevision: 2,
      provider: "codex",
      revision: 3,
    },
    {
      lastCorrectionReason: "provider-replacement",
      lastCorrectionRevision: 2,
      provider: "claude",
      revision: 3,
    },
  ]);
});

test("lost correction acknowledgements keep one lineage for both providers", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");

  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot(), usageSnapshot({ observedTokens: 200, provider: "claude" })],
  });
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({
        correctionReason: "parser-correction",
        correctionRevision: 2,
        observedTokens: 90,
        revision: 2,
      }),
      usageSnapshot({
        correctionReason: "provider-replacement",
        correctionRevision: 2,
        evidenceBasis: "provider-reported",
        observedTokens: 190,
        provider: "claude",
        revision: 2,
      }),
    ],
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedTokens: 110,
          revision: 3,
        }),
        usageSnapshot({
          correctionReason: "provider-replacement",
          correctionRevision: 2,
          evidenceBasis: "provider-reported",
          observedTokens: 210,
          provider: "claude",
          revision: 3,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "committed",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
    {
      outcome: "committed",
      provider: "claude",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);

  for (const snapshot of [
    usageSnapshot({
      correctionReason: "parser-correction",
      correctionRevision: 2,
      observedTokens: 100,
      revision: 4,
    }),
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 2,
      evidenceBasis: "provider-reported",
      observedTokens: 200,
      provider: "claude",
      revision: 4,
    }),
  ]) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 1,
        installationCredential: credential,
        snapshots: [snapshot],
      }),
    ).rejects.toThrow("known correction lineage");
  }
  const stored = await t.run(async (ctx) => ({
    audits: await ctx.db.query("usageCorrectionAudits").collect(),
    buckets: await ctx.db.query("usageBuckets").collect(),
  }));
  expect(
    stored.audits.map(({ provider, reason, revision }) => ({
      provider,
      reason,
      revision,
    })),
  ).toEqual([
    { provider: "codex", reason: "parser-correction", revision: 2 },
    { provider: "claude", reason: "provider-replacement", revision: 2 },
  ]);
  expect(
    stored.buckets.map(
      ({ correctionReason, correctionRevision, observedTokens, provider, revision }) => ({
        correctionReason,
        correctionRevision,
        observedTokens,
        provider,
        revision,
      }),
    ),
  ).toEqual([
    {
      correctionReason: "parser-correction",
      correctionRevision: 2,
      observedTokens: 110,
      provider: "codex",
      revision: 3,
    },
    {
      correctionReason: "provider-replacement",
      correctionRevision: 2,
      observedTokens: 210,
      provider: "claude",
      revision: 3,
    },
  ]);
});

test("an acknowledged correction allows a later ordinary increase", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot()],
  });
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot({
        correctionReason: "parser-correction",
        correctionRevision: 2,
        observedTokens: 90,
        revision: 2,
      }),
    ],
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot({ observedTokens: 110, revision: 3 })],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 3 }]);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [usageSnapshot({ observedTokens: 100, revision: 4 })],
    }),
  ).rejects.toThrow("correction provenance");

  const stored = await t.run(async (ctx) => ({
    audits: await ctx.db.query("usageCorrectionAudits").collect(),
    buckets: await ctx.db.query("usageBuckets").collect(),
  }));
  expect(stored.audits).toHaveLength(1);
  expect(stored.audits[0]).toMatchObject({
    reason: "parser-correction",
    revision: 2,
  });
  expect(stored.buckets).toHaveLength(1);
  expect(stored.buckets[0]).toMatchObject({
    correctionReason: null,
    correctionRevision: null,
    lastCorrectionReason: "parser-correction",
    lastCorrectionRevision: 2,
    observedTokens: 110,
    revision: 3,
  });
});

test("a skipped correction revision is new after an older server revision", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot(), usageSnapshot({ observedTokens: 200, provider: "claude" })],
  });

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedTokens: 90,
          revision: 3,
        }),
        usageSnapshot({
          correctionReason: "provider-replacement",
          correctionRevision: 2,
          evidenceBasis: "provider-reported",
          observedTokens: 190,
          provider: "claude",
          revision: 3,
        }),
      ],
    }),
  ).resolves.toMatchObject([
    { outcome: "committed", provider: "codex", revision: 3 },
    { outcome: "committed", provider: "claude", revision: 3 },
  ]);
  expect(
    await t.run(async (ctx) =>
      (await ctx.db.query("usageCorrectionAudits").collect()).map(({ provider, revision }) => ({
        provider,
        revision,
      })),
    ),
  ).toEqual([
    { provider: "codex", revision: 2 },
    { provider: "claude", revision: 2 },
  ]);
});

test("correction reasons require exact evidence transitions", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [usageSnapshot()],
  });

  for (const snapshot of [
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 2,
      observedTokens: 90,
      revision: 2,
    }),
    usageSnapshot({
      correctionReason: "parser-correction",
      correctionRevision: 2,
      evidenceBasis: "provider-reported",
      observedTokens: 90,
      revision: 2,
    }),
  ]) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 1,
        installationCredential: credential,
        snapshots: [snapshot],
      }),
    ).rejects.toThrow();
  }

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "provider-replacement",
          correctionRevision: 2,
          evidenceBasis: "provider-reported",
          observedTokens: 90,
          revision: 2,
        }),
      ],
    }),
  ).resolves.toMatchObject([{ outcome: "committed", revision: 2 }]);

  for (const snapshot of [
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 2,
      evidenceBasis: "provider-reported",
      observedTokens: 80,
      revision: 3,
    }),
  ]) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        activeMacGeneration: 1,
        installationCredential: credential,
        snapshots: [snapshot],
      }),
    ).rejects.toThrow();
  }

  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 2,
          observedTokens: 80,
          revision: 3,
        }),
      ],
    }),
  ).resolves.toEqual([
    {
      outcome: "stale",
      provider: "codex",
      rankingDay: TODAY,
      revision: 3,
    },
  ]);

  const buckets = await t.run(async (ctx) => ctx.db.query("usageBuckets").collect());
  expect(buckets).toHaveLength(1);
  expect(buckets[0]).toMatchObject({
    evidenceBasis: "provider-reported",
    observedTokens: 90,
    revision: 2,
  });
});

test("every accepted correction keeps a private append-only audit row", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  for (const snapshot of [
    usageSnapshot(),
    usageSnapshot({
      correctionReason: "parser-correction",
      correctionRevision: 2,
      observedTokens: 90,
      revision: 2,
    }),
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 3,
      evidenceBasis: "provider-reported",
      observedTokens: 80,
      revision: 3,
    }),
    usageSnapshot({
      correctionReason: "provider-replacement",
      correctionRevision: 3,
      evidenceBasis: "provider-reported",
      observedTokens: 95,
      revision: 4,
    }),
  ]) {
    await authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      activeMacGeneration: 1,
      installationCredential: credential,
      snapshots: [snapshot],
    });
  }

  const stored = await t.run(async (ctx) => ({
    audits: await ctx.db.query("usageCorrectionAudits").collect(),
    buckets: await ctx.db.query("usageBuckets").collect(),
  }));
  expect(stored.audits.map(({ reason, revision }) => ({ reason, revision }))).toEqual([
    { reason: "parser-correction", revision: 2 },
    { reason: "provider-replacement", revision: 3 },
  ]);
  expect(stored.buckets[0]).toMatchObject({
    correctionReason: "provider-replacement",
    correctionRevision: 3,
    lastCorrectionReason: "provider-replacement",
    lastCorrectionRevision: 3,
    revision: 4,
  });
});

test("hostile and non-canonical payloads fail before any usage write", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const baseArgs = {
    activeMacGeneration: 1,
    installationCredential: credential,
  };
  const invalidBatches: unknown[][] = (["codex", "claude"] as const).flatMap((provider) => {
    const pricingBasis =
      provider === "codex" ? "openai-api-2026-08-09-v3" : "anthropic-standard-2026-08-07-v1";
    return [
      Array.from({ length: 63 }, () => usageSnapshot({ provider })),
      [usageSnapshot({ provider }), usageSnapshot({ provider, revision: 2 })],
      [usageSnapshot({ provider, rankingDay: "2026-08-09" })],
      [
        usageSnapshot({
          observedAt: Date.parse("2026-08-07T23:59:59.999Z"),
          provider,
        }),
      ],
      [
        usageSnapshot({
          observedAt: NOW.getTime() + 5 * 60 * 1_000 + 1,
          provider,
        }),
      ],
      [
        usageSnapshot({
          observedTokens: Number.MAX_SAFE_INTEGER + 1,
          provider,
        }),
      ],
      [usageSnapshot({ correctionRevision: 1, provider })],
      [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: null,
          provider,
        }),
      ],
      [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 0,
          provider,
          revision: 2,
        }),
      ],
      [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 3,
          provider,
          revision: 2,
        }),
      ],
      [
        usageSnapshot({
          correctionReason: "parser-correction",
          correctionRevision: 1.5,
          provider,
          revision: 2,
        }),
      ],
      [
        usageSnapshot({
          apiEquivalentCost: {
            coveragePercent: null,
            micros: 1,
            pricingBasis,
            quality: "modeled",
          },
          provider,
        }),
      ],
      [
        usageSnapshot({
          apiEquivalentCost: {
            coveragePercent: null,
            micros: 1,
            pricingBasis,
            quality: "reconciled",
          },
          provider,
        }),
      ],
      [
        usageSnapshot({
          apiEquivalentCost: {
            coveragePercent: null,
            micros: 1,
            pricingBasis,
            quality: "local-only",
          },
          evidenceBasis: "provider-reported",
          provider,
        }),
      ],
      [
        usageSnapshot({
          apiEquivalentCost: {
            coveragePercent: null,
            micros: 1,
            pricingBasis: "provider-private-id",
            quality: "local-only",
          },
          provider,
        }),
      ],
      [
        {
          ...usageSnapshot({ provider }),
          privatePath: "/private/provider/session.jsonl",
        },
      ],
      [
        {
          ...usageSnapshot({ provider }),
          providerMessageId: "provider-private-id",
        },
      ],
    ];
  });

  for (const snapshots of invalidBatches) {
    await expect(
      authenticated.mutation(api.sync.dailyUsage, {
        profileBackfillAnchor: null,
        ...baseArgs,
        snapshots,
      } as never),
    ).rejects.toThrow();
  }
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      profileBackfillAnchor: null,
      ...baseArgs,
      installationCredential: installationCredential("A").slice(1),
      snapshots: [usageSnapshot()],
    }),
  ).rejects.toMatchObject({
    data: { code: "authority-rejected" },
    name: "ConvexError",
  });
  expect(
    await t.run(async (ctx) => ({
      publicUsages: await ctx.db.query("publicUsages").collect(),
      usageBuckets: await ctx.db.query("usageBuckets").collect(),
      userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
    })),
  ).toEqual({
    publicUsages: [],
    usageBuckets: [],
    userDailyUsage: [],
  });
});

test("the app database stores only the installation digest and approved usage fields", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    profileBackfillAnchor: null,
    activeMacGeneration: 1,
    installationCredential: credential,
    snapshots: [
      usageSnapshot(),
      usageSnapshot({
        correctionReason: "parser-correction",
        correctionRevision: 2,
        observedTokens: 200,
        provider: "claude",
        revision: 2,
      }),
    ],
  });

  const stored = await t.run(async (ctx) => ({
    devices: await ctx.db.query("devices").collect(),
    publicUsages: await ctx.db.query("publicUsages").collect(),
    tokenmaxxers: await ctx.db.query("tokenmaxxers").collect(),
    usageCorrectionAudits: await ctx.db.query("usageCorrectionAudits").collect(),
    usageBuckets: await ctx.db.query("usageBuckets").collect(),
    userDailyUsage: await ctx.db.query("userDailyUsage").collect(),
  }));
  const serialized = JSON.stringify(stored);
  expect(serialized).not.toContain(credential);
  expect(serialized).not.toContain("privatePath");
  expect(serialized).not.toContain("providerMessageId");
  expect(stored.devices[0]?.installationCredentialDigest).toMatch(/^sha256:[0-9a-f]{64}$/);
  expect(stored.usageCorrectionAudits).toHaveLength(1);
  expect(stored.usageCorrectionAudits[0]).toMatchObject({
    provider: "claude",
    rankingDay: TODAY,
    reason: "parser-correction",
    revision: 2,
  });
  expect(
    stored.usageBuckets.map(({ evidenceBasis, provider, rankingDay }) => ({
      evidenceBasis,
      provider,
      rankingDay,
    })),
  ).toEqual([
    {
      evidenceBasis: "locally-derived",
      provider: "codex",
      rankingDay: TODAY,
    },
    {
      evidenceBasis: "locally-derived",
      provider: "claude",
      rankingDay: TODAY,
    },
  ]);
});

test("late imported history brings the seven and thirty day boards up to the local total", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated, touchGrassId } = await createProfile(t, credential, "History import");
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: TODAY,
    snapshots: [usageSnapshot({ provider: "claude", observedTokens: 500_000_000 })],
  });
  const recoveredDay = new Date(NOW.getTime() - 86_400_000).toISOString().slice(0, 10);
  const recovered = {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: null,
    snapshots: [
      usageSnapshot({
        provider: "claude",
        rankingDay: recoveredDay,
        observedTokens: 1_400_000_000,
        // The import found this older day today, after the initial batch completed.
        observedAt: NOW.getTime(),
      }),
    ],
  };
  await expect(authenticated.mutation(api.sync.dailyUsage, recovered)).resolves.toMatchObject([
    { outcome: "committed", revision: 1 },
  ]);
  await expect(authenticated.mutation(api.sync.dailyUsage, recovered)).resolves.toMatchObject([
    { outcome: "idempotent", revision: 1 },
  ]);
  for (const scope of ["claude", "combined"] as const) {
    for (const windowDays of [1, 7, 30] as const) {
      await expect(
        authenticated.query(api.doomerboards.currentGlobal, {
          rankingDay: TODAY,
          scope,
          windowDays,
        }),
      ).resolves.toMatchObject([
        { touchGrassId, tokenScore: windowDays === 1 ? 500_000_000 : 1_900_000_000 },
      ]);
    }
  }
  const saved = await t.run(async (ctx) => {
    const profile = await ctx.db
      .query("tokenmaxxers")
      .withIndex("by_public_id", (q) => q.eq("publicId", touchGrassId))
      .unique();
    if (!profile) throw new Error("Profile missing");
    return ctx.db
      .query("usageBuckets")
      .withIndex("by_tokenmaxxerId_provider_rankingDay_linked_keyed_observedTokens", (q) =>
        q.eq("tokenmaxxerId", profile._id),
      )
      .take(3);
  });
  expect(saved).toHaveLength(2);
  expect(saved.reduce((sum, row) => sum + row.observedTokens, 0)).toBe(1_900_000_000);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      ...recovered,
      snapshots: [
        usageSnapshot({
          rankingDay: new Date(NOW.getTime() - 30 * 86_400_000).toISOString().slice(0, 10),
        }),
      ],
    }),
  ).rejects.toThrow("new historical usage is outside the Profile window");
});

test.each(["claude", "codex"] as const)(
  "%s keeps distinct daily work across retries and overlapping account totals",
  async (provider) => {
    const t = testBackend();
    const credential = installationCredential("A");
    const { authenticated } = await createProfile(t, credential, "Fabien");
    const send = (
      entries: { key: string; tokens: number; account: boolean }[],
      snapshots: UsageSnapshot[] = [],
    ) =>
      authenticated.mutation(api.sync.dailyUsage, {
        activeMacGeneration: 1,
        installationCredential: credential,
        profileBackfillAnchor: null,
        snapshots,
        contributions: { provider, rankingDay: TODAY, entries },
      });
    const first = { key: "a".repeat(64), tokens: 100, account: true };
    const second = { key: "b".repeat(64), tokens: 40, account: true };
    const local = { key: "c".repeat(64), tokens: 100, account: false };
    const score = () =>
      authenticated.query(api.doomerboards.currentGlobal, {
        rankingDay: TODAY,
        scope: provider,
        windowDays: 1,
      });
    await send([first, local], [usageSnapshot({ provider })]);
    await send([second, local]);
    expect(await score()).toMatchObject([{ tokenScore: 140 }]);
    await send([{ ...first, tokens: 50 }, second]);
    expect(await score()).toMatchObject([{ tokenScore: 140 }]);
    await send([{ ...local, tokens: 150 }]);
    expect(await score()).toMatchObject([
      {
        tokenScore: 150,
        apiEquivalentCost: { micros: 1_000, quality: "modeled", coveragePercent: 10_000 / 150 },
      },
    ]);
    await expect(send([{ ...local, key: "private-message-id" }])).rejects.toThrow();
    await expect(send([{ ...local, tokens: -1 }])).rejects.toThrow();
    await expect(
      send([
        { ...local, tokens: Number.MAX_SAFE_INTEGER },
        { ...local, key: "d".repeat(64) },
      ]),
    ).rejects.toThrow();
    expect(await score()).toMatchObject([{ tokenScore: 150 }]);
  },
);

test.each([true, false])(
  "paired Macs merge shared history and offline work in either order (original first %s)",
  async (originalFirst) => {
    const t = testBackend();
    const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
    const { authenticated, touchGrassId } = await createProfile(
      t,
      first.installationCredential,
      "Fabien",
    );
    const providers = ["codex", "claude"] as const;
    const pending = providers.map((provider) => usageSnapshot({ provider, revision: 2 }));
    await authenticated.mutation(api.sync.dailyUsage, {
      ...first,
      profileBackfillAnchor: TODAY,
      snapshots: providers.map((provider) => usageSnapshot({ provider, observedTokens: 75 })),
    });
    const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
    await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
    const connection = await connect(second.installationCredential, pairingCode);
    expect(connection.status).toBe(200);
    const other = await session((await json(connection)).token);
    const uploadPending = () =>
      authenticated.mutation(api.sync.dailyUsage, {
        ...first,
        profileBackfillAnchor: null,
        snapshots: pending,
      });
    const checkScore = async (provider: "codex" | "claude", total: number) => {
      for (const windowDays of [1, 7, 30] as const) {
        const rows = await authenticated.query(api.doomerboards.currentGlobal, {
          rankingDay: TODAY,
          scope: provider,
          windowDays,
        });
        expect(rows).toMatchObject([
          { rank: 1, displayName: "Fabien", touchGrassId, tokenScore: total },
        ]);
        expect(Object.keys(rows[0]!).sort()).toEqual([
          "apiEquivalentCost",
          "displayName",
          "rank",
          "tokenScore",
          "touchGrassId",
        ]);
      }
    };
    await other.mutation(api.sync.dailyUsage, {
      ...second,
      profileBackfillAnchor: null,
      snapshots: providers.map((provider) => usageSnapshot({ provider, observedTokens: 140 })),
    });
    expect((await uploadPending()).map((ack) => ack.outcome)).toEqual(["committed", "committed"]);
    expect((await uploadPending()).map((ack) => ack.outcome)).toEqual(["idempotent", "idempotent"]);
    for (const provider of providers) {
      await checkScore(provider, 140);
      const shared = { key: "a".repeat(64), tokens: 100, account: false };
      const separate = { key: "b".repeat(64), tokens: 40, account: false };
      const upload = (original: boolean, offline: boolean) => {
        const entries = original ? [shared] : [shared, separate];
        if (offline)
          entries.push({
            key: (original ? "c" : "d").repeat(64),
            tokens: original ? 30 : 20,
            account: false,
          });
        return (original ? authenticated : other).mutation(api.sync.dailyUsage, {
          ...(original ? first : second),
          profileBackfillAnchor: null,
          contributions: { provider, rankingDay: TODAY, entries },
          snapshots: offline
            ? [
                usageSnapshot({
                  provider,
                  revision: original ? 3 : 2,
                  observedTokens: original ? 130 : 160,
                  observedAt: NOW.getTime() + (original ? 0 : 1_000),
                }),
              ]
            : [],
        });
      };
      await upload(false, false);
      await upload(true, false);
      await checkScore(provider, 140);
      await upload(originalFirst, true);
      await upload(!originalFirst, true);
      await upload(originalFirst, true);
      await checkScore(provider, 190);
    }
    await authenticated.mutation(api.sync.providerSettings, {
      ...first,
      enabledProviders: [],
      revision: 1,
    });
    await other.mutation(api.sync.providerSettings, {
      ...second,
      enabledProviders: [...providers],
      revision: 1,
    });
    for (const provider of providers) await checkScore(provider, 190);
    await authenticated.mutation(api.sync.providerSettings, {
      ...first,
      enabledProviders: [...providers],
      revision: 2,
    });
    const forget = await authFetch(t, "/api/auth/touchgrass/mac/replace-key", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify({
        touchGrassId,
        installationCredential: first.installationCredential,
        revokeGeneration: second.activeMacGeneration,
        newRecoveryKey: "F".repeat(48),
      }),
    });
    expect(forget.status).toBe(200);
    for (const provider of providers) await checkScore(provider, 190);
    await expect(
      other.mutation(api.sync.dailyUsage, {
        ...second,
        profileBackfillAnchor: null,
        snapshots: [usageSnapshot({ observedTokens: 200, revision: 3 })],
      }),
    ).rejects.toThrow();
  },
);

test("pairing cannot publish a disabled provider before the new Mac sends settings", async () => {
  const t = testBackend();
  const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
  const { authenticated, touchGrassId } = await createProfile(
    t,
    first.installationCredential,
    "Fabien",
  );
  const score = () => authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY });
  await authenticated.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: TODAY,
    snapshots: [usageSnapshot(), usageSnapshot({ provider: "claude" })],
  });
  await authenticated.mutation(api.sync.providerSettings, {
    ...first,
    enabledProviders: ["codex"],
    revision: 1,
  });
  expect(await score()).toMatchObject([{ tokenScore: 100 }]);
  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const linked = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  expect(await score()).toMatchObject([{ tokenScore: 100 }]);
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot({ provider: "claude", observedTokens: 140 })],
  });
  expect(await score()).toMatchObject([{ tokenScore: 100 }]);
  await linked.mutation(api.sync.providerSettings, {
    ...second,
    enabledProviders: ["claude"],
    revision: 1,
  });
  expect(await score()).toMatchObject([{ tokenScore: 240 }]);
});

test("Last upload follows Mac usage changes across ranking days and provider settings", async () => {
  const t = testBackend();
  const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
  const { authenticated, touchGrassId } = await createProfile(
    t,
    first.installationCredential,
    "Fabien",
  );
  const macs = async () =>
    (
      await json(
        await authFetch(t, "/api/auth/touchgrass/mac/list", {
          method: "POST",
          headers: { "content-type": "application/json" },
          body: JSON.stringify({
            touchGrassId,
            installationCredential: first.installationCredential,
          }),
        }),
      )
    ).macs;
  await authenticated.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: TODAY,
    snapshots: [usageSnapshot()],
  });
  vi.setSystemTime(NOW.getTime() + 1_000);
  const delayed = {
    ...first,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot({ rankingDay: "2026-08-07" })],
  };
  await authenticated.mutation(api.sync.dailyUsage, delayed);
  expect(await macs()).toMatchObject([{ lastSyncedAt: Date.now() }]);
  // Existing Macs have usage buckets but no per-Mac timestamp until their next upload.
  await t.run(async (ctx) => {
    const upload = await ctx.db.query("deviceUsageSync").unique();
    await ctx.db.delete(upload!._id);
  });
  expect(await macs()).toMatchObject([{ lastSyncedAt: Date.now() }]);
  vi.setSystemTime(NOW.getTime() + 2_000);
  const uploadedAt = Date.now();
  await authenticated.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: null,
    snapshots: [],
    contributions: {
      provider: "codex",
      rankingDay: TODAY,
      entries: [{ account: false, key: "a".repeat(64), tokens: 200 }],
    },
  });
  expect(await macs()).toMatchObject([{ lastSyncedAt: uploadedAt }]);
  vi.setSystemTime(NOW.getTime() + 3_000);
  await authenticated.mutation(api.sync.dailyUsage, delayed);
  await authenticated.mutation(api.sync.providerSettings, {
    ...first,
    enabledProviders: [],
    revision: 1,
  });
  expect(await macs()).toMatchObject([{ lastSyncedAt: uploadedAt, incomplete: false }]);
});

test("late uploads stay valid after the local history window or an earlier recovery", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated, touchGrassId } = await createProfile(t, credential, "Fabien");
  // The installation predates the current live session.
  const day = "2026-06-01";
  const observedAt = Date.parse(day + "T12:00:00Z");
  await t.run(async (ctx) => {
    const device = await ctx.db.query("devices").unique();
    await ctx.db.patch(device!._id, { createdAt: observedAt });
  });
  const first = {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: day,
    snapshots: [usageSnapshot({ rankingDay: day, observedAt })],
  };
  expect(await authenticated.mutation(api.sync.dailyUsage, first)).toMatchObject([
    { outcome: "committed" },
  ]);
  expect(await authenticated.mutation(api.sync.dailyUsage, first)).toMatchObject([
    { outcome: "idempotent" },
  ]);
  const replacement = installationCredential("B");
  await transferActiveDevice(t, touchGrassId, replacement, 2);
  await expect(
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 2,
      installationCredential: replacement,
      profileBackfillAnchor: null,
      snapshots: [],
      contributions: {
        provider: "claude",
        rankingDay: TODAY,
        entries: [{ key: "a".repeat(64), account: false, tokens: 100 }],
      },
    }),
  ).rejects.toThrow("Usage is outside this Mac's UTC window");
  vi.setSystemTime(new Date("2026-08-10T00:01:00Z"));
  const delayed = {
    activeMacGeneration: 2,
    installationCredential: replacement,
    profileBackfillAnchor: null,
    snapshots: [
      usageSnapshot({ rankingDay: "2026-08-09", observedAt: Date.parse("2026-08-09T12:00:00Z") }),
    ],
  };
  expect(await authenticated.mutation(api.sync.dailyUsage, delayed)).toMatchObject([
    { outcome: "committed" },
  ]);
  expect(await authenticated.mutation(api.sync.dailyUsage, delayed)).toMatchObject([
    { outcome: "idempotent" },
  ]);
});

test("a full contribution batch keeps key order, rejects duplicates and counts retries once", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "River");
  const entries = Array.from({ length: 256 }, (_, i) => ({
    key: i.toString(16).padStart(64, "0"),
    account: false,
    tokens: i + 1,
  }));
  const send = (batch: typeof entries) =>
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [],
      contributions: { provider: "codex", rankingDay: TODAY, entries: batch },
    });
  await send(entries);
  const retry = [...entries].sort((a, b) => b.tokens - a.tokens);
  await send(retry);
  await expect(
    send([{ ...retry[0]!, tokens: 999 }, ...retry.slice(1, -1), retry[0]!]),
  ).rejects.toThrow("Invalid usage contribution");
  await send([{ ...retry[0]!, tokens: 257 }, ...retry.slice(1)]);
  const board = await authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY });
  expect(board).toMatchObject([{ tokenScore: (256 * 257) / 2 + 1 }]);
});

test("a completed Claude correction excludes a superseded message even after a late replay", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated, touchGrassId } = await createProfile(t, credential, "Fabien");
  const provider = "claude" as const;
  const old = { key: "a".repeat(64), account: false, tokens: 100 };
  const replacement = { key: "b".repeat(64), account: false, tokens: 40 };
  const send = (entries: (typeof old & { superseded?: true })[], snapshots: UsageSnapshot[] = []) =>
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots,
      contributions: { provider, rankingDay: TODAY, entries },
    });
  await send([old], [usageSnapshot({ provider })]);
  const first = { activeMacGeneration: 1, installationCredential: credential };
  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const linked = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  const stale = () =>
    linked.mutation(api.sync.dailyUsage, {
      ...second,
      profileBackfillAnchor: null,
      snapshots: [usageSnapshot({ provider })],
      contributions: { provider, rankingDay: TODAY, entries: [old], completedTotal: 100 },
    });
  await stale();
  await send(
    [{ ...old, tokens: 0, superseded: true }, replacement],
    [
      usageSnapshot({
        provider,
        revision: 2,
        observedTokens: 40,
        correctionReason: "parser-correction",
        correctionRevision: 2,
      }),
    ],
  );
  await stale();
  const forget = await authFetch(t, "/api/auth/touchgrass/mac/replace-key", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      touchGrassId,
      installationCredential: first.installationCredential,
      revokeGeneration: second.activeMacGeneration,
      newRecoveryKey: "F".repeat(48),
    }),
  });
  expect(forget.status).toBe(200);
  await send([old]);
  expect(
    await authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: TODAY,
      scope: provider,
      windowDays: 1,
    }),
  ).toMatchObject([{ tokenScore: 40 }]);
});

test("removed Macs cannot exhaust the daily snapshot limit of a remaining Mac", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const send = (revision: number) =>
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [usageSnapshot({ revision, observedTokens: 100 + revision })],
    });
  await send(1);
  await t.run(async (ctx) => {
    const bucket = await ctx.db.query("usageBuckets").unique();
    const device = await ctx.db.query("devices").unique();
    if (!bucket || !device) throw new Error("Missing initial upload");
    const { _id: _bucketId, _creationTime: _uploadTime, ...usage } = bucket;
    const { _id: _deviceId, _creationTime: _addedAt, ...installation } = device;
    for (let i = 0; i < 110; i++) {
      const deviceId = await ctx.db.insert("devices", {
        ...installation,
        linked: true,
        revokedAt: Date.now(),
        installationCredentialDigest: String(i),
      });
      await ctx.db.insert("usageBuckets", {
        ...usage,
        linked: true,
        deviceId,
        observedTokens: 200 + i,
      });
    }
  });
  expect(await send(2)).toMatchObject([{ outcome: "committed" }]);
  expect(await t.run((ctx) => ctx.db.query("userDailyUsage").unique())).toMatchObject({
    observedTokens: 309,
  });
});

test("an incomplete set of message keys cannot lower a snapshot without an explicit replacement", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  await authenticated.mutation(api.sync.dailyUsage, {
    activeMacGeneration: 1,
    installationCredential: credential,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot({ provider: "claude" })],
    contributions: {
      provider: "claude",
      rankingDay: TODAY,
      completedTotal: 100,
      entries: [{ key: "a".repeat(64), account: false, tokens: 10 }],
    },
  });
  expect(await t.run((ctx) => ctx.db.query("userDailyUsage").unique())).toMatchObject({
    observedTokens: 100,
  });
});

function localWork(symbol: string, tokens: number) {
  return { account: false, key: symbol.repeat(64), tokens };
}

function pricedUsage(
  provider: UsageSnapshot["provider"],
  observedTokens: number,
  micros: number,
  revision = 1,
) {
  const snapshot = usageSnapshot({ provider, observedTokens, revision });
  return { ...snapshot, apiEquivalentCost: { ...snapshot.apiEquivalentCost!, micros } };
}

test("Codex retires a duplicated legacy count and restores the price of the matching snapshot", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated, touchGrassId } = await createProfile(t, credential, "Fabien");
  const first = { activeMacGeneration: 1, installationCredential: credential };
  const legacy = localWork("a", 100);
  const responses = [localWork("b", 60), localWork("c", 40)];
  const send = (
    entries: (typeof legacy & { superseded?: true })[],
    snapshots: UsageSnapshot[] = [],
  ) =>
    authenticated.mutation(api.sync.dailyUsage, {
      ...first,
      profileBackfillAnchor: null,
      snapshots,
      contributions: { provider: "codex", rankingDay: TODAY, entries },
    });
  const read = (scope: "codex" | "combined", windowDays: 1 | 7 | 30 = 1) =>
    authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope, windowDays });
  const snapshots = [usageSnapshot(), usageSnapshot({ provider: "claude", observedTokens: 20 })];
  await send([legacy], snapshots);
  await send(responses);
  expect(await read("codex")).toMatchObject([
    {
      tokenScore: 200,
      apiEquivalentCost: { micros: 1_000, quality: "modeled", coveragePercent: 50 },
    },
  ]);
  expect(await read("combined")).toMatchObject([
    {
      tokenScore: 220,
      apiEquivalentCost: { micros: 2_000, quality: "modeled", coveragePercent: 12_000 / 220 },
    },
  ]);

  const retired = { ...legacy, tokens: 0, superseded: true as const };
  expect(await send([retired])).toEqual([]);
  expect(await read("combined")).toMatchObject([
    { tokenScore: 120, apiEquivalentCost: { micros: 2_000 } },
  ]);
  expect(await send([retired], snapshots)).toMatchObject([
    { outcome: "idempotent" },
    { outcome: "idempotent" },
  ]);

  // An older installation can still send the original count after the repair.
  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const linked = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot()],
    contributions: { provider: "codex", rankingDay: TODAY, entries: [legacy, ...responses] },
  });
  for (const days of [1, 7, 30] as const) {
    expect(await read("codex", days)).toMatchObject([
      { rank: 1, tokenScore: 100, apiEquivalentCost: { micros: 1_000 } },
    ]);
    expect(await read("combined", days)).toMatchObject([
      { rank: 1, tokenScore: 120, apiEquivalentCost: { micros: 2_000, quality: "local-only" } },
    ]);
  }
});

test("Codex retirement cannot reduce an account total or an accepted snapshot", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "Fabien");
  const user = { activeMacGeneration: 1, installationCredential: credential };
  const old = { key: "a".repeat(64), account: false, tokens: 100 };
  const account = { key: "b".repeat(64), account: true, tokens: 120 };
  const retired = { ...old, tokens: 0, superseded: true as const };
  const upload = (entries: (typeof old & { superseded?: true })[], completedTotal?: number) =>
    authenticated.mutation(api.sync.dailyUsage, {
      ...user,
      profileBackfillAnchor: null,
      snapshots: [],
      contributions: {
        provider: "codex",
        rankingDay: TODAY,
        entries,
        ...(completedTotal === undefined ? {} : { completedTotal }),
      },
    });
  const read = () =>
    authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope: "codex" });
  await authenticated.mutation(api.sync.dailyUsage, {
    ...user,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot()],
  });
  // An older device can send the retired key for the first time after the repair.
  await upload([retired]);
  await upload([old, { ...old, key: "c".repeat(64), tokens: 30 }]);
  expect(await read()).toMatchObject([{ tokenScore: 100, apiEquivalentCost: { micros: 1_000 } }]);
  await upload([account]);
  for (const invalid of [
    { ...retired, key: account.key, account: true },
    { ...retired, key: account.key },
    { ...retired, tokens: 1 },
    { ...retired, key: "invalid" },
  ]) {
    await expect(upload([invalid])).rejects.toThrow();
  }
  await expect(upload([retired, retired])).rejects.toThrow();
  await expect(upload([retired], 100)).rejects.toThrow();
  expect(await read()).toMatchObject([
    {
      tokenScore: 120,
      apiEquivalentCost: { micros: 1_000, quality: "modeled", coveragePercent: 10_000 / 120 },
    },
  ]);
});

test.each(["claude", "codex"] as const)(
  "%s keeps a matching daily estimate through a temporary pricing gap",
  async (provider) => {
    const t = testBackend();
    const credential = installationCredential("A");
    const { authenticated } = await createProfile(t, credential, "Fabien");
    const send = (snapshot: UsageSnapshot) =>
      authenticated.mutation(api.sync.dailyUsage, {
        activeMacGeneration: 1,
        installationCredential: credential,
        profileBackfillAnchor: null,
        snapshots: [snapshot],
      });
    const read = () =>
      authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope: provider });
    const priced = usageSnapshot({ provider, coverage: "partial" });
    await send(priced);
    const partial = {
      ...priced,
      revision: 2,
      coverage: "partial" as const,
      apiEquivalentCost: null,
    };
    expect(await send(partial)).toMatchObject([{ outcome: "committed" }]);
    expect(await send(partial)).toMatchObject([{ outcome: "idempotent" }]);
    expect(await send({ ...priced, revision: 2 })).toMatchObject([{ outcome: "stale" }]);
    // A later contribution batch also refreshes this daily total.
    await authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [],
      contributions: {
        provider,
        rankingDay: TODAY,
        entries: [{ account: false, key: "a".repeat(64), tokens: 100 }],
      },
    });
    expect(await read()).toMatchObject([
      { tokenScore: 100, apiEquivalentCost: priced.apiEquivalentCost },
    ]);
    await send({ ...partial, revision: 3 });
    expect(await read()).toMatchObject([
      { tokenScore: 100, apiEquivalentCost: priced.apiEquivalentCost },
    ]);
    await send({
      ...priced,
      revision: 4,
      apiEquivalentCost: { ...priced.apiEquivalentCost!, micros: 700 },
    });
    expect(await read()).toMatchObject([{ tokenScore: 100, apiEquivalentCost: { micros: 700 } }]);
    await send({
      ...partial,
      revision: 5,
      correctionRevision: 5,
      correctionReason: "parser-correction",
    });
    expect(await read()).toMatchObject([{ tokenScore: 100, apiEquivalentCost: null }]);
    await send({ ...priced, revision: 6 });
    await send({ ...partial, revision: 7, coverage: "complete" });
    expect(await read()).toMatchObject([{ tokenScore: 100, apiEquivalentCost: null }]);
    await send({ ...priced, revision: 8 });
    await send({ ...partial, revision: 9, observedTokens: 110 });
    expect(await read()).toMatchObject([{ tokenScore: 110, apiEquivalentCost: null }]);
  },
);

test("forgetting a Mac clears a temporary estimate but preserves the other provider's price", async () => {
  const t = testBackend();
  const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
  const { authenticated, touchGrassId } = await createProfile(
    t,
    first.installationCredential,
    "River",
  );
  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const other = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  const send = (snapshots: UsageSnapshot[]) =>
    other.mutation(api.sync.dailyUsage, { ...second, profileBackfillAnchor: null, snapshots });
  const read = () =>
    authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope: "combined" });
  const codex = pricedUsage("codex", 80, 1_300);
  await send([codex, pricedUsage("claude", 20, 300)]);
  await send([{ ...codex, revision: 2, apiEquivalentCost: null }]);
  expect(await read()).toMatchObject([{ tokenScore: 100, apiEquivalentCost: { micros: 1_600 } }]);

  const response = await authFetch(t, "/api/auth/touchgrass/mac/replace-key", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      touchGrassId,
      installationCredential: first.installationCredential,
      revokeGeneration: second.activeMacGeneration,
      newRecoveryKey: "D".repeat(48),
    }),
  });
  expect(response.status).toBe(200);
  expect(await read()).toMatchObject([
    {
      tokenScore: 100,
      apiEquivalentCost: { micros: 300, quality: "modeled", coveragePercent: 20 },
    },
  ]);
});

test.each(["claude", "codex"] as const)(
  "Combined restores the full price when %s catches up last",
  async (last) => {
    const t = testBackend();
    const credential = installationCredential("A");
    const { authenticated } = await createProfile(t, credential, "Fabien");
    const user = {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
    };
    const read = async () => {
      const [row] = await authenticated.query(api.doomerboards.currentGlobal, {
        rankingDay: TODAY,
        scope: "combined",
        windowDays: 1,
      });
      return row;
    };
    const codex = pricedUsage("codex", 80, 1_300);
    const claude = pricedUsage("claude", 20, 300);
    const send = (snapshots: UsageSnapshot[]) =>
      authenticated.mutation(api.sync.dailyUsage, { ...user, snapshots });
    const contribute = (
      provider: "codex" | "claude",
      entries: (ReturnType<typeof localWork> & { superseded?: true })[],
      completed = false,
    ) =>
      authenticated.mutation(api.sync.dailyUsage, {
        ...user,
        snapshots: [],
        contributions: {
          provider,
          rankingDay: TODAY,
          entries,
          ...(completed ? { completedTotal: 40 } : {}),
        },
      });

    await send([codex, claude]);
    expect(await read()).toMatchObject({ tokenScore: 100, apiEquivalentCost: { micros: 1_600 } });
    // The old Codex counter duplicates two responses. Claude has another
    // message whose contribution has arrived before its priced snapshot.
    await contribute("codex", [localWork("a", 80), localWork("b", 50), localWork("c", 30)]);
    await contribute("claude", [localWork("d", 20), localWork("e", 20)]);
    await send([{ ...codex, revision: 2, apiEquivalentCost: null }]);
    expect(await read()).toMatchObject({
      tokenScore: 200,
      apiEquivalentCost: { micros: 300, quality: "modeled", coveragePercent: 10 },
    });

    const current = pricedUsage("claude", 40, 700, 2);
    const finish = {
      codex: () => contribute("codex", [{ ...localWork("a", 0), superseded: true }]),
      claude: () => send([current]),
    };
    const first = last === "claude" ? "codex" : "claude";
    await finish[first]();
    expect(await read()).toMatchObject({
      tokenScore: first === "codex" ? 120 : 200,
      apiEquivalentCost: {
        quality: "modeled",
        micros: first === "codex" ? 1_600 : 700,
        coveragePercent: first === "codex" ? 10_000 / 120 : 20,
      },
    });

    const full = {
      tokenScore: 120,
      apiEquivalentCost: {
        quality: "local-only",
        micros: 2_000,
        coveragePercent: null,
        pricingBasis: "anthropic-standard-2026-08-07-v1 + openai-api-2026-08-09-v3",
      },
    };
    await finish[last]();
    expect(await read()).toMatchObject(full);
    expect(await finish.claude()).toMatchObject([{ outcome: "idempotent" }]);
    expect(await finish.codex()).toEqual([]);
    await contribute("codex", [localWork("a", 80)]);
    expect(await read()).toMatchObject(full);

    // Rechecking prices and confirming the final Claude batch change
    // neither the provider totals nor the cost evidence.
    await send([
      { ...codex, revision: 3, apiEquivalentCost: null },
      { ...current, revision: 3, apiEquivalentCost: null },
    ]);
    await contribute("claude", [localWork("e", 20)], true);
    expect(await read()).toMatchObject(full);
  },
);

test.each(["one Mac", "paired Macs"] as const)(
  "two accounts on %s keep distinct daily work when only one account uploads again",
  async (setup) => {
    const t = testBackend();
    const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
    const { authenticated, touchGrassId } = await createProfile(
      t,
      first.installationCredential,
      "Fabien",
    );
    const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
    let other = authenticated;
    if (setup === "paired Macs") {
      await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
      other = await session(
        (await json(await connect(second.installationCredential, pairingCode))).token,
      );
    }

    for (const provider of ["codex", "claude"] as const) {
      const read = () =>
        authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope: provider });
      // Codex can report both account totals and the same work in local files.
      // Claude identifies work by message, even across different account folders.
      const evidence = (account: "a" | "b", tokens: number) => {
        const work = localWork(account === "a" ? "c" : "d", tokens);
        return provider === "codex"
          ? [work, { key: account.repeat(64), tokens, account: true }]
          : [work];
      };
      const upload = (
        fromSecond: boolean,
        entries: ReturnType<typeof evidence>,
        snapshots: UsageSnapshot[] = [],
      ) =>
        (fromSecond ? other : authenticated).mutation(api.sync.dailyUsage, {
          ...(fromSecond && setup === "paired Macs" ? second : first),
          profileBackfillAnchor: null,
          snapshots,
          contributions: { provider, rankingDay: TODAY, entries },
        });
      const accountA = evidence("a", 100);
      const accountB = evidence("b", 40);
      await upload(false, accountA, [usageSnapshot({ provider })]);
      await upload(
        true,
        accountB,
        setup === "paired Macs" ? [usageSnapshot({ provider, observedTokens: 40 })] : [],
      );
      await upload(true, [...accountA, ...accountB]);
      await upload(false, accountB);
      expect(await read()).toMatchObject([
        {
          tokenScore: 140,
          apiEquivalentCost: { micros: 1_000, quality: "modeled", coveragePercent: 10_000 / 140 },
        },
      ]);

      const full = pricedUsage(provider, 140, 1_400, 2);
      await upload(false, [...accountA, ...accountB], [full]);
      // A disconnected account no longer uploads. A smaller report cannot
      // revoke either the accepted snapshot or the other account's work.
      await upload(false, evidence("a", 80));
      expect(await read()).toMatchObject([
        { tokenScore: 140, apiEquivalentCost: { micros: 1_400 } },
      ]);

      const increasedA = evidence("a", 130);
      await upload(false, increasedA, [
        usageSnapshot({
          provider,
          revision: 3,
          observedTokens: 130,
          correctionReason: "parser-correction",
          correctionRevision: 3,
        }),
      ]);
      await upload(true, accountB);
      expect(await read()).toMatchObject([
        {
          tokenScore: 170,
          apiEquivalentCost: { micros: 1_000, quality: "modeled", coveragePercent: 13_000 / 170 },
        },
      ]);

      const current = pricedUsage(provider, 170, 1_700, 4);
      await upload(false, increasedA, [current]);
      await upload(true, [...accountA, ...accountB]);
      expect(await read()).toMatchObject([
        { tokenScore: 170, apiEquivalentCost: { micros: 1_700 } },
      ]);
    }
    expect(
      await authenticated.query(api.doomerboards.currentGlobal, {
        rankingDay: TODAY,
        scope: "combined",
        windowDays: 1,
      }),
    ).toMatchObject([{ tokenScore: 340, apiEquivalentCost: { micros: 3_400 } }]);
  },
);

test.each(["claude", "codex"] as const)(
  "%s uses a paired price for identical work even if the original Mac has no price",
  async (provider) => {
    const t = testBackend();
    const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
    const { authenticated, touchGrassId } = await createProfile(
      t,
      first.installationCredential,
      "River",
    );
    const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
    await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
    const paired = await session(
      (await json(await connect(second.installationCredential, pairingCode))).token,
    );
    const contributions = {
      provider,
      rankingDay: TODAY,
      entries: [localWork("a", 100)],
      ...(provider === "claude" ? { completedTotal: 100 } : {}),
    };
    await paired.mutation(api.sync.dailyUsage, {
      ...second,
      profileBackfillAnchor: null,
      contributions,
      snapshots: [pricedUsage(provider, 100, 750)],
    });
    await authenticated.mutation(api.sync.dailyUsage, {
      ...first,
      profileBackfillAnchor: null,
      contributions,
      snapshots: [usageSnapshot({ provider, apiEquivalentCost: null })],
    });
    await expect(
      authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY, scope: provider }),
    ).resolves.toMatchObject([{ tokenScore: 100, apiEquivalentCost: { micros: 750 } }]);
  },
);

test("completed Claude snapshots price distinct work and fall back when totals overlap", async () => {
  const t = testBackend();
  const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
  const { authenticated, touchGrassId } = await createProfile(
    t,
    first.installationCredential,
    "River",
  );
  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const paired = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  const provider = "claude" as const;
  const read = (windowDays: 1 | 7 | 30 = 1) =>
    authenticated.query(api.doomerboards.currentGlobal, {
      rankingDay: TODAY,
      scope: "combined",
      windowDays,
    });
  await authenticated.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: null,
    snapshots: [pricedUsage(provider, 30, 400)],
    contributions: {
      provider,
      rankingDay: TODAY,
      entries: [localWork("a", 30)],
      completedTotal: 30,
    },
  });
  const upload = (entries: ReturnType<typeof localWork>[], total: number, revision: number) =>
    paired.mutation(api.sync.dailyUsage, {
      ...second,
      profileBackfillAnchor: null,
      snapshots: [pricedUsage(provider, total, 900, revision)],
      contributions: { provider, rankingDay: TODAY, entries, completedTotal: total },
    });
  await upload([localWork("b", 70)], 70, 1);
  await upload([localWork("b", 70)], 70, 1);
  await t.mutation(internal.internal.recompute.scheduleAll, {});
  await t.finishAllScheduledFunctions(vi.runAllTimers);
  for (const days of [1, 7, 30] as const) {
    expect(await read(days)).toMatchObject([
      {
        rank: 1,
        tokenScore: 100,
        apiEquivalentCost: { micros: 1_300, quality: "modeled", coveragePercent: 100 },
      },
    ]);
  }
  // Another contribution arrives before its price. Do not extrapolate its cost.
  await paired.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [],
    contributions: { provider, rankingDay: TODAY, entries: [localWork("c", 40)] },
  });
  expect(await read()).toMatchObject([
    {
      tokenScore: 140,
      apiEquivalentCost: { micros: 900, quality: "modeled", coveragePercent: 50 },
    },
  ]);
  await upload([localWork("a", 30), localWork("b", 70)], 100, 2);
  expect(await read()).toMatchObject([
    { tokenScore: 140, apiEquivalentCost: { micros: 900, quality: "modeled" } },
  ]);
  await upload([localWork("a", 30), localWork("b", 70), localWork("c", 40)], 140, 3);
  expect(await read()).toMatchObject([
    { tokenScore: 140, apiEquivalentCost: { micros: 900, quality: "local-only" } },
  ]);
});

test("a merged day preserves modeled coverage and leaves unpriced usage blank", async () => {
  const t = testBackend();
  const credential = installationCredential("A");
  const { authenticated } = await createProfile(t, credential, "River");
  const send = (snapshot: UsageSnapshot) =>
    authenticated.mutation(api.sync.dailyUsage, {
      activeMacGeneration: 1,
      installationCredential: credential,
      profileBackfillAnchor: null,
      snapshots: [snapshot],
      contributions: { provider: "codex", rankingDay: TODAY, entries: [localWork("a", 200)] },
    });
  const read = () => authenticated.query(api.doomerboards.currentGlobal, { rankingDay: TODAY });
  await send(usageSnapshot({ apiEquivalentCost: null }));
  expect(await read()).toMatchObject([{ tokenScore: 200, apiEquivalentCost: null }]);
  const priced = pricedUsage("codex", 100, 800, 2);
  await send({
    ...priced,
    apiEquivalentCost: { ...priced.apiEquivalentCost, quality: "modeled", coveragePercent: 40 },
  });
  expect(await read()).toMatchObject([
    {
      tokenScore: 200,
      apiEquivalentCost: { micros: 800, quality: "modeled", coveragePercent: 20 },
    },
  ]);
});

function tokensForSelection(
  usage: { observedTokens: number | null; scope: string; windowDays: number }[],
  scope: string,
  windowDays: number,
) {
  return usage.find((row) => row.scope === scope && row.windowDays === windowDays)?.observedTokens;
}

test("usage by computer explains the Profile total and stays private to its computers", async () => {
  const t = testBackend();
  const first = { activeMacGeneration: 1, installationCredential: installationCredential("A") };
  const { authenticated, touchGrassId } = await createProfile(
    t,
    first.installationCredential,
    "Fabien",
  );
  const stranger = await createProfile(t, installationCredential("Z"), "Max");
  const read = (client?: typeof authenticated, rankingDay = TODAY) =>
    (client ?? authenticated).query(api.computerUsage.current, { rankingDay });
  await authenticated.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: TODAY,
    snapshots: [
      usageSnapshot({ observedTokens: 100 }),
      usageSnapshot({ observedTokens: 10, provider: "claude" }),
      usageSnapshot({
        observedAt: NOW.getTime() - 3 * 86_400_000,
        observedTokens: 1_000,
        rankingDay: "2026-08-05",
      }),
    ],
  });
  // One computer has nothing to break down.
  expect(await read()).toBeNull();

  const { connect, session, second, pairingCode } = macPairing(t, touchGrassId);
  await authenticated.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const linked = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  await linked.mutation(api.sync.providerSettings, {
    ...second,
    enabledProviders: ["codex", "claude"],
    revision: 1,
  });
  const beforeUpload = (await read(linked))!.computers[1]!.usage;
  expect(beforeUpload).toHaveLength(9);
  expect(beforeUpload.every((row) => row.observedTokens === null)).toBe(true);

  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot({ provider: "claude", observedTokens: 0, apiEquivalentCost: null })],
  });
  const measuredZero = (await read(linked))!.computers[1]!.usage;
  expect(tokensForSelection(measuredZero, "claude", 1)).toBe(0);
  expect(tokensForSelection(measuredZero, "combined", 7)).toBe(0);
  expect(tokensForSelection(measuredZero, "codex", 30)).toBeNull();

  // 100 tokens are shared with the first computer and 40 are new.
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    contributions: {
      entries: [
        { account: false, key: "a".repeat(64), tokens: 100 },
        { account: false, key: "b".repeat(64), tokens: 40 },
      ],
      provider: "codex",
      rankingDay: TODAY,
    },
    profileBackfillAnchor: null,
    snapshots: [usageSnapshot({ observedTokens: 140 })],
  });

  const usage = await read(linked);
  if (!usage) throw new Error("usage by computer is missing");
  expect(
    usage.computers.map(({ current, generation, platform }) => ({ current, generation, platform })),
  ).toEqual([
    { current: false, generation: 1, platform: null },
    { current: true, generation: 2, platform: null },
  ]);
  const [original, paired] = usage.computers;
  expect(tokensForSelection(original!.usage, "codex", 1)).toBe(100);
  expect(tokensForSelection(original!.usage, "combined", 1)).toBe(110);
  expect(tokensForSelection(original!.usage, "combined", 7)).toBe(1_110);
  expect(tokensForSelection(paired!.usage, "combined", 1)).toBe(140);
  // The rows add up to 250. The total counts the shared work once.
  expect(tokensForSelection(usage.total, "combined", 1)).toBe(150);
  for (const scope of ["codex", "claude", "combined"] as const) {
    for (const windowDays of [1, 7, 30] as const) {
      const board = await linked.query(api.doomerboards.currentGlobal, {
        rankingDay: TODAY,
        scope,
        windowDays,
      });
      const own = board.find((row) => row.touchGrassId === touchGrassId);
      expect(tokensForSelection(usage.total, scope, windowDays)).toBe(own?.tokenScore);
    }
  }
  expect((await read())?.computers.map((computer) => computer.current)).toEqual([true, false]);

  // A hidden provider leaves the rows together with the public score.
  const codexSettings = { enabledProviders: ["codex" as const], revision: 2 };
  await authenticated.mutation(api.sync.providerSettings, { ...first, ...codexSettings });
  await linked.mutation(api.sync.providerSettings, { ...second, ...codexSettings });
  const codexOnly = await read(linked);
  expect(tokensForSelection(codexOnly!.computers[0]!.usage, "combined", 1)).toBe(100);
  expect(tokensForSelection(codexOnly!.computers[0]!.usage, "claude", 1)).toBeNull();
  expect(tokensForSelection(codexOnly!.total, "claude", 1)).toBe(0);
  expect(tokensForSelection(codexOnly!.total, "combined", 1)).toBe(140);

  // The scores of an earlier day do not describe the requested day.
  expect(await read(linked, "2026-08-09")).toBeNull();
  await expect(read(linked, "today")).rejects.toThrow();
  // Another Profile reads only its own computers.
  expect(await read(stranger.authenticated)).toBeNull();
  await expect(t.query(api.computerUsage.current, { rankingDay: TODAY })).rejects.toThrow();

  const forget = await authFetch(t, "/api/auth/touchgrass/mac/replace-key", {
    body: JSON.stringify({
      installationCredential: first.installationCredential,
      newRecoveryKey: "F".repeat(48),
      revokeGeneration: second.activeMacGeneration,
      touchGrassId,
    }),
    headers: { "content-type": "application/json" },
    method: "POST",
  });
  expect(forget.status).toBe(200);
  await expect(read(linked)).rejects.toThrow();
  expect(await read()).toBeNull();
});
