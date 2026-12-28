/// <reference types="vite/client" />

import betterAuthTest from "@convex-dev/better-auth/test";
import rateLimiterTest from "@convex-dev/rate-limiter/test";
import { convexTest } from "convex-test";
import { afterEach, beforeEach, expect, test, vi } from "vitest";

import { authFetch, json, macPairing } from "../tests/mac-pairing";
import { api } from "./_generated/api";
import { subtractRankingDays, type UsageSnapshot } from "./model/values";
import schema from "./schema";

const modules = import.meta.glob("./**/*.ts");
const TODAY = "2026-08-08";
const first = { activeMacGeneration: 1, installationCredential: "A".repeat(52) };

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(new Date(`${TODAY}T12:00:00Z`));
  vi.stubEnv("BETTER_AUTH_SECRET", `${crypto.randomUUID()}${crypto.randomUUID()}`);
  vi.stubEnv("CONVEX_SITE_URL", "https://example.convex.site");
});

afterEach(() => {
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

function snapshot(rankingDay: string, observedTokens: number, revision = 1): UsageSnapshot {
  return {
    apiEquivalentCost:
      observedTokens === 0
        ? null
        : {
            coveragePercent: null,
            quality: "local-only",
            pricingBasis: "openai-api-2026-08-09-v3",
            micros: 1_000,
          },
    correctionReason: null,
    correctionRevision: null,
    coverage: "complete",
    evidenceBasis: "locally-derived",
    observedAt: Date.parse(`${rankingDay}T12:00:00Z`),
    observedTokens,
    provider: "codex",
    rankingDay,
    revision,
  };
}

async function pairedProfile(history: UsageSnapshot[]) {
  const t = convexTest(schema, modules);
  betterAuthTest.register(t);
  rateLimiterTest.register(t);
  const prepared = await json(
    await authFetch(t, "/api/auth/touchgrass/prepare", { method: "POST" }),
  );
  const username = String(prepared.touchGrassId);
  const password = `${crypto.randomUUID()}${crypto.randomUUID()}`;
  const headers = { "content-type": "application/json" };
  const signup = await authFetch(t, "/api/auth/sign-up/email", {
    method: "POST",
    headers: { ...headers, "x-touchgrass-signup-proof": String(prepared.signupProof) },
    body: JSON.stringify({
      email: `${username.toLowerCase()}@profile.touchgrass.invalid`,
      name: "River",
      username,
      password,
    }),
  });
  expect(signup.status).toBe(200);
  const signIn = await authFetch(t, "/api/auth/sign-in/username", {
    method: "POST",
    headers,
    body: JSON.stringify({ username, password }),
  });
  const { connect, session, second, pairingCode } = macPairing(t, username);
  const owner = await session((await json(signIn)).token);
  await owner.mutation(api.tokenmaxxers.ensureProfile, {
    displayName: "River",
    expectedTouchGrassId: username,
    installationCredential: first.installationCredential,
  });
  await owner.mutation(api.sync.dailyUsage, {
    ...first,
    profileBackfillAnchor: TODAY,
    snapshots: history,
  });
  await owner.mutation(api.tokenmaxxers.createMacPairing, { ...first, pairingCode });
  const linked = await session(
    (await json(await connect(second.installationCredential, pairingCode))).token,
  );
  const upload = (snapshots: UsageSnapshot[]) =>
    owner.run(async (ctx) => {
      const results = await ctx.runMutation(api.sync.dailyUsage, {
        ...first,
        profileBackfillAnchor: null,
        snapshots,
      });
      const metrics = await ctx.meta.getTransactionMetrics();
      return {
        results,
        reads: metrics.documentsRead.used,
        writes: metrics.documentsWritten.used,
        bytes: metrics.bytesRead.used + metrics.bytesWritten.used,
      };
    });
  const read = (rankingDay = TODAY) =>
    linked.run(async (ctx) => {
      const view = await ctx.runQuery(api.computerUsage.current, { rankingDay });
      if (!view) throw new Error("Missing usage for the paired computers");
      const metrics = await ctx.meta.getTransactionMetrics();
      return { view, reads: metrics.documentsRead.used, bytes: metrics.bytesRead.used };
    });
  const reconnect = async () =>
    session((await json(await connect(second.installationCredential))).token);
  return { t, owner, linked, second, upload, read, reconnect };
}

test("a paired sync keeps the same computer totals without rereading 30 days of uploads", async () => {
  const history = Array.from({ length: 30 }, (_, offset) => {
    const day = subtractRankingDays(TODAY, offset);
    return [
      snapshot(day, 100),
      { ...snapshot(day, 20), provider: "claude" as const, apiEquivalentCost: null },
    ];
  }).flat();
  const { read, upload } = await pairedProfile(history);
  const fallback = await read();
  expect(fallback.reads).toBeLessThan(90);
  expect(fallback.bytes).toBeLessThan(35_000);
  expect(fallback.view.computers[0]!.usage).toContainEqual({
    scope: "combined",
    windowDays: 30,
    observedTokens: 3_600,
  });
  await upload([snapshot(TODAY, 100, 2)]);
  const fresh = await read();
  expect(fresh.view).toEqual(fallback.view);
  expect(fresh.reads).toBeLessThan(30);
  expect(fresh.bytes).toBeLessThan(fallback.bytes / 2);

  // The same upload without a computer history used 128 reads, 13 writes and
  // 43,571 bytes. Allow room for the daily counts, but no extra write.
  const next = await upload([snapshot(TODAY, 100, 3)]);
  expect(next.results).toMatchObject([{ outcome: "committed" }]);
  expect(next.reads).toBeLessThan(150);
  expect(next.writes).toBeLessThanOrEqual(13);
  expect(next.bytes).toBeLessThan(48_000);
});

test("a solo upload drops the previous paired history before another pairing", async () => {
  const { t, owner, upload } = await pairedProfile([snapshot(TODAY, 100)]);
  await upload([snapshot(TODAY, 120, 2)]);
  const profile = await t.query((ctx) => ctx.db.query("tokenmaxxers").unique());
  if (!profile?.linkedDeviceIds?.length) throw new Error("Missing paired computer");
  const setLinks = (linkedDeviceIds: typeof profile.linkedDeviceIds) =>
    t.run((ctx) => ctx.db.patch("tokenmaxxers", profile._id, { linkedDeviceIds }));
  await setLinks([]);
  await upload([snapshot(TODAY, 140, 3)]);
  const solo = await t.query((ctx) => ctx.db.query("deviceUsageSync").unique());
  expect(solo?.dailyTokens).toBeUndefined();
  await setLinks(profile.linkedDeviceIds);
  const view = await owner.query(api.computerUsage.current, { rankingDay: TODAY });
  expect(view?.computers[0]!.usage).toContainEqual({
    scope: "combined",
    windowDays: 1,
    observedTokens: 140,
  });
});

test("a contribution after 30 days expires all device counts without inventing a snapshot", async () => {
  const { linked, second, reconnect } = await pairedProfile([snapshot(TODAY, 100)]);
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    snapshots: [{ ...snapshot(TODAY, 120), observedAt: Date.now() + 1_000 }],
    profileBackfillAnchor: null,
  });
  const rankingDay = "2026-09-07";
  vi.setSystemTime(new Date(`${rankingDay}T12:00:00Z`));
  const reconnected = await reconnect();
  await reconnected.mutation(api.sync.dailyUsage, {
    ...second,
    snapshots: [],
    profileBackfillAnchor: null,
    contributions: {
      provider: "codex",
      rankingDay,
      entries: [{ account: false, key: "a".repeat(64), tokens: 10 }],
    },
  });
  const view = await reconnected.query(api.computerUsage.current, { rankingDay });
  expect(view?.computers[1]!.usage.every((row) => row.observedTokens === null)).toBe(true);
  expect(view?.total).toContainEqual(
    expect.objectContaining({
      scope: "combined",
      windowDays: 30,
      observedTokens: 10,
    }),
  );
});

test("enabling a provider restores its pre-pairing usage without a new upload", async () => {
  const { owner, read, upload } = await pairedProfile([
    { ...snapshot(TODAY, 30), provider: "claude", apiEquivalentCost: null },
  ]);
  await owner.mutation(api.sync.providerSettings, {
    ...first,
    enabledProviders: ["codex"],
    revision: 1,
  });
  await upload([snapshot(TODAY, 10)]);
  const hidden = await read();
  expect(hidden.view.computers[0]!.usage).toContainEqual({
    scope: "combined",
    windowDays: 1,
    observedTokens: 10,
  });
  await owner.mutation(api.sync.providerSettings, {
    ...first,
    enabledProviders: ["codex", "claude"],
    revision: 2,
  });
  const restored = await read();
  expect(restored.view.computers[0]!.usage).toContainEqual({
    scope: "combined",
    windowDays: 1,
    observedTokens: 40,
  });
});

test("an older writer leaves stale counts that the query and the next sync must ignore", async () => {
  const { t, read, upload } = await pairedProfile([snapshot(TODAY, 100)]);
  await upload([snapshot(TODAY, 120, 2)]);
  const previous = await t.query((ctx) => ctx.db.query("deviceUsageSync").unique());
  if (!previous?.dailyTokens) throw new Error("Missing history after paired upload");

  // An older backend wrote the new bucket and timestamp but left the old counts.
  vi.advanceTimersByTime(1_000);
  await upload([snapshot(TODAY, 140, 3)]);
  await t.run((ctx) => ctx.db.patch(previous._id, { dailyTokens: previous.dailyTokens }));
  expect((await read()).view.computers[0]!.usage).toContainEqual({
    scope: "codex",
    windowDays: 1,
    observedTokens: 140,
  });
  await upload([snapshot("2026-08-07", 5)]);
  expect((await read()).view.computers[0]!.usage).toContainEqual({
    scope: "codex",
    windowDays: 7,
    observedTokens: 145,
  });
});

test("late uploads and corrections replace the right day and keep measured zero separate from missing usage", async () => {
  const { read, upload, linked, second } = await pairedProfile([
    snapshot("2026-07-10", 1_000),
    snapshot("2026-08-02", 100),
    snapshot(TODAY, 10),
  ]);
  await upload([snapshot(TODAY, 20, 2)]);
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [{ ...snapshot(TODAY, 0), observedAt: Date.now() + 1_000, provider: "claude" }],
  });
  const corrected = {
    ...snapshot("2026-08-02", 4, 2),
    correctionReason: "parser-correction" as const,
    correctionRevision: 2,
  };
  await upload([snapshot("2026-08-07", 40), corrected]);
  const retry = await upload([snapshot("2026-08-02", 100), snapshot("2026-08-07", 40)]);
  expect(retry.results).toMatchObject([{ outcome: "stale" }, { outcome: "idempotent" }]);

  const { view } = await read();
  expect(view.computers[0]!.usage).toEqual(
    expect.arrayContaining([
      { scope: "combined", windowDays: 1, observedTokens: 20 },
      { scope: "combined", windowDays: 7, observedTokens: 64 },
      { scope: "combined", windowDays: 30, observedTokens: 1_064 },
    ]),
  );
  expect(view.computers[1]!.usage).toEqual(
    expect.arrayContaining([
      { scope: "codex", windowDays: 30, observedTokens: null },
      { scope: "claude", windowDays: 1, observedTokens: 0 },
      { scope: "combined", windowDays: 7, observedTokens: 0 },
    ]),
  );

  // Only the second computer uploads after midnight. The first still has
  // yesterday's history, with one day leaving each rolling window.
  const tomorrow = "2026-08-09";
  vi.setSystemTime(new Date(`${tomorrow}T12:00:00Z`));
  await linked.mutation(api.sync.dailyUsage, {
    ...second,
    profileBackfillAnchor: null,
    snapshots: [snapshot(tomorrow, 50)],
  });
  const afterMidnight = await read(tomorrow);
  expect(afterMidnight.view.computers[0]!.usage).toEqual(
    expect.arrayContaining([
      { scope: "codex", windowDays: 1, observedTokens: null },
      { scope: "codex", windowDays: 7, observedTokens: 60 },
      { scope: "codex", windowDays: 30, observedTokens: 64 },
    ]),
  );
  await upload([snapshot(tomorrow, 3)]);
  const current = await read(tomorrow);
  expect(current.view.computers[0]!.usage).toEqual(
    expect.arrayContaining([
      { scope: "codex", windowDays: 1, observedTokens: 3 },
      { scope: "codex", windowDays: 7, observedTokens: 63 },
      { scope: "codex", windowDays: 30, observedTokens: 67 },
    ]),
  );
});
