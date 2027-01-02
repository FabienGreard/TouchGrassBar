import { defineSchema, defineTable } from "convex/server";
import { v } from "convex/values";

import { diagnosticReportValidator } from "./model/diagnosticValues";

import {
  apiEquivalentCostValidator as apiEquivalentCost,
  apiEquivalentCostValueValidator,
  computerPlatformValidator as computerPlatform,
  correctionReasonValidator as correctionReason,
  coverageValidator as coverage,
  evidenceBasisValidator as evidenceBasis,
  providerValidator as provider,
  scoreScopeValidator as scoreScope,
  scoreWindowValidator as scoreWindow,
} from "./model/values";

export default defineSchema({
  recoveryKeys: defineTable({
    authSubject: v.string(),
    digest: v.string(),
    revokedGeneration: v.optional(v.number()),
  })
    .index("by_authSubject", ["authSubject"])
    .index("by_digest", ["digest"]),

  signupProofs: defineTable({
    expiresAt: v.number(),
    nonceDigest: v.string(),
    touchGrassId: v.string(),
  }).index("by_nonce_digest", ["nonceDigest"]),

  recoveryKeyAttemptReservations: defineTable({
    expiresAt: v.number(),
    ipKey: v.string(),
    touchGrassIdKey: v.string(),
  })
    .index("by_ip_key_and_expires_at", ["ipKey", "expiresAt"])
    .index("by_touch_grass_id_key_and_expires_at", ["touchGrassIdKey", "expiresAt"]),

  tokenmaxxers: defineTable({
    macPairing: v.optional(
      v.object({
        digest: v.string(),
        expiresAt: v.number(),
        issuer: v.id("devices"),
      }),
    ),
    linkedDeviceIds: v.optional(v.array(v.id("devices"))),
    lastIssuedGeneration: v.optional(v.number()),
    activeDeviceId: v.optional(v.id("devices")),
    activeAuthSessionId: v.union(v.string(), v.null()),
    authSessionGeneration: v.number(),
    authSubject: v.string(),
    displayName: v.string(),
    publicId: v.string(),
    createdAt: v.number(),
    // Historical contact only. Current uploads are recorded per computer in deviceUsageSync.
    lastSyncedAt: v.optional(v.number()),
    recoveryAttemptId: v.optional(v.id("profileRecoveryAttempts")),
  })
    .index("by_auth_subject", ["authSubject"])
    .index("by_public_id", ["publicId"]),

  devices: defineTable({
    platform: v.optional(computerPlatform),
    linkedSessionId: v.optional(v.string()),
    linked: v.optional(v.boolean()),
    tokenmaxxerId: v.id("tokenmaxxers"),
    installationCredentialDigest: v.string(),
    generation: v.number(),
    createdAt: v.number(),
    lastSeenAt: v.number(),
    revokedAt: v.optional(v.number()),
    usageBackfillCompletedAt: v.optional(v.union(v.number(), v.null())),
  }).index("by_tokenmaxxer_id", ["tokenmaxxerId"]),

  deviceUsageSync: defineTable({
    deviceId: v.id("devices"),
    lastSyncedAt: v.number(),
    // Paired devices only. Offset zero is the UTC day of the last upload.
    dailyTokens: v.optional(
      v.object({
        syncedAt: v.number(),
        codex: v.array(v.union(v.number(), v.null())),
        claude: v.array(v.union(v.number(), v.null())),
      }),
    ),
  }).index("by_deviceId", ["deviceId"]),

  diagnosticReporters: defineTable({
    tokenmaxxerId: v.id("tokenmaxxers"),
    deviceId: v.id("devices"),
    generation: v.number(),
    credentialDigest: v.string(),
    createdAt: v.number(),
    revokedAt: v.union(v.number(), v.null()),
  })
    .index("by_deviceId", ["deviceId"])
    .index("by_tokenmaxxerId", ["tokenmaxxerId"]),

  diagnosticReports: defineTable({
    reporterId: v.id("diagnosticReporters"),
    tokenmaxxerId: v.id("tokenmaxxers"),
    deviceId: v.id("devices"),
    generation: v.number(),
    reportId: v.string(),
    payloadDigest: v.string(),
    groupKey: v.string(),
    provider: v.union(provider, v.null()),
    receivedAt: v.number(),
    expiresAt: v.number(),
    report: diagnosticReportValidator,
  })
    .index("by_reporterId_and_reportId", ["reporterId", "reportId"])
    .index("by_tokenmaxxerId_and_receivedAt", ["tokenmaxxerId", "receivedAt"])
    .index("by_deviceId_and_receivedAt", ["deviceId", "receivedAt"])
    .index("by_provider_and_receivedAt", ["provider", "receivedAt"])
    .index("by_groupKey_and_receivedAt", ["groupKey", "receivedAt"])
    .index("by_expiresAt", ["expiresAt"]),

  profileRecoveryAttempts: defineTable({
    activatedAt: v.optional(v.number()),
    attemptDigest: v.string(),
    authFinalizationClaim: v.optional(v.string()),
    authFinalizationLeaseExpiresAt: v.optional(v.number()),
    authFinalizedAt: v.optional(v.number()),
    committedAt: v.optional(v.number()),
    expectedDeviceId: v.id("devices"),
    expectedGeneration: v.number(),
    expiresAt: v.number(),
    installationCredentialDigest: v.optional(v.string()),
    newDeviceId: v.optional(v.id("devices")),
    replacementRecoveryKeyDigest: v.optional(v.string()),
    status: v.union(v.literal("prepared"), v.literal("committing"), v.literal("committed")),
    tokenmaxxerId: v.id("tokenmaxxers"),
  })
    .index("by_attempt_digest", ["attemptDigest"])
    .index("by_tokenmaxxer_id", ["tokenmaxxerId"]),

  usageBuckets: defineTable({
    keyed: v.optional(v.literal(true)),
    linked: v.optional(v.literal(true)),
    deviceId: v.id("devices"),
    tokenmaxxerId: v.id("tokenmaxxers"),
    provider,
    rankingDay: v.string(),
    revision: v.number(),
    observedTokens: v.number(),
    apiEquivalentCost,
    retainedApiEquivalentCost: v.optional(apiEquivalentCostValueValidator),
    coverage,
    evidenceBasis,
    correctionReason: v.union(correctionReason, v.null()),
    correctionRevision: v.union(v.number(), v.null()),
    lastCorrectionReason: v.optional(correctionReason),
    lastCorrectionRevision: v.optional(v.number()),
    observedAt: v.number(),
    syncedAt: v.number(),
  })
    .index("by_deviceId_syncedAt", ["deviceId", "syncedAt"])
    .index("by_device_id_and_provider_and_ranking_day", ["deviceId", "provider", "rankingDay"])
    .index("by_tokenmaxxerId_provider_rankingDay_linked_keyed_observedTokens", [
      "tokenmaxxerId",
      "provider",
      "rankingDay",
      "linked",
      "keyed",
      "observedTokens",
    ]),

  usageTransferBoundaries: defineTable({
    createdAt: v.number(),
    newDeviceId: v.id("devices"),
    previousDeviceId: v.id("devices"),
    provider,
    rankingDay: v.string(),
    tokenmaxxerId: v.id("tokenmaxxers"),
  }).index("by_tokenmaxxer_id_and_provider_and_ranking_day", [
    "tokenmaxxerId",
    "provider",
    "rankingDay",
  ]),

  usageCorrectionAudits: defineTable({
    bucketId: v.id("usageBuckets"),
    deviceId: v.id("devices"),
    tokenmaxxerId: v.id("tokenmaxxers"),
    provider,
    rankingDay: v.string(),
    revision: v.number(),
    reason: correctionReason,
    createdAt: v.number(),
  }).index("by_bucket_id_and_revision", ["bucketId", "revision"]),

  deviceProviderSettings: defineTable({
    activeMacGeneration: v.number(),
    claudeEnabled: v.boolean(),
    codexEnabled: v.boolean(),
    deviceId: v.id("devices"),
    revision: v.number(),
    tokenmaxxerId: v.id("tokenmaxxers"),
    updatedAt: v.number(),
  }).index("by_device_id", ["deviceId"]),

  usageContributions: defineTable({
    retiredTokens: v.optional(v.number()),
    tokenmaxxerId: v.id("tokenmaxxers"),
    provider,
    rankingDay: v.string(),
    account: v.boolean(),
    key: v.string(),
    tokens: v.number(),
  }).index("by_tokenmaxxerId_provider_rankingDay_key", [
    "tokenmaxxerId",
    "provider",
    "rankingDay",
    "key",
  ]),

  userDailyUsage: defineTable({
    mergedPrice: v.optional(
      v.object({
        cost: apiEquivalentCost,
        deviceIds: v.array(v.id("devices")),
        updatedAt: v.number(),
      }),
    ),
    recoveryBaseline: v.optional(
      v.object({
        deviceId: v.id("devices"),
        observedTokens: v.number(),
        apiEquivalentCost,
      }),
    ),
    retiredTokens: v.optional(v.number()),
    accountTokens: v.optional(v.number()),
    localTokens: v.optional(v.number()),
    tokenmaxxerId: v.id("tokenmaxxers"),
    provider,
    rankingDay: v.string(),
    observedTokens: v.number(),
    apiEquivalentCost,
    updatedAt: v.number(),
  })
    .index("by_tokenmaxxer_id", ["tokenmaxxerId"])
    .index("by_tokenmaxxer_id_and_provider_and_ranking_day", [
      "tokenmaxxerId",
      "provider",
      "rankingDay",
    ]),

  scoreRecomputeDrains: defineTable({
    completedAt: v.union(v.number(), v.null()),
    cursor: v.union(v.string(), v.null()),
    generation: v.number(),
    lastAlertedAt: v.union(v.number(), v.null()),
    pagesCompleted: v.number(),
    profilesCompleted: v.number(),
    startedAt: v.number(),
    status: v.union(v.literal("running"), v.literal("complete")),
    updatedAt: v.number(),
  }),

  publicUsages: defineTable({
    tokenmaxxerId: v.id("tokenmaxxers"),
    boardKey: v.string(),
    scope: scoreScope,
    windowDays: scoreWindow,
    tokenScore: v.number(),
    apiEquivalentCost,
    displayName: v.string(),
    touchGrassId: v.string(),
    computedAt: v.number(),
  })
    .index("by_tokenmaxxer_id", ["tokenmaxxerId"])
    .index("by_boardKey_tokenScore_touchGrassId", ["boardKey", "tokenScore", "touchGrassId"])
    .index("by_tokenmaxxer_id_and_scope_and_window_days", ["tokenmaxxerId", "scope", "windowDays"]),

  addedTokenmaxxers: defineTable({
    ownerId: v.id("tokenmaxxers"),
    addedId: v.id("tokenmaxxers"),
    createdAt: v.number(),
  })
    .index("by_owner_id", ["ownerId"])
    .index("by_owner_id_and_added_id", ["ownerId", "addedId"]),
});
