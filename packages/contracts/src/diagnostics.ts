import * as z from "zod";

// The diagnostics service accepts Codex and Claude reports only. The native
// app keeps Kiro failures local, so a Kiro report is invalid here too.
const diagnosticProviderSchema = z.enum(["codex", "claude"]);

export const DIAGNOSTIC_MAX_BYTES = 32 * 1024;
export const DIAGNOSTIC_LOCAL_MAX_AGE_MS = 7 * 24 * 60 * 60 * 1000;
export const DIAGNOSTIC_SERVER_RETENTION_MS = 14 * 24 * 60 * 60 * 1000;
export const DIAGNOSTIC_MAX_FUTURE_SKEW_MS = 5 * 60 * 1000;

// These are source-code labels, never names discovered in a user's database.
export const DIAGNOSTIC_DATABASE_MODULES = [
  "database-coordinator",
  "desktop-lifecycle",
  "sanitized-desktop-state",
  "codex-usage-index",
  "claude-usage-index",
  "update-state",
  "unregistered-module",
] as const;

export const DIAGNOSTIC_DATABASE_STAGES = [
  ...DIAGNOSTIC_DATABASE_MODULES,
  "database-format",
  "unregistered-object",
  "open-lifecycle",
  "open-native-core",
  "open-database",
  "open-ready",
  "open-source",
  "open-backup",
  "open-backup-source",
  "inspect-source",
  "inspect-format",
  "inspect-version-vector",
  "inspect-desktop-lifecycle",
  "inspect-sanitized-state",
  "inspect-codex-usage",
  "inspect-claude-usage",
  "inspect-update-state",
  "inspect-table-columns",
  "inspect-objects",
  "inspect-object-definitions",
  "after-backup",
  "provider-usage-indexes",
  "open-final",
  "configure-final",
  "begin-final",
  "write-version-vector",
  "write-database-format",
  "before-final-commit",
  "commit-final",
  "after-final-commit",
  "replace-partial-backup",
  "copy-backup",
  "before-backup-complete",
  "sync-backup",
  "publish-backup",
  "sync-backup-directory",
  "replace-partial-marker",
  "write-migration-marker",
  "publish-migration-marker",
  "validate-backup",
  "finish-migration",
  "validate-backup-source",
  "prune-module-backups",
  "sync-marker-directory",
  "sync-migration-directory",
  "integrity",
  "foreign-keys",
  "version-vector",
  "object-registry",
  "table-registry",
  "index-registry",
  "view-registry",
  "sanitized-state",
  "profile-projection",
  "table-columns",
  "table-definitions",
  "foreign-key-definitions",
  "index-definitions",
  "view-definitions",
  "lifecycle-state",
  "provider-settings",
  "usage-sync-values",
  "codex-usage-values",
  "claude-usage-values",
] as const;

export const DIAGNOSTIC_PARSER_REASONS = [
  "read_failed",
  "scan_incomplete",
  "invalid_json",
  "invalid_usage_shape",
  "invalid_record_header",
  "invalid_assistant_envelope",
  "invalid_frame_identity",
  "invalid_timestamp",
  "invalid_message_metadata",
  "invalid_message_content",
  "invalid_input_counter",
  "invalid_output_counter",
  "invalid_cache_read_counter",
  "invalid_cache_write_counter",
  "invalid_usage_metadata",

  "invalid_counter",
  "unsupported_record",
  "invariant_failed",
  "record_too_large",
  "missing_cache_counters",
  "cache_split_mismatch",
  "iteration_shape_mismatch",
  "thinking_counter_invalid",
  "unknown_usage_fields",
  "fallback_credit_unsupported",
] as const;

export const DIAGNOSTIC_PRICING_REASONS = [
  "unknown_model",
  "catalog_unavailable",
  "catalog_not_approved",
  "missing_usage_metadata",
  "unsupported_modifier",
  "counter_overflow",
  "invalid_counter",
  "invalid_cost",
  "missing_cache_write_split",
  "missing_web_search_usage",
  "unpriced_code_execution",
  "unknown_paid_server_tool",
  "missing_effective_price",
  "unknown_service_tier",
  "unknown_inference_geo",
  "fast_batch_combination",
  "missing_fast_price",
  "missing_speed",
  "unknown_speed",
  "missing_cache_write_price",
] as const;

export const DIAGNOSTIC_SYNC_REASONS = [
  "transport_failed",
  "server_rejected",
  "authority_rejected",
  "revision_conflict",
  "invalid_response",
] as const;

const count = z.number().int().min(0).max(Number.MAX_SAFE_INTEGER);
const version = z.number().int().min(0).max(2_147_483_647);
export const DIAGNOSTIC_DURATION_BANDS = [
  "under1s",
  "from1s_to5s",
  "from5s_to15s",
  "from15s_to30s",
  "from30s_to60s",
  "over60s",
] as const;
export const DIAGNOSTIC_CLAUDE_QUOTA_STAGES = [
  "session_id",
  "cleanup",
  "prepare_directory",
  "process_start",
  "safe_prompt_input",
  "usage_input",
  "wait_output",
  "output_limit",
  "output_closed",
] as const;
export const DIAGNOSTIC_SQLITE_CATEGORIES = [
  "busy",
  "locked",
  "constraint",
  "corrupt",
  "io",
  "full",
  "readonly",
  "cannot_open",
  "interrupted",
  "other",
] as const;
export const DIAGNOSTIC_DOOMERBOARD_STAGES = [
  "coordinator_wait",
  "session_credentials",
  "session_refresh",
  "token_fetch",
  "connection",
  "request",
  "response",
] as const;
export const DIAGNOSTIC_DOOMERBOARD_REASONS = [
  "deadline_exceeded",
  "request_failed",
  "authority_rejected",
  "invalid_response",
  "internal_failed",
] as const;
const numericVersion = z
  .string()
  .min(1)
  .max(32)
  .regex(/^\d+(?:\.\d+){0,3}$/);
const sourceVersion = z
  .string()
  .min(1)
  .max(32)
  .regex(/^\d+(?:\.\d+){0,3}(?:-(?:alpha|beta|rc)\.\d+(?:\.\d+){0,2})?$/);
const rankingDay = z.iso.date();
const revision = count.min(1);
const statusCode = z.number().int().min(100).max(599).nullable();
const catalogVersion = z
  .string()
  .max(96)
  .regex(
    /^(?:(?:openai|anthropic)-(?:api|standard)-\d{4}-\d{2}-\d{2}-v[1-9]\d*|fnv1a64:[a-f0-9]{16}|sha256:[a-f0-9]{64})$/,
  );

export const diagnosticDatabaseContextSchema = z
  .object({
    sqliteCategory: z.enum(DIAGNOSTIC_SQLITE_CATEGORIES).exactOptional(),
    stage: z.enum(DIAGNOSTIC_DATABASE_STAGES).nullable(),
    observedFormat: version.nullable(),
    expectedFormat: version.nullable(),
    modules: z
      .array(
        z
          .object({
            module: z.enum(DIAGNOSTIC_DATABASE_MODULES),
            observedVersion: version.nullable(),
            expectedVersion: version.nullable(),
          })
          .strict(),
      )
      .max(16),
    backupState: z.enum(["absent", "present", "validated", "invalid", "unknown"]),
  })
  .strict();

export const usageScanContextSchema = z
  .object({
    status: z.enum(["complete", "indexing", "unavailable", "unknown"]),
    parserVersion: version,
    aggregateParserVersion: version.nullable(),
    catalogVersion: catalogVersion.nullable(),
    files: z
      .object({
        complete: count,
        indexing: count,
        error: count,
        missing: count,
        olderParser: count,
        deferred: count.exactOptional(),
        excluded: count.exactOptional(),
      })
      .strict(),
    days: z
      .array(
        z
          .object({
            rankingDay,
            observedTokens: count,
            pricedTokens: count,
            costMicros: count.nullable(),
            pricingBasis: catalogVersion.nullable(),
            revision: revision.nullable(),
          })
          .strict(),
      )
      .max(30),
  })
  .strict()
  .superRefine((scan, ctx) => {
    if (
      scan.days.some(
        (day, i) =>
          day.pricedTokens > day.observedTokens ||
          (i > 0 && scan.days[i - 1]!.rankingDay <= day.rankingDay),
      )
    ) {
      ctx.addIssue({ code: "custom", message: "Invalid scan daily evidence" });
    }
  });

export const DIAGNOSTIC_REJECTION_FIELDS = [
  "aborted",
  "message",
  "message_id",
  "message_type",
  "message_role",
  "model",
] as const;
export const DIAGNOSTIC_REJECTION_PROBLEMS = [
  "missing",
  "null",
  "wrong_type",
  "unexpected_value",
  "invalid_format",
] as const;
export const DIAGNOSTIC_TOKEN_COUNTER_STATES = [
  "absent",
  "invalid",
  "partial",
  "zero",
  "nonzero",
] as const;

export const diagnosticParserContextSchema = z
  .object({
    rejection: z
      .object({
        field: z.enum(DIAGNOSTIC_REJECTION_FIELDS),
        problem: z.enum(DIAGNOSTIC_REJECTION_PROBLEMS),
        tokenCounters: z.enum(DIAGNOSTIC_TOKEN_COUNTER_STATES),
      })
      .strict()
      .exactOptional(),
    parserVersion: version.nullable(),
    sourceVersions: z.array(sourceVersion).max(8),
    reviewStatus: z.enum(["reviewed", "unreviewed", "mixed", "unknown"]),
    filesSeen: count.nullable(),
    recordsAccepted: count.nullable(),
    recordsRejected: count.nullable(),
    // Absent in older clients. Null day means the record timestamp was unreadable.
    rankingDay: rankingDay.nullable().exactOptional(),
    recordsAffected: count.exactOptional(),
    recordsExcluded: count.exactOptional(),
    scan: usageScanContextSchema.exactOptional(),
    reason: z.enum(DIAGNOSTIC_PARSER_REASONS),
  })
  .strict();

export const diagnosticPricingContextSchema = z
  .object({
    model: z
      .string()
      .min(2)
      .max(96)
      .regex(/^[a-z0-9][a-z0-9._-]*[a-z0-9]$/)
      .exactOptional(),
    rankingDay: rankingDay.nullable(),
    revision: revision.nullable(),
    parserVersion: version.nullable(),
    catalogVersion: catalogVersion.nullable(),
    reason: z.enum(DIAGNOSTIC_PRICING_REASONS),
    observedTokens: count.nullable(),
    pricedTokens: count.nullable(),
    localCostMicros: count.nullable(),
    outgoingCostMicros: count.nullable(),
    scan: usageScanContextSchema.exactOptional(),
  })
  .strict();

export const diagnosticSyncContextSchema = z
  .object({
    stage: z.enum(["provider_settings", "daily_usage"]),
    reason: z.enum(DIAGNOSTIC_SYNC_REASONS),
    statusCode,
    rankingDay: rankingDay.nullable(),
    attemptedRevision: revision.nullable(),
    lastAcknowledgedRevision: revision.nullable(),
    pendingCount: count.nullable(),
  })
  .strict();

export const diagnosticProviderAccessContextSchema = z
  .object({
    stage: z.enum(DIAGNOSTIC_CLAUDE_QUOTA_STAGES).exactOptional(),
    durationBand: z.enum(DIAGNOSTIC_DURATION_BANDS).exactOptional(),
    operation: z.enum(["read_usage", "read_quota", "refresh_credentials", "refresh_provider"]),
    reason: z.enum([
      "read_failed",
      "permission_denied",
      "request_failed",
      "invalid_response",
      "credentials_rejected",
      "deadline_exceeded",
      "adapter_panicked",
    ]),
    statusCode,
    retryCount: count,
  })
  .strict();

export const diagnosticFailureSchema = z.discriminatedUnion("area", [
  z
    .object({
      area: z.literal("doomerboard"),
      provider: z.null(),
      code: z.literal("doomerboard_read_failed"),
      context: z
        .object({
          audience: z.enum(["global", "my_tokenmaxxers"]),
          scope: z.enum(["combined", "codex", "claude"]),
          windowDays: z.union([z.literal(1), z.literal(7), z.literal(30)]),
          stage: z.enum(DIAGNOSTIC_DOOMERBOARD_STAGES),
          reason: z.enum(DIAGNOSTIC_DOOMERBOARD_REASONS),
          durationBand: z.enum(DIAGNOSTIC_DURATION_BANDS),
        })
        .strict(),
    })
    .strict(),
  z
    .object({
      area: z.literal("database"),
      provider: z.null(),
      code: z.enum([
        "database_open_failed",
        "database_operation_failed",
        "database_migration_failed",
        "database_invariant_failed",
        "database_version_unsupported",
      ]),
      context: diagnosticDatabaseContextSchema,
    })
    .strict(),
  z
    .object({
      area: z.literal("parser"),
      provider: diagnosticProviderSchema,
      code: z.enum(["parser_scan_failed", "parser_record_invalid", "parser_invariant_failed"]),
      context: diagnosticParserContextSchema,
    })
    .strict(),
  z
    .object({
      area: z.literal("pricing"),
      provider: diagnosticProviderSchema,
      code: z.enum(["pricing_calculation_failed", "pricing_catalog_not_approved"]),
      context: diagnosticPricingContextSchema,
    })
    .strict(),
  z
    .object({
      area: z.literal("sync"),
      provider: diagnosticProviderSchema.nullable(),
      code: z.enum(["sync_request_failed", "sync_revision_conflict"]),
      context: diagnosticSyncContextSchema,
    })
    .strict(),
  z
    .object({
      area: z.literal("provider_access"),
      provider: diagnosticProviderSchema,
      code: z.literal("provider_access_failed"),
      context: diagnosticProviderAccessContextSchema,
    })
    .strict(),
]);

export const diagnosticReportSchema = z
  .object({
    collectionLoss: z
      .object({
        handoffDropped: z.number().int().min(0).max(10_000),
        queueEvicted: z.number().int().min(0).max(10_000),
        queueExpired: z.number().int().min(0).max(10_000),
        storageFallback: z.number().int().min(0).max(10_000),
        submissionRejected: z.number().int().min(0).max(10_000),
      })
      .strict()
      .exactOptional(),
    schemaVersion: z.literal(1),
    reportId: z
      .string()
      .uuid()
      .regex(/^[a-f0-9-]+$/),
    firstOccurredAt: count,
    lastOccurredAt: count,
    contextCapturedAt: count,
    occurrenceCount: z.number().int().min(1).max(10_000),
    app: z
      .object({
        version: numericVersion,
        build: z
          .string()
          .min(1)
          .max(64)
          .regex(/^[a-f0-9]+$/)
          .nullable(),
        osVersion: numericVersion.nullable(),
        architecture: z.enum(["aarch64", "x86_64", "unknown"]),
      })
      .strict(),
    failure: diagnosticFailureSchema,
  })
  .strict()
  .superRefine((report, ctx) => {
    if (
      report.lastOccurredAt < report.firstOccurredAt ||
      report.contextCapturedAt < report.firstOccurredAt ||
      report.contextCapturedAt > report.lastOccurredAt
    ) {
      ctx.addIssue({ code: "custom", message: "Invalid failure time order" });
    }
    const failure = report.failure;
    if (
      failure.area === "provider_access" &&
      (failure.context.stage !== undefined || failure.context.durationBand !== undefined) &&
      (failure.provider !== "claude" ||
        failure.context.operation !== "read_quota" ||
        failure.context.stage === undefined ||
        failure.context.durationBand === undefined)
    ) {
      ctx.addIssue({ code: "custom", message: "Invalid quota stage evidence context" });
    }
    if (
      failure.area === "parser" &&
      failure.context.recordsExcluded !== undefined &&
      (failure.context.recordsAffected === undefined ||
        failure.context.recordsExcluded > failure.context.recordsAffected)
    ) {
      ctx.addIssue({ code: "custom", message: "Excluded records exceed affected records" });
    }
    if (
      failure.area === "parser" &&
      failure.context.rejection !== undefined &&
      (failure.provider !== "claude" ||
        failure.code !== "parser_record_invalid" ||
        failure.context.reason !== "invalid_message_metadata")
    ) {
      ctx.addIssue({ code: "custom", message: "Invalid rejection evidence context" });
    }
    if (failure.area === "pricing") {
      const evidence = failure.context;
      if (
        evidence.model !== undefined &&
        (evidence.reason !== "unknown_model" ||
          !(failure.provider === "codex"
            ? /^(?:gpt-[0-9]|o[0-9]|codex-)/.test(evidence.model)
            : evidence.model.startsWith("claude-")))
      ) {
        ctx.addIssue({ code: "custom", message: "Invalid diagnostic model identifier" });
      }
      if (
        evidence.observedTokens !== null &&
        evidence.pricedTokens !== null &&
        evidence.pricedTokens > evidence.observedTokens
      ) {
        ctx.addIssue({ code: "custom", message: "Priced tokens exceed observed tokens" });
      }
      if (
        failure.code === "pricing_catalog_not_approved" &&
        (evidence.reason !== "catalog_not_approved" ||
          evidence.localCostMicros === null ||
          evidence.outgoingCostMicros !== null)
      ) {
        ctx.addIssue({ code: "custom", message: "Invalid dropped cost evidence" });
      }
    }
    if (failure.area === "sync") {
      if (
        (failure.context.stage === "provider_settings" &&
          (failure.provider !== null || failure.context.rankingDay !== null)) ||
        (failure.context.stage === "daily_usage" &&
          failure.provider === null &&
          (failure.code !== "sync_request_failed" ||
            failure.context.rankingDay !== null ||
            failure.context.attemptedRevision !== null ||
            failure.context.lastAcknowledgedRevision !== null ||
            failure.context.pendingCount !== 0)) ||
        (failure.code === "sync_revision_conflict" &&
          failure.context.reason !== "revision_conflict")
      ) {
        ctx.addIssue({ code: "custom", message: "Invalid sync scope" });
      }
    }
  });

export type DiagnosticReport = z.infer<typeof diagnosticReportSchema>;
export type DiagnosticFailure = z.infer<typeof diagnosticFailureSchema>;
