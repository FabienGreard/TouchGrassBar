import type { GenericId } from "convex/values";

import type { Doc } from "../_generated/dataModel";
import type { MutationCtx } from "../_generated/server";
import { mergeContributions, type ContributionBatch } from "./contributions";
import { recordDeviceUpload } from "./deviceUsage";
import { rateLimiter } from "./rateLimits";
import { requireActiveDevice, type AuthUserReference } from "./profile";
import {
  calculateScore,
  estimateMergedPrice,
  recomputeProfileScores,
  recomputeScores,
} from "./scores";
import {
  assertUsageSnapshot,
  rankingDayAt,
  sameApiEquivalentCost,
  subtractRankingDays,
  type Provider,
  type UsageSnapshot,
} from "./values";

export type UsageAcknowledgement = {
  outcome: "committed" | "conflict" | "idempotent" | "stale";
  provider: Provider;
  rankingDay: string;
  revision: number;
};

export type ProviderSettingsAcknowledgement = {
  outcome: "committed" | "idempotent" | "stale";
  revision: number;
};

type SnapshotPlan = {
  acknowledgement: UsageAcknowledgement;
  correctionAudit: CorrectionLineage | null;
  existing: Doc<"usageBuckets"> | null;
  snapshot: UsageSnapshot;
};

type CorrectionLineage = {
  reason: NonNullable<UsageSnapshot["correctionReason"]>;
  revision: number;
};

// One initial generation plus the transfer policy limit of three per hour.
const MAX_ACTIVE_MAC_SEGMENTS_PER_PROVIDER_DAY = 73;
const MAX_TRANSFER_DAY_CARRYOVERS = 2;
const PROVIDERS = ["codex", "claude"] as const satisfies readonly Provider[];
const PROFILE_BACKFILL_DAYS = 30;

function dailyUsageFor(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  snapshot: Pick<UsageSnapshot, "provider" | "rankingDay">,
) {
  return ctx.db
    .query("userDailyUsage")
    .withIndex("by_tokenmaxxer_id_and_provider_and_ranking_day", (q) =>
      q
        .eq("tokenmaxxerId", tokenmaxxerId)
        .eq("provider", snapshot.provider)
        .eq("rankingDay", snapshot.rankingDay),
    )
    .unique();
}

function snapshotCost(bucket: Doc<"usageBuckets">) {
  return bucket.apiEquivalentCost ?? bucket.retainedApiEquivalentCost ?? null;
}

async function upsertDailyUsage(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  snapshot: Pick<UsageSnapshot, "provider" | "rankingDay">,
  costUnavailable: boolean,
  devices?: Doc<"devices">[],
  changes?: NonNullable<Awaited<ReturnType<typeof mergeContributions>>>,
) {
  const existing = await dailyUsageFor(ctx, tokenmaxxerId, snapshot);
  const localTokens = (existing?.localTokens ?? 0) + (changes?.localDelta ?? 0);
  const retiredTokens = (existing?.retiredTokens ?? 0) + (changes?.retiredDelta ?? 0);
  const accountTokens = (existing?.accountTokens ?? 0) + (changes?.accountDelta ?? 0);
  if (
    !Number.isSafeInteger(localTokens) ||
    !Number.isSafeInteger(accountTokens) ||
    !Number.isSafeInteger(retiredTokens) ||
    localTokens < 0
  ) {
    throw new Error("Daily usage exceeds the safe integer range");
  }
  // Recovery segments cover consecutive periods. A paired Mac can share the
  // same history. Only its largest snapshot can raise the daily total.
  const floor = Math.max(
    localTokens,
    accountTokens,
    existing?.recoveryBaseline?.observedTokens ?? 0,
  );
  const buckets = (linked: true | undefined, keyed: true | undefined) =>
    ctx.db
      .query("usageBuckets")
      .withIndex("by_tokenmaxxerId_provider_rankingDay_linked_keyed_observedTokens", (q) => {
        const range = q
          .eq("tokenmaxxerId", tokenmaxxerId)
          .eq("provider", snapshot.provider)
          .eq("rankingDay", snapshot.rankingDay)
          .eq("linked", linked)
          .eq("keyed", keyed);
        // A tie can still supply the price. Smaller copies only matter for estimates.
        return linked ? range.gte("observedTokens", floor) : range;
      });
  const [segments, largestCopy, keyedPrimary, keyedCopy] = await Promise.all([
    buckets(undefined, undefined).take(MAX_ACTIVE_MAC_SEGMENTS_PER_PROVIDER_DAY + 1),
    buckets(true, undefined).order("desc").first(),
    snapshot.provider === "claude" ? buckets(undefined, true).order("desc").first() : null,
    snapshot.provider === "claude" ? buckets(true, true).order("desc").first() : null,
  ]);
  if (segments.length > MAX_ACTIVE_MAC_SEGMENTS_PER_PROVIDER_DAY) {
    throw new Error("Daily Usage has too many Active Mac segments");
  }
  // Only ignore a completed snapshot when retired messages cover its
  // excess. A missing batch alone cannot lower the known total.
  const includesRetiredWork = (bucket: Doc<"usageBuckets">) => {
    const excess = bucket.observedTokens - localTokens;
    return bucket.keyed && excess > 0 && excess <= retiredTokens;
  };
  if (keyedPrimary && !includesRetiredWork(keyedPrimary)) segments.push(keyedPrimary);
  // A full recovery ends every previous session. Its first partial
  // snapshot adds to the total from all previous Macs, including pairs.
  const baseline = existing?.recoveryBaseline;
  const intervals = segments
    .filter((segment) => !baseline || segment.deviceId === baseline.deviceId)
    .map((segment) => ({
      provider: segment.provider,
      rankingDay: segment.rankingDay,
      observedTokens: segment.observedTokens,
      apiEquivalentCost: snapshotCost(segment),
    }));
  if (baseline) intervals.unshift({ ...snapshot, ...baseline });
  let dailyUsage = calculateScore(intervals, snapshot.provider, 1, snapshot.rankingDay);
  for (const copy of [largestCopy, keyedCopy]) {
    if (copy && !includesRetiredWork(copy) && copy.observedTokens > dailyUsage.tokenScore) {
      dailyUsage = { tokenScore: copy.observedTokens, apiEquivalentCost: snapshotCost(copy) };
    }
  }
  // An account report can include any of the local work. Keep the larger
  // proved total, including snapshots from older installations.
  const observedTokens = Math.max(dailyUsage.tokenScore, localTokens, accountTokens);
  const values = {
    ...(changes ? { accountTokens, localTokens } : {}),
    ...(retiredTokens > 0 ? { retiredTokens } : {}),
    apiEquivalentCost:
      costUnavailable || observedTokens !== dailyUsage.tokenScore
        ? null
        : dailyUsage.apiEquivalentCost,
    observedTokens,
    updatedAt: Date.now(),
  };

  const key = { tokenmaxxerId, provider: snapshot.provider, rankingDay: snapshot.rankingDay };
  // Save today's estimate with the total. For transfers and historical
  // changes, invalidate it and let the next score calculation fill it in.
  const mergedPrice =
    devices && snapshot.rankingDay === rankingDayAt(values.updatedAt)
      ? await estimateMergedPrice(ctx, { ...existing, ...key, ...values }, devices)
      : undefined;
  if (existing) {
    await ctx.db.patch(existing._id, { ...values, mergedPrice });
    return;
  }
  await ctx.db.insert("userDailyUsage", { ...key, ...values, ...(mergedPrice && { mergedPrice }) });
}

export async function freezeTransferDayUsage(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  previousDevices: Doc<"devices">[],
  newDeviceId: GenericId<"devices">,
  transferDay: string,
  reason: "forget" | "recover",
) {
  const affected = new Map<Provider, GenericId<"devices">>();
  for (const device of previousDevices) {
    const settings = await ctx.db
      .query("deviceProviderSettings")
      .withIndex("by_device_id", (query) => query.eq("deviceId", device._id))
      .unique();
    if (
      device.tokenmaxxerId !== tokenmaxxerId ||
      (settings && settings.tokenmaxxerId !== tokenmaxxerId)
    ) {
      throw new Error("Active Mac provider settings owner is invalid");
    }
    for (const provider of PROVIDERS) {
      const segment = await ctx.db
        .query("usageBuckets")
        .withIndex("by_device_id_and_provider_and_ranking_day", (query) =>
          query.eq("deviceId", device._id).eq("provider", provider).eq("rankingDay", transferDay),
        )
        .unique();
      if (segment && (segment.coverage !== "partial" || segment.retainedApiEquivalentCost)) {
        await ctx.db.patch(segment._id, {
          coverage: "partial",
          retainedApiEquivalentCost: undefined,
        });
      }
      if (segment || !settings || settings[`${provider}Enabled`])
        affected.set(provider, device._id);
    }
  }
  for (const [provider, previousDeviceId] of affected) {
    const existingBoundary = await ctx.db
      .query("usageTransferBoundaries")
      .withIndex("by_tokenmaxxer_id_and_provider_and_ranking_day", (query) =>
        query
          .eq("tokenmaxxerId", tokenmaxxerId)
          .eq("provider", provider)
          .eq("rankingDay", transferDay),
      )
      .unique();
    if (!existingBoundary) {
      await ctx.db.insert("usageTransferBoundaries", {
        createdAt: Date.now(),
        newDeviceId,
        previousDeviceId,
        provider,
        rankingDay: transferDay,
        tokenmaxxerId,
      });
    }
    await upsertDailyUsage(ctx, tokenmaxxerId, { provider, rankingDay: transferDay }, false);
  }
  if (reason === "recover") {
    for (const provider of PROVIDERS) {
      const row = await dailyUsageFor(ctx, tokenmaxxerId, { provider, rankingDay: transferDay });
      if (row)
        await ctx.db.patch(row._id, {
          mergedPrice: undefined,
          recoveryBaseline: {
            deviceId: newDeviceId,
            observedTokens: row.observedTokens,
            apiEquivalentCost: row.apiEquivalentCost,
          },
        });
    }
  }
  await recomputeScores(ctx, tokenmaxxerId, transferDay);
}

function assertBatchSize(
  snapshots: UsageSnapshot[],
  profileBackfillAnchor: string | null,
  contributions?: ContributionBatch,
) {
  if (profileBackfillAnchor !== null && snapshots.length > 60) {
    throw new Error("a Profile backfill must contain at most 60 Daily Usage Snapshots");
  }
  if (
    snapshots.length > 62 ||
    (snapshots.length === 0 && profileBackfillAnchor === null && !contributions)
  ) {
    throw new Error("sync must contain between 1 and 62 Daily Usage Snapshots");
  }
}

function assertProfileBackfillMarker(device: Doc<"devices">, profileBackfillAnchor: string | null) {
  if (profileBackfillAnchor === null) return;
  if (device.generation !== 1) {
    throw new Error("only the first Active Mac can complete a Profile backfill");
  }
  if (profileBackfillAnchor !== rankingDayAt(device.createdAt)) {
    throw new Error("Profile backfill anchor must match the Active Mac creation UTC day");
  }
}

function normalizedEnabledProviders(enabledProviders: Provider[]) {
  if (enabledProviders.length > 2) {
    throw new Error("provider settings contain too many providers");
  }
  const enabled = new Set(enabledProviders);
  if (enabled.size !== enabledProviders.length) {
    throw new Error("provider settings contain a duplicate provider");
  }
  return {
    claudeEnabled: enabled.has("claude"),
    codexEnabled: enabled.has("codex"),
  };
}

function assertProviderSettingsRevision(revision: number) {
  if (!Number.isSafeInteger(revision) || revision < 1) {
    throw new Error("provider settings revision is invalid");
  }
}

function assertTransferDayCarryover(
  snapshot: UsageSnapshot,
  device: Doc<"devices">,
  today: string,
  now: number,
) {
  if (
    !Number.isSafeInteger(device.createdAt) ||
    device.createdAt < 0 ||
    device.generation <= 1 ||
    snapshot.rankingDay !== rankingDayAt(device.createdAt) ||
    snapshot.rankingDay >= today ||
    snapshot.coverage !== "partial" ||
    snapshot.observedAt < device.createdAt
  ) {
    throw new Error("a historical snapshot must be an Active Mac transfer carryover");
  }
  assertUsageSnapshot(snapshot, snapshot.rankingDay, now);
  if (
    snapshot.observedTokens === 0 &&
    (snapshot.apiEquivalentCost !== null ||
      snapshot.correctionReason !== null ||
      snapshot.correctionRevision !== null ||
      snapshot.revision !== 1)
  ) {
    throw new Error(
      "a zero-token transfer carryover must use revision one and have no cost or correction",
    );
  }
}

function validateBatch(
  snapshots: UsageSnapshot[],
  device: Doc<"devices">,
  today: string,
  now: number,
  profileBackfillAnchor: string | null,
) {
  const keys = new Set<string>();
  let transferDayCarryovers = 0;
  let profileBackfillSnapshots = 0;
  const firstProfileBackfillDay =
    profileBackfillAnchor === null
      ? null
      : subtractRankingDays(profileBackfillAnchor, PROFILE_BACKFILL_DAYS - 1);
  for (const snapshot of snapshots) {
    if (
      profileBackfillAnchor !== null &&
      firstProfileBackfillDay !== null &&
      (snapshot.rankingDay < firstProfileBackfillDay || snapshot.rankingDay > profileBackfillAnchor)
    ) {
      throw new Error("a marked Profile backfill snapshot is outside the Profile window");
    }
    if (snapshot.rankingDay === today) {
      assertUsageSnapshot(snapshot, today, now);
      if (
        device.generation > 1 &&
        snapshot.rankingDay === rankingDayAt(device.createdAt) &&
        snapshot.observedAt < device.createdAt
      ) {
        throw new Error("transfer-day evidence must be observed after Active Mac activation");
      }
    } else if (device.generation === 1) {
      // An unsent snapshot can outlive the local history window.
      if (snapshot.rankingDay >= today) {
        throw new Error("historical snapshot is outside the retained UTC window");
      }
      assertUsageSnapshot(snapshot, snapshot.rankingDay, now, true);
      profileBackfillSnapshots += 1;
      if (profileBackfillSnapshots > 60) {
        throw new Error("sync contains too many Profile backfill snapshots");
      }
    } else if (
      snapshot.rankingDay > rankingDayAt(device.createdAt) &&
      snapshot.rankingDay < today
    ) {
      assertUsageSnapshot(snapshot, snapshot.rankingDay, now);
    } else {
      assertTransferDayCarryover(snapshot, device, today, now);
      transferDayCarryovers += 1;
      if (transferDayCarryovers > MAX_TRANSFER_DAY_CARRYOVERS) {
        throw new Error("sync contains too many Active Mac transfer carryovers");
      }
    }
    const key = `${snapshot.provider}:${snapshot.rankingDay}`;
    if (keys.has(key)) {
      throw new Error("sync must contain at most one snapshot per provider and Ranking Day");
    }
    keys.add(key);
  }
}

function assertHistoricalAdmission(
  plans: SnapshotPlan[],
  device: Doc<"devices">,
  today: string,
  profileBackfillAnchor: string | null,
) {
  if (device.generation !== 1) return;
  const backfillIsComplete = typeof device.usageBackfillCompletedAt === "number";
  const anchorDay = rankingDayAt(device.createdAt);
  const firstBackfillDay = subtractRankingDays(anchorDay, PROFILE_BACKFILL_DAYS - 1);
  for (const plan of plans) {
    if (plan.snapshot.rankingDay === today) continue;
    if (!backfillIsComplete && !plan.existing && profileBackfillAnchor === null) {
      throw new Error("new Profile history requires an explicit backfill completion marker");
    }
    if (backfillIsComplete && !plan.existing) {
      if (plan.snapshot.rankingDay <= anchorDay) {
        if (plan.snapshot.rankingDay < firstBackfillDay) {
          throw new Error("new historical usage is outside the Profile window");
        }
        // A completed scan or parser repair can discover a previously missing day.
        // Only the first Active Mac can add it, within its original Profile window.
        continue;
      }
      const rankingDayStart = Date.parse(`${plan.snapshot.rankingDay}T00:00:00.000Z`);
      const rankingDayEnd = rankingDayStart + 24 * 60 * 60 * 1_000;
      if (plan.snapshot.observedAt < rankingDayStart || plan.snapshot.observedAt >= rankingDayEnd) {
        throw new Error("a delayed post-anchor snapshot must use in-day observation evidence");
      }
      continue;
    }
    if (!plan.existing) {
      if (plan.snapshot.rankingDay < firstBackfillDay || plan.snapshot.rankingDay > anchorDay) {
        throw new Error("new historical usage is outside the Profile window");
      }
    }
  }
}

function sameUsageEvidence(existing: Doc<"usageBuckets">, snapshot: UsageSnapshot) {
  return (
    existing.provider === snapshot.provider &&
    existing.rankingDay === snapshot.rankingDay &&
    existing.observedTokens === snapshot.observedTokens &&
    sameApiEquivalentCost(existing.apiEquivalentCost, snapshot.apiEquivalentCost) &&
    existing.coverage === snapshot.coverage &&
    existing.evidenceBasis === snapshot.evidenceBasis &&
    existing.correctionReason === snapshot.correctionReason &&
    existing.correctionRevision === snapshot.correctionRevision
  );
}

function snapshotCorrectionLineage(snapshot: UsageSnapshot): CorrectionLineage | null {
  if (snapshot.correctionReason === null || snapshot.correctionRevision === null) {
    return null;
  }
  return {
    reason: snapshot.correctionReason,
    revision: snapshot.correctionRevision,
  };
}

function storedCorrectionLineage(existing: Doc<"usageBuckets"> | null): CorrectionLineage | null {
  if (!existing) return null;
  if (
    existing.lastCorrectionReason === undefined &&
    existing.lastCorrectionRevision === undefined
  ) {
    return null;
  }
  if (
    existing.lastCorrectionReason === undefined ||
    existing.lastCorrectionRevision === undefined
  ) {
    throw new Error("stored correction lineage is incomplete");
  }
  return {
    reason: existing.lastCorrectionReason,
    revision: existing.lastCorrectionRevision,
  };
}

function assertCompatibleFinalEvidence(lineage: CorrectionLineage, snapshot: UsageSnapshot) {
  if (lineage.reason === "provider-replacement" && snapshot.evidenceBasis !== "provider-reported") {
    throw new Error("provider replacement requires provider-reported final evidence");
  }
  if (lineage.reason === "parser-correction" && snapshot.evidenceBasis !== "locally-derived") {
    throw new Error("parser correction requires locally-derived final evidence");
  }
}

function assertNewCorrectionProvenance(
  existing: Doc<"usageBuckets"> | null,
  lineage: CorrectionLineage,
  snapshot: UsageSnapshot,
) {
  assertCompatibleFinalEvidence(lineage, snapshot);
  if (lineage.reason === "provider-replacement") {
    if (existing && existing.evidenceBasis !== "locally-derived") {
      throw new Error(
        "provider replacement requires locally-derived to provider-reported evidence",
      );
    }
    return;
  }
  if (
    existing &&
    existing.evidenceBasis !== "locally-derived" &&
    !(
      snapshot.provider === "codex" &&
      snapshot.observedTokens > existing.observedTokens &&
      snapshot.observedAt >= existing.observedAt
    )
  ) {
    throw new Error(
      "parser correction requires local evidence or a larger Codex local replacement",
    );
  }
}

function planCorrectionLineage(
  existing: Doc<"usageBuckets"> | null,
  snapshot: UsageSnapshot,
): CorrectionLineage | null {
  const incoming = snapshotCorrectionLineage(snapshot);
  const stored = storedCorrectionLineage(existing);
  if (!incoming) {
    if (existing && snapshot.observedTokens < existing.observedTokens) {
      throw new Error("a lower observed token total requires correction provenance");
    }
    return null;
  }
  if (stored && stored.reason === incoming.reason && stored.revision === incoming.revision) {
    assertCompatibleFinalEvidence(incoming, snapshot);
    if (existing && snapshot.observedTokens < existing.observedTokens) {
      throw new Error("a known correction lineage cannot explain another decrease");
    }
    return null;
  }
  if (existing && incoming.revision <= existing.revision) {
    throw new Error("correction lineage is retroactive");
  }
  assertNewCorrectionProvenance(existing, incoming, snapshot);
  return incoming;
}

async function planSnapshots(
  ctx: MutationCtx,
  deviceId: GenericId<"devices">,
  snapshots: UsageSnapshot[],
) {
  const plans: SnapshotPlan[] = [];
  // validateBatch guarantees distinct keys. Read the bounded batch together
  // and preserve the original order for the acknowledgements.
  const buckets = await Promise.all(
    snapshots.map((snapshot) =>
      ctx.db
        .query("usageBuckets")
        .withIndex("by_device_id_and_provider_and_ranking_day", (q) =>
          q
            .eq("deviceId", deviceId)
            .eq("provider", snapshot.provider)
            .eq("rankingDay", snapshot.rankingDay),
        )
        .unique(),
    ),
  );
  for (const [index, snapshot] of snapshots.entries()) {
    const existing = buckets[index] ?? null;
    if (existing && snapshot.revision < existing.revision) {
      plans.push({
        acknowledgement: {
          outcome: "stale",
          provider: snapshot.provider,
          rankingDay: snapshot.rankingDay,
          revision: existing.revision,
        },
        correctionAudit: null,
        existing,
        snapshot,
      });
      continue;
    }
    if (existing && snapshot.revision === existing.revision) {
      const outcome =
        existing.observedAt === snapshot.observedAt && sameUsageEvidence(existing, snapshot)
          ? "idempotent"
          : snapshot.observedAt < existing.observedAt ||
              snapshot.observedTokens < existing.observedTokens
            ? "conflict"
            : "stale";
      plans.push({
        acknowledgement: {
          outcome,
          provider: snapshot.provider,
          rankingDay: snapshot.rankingDay,
          revision: existing.revision,
        },
        correctionAudit: null,
        existing,
        snapshot,
      });
      continue;
    }
    if (existing && snapshot.observedAt < existing.observedAt) {
      plans.push({
        acknowledgement: {
          outcome: "conflict",
          provider: snapshot.provider,
          rankingDay: snapshot.rankingDay,
          revision: snapshot.revision,
        },
        correctionAudit: null,
        existing,
        snapshot,
      });
      continue;
    }
    if (
      existing?.evidenceBasis === "provider-reported" &&
      snapshot.evidenceBasis === "locally-derived" &&
      !(
        snapshot.provider === "codex" &&
        snapshot.observedAt >= existing.observedAt &&
        snapshot.observedTokens > existing.observedTokens
      )
    ) {
      plans.push({
        acknowledgement: {
          outcome: "stale",
          provider: snapshot.provider,
          rankingDay: snapshot.rankingDay,
          revision: snapshot.revision,
        },
        correctionAudit: null,
        existing,
        snapshot,
      });
      continue;
    }
    const correctionAudit = planCorrectionLineage(existing, snapshot);
    plans.push({
      acknowledgement: {
        outcome: "committed",
        provider: snapshot.provider,
        rankingDay: snapshot.rankingDay,
        revision: snapshot.revision,
      },
      correctionAudit,
      existing,
      snapshot,
    });
  }
  return plans;
}

async function writeUsageBucket(
  ctx: MutationCtx,
  tokenmaxxerId: GenericId<"tokenmaxxers">,
  device: Doc<"devices">,
  plan: SnapshotPlan,
  costUnavailable: boolean,
) {
  const deviceId = device._id;
  const { correctionAudit, existing, snapshot } = plan;
  const lineage = snapshotCorrectionLineage(snapshot);
  const values = {
    apiEquivalentCost: snapshot.apiEquivalentCost,
    correctionReason: snapshot.correctionReason,
    correctionRevision: snapshot.correctionRevision,
    ...(lineage
      ? {
          lastCorrectionReason: lineage.reason,
          lastCorrectionRevision: lineage.revision,
        }
      : {}),
    coverage: snapshot.coverage,
    evidenceBasis: snapshot.evidenceBasis,
    observedAt: snapshot.observedAt,
    observedTokens: snapshot.observedTokens,
    revision: snapshot.revision,
    syncedAt: Date.now(),
  };
  let bucketId: GenericId<"usageBuckets">;
  if (existing) {
    // Keep an estimate for this exact device snapshot while contributions
    // catch up. The original payload must still match on a revision retry.
    const keepEstimate =
      !costUnavailable &&
      !correctionAudit &&
      snapshot.apiEquivalentCost === null &&
      existing.observedTokens === snapshot.observedTokens &&
      existing.evidenceBasis === snapshot.evidenceBasis &&
      existing.coverage === snapshot.coverage &&
      existing.correctionReason === snapshot.correctionReason &&
      existing.correctionRevision === snapshot.correctionRevision;
    await ctx.db.patch(existing._id, {
      ...values,
      retainedApiEquivalentCost: keepEstimate ? (snapshotCost(existing) ?? undefined) : undefined,
      keyed: existing.observedTokens === snapshot.observedTokens ? existing.keyed : undefined,
    });
    bucketId = existing._id;
  } else {
    bucketId = await ctx.db.insert("usageBuckets", {
      ...values,
      ...(device.linked ? { linked: true } : {}),
      deviceId,
      provider: snapshot.provider,
      rankingDay: snapshot.rankingDay,
      tokenmaxxerId,
    });
  }
  if (correctionAudit) {
    await ctx.db.insert("usageCorrectionAudits", {
      bucketId,
      createdAt: Date.now(),
      deviceId,
      provider: snapshot.provider,
      rankingDay: snapshot.rankingDay,
      reason: correctionAudit.reason,
      revision: correctionAudit.revision,
      tokenmaxxerId,
    });
  }
}

export async function applyUsageSnapshots(
  ctx: MutationCtx,
  authUser: AuthUserReference,
  installationCredential: string,
  activeMacGeneration: number,
  snapshots: UsageSnapshot[],
  profileBackfillAnchor: string | null,
  contributions?: ContributionBatch,
) {
  const now = Date.now();
  const today = rankingDayAt(now);
  assertBatchSize(snapshots, profileBackfillAnchor, contributions);
  const { device, devices, tokenmaxxer } = await requireActiveDevice(
    ctx,
    authUser,
    installationCredential,
    activeMacGeneration,
  );
  assertProfileBackfillMarker(device, profileBackfillAnchor);
  await rateLimiter.limit(ctx, "syncDailyUsage", {
    count: Math.max(snapshots.length, 1),
    key: `${tokenmaxxer._id}:${device._id}:${activeMacGeneration}`,
    throws: true,
  });
  validateBatch(snapshots, device, today, now, profileBackfillAnchor);
  const acceptedSnapshots = snapshots.map((snapshot) =>
    device.generation > 1 && snapshot.rankingDay === rankingDayAt(device.createdAt)
      ? { ...snapshot, coverage: "partial" as const }
      : snapshot,
  );
  const plans = await planSnapshots(ctx, device._id, acceptedSnapshots);
  assertHistoricalAdmission(plans, device, today, profileBackfillAnchor);
  const committed = plans.filter(({ acknowledgement }) => acknowledgement.outcome === "committed");
  let deferredDailyTotal = false;
  let dailyUsageChanged = false;
  for (const plan of committed) {
    const { snapshot } = plan;
    const costUnavailable =
      device.generation > 1 &&
      snapshot.rankingDay === rankingDayAt(device.createdAt) &&
      snapshot.rankingDay !== today;
    await writeUsageBucket(ctx, tokenmaxxer._id, device, plan, costUnavailable);
    // A newer revision or observation still advances this Mac's upload.
    // It does not change today's shared scores unless the keys below change.
    if (
      snapshot.rankingDay === today &&
      plan.existing &&
      !plan.correctionAudit &&
      sameUsageEvidence(plan.existing, snapshot)
    ) {
      continue;
    }
    dailyUsageChanged = true;
    // Merge the keys against the new bucket before writing today's total once.
    // Keep historical transfer prices on their existing path.
    if (
      snapshot.rankingDay === today &&
      contributions?.rankingDay === today &&
      contributions.provider === snapshot.provider
    ) {
      deferredDailyTotal = true;
    } else {
      await upsertDailyUsage(ctx, tokenmaxxer._id, snapshot, costUnavailable, devices);
    }
  }
  const changes = contributions && (await mergeContributions(ctx, device, contributions, today));
  if (contributions && (changes || deferredDailyTotal)) {
    await upsertDailyUsage(
      ctx,
      tokenmaxxer._id,
      contributions,
      false,
      devices,
      changes ?? undefined,
    );
  }
  if (committed.length > 0 || changes) {
    const { initializedHistory } = await recordDeviceUpload(
      ctx,
      device._id,
      !!tokenmaxxer.linkedDeviceIds?.length,
      committed.map(({ snapshot }) => snapshot),
      now,
    );
    if (dailyUsageChanged || changes || initializedHistory) {
      await recomputeProfileScores(ctx, tokenmaxxer, devices, today);
    }
  }
  if (
    device.generation === 1 &&
    typeof device.usageBackfillCompletedAt !== "number" &&
    profileBackfillAnchor !== null
  ) {
    await ctx.db.patch(device._id, { usageBackfillCompletedAt: Date.now() });
  }
  return plans.map(({ acknowledgement }) => acknowledgement);
}

export async function applyProviderSettings(
  ctx: MutationCtx,
  authUser: AuthUserReference,
  installationCredential: string,
  activeMacGeneration: number,
  revision: number,
  enabledProviders: Provider[],
): Promise<ProviderSettingsAcknowledgement> {
  assertProviderSettingsRevision(revision);
  const settings = normalizedEnabledProviders(enabledProviders);
  const { device, devices, tokenmaxxer } = await requireActiveDevice(
    ctx,
    authUser,
    installationCredential,
    activeMacGeneration,
  );
  await rateLimiter.limit(ctx, "syncDailyUsage", {
    count: 1,
    key: `${tokenmaxxer._id}:${device._id}:${activeMacGeneration}`,
    throws: true,
  });
  const existing = await ctx.db
    .query("deviceProviderSettings")
    .withIndex("by_device_id", (q) => q.eq("deviceId", device._id))
    .unique();
  if (
    existing &&
    existing.activeMacGeneration === activeMacGeneration &&
    revision < existing.revision
  ) {
    return { outcome: "stale", revision: existing.revision };
  }
  if (
    existing &&
    existing.activeMacGeneration === activeMacGeneration &&
    revision === existing.revision
  ) {
    if (
      existing.claudeEnabled !== settings.claudeEnabled ||
      existing.codexEnabled !== settings.codexEnabled
    ) {
      return { outcome: "stale", revision: existing.revision };
    }
    return { outcome: "idempotent", revision };
  }

  const now = Date.now();
  const values = {
    activeMacGeneration,
    ...settings,
    revision,
    tokenmaxxerId: tokenmaxxer._id,
    updatedAt: now,
  };
  if (existing) {
    if (existing.tokenmaxxerId !== tokenmaxxer._id) {
      throw new Error("provider settings owner is invalid");
    }
    await ctx.db.patch(existing._id, values);
  } else {
    await ctx.db.insert("deviceProviderSettings", {
      ...values,
      deviceId: device._id,
    });
  }
  await recomputeProfileScores(ctx, tokenmaxxer, devices, rankingDayAt(now));
  return { outcome: "committed", revision };
}
