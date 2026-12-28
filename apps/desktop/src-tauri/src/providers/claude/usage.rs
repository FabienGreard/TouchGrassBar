use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt, fs,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration as StdDuration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, SeqAccess, Visitor},
};
use time::{Date, Duration, OffsetDateTime, UtcOffset, format_description::well_known::Rfc3339};

use crate::daily_usage_aggregate::{
    DailyCostEvidence, DailyUsageEvidence, ProviderUsageEvidence, calculate_usage_periods,
    checked_sum, period_days,
};
use crate::diagnostics::{
    ParserReason, Provider, RecordRejection, RejectionField, RejectionProblem, TokenCounterState,
};
use crate::providers::{
    BoundedUnknownFields, CodingProvider, ProviderCorrection, accounts, contributions,
    failure_capture,
};
use crate::sanitized::{
    ApiEquivalentCostQuality, TopModelUsage, UsageCoverage, UsagePeriods, UsageScanStatus,
    UsageTotal,
};

mod history;

pub(crate) use history::load_daily_usage_history;
use history::top_model_usage;

const MAX_TRANSCRIPT_LINE_BYTES: usize = 4 * 1024 * 1024;
const MAX_TRANSCRIPT_FILE_SCAN_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TRANSCRIPT_SCAN_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TRANSCRIPT_SCAN_MILLIS: u128 = 2_000;
const RESUME_ANCHOR_BYTES: u64 = 64 * 1024;
const TOKEN_HISTORY_RETENTION_DAYS: i64 = 60;
const COST_DETAIL_RETENTION_DAYS: i64 = 30;
/// Claude Code versions whose transcript shape a maintainer checked against
/// controlled fixtures. Version review supplies diagnostics only. Structural
/// checks determine token coverage; the price catalog checks billing metadata.
const REVIEWED_CLAUDE_CODE_VERSIONS: [&str; 15] = [
    "2.1.223", "2.1.224", "2.1.236", "2.1.241", "2.1.258", "2.1.259", "2.1.260", "2.1.261",
    "2.1.263", "2.1.272", "2.1.273", "2.1.274", "2.1.276", "2.1.278", "2.1.280",
];
const MAX_SUPERSEDED_FRAMES: usize = 64;
const MAX_ASSISTANT_CONTENT_BLOCKS: usize = 4_096;
const MAX_CONTENT_METADATA_BYTES: usize = 128;
const MAX_PRICING_BASIS_BYTES: usize = 256;
const INVALID_PRICING_MODIFIER: &str = "__invalid__";
const TRANSCRIPT_PARSER_VERSION: i64 = 17;
pub(crate) const USAGE_INDEX_SCHEMA_MODULE: &str = "claude-usage-index";
pub(crate) const USAGE_INDEX_SCHEMA_VERSION: i64 = 9;
const USAGE_AGGREGATE_PARSER_VERSION_KEY: &str = "usage_aggregate_parser_version";
const PARSER_CORRECTION_PROVENANCE: &str = "parser-correction";

#[derive(Clone, Copy)]
struct ScanBudget {
    max_bytes: u64,
    max_file_bytes: u64,
    max_millis: u128,
}

const DEFAULT_SCAN_BUDGET: ScanBudget = ScanBudget {
    max_bytes: MAX_TRANSCRIPT_SCAN_BYTES,
    max_file_bytes: MAX_TRANSCRIPT_FILE_SCAN_BYTES,
    max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
};

#[cfg(debug_assertions)]
fn debug_usage_event(event: &str) {
    eprintln!("[TouchGrassBar][claude-usage] {event}");
}

#[cfg(not(debug_assertions))]
fn debug_usage_event(_event: &str) {}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ClaudeTokenUsage {
    input: u64,
    cache_creation_input: u64,
    cache_read_input: u64,
    output: u64,
    cache_creation_5m_input: Option<u64>,
    cache_creation_1h_input: Option<u64>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ClaudePricingMetadata {
    service_tier: Option<String>,
    inference_geo: Option<String>,
    speed: Option<String>,
    web_search_requests: Option<u64>,
    web_fetch_requests: Option<u64>,
    code_execution_requests: Option<u64>,
    has_unknown_paid_server_tool: bool,
}

impl ClaudeTokenUsage {
    fn observed_tokens(self) -> Option<u64> {
        self.input
            .checked_add(self.cache_creation_input)?
            .checked_add(self.cache_read_input)?
            .checked_add(self.output)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NormalizedFrame {
    frame_key: String,
    supersedes_frame_keys: Vec<String>,
    day: Date,
    observed_at: OffsetDateTime,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NormalizedMessage {
    frame_key: String,
    supersedes_frame_keys: Vec<String>,
    message_key: String,
    work_key: String,
    day: Date,
    observed_at: OffsetDateTime,
    model: String,
    usage: ClaudeTokenUsage,
    pricing: ClaudePricingMetadata,
    complete: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum TranscriptLineOutcome {
    Ignored,
    Invalid,
    FrameOnly(NormalizedFrame),
    Usage(Box<NormalizedMessage>),
}

fn parser_failure(reason: ParserReason) {
    failure_capture::parser(Provider::Claude, TRANSCRIPT_PARSER_VERSION, reason);
}

fn parse_transcript_line(line: &[u8], dedupe_salt: &[u8; 32]) -> TranscriptLineOutcome {
    failure_capture::parser_record(|| {
        let outcome = parse_transcript_line_inner(line, dedupe_salt);
        let excluded = matches!(
            outcome,
            TranscriptLineOutcome::Invalid | TranscriptLineOutcome::FrameOnly(_)
        );
        let day = match &outcome {
            TranscriptLineOutcome::Usage(message) => Some(message.day),
            TranscriptLineOutcome::FrameOnly(frame) => Some(frame.day),
            TranscriptLineOutcome::Invalid => {
                #[derive(Deserialize)]
                struct Timestamp<'a> {
                    timestamp: &'a str,
                }
                serde_json::from_slice::<Timestamp<'_>>(line)
                    .ok()
                    .and_then(|header| OffsetDateTime::parse(header.timestamp, &Rfc3339).ok())
                    .map(utc_ranking_day)
            }
            TranscriptLineOutcome::Ignored => None,
        };
        match &outcome {
            TranscriptLineOutcome::Usage(_) => failure_capture::record_accepted(),
            TranscriptLineOutcome::Invalid | TranscriptLineOutcome::FrameOnly(_) => {
                failure_capture::record_rejected()
            }
            TranscriptLineOutcome::Ignored => {}
        }
        (outcome, day, excluded)
    })
}

// Only inspect a bounded, already-rejected line. Return a fixed code, never a
// field value, serde error, path, or source content.
fn rejected_assistant_shape_reason(line: &[u8]) -> ParserReason {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return ParserReason::InvalidJson;
    };
    if value
        .get("aborted")
        .is_some_and(|value| !value.is_boolean())
    {
        return ParserReason::InvalidMessageMetadata;
    }
    let Some(message) = value.get("message").and_then(serde_json::Value::as_object) else {
        return ParserReason::InvalidMessageMetadata;
    };
    if ["id", "type", "role", "model"]
        .iter()
        .any(|key| message.get(*key).is_none_or(|value| !value.is_string()))
    {
        return ParserReason::InvalidMessageMetadata;
    }
    let Some(usage) = message.get("usage").and_then(serde_json::Value::as_object) else {
        return ParserReason::InvalidUsageMetadata;
    };
    for (field, required, reason) in [
        ("input_tokens", true, ParserReason::InvalidInputCounter),
        ("output_tokens", true, ParserReason::InvalidOutputCounter),
        (
            "cache_read_input_tokens",
            false,
            ParserReason::InvalidCacheReadCounter,
        ),
        (
            "cache_creation_input_tokens",
            false,
            ParserReason::InvalidCacheWriteCounter,
        ),
    ] {
        if usage.get(field).map_or(required, |value| {
            value.as_u64().is_none() && (required || !value.is_null())
        }) {
            return reason;
        }
    }
    if message.get("content").is_none_or(|content| {
        serde_json::from_value::<AssistantContentMetadata>(content.clone()).is_err()
    }) {
        return ParserReason::InvalidMessageContent;
    }
    ParserReason::InvalidUsageMetadata
}

// Shape evidence only. A nonzero state does not establish valid, unique usage.
fn rejected_counter_state(value: &serde_json::Value) -> TokenCounterState {
    use TokenCounterState::*;
    let Some(usage) = value.pointer("/message/usage") else {
        return Absent;
    };
    if usage.is_null() {
        return Absent;
    }
    let Some(usage) = usage.as_object() else {
        return Invalid;
    };
    let fields = [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
    ];
    let mut present = 0;
    let mut nonzero = false;
    for field in fields {
        let Some(value) = usage.get(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let Some(count) = value.as_u64() else {
            return Invalid;
        };
        present += 1;
        nonzero |= count > 0;
    }
    match present {
        0 => Absent,
        4 if nonzero => Nonzero,
        4 => Zero,
        _ => Partial,
    }
}

fn metadata_rejection(value: &serde_json::Value) -> Option<RecordRejection> {
    use RejectionField::*;
    use RejectionProblem::*;
    let detail = |field, problem| {
        Some(RecordRejection {
            field,
            problem,
            token_counters: rejected_counter_state(value),
        })
    };
    if let Some(aborted) = value.get("aborted") {
        if !aborted.is_boolean() {
            return detail(Aborted, if aborted.is_null() { Null } else { WrongType });
        }
    }
    let message = match value.get("message") {
        None => return detail(Message, Missing),
        Some(v) if v.is_null() => return detail(Message, Null),
        Some(v) => match v.as_object() {
            Some(v) => v,
            None => return detail(Message, WrongType),
        },
    };
    for (key, field) in [
        ("id", MessageId),
        ("type", MessageType),
        ("role", MessageRole),
        ("model", Model),
    ] {
        let text = match message.get(key) {
            None => return detail(field, Missing),
            Some(v) if v.is_null() => return detail(field, Null),
            Some(v) => match v.as_str() {
                Some(v) => v,
                None => return detail(field, WrongType),
            },
        };
        let problem = match field {
            MessageId if !valid_provider_identifier(text) => Some(InvalidFormat),
            MessageType if text != "message" => Some(UnexpectedValue),
            MessageRole if text != "assistant" => Some(UnexpectedValue),
            Model if !valid_model_name(text) => Some(InvalidFormat),
            _ => None,
        };
        if let Some(problem) = problem {
            return detail(field, problem);
        }
    }
    None
}

fn metadata_failure(line: &[u8]) {
    let rejection = serde_json::from_slice::<serde_json::Value>(line)
        .ok()
        .and_then(|value| metadata_rejection(&value));
    failure_capture::parser_with_rejection(
        Provider::Claude,
        TRANSCRIPT_PARSER_VERSION,
        ParserReason::InvalidMessageMetadata,
        rejection,
    );
}

fn parse_transcript_line_inner(_line: &[u8], _dedupe_salt: &[u8; 32]) -> TranscriptLineOutcome {
    let header = match serde_json::from_slice::<RawTranscriptHeader>(_line) {
        Ok(header) => header,
        Err(error) => {
            parser_failure(if error.is_syntax() || error.is_eof() {
                ParserReason::InvalidJson
            } else {
                ParserReason::InvalidRecordHeader
            });
            return TranscriptLineOutcome::Invalid;
        }
    };
    if header.record_type != "assistant" {
        return TranscriptLineOutcome::Ignored;
    }
    let Ok(envelope) = serde_json::from_slice::<RawAssistantEnvelope>(_line) else {
        parser_failure(ParserReason::InvalidAssistantEnvelope);
        return TranscriptLineOutcome::Invalid;
    };
    // A CLI update does not invalidate counters with a known structure.
    let reviewed_version = reviewed_claude_code_version(&envelope.version);
    failure_capture::source_version(&envelope.version, reviewed_version);
    if envelope.record_type != "assistant"
        || !valid_provider_identifier(&envelope.uuid)
        || envelope.supersedes.len() > MAX_SUPERSEDED_FRAMES
        || envelope
            .supersedes
            .iter()
            .any(|value| !valid_provider_identifier(value))
    {
        parser_failure(ParserReason::InvalidFrameIdentity);
        return TranscriptLineOutcome::Invalid;
    }
    let Ok(observed_at) = OffsetDateTime::parse(&envelope.timestamp, &Rfc3339) else {
        parser_failure(ParserReason::InvalidTimestamp);
        return TranscriptLineOutcome::Invalid;
    };
    let frame = NormalizedFrame {
        frame_key: dedupe_key(&envelope.uuid, _dedupe_salt),
        supersedes_frame_keys: envelope
            .supersedes
            .iter()
            .map(|value| dedupe_key(value, _dedupe_salt))
            .collect(),
        day: observed_at.to_offset(UtcOffset::UTC).date(),
        observed_at,
    };
    let Ok(line) = serde_json::from_slice::<RawAssistantLine>(_line) else {
        let reason = rejected_assistant_shape_reason(_line);
        if reason == ParserReason::InvalidMessageMetadata {
            metadata_failure(_line);
        } else {
            parser_failure(reason);
        }
        return TranscriptLineOutcome::FrameOnly(frame);
    };
    if line.record_type != "assistant"
        || line.message.message_type != "message"
        || line.message.role != "assistant"
        || !valid_provider_identifier(&line.message.id)
    {
        metadata_failure(_line);
        return TranscriptLineOutcome::FrameOnly(frame);
    }
    if line.message.model == "<synthetic>" && is_reviewed_zero_usage_api_error(_line) {
        return TranscriptLineOutcome::Ignored;
    }
    if !valid_model_name(&line.message.model) {
        metadata_failure(_line);
        return TranscriptLineOutcome::FrameOnly(frame);
    }
    let cache_creation_known = line.message.usage.cache_creation_input_tokens.is_some();
    let cache_read_known = line.message.usage.cache_read_input_tokens.is_some();
    // `iterations` and `output_tokens_details` repeat counters that the outer
    // usage object already reports. The reviewed extended shape is the one
    // whose repeated counters agree exactly, which is what makes it safe to
    // read them once instead of adding them again.
    let extended_usage_matches_reviewed_shape = line
        .message
        .usage
        .iterations
        .as_ref()
        .is_none_or(|iterations| iterations.matches(&line.message.usage, &line.message.model))
        && line
            .message
            .usage
            .output_tokens_details
            .as_ref()
            .is_none_or(|details| details.matches(line.message.usage.output_tokens));
    let usage_schema_known = line.message.usage.unknown.is_empty()
        && line.message.usage.fallback_credit.is_none()
        && extended_usage_matches_reviewed_shape
        && line
            .message
            .usage
            .cache_creation
            .as_ref()
            .is_none_or(|cache| cache.unknown.is_empty())
        && line
            .message
            .usage
            .server_tool_use
            .as_ref()
            .is_none_or(|tools| tools.unknown.is_empty());
    let shape_failure = if !line.message.usage.unknown.is_empty()
        || line
            .message
            .usage
            .cache_creation
            .as_ref()
            .is_some_and(|cache| !cache.unknown.is_empty())
        || line
            .message
            .usage
            .server_tool_use
            .as_ref()
            .is_some_and(|tools| !tools.unknown.is_empty())
    {
        Some(ParserReason::UnknownUsageFields)
    } else if line.message.usage.fallback_credit.is_some() {
        Some(ParserReason::FallbackCreditUnsupported)
    } else if !line.aborted
        && line
            .message
            .usage
            .iterations
            .as_ref()
            .is_some_and(|iterations| !iterations.matches(&line.message.usage, &line.message.model))
    {
        Some(ParserReason::IterationShapeMismatch)
    } else if line
        .message
        .usage
        .output_tokens_details
        .as_ref()
        .is_some_and(|details| !details.matches(line.message.usage.output_tokens))
    {
        Some(ParserReason::ThinkingCounterInvalid)
    } else if !cache_creation_known || !cache_read_known {
        Some(ParserReason::MissingCacheCounters)
    } else {
        None
    };
    if let Some(reason) = shape_failure {
        parser_failure(reason);
    }
    // Read the validated outer counters once. Unknown metadata or inconsistent
    // repeated counters make usage partial, for every source version. They do
    // not erase counters whose types and overflow checks we can verify.
    let mut usage = ClaudeTokenUsage {
        input: line.message.usage.input_tokens,
        cache_creation_input: line.message.usage.cache_creation_input_tokens.unwrap_or(0),
        cache_read_input: line.message.usage.cache_read_input_tokens.unwrap_or(0),
        output: line.message.usage.output_tokens,
        cache_creation_5m_input: line
            .message
            .usage
            .cache_creation
            .as_ref()
            .and_then(|cache| cache.ephemeral_5m_input_tokens),
        cache_creation_1h_input: line
            .message
            .usage
            .cache_creation
            .as_ref()
            .and_then(|cache| cache.ephemeral_1h_input_tokens),
    };
    // SQLite stores signed counters. Reject values that cannot be stored
    // before one record can roll back other messages in the same batch.
    if usage.observed_tokens().is_none_or(|n| to_i64(n).is_err()) {
        parser_failure(ParserReason::InvalidCounter);
        return TranscriptLineOutcome::FrameOnly(frame);
    }
    let cache_breakdown = usage
        .cache_creation_5m_input
        .zip(usage.cache_creation_1h_input)
        .and_then(|(five_minutes, one_hour)| five_minutes.checked_add(one_hour));
    let cache_breakdown_matches = cache_breakdown == Some(usage.cache_creation_input);
    if cache_breakdown.is_some() && !cache_breakdown_matches {
        parser_failure(ParserReason::CacheSplitMismatch);
        usage.cache_creation_5m_input = None;
        usage.cache_creation_1h_input = None;
    }
    let complete = cache_creation_known
        && cache_read_known
        && usage_schema_known
        && !line.aborted
        // Cache duration affects price, not the outer token count. A supplied
        // contradictory split still makes the evidence partial.
        && (cache_breakdown.is_none() || cache_breakdown_matches);
    let pricing = ClaudePricingMetadata {
        service_tier: normalized_modifier(line.message.usage.service_tier),
        inference_geo: normalized_inference_geo(line.message.usage.inference_geo),
        speed: normalized_modifier(line.message.usage.speed),
        web_search_requests: line
            .message
            .usage
            .server_tool_use
            .as_ref()
            .map_or(Some(0), |tools| tools.web_search_requests),
        web_fetch_requests: line
            .message
            .usage
            .server_tool_use
            .as_ref()
            .map_or(Some(0), |tools| tools.web_fetch_requests),
        code_execution_requests: (line.message.content.code_execution_requests > 0)
            .then_some(line.message.content.code_execution_requests),
        has_unknown_paid_server_tool: line.message.usage.server_tool_use.as_ref().is_some_and(
            |tools| {
                tools.web_search_requests.is_none()
                    || tools.web_fetch_requests.is_none()
                    || !tools.unknown.is_empty()
            },
        ) || line.message.content.has_unknown_server_tool,
    };
    if [
        usage.cache_creation_5m_input,
        usage.cache_creation_1h_input,
        pricing.web_search_requests,
        pricing.web_fetch_requests,
        pricing.code_execution_requests,
    ]
    .into_iter()
    .flatten()
    .any(|n| to_i64(n).is_err())
    {
        parser_failure(ParserReason::InvalidCounter);
        return TranscriptLineOutcome::FrameOnly(frame);
    }
    TranscriptLineOutcome::Usage(Box::new(NormalizedMessage {
        frame_key: frame.frame_key,
        supersedes_frame_keys: frame.supersedes_frame_keys,
        message_key: dedupe_key(&line.message.id, _dedupe_salt),
        work_key: contributions::key("claude-message", frame.day, &line.message.id),
        day: frame.day,
        observed_at: frame.observed_at,
        model: line.message.model,
        usage,
        pricing,
        complete,
    }))
}

#[derive(Deserialize)]
struct RawTranscriptHeader {
    #[serde(rename = "type")]
    record_type: String,
}

#[derive(Deserialize)]
struct RawAssistantEnvelope {
    #[serde(rename = "type")]
    record_type: String,
    uuid: String,
    timestamp: String,
    version: String,
    #[serde(default)]
    supersedes: Vec<String>,
}

#[derive(Deserialize)]
struct RawAssistantLine {
    #[serde(rename = "type")]
    record_type: String,
    #[serde(default)]
    aborted: bool,
    message: RawAssistantMessage,
}

#[derive(Deserialize)]
struct RawAssistantMessage {
    id: String,
    #[serde(rename = "type")]
    message_type: String,
    role: String,
    model: String,
    content: AssistantContentMetadata,
    usage: RawClaudeTokenUsage,
}

#[derive(Deserialize)]
struct RawClaudeTokenUsage {
    input_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: Option<u64>,
    #[serde(default)]
    cache_read_input_tokens: Option<u64>,
    output_tokens: u64,
    #[serde(default)]
    cache_creation: Option<RawCacheCreationUsage>,
    #[serde(default)]
    service_tier: Option<String>,
    #[serde(default)]
    inference_geo: Option<String>,
    #[serde(default)]
    speed: Option<String>,
    #[serde(default)]
    server_tool_use: Option<RawServerToolUsage>,
    #[allow(dead_code)]
    #[serde(default)]
    fallback_credit: Option<IgnoredAny>,
    #[serde(default)]
    iterations: Option<RawMessageIterations>,
    #[serde(default)]
    output_tokens_details: Option<RawOutputTokenDetails>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawMessageIterations {
    Reviewed([ReviewedMessageIteration; 1]),
    Unreviewed(IgnoredAny),
}

impl RawMessageIterations {
    fn matches(&self, usage: &RawClaudeTokenUsage, model: &str) -> bool {
        let Self::Reviewed([iteration]) = self else {
            return false;
        };
        iteration.matches(usage, model)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedMessageIteration {
    #[serde(default)]
    model: Option<String>,
    cache_creation: ReviewedMessageIterationCacheCreation,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    input_tokens: u64,
    output_tokens: u64,
    #[serde(rename = "type")]
    message_type: String,
}

impl ReviewedMessageIteration {
    fn matches(&self, usage: &RawClaudeTokenUsage, model: &str) -> bool {
        self.message_type == "message"
            && self.model.as_deref().is_none_or(|value| value == model)
            && self.input_tokens == usage.input_tokens
            && Some(self.cache_creation_input_tokens) == usage.cache_creation_input_tokens
            && Some(self.cache_read_input_tokens) == usage.cache_read_input_tokens
            && self.output_tokens == usage.output_tokens
            && usage
                .cache_creation
                .as_ref()
                .is_some_and(|cache| self.cache_creation.matches(cache))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedMessageIterationCacheCreation {
    ephemeral_1h_input_tokens: u64,
    ephemeral_5m_input_tokens: u64,
}

impl ReviewedMessageIterationCacheCreation {
    fn matches(&self, usage: &RawCacheCreationUsage) -> bool {
        usage.unknown.is_empty()
            && Some(self.ephemeral_1h_input_tokens) == usage.ephemeral_1h_input_tokens
            && Some(self.ephemeral_5m_input_tokens) == usage.ephemeral_5m_input_tokens
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum RawOutputTokenDetails {
    Reviewed(ReviewedOutputTokenDetails),
    Unreviewed(IgnoredAny),
}

impl RawOutputTokenDetails {
    fn matches(&self, output_tokens: u64) -> bool {
        matches!(
            self,
            Self::Reviewed(details) if details.thinking_tokens <= output_tokens
        )
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedOutputTokenDetails {
    thinking_tokens: u64,
}

#[derive(Deserialize)]
struct RawCacheCreationUsage {
    #[serde(default)]
    ephemeral_5m_input_tokens: Option<u64>,
    #[serde(default)]
    ephemeral_1h_input_tokens: Option<u64>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

#[derive(Deserialize)]
struct RawServerToolUsage {
    #[serde(default)]
    web_search_requests: Option<u64>,
    #[serde(default)]
    web_fetch_requests: Option<u64>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

#[derive(Clone, Copy, Default)]
struct DiscardedString {
    non_empty: bool,
}

impl DiscardedString {
    fn is_non_empty(self) -> bool {
        self.non_empty
    }
}

impl<'de> Deserialize<'de> for DiscardedString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_string(DiscardedStringVisitor)
    }
}

struct DiscardedStringVisitor;

impl Visitor<'_> for DiscardedStringVisitor {
    type Value = DiscardedString;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string that is discarded after validation")
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        Ok(DiscardedString {
            non_empty: !value.is_empty(),
        })
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E>
    where
        E: serde::de::Error,
    {
        self.visit_str(&value)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorEnvelope {
    #[serde(rename = "apiError")]
    api_error: Option<DiscardedString>,
    #[serde(rename = "apiErrorParams")]
    api_error_params: Option<NoticeObject<RateLimitParams>>,
    #[serde(rename = "apiErrorType")]
    api_error_type: Option<String>,
    #[serde(rename = "apiErrorCode")]
    api_error_code: Option<DiscardedString>,
    #[serde(rename = "apiErrorStatus")]
    api_error_status: Option<u16>,
    cwd: DiscardedString,
    #[serde(rename = "madeBy")]
    made_by: Option<DiscardedString>,
    #[serde(rename = "dataFlowOn")]
    data_flow_on: Option<bool>,
    #[serde(rename = "failedResponseHadNoToolCall")]
    failed_without_tool: Option<bool>,
    entrypoint: DiscardedString,
    error: Option<DiscardedString>,
    #[serde(rename = "errorDetails")]
    error_details: Option<DiscardedString>,
    #[serde(rename = "gitBranch")]
    git_branch: DiscardedString,
    #[serde(rename = "isApiErrorMessage")]
    is_api_error_message: bool,
    #[serde(rename = "isSidechain")]
    is_sidechain: bool,
    #[serde(deserialize_with = "notice_object")]
    message: ReviewedApiErrorMessage,
    #[serde(rename = "parentUuid")]
    parent_uuid: DiscardedString,
    #[serde(rename = "perTurnEffort")]
    per_turn_effort: Option<String>,
    #[serde(rename = "quotaLimits")]
    quota_limits: Option<NoticeObject<ReviewedQuotaNotice>>,
    #[serde(rename = "requestId")]
    request_id: Option<DiscardedString>,
    #[serde(rename = "sessionId")]
    session_id_camel: DiscardedString,
    session_id: Option<DiscardedString>,
    timestamp: DiscardedString,
    #[serde(rename = "type")]
    record_type: String,
    #[serde(rename = "userType")]
    user_type: DiscardedString,
    uuid: DiscardedString,
    version: DiscardedString,
}

impl ReviewedApiErrorEnvelope {
    fn is_reviewed(&self) -> bool {
        [
            self.cwd,
            self.entrypoint,
            self.git_branch,
            self.parent_uuid,
            self.session_id_camel,
            self.timestamp,
            self.user_type,
            self.uuid,
            self.version,
        ]
        .into_iter()
        .all(DiscardedString::is_non_empty)
            && !self.is_sidechain
            && self.record_type == "assistant"
            && self.metadata_is_reviewed()
            && self.session_id.is_none_or(DiscardedString::is_non_empty)
            && self.message.is_reviewed()
    }

    fn metadata_is_reviewed(&self) -> bool {
        if self.failed_without_tool.is_some() {
            return self.is_reviewed_failure();
        }
        if self.api_error_params.is_some()
            || self.api_error_type.is_some()
            || self.per_turn_effort.is_some()
            || self
                .quota_limits
                .as_ref()
                .is_some_and(|NoticeObject(q)| !q.is_original())
        {
            return false;
        }
        if (self.made_by.is_some() || self.data_flow_on.is_some())
            && (!self.has_notice_origin() || self.is_api_error_message)
        {
            return false;
        }
        // Legacy records carry both session fields. Keep their original
        // error metadata checks, including the complete HTTP error tuple.
        let legacy_error_metadata_is_reviewed =
            match (self.api_error_status, self.error_details, self.request_id) {
                (None, None, None) => true,
                (Some(400..=599), Some(error_details), Some(request_id)) => {
                    error_details.is_non_empty() && request_id.is_non_empty()
                }
                _ => false,
            };
        // Current synthetic notices omit session_id. They can be a plain
        // notice, a sparse HTTP error, or an error with the three extra string
        // fields. Their message and all usage counters still must be zero.
        if self.session_id.is_some() {
            self.is_api_error_message
                && self.error.is_some_and(DiscardedString::is_non_empty)
                && self.api_error.is_none()
                && self.api_error_code.is_none()
                && self.quota_limits.is_none()
                && legacy_error_metadata_is_reviewed
        } else if self.is_api_error_message {
            self.error.is_some_and(DiscardedString::is_non_empty)
                && matches!(self.api_error_status, Some(400..=599))
                && self.request_id.is_some_and(DiscardedString::is_non_empty)
                && match (self.error_details, self.api_error, self.api_error_code) {
                    (None, None, None) => true,
                    (Some(details), Some(error), Some(code)) => {
                        details.is_non_empty() && error.is_non_empty() && code.is_non_empty()
                    }
                    _ => false,
                }
        } else {
            self.error.is_none()
                && self.api_error_status.is_none()
                && self.request_id.is_none()
                && self.error_details.is_none()
                && self.api_error.is_none()
                && self.api_error_code.is_none()
                && self.quota_limits.is_none()
        }
    }

    fn has_notice_origin(&self) -> bool {
        self.session_id.is_none()
            && self.made_by.is_some_and(DiscardedString::is_non_empty)
            && self.data_flow_on == Some(true)
    }

    fn is_reviewed_failure(&self) -> bool {
        if self.failed_without_tool != Some(true)
            || !self.is_api_error_message
            || !matches!(self.per_turn_effort.as_deref(), Some("medium" | "high"))
            || !self.error.is_some_and(DiscardedString::is_non_empty)
            || self.api_error_code.is_some()
            || self.error_details.is_some()
        {
            return false;
        }
        match (&self.api_error_params, &self.quota_limits) {
            (None, None) => {
                self.has_notice_origin()
                    && self.api_error.is_none_or(DiscardedString::is_non_empty)
                    && self.api_error_status.is_none()
                    && self.api_error_type.is_none()
                    && self.request_id.is_none()
            }
            (Some(NoticeObject(params)), Some(NoticeObject(quota))) => {
                self.api_error_status == Some(429)
                    && self.request_id.is_some_and(DiscardedString::is_non_empty)
                    && self.api_error.is_some_and(DiscardedString::is_non_empty)
                    && quota.matches(&params.rate_limit_info)
                    && if self.has_notice_origin() {
                        self.api_error_type.as_deref() == Some("rate_limit_error")
                            && params
                                .plan_limit_line
                                .is_some_and(DiscardedString::is_non_empty)
                            && quota.no_priority_offer()
                    } else {
                        self.session_id.is_some()
                            && self.made_by.is_none()
                            && self.data_flow_on.is_none()
                            && self.api_error_type.is_none()
                            && params.plan_limit_line.is_none()
                            && quota.has_priority_offer()
                    }
            }
            _ => false,
        }
    }
}

// Serde also accepts positional arrays for structs. A reviewed JSON object
// must use field names, so keep the typed field and duplicate-key checks.
fn notice_object<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct ObjectVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: Deserialize<'de>> Visitor<'de> for ObjectVisitor<T> {
        type Value = T;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a JSON object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map))
        }
    }

    deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
}

#[derive(Deserialize)]
#[serde(transparent, bound(deserialize = "T: Deserialize<'de>"))]
struct NoticeObject<T>(#[serde(deserialize_with = "notice_object")] T);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RateLimitParams {
    plan_limit_line: Option<DiscardedString>,
    #[serde(deserialize_with = "notice_object")]
    rate_limit_info: RateLimitInfo,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RateLimitInfo {
    is_using_overage: bool,
    overage_disabled_reason: String,
    overage_status: String,
    rate_limit_type: String,
    resets_at: u64,
    status: String,
}

// The nested rate limit repeats six quota fields. Compare them before
// discarding the notice. Neither copy is usage or a source of quota data.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct ReviewedQuotaNotice {
    is_using_overage: bool,
    overage_disabled_reason: String,
    overage_status: String,
    rate_limit_type: String,
    resets_at: u64,
    status: String,
    unified_rate_limit_fallback_available: bool,
    upgrade_paths: UpgradePaths,
    low_priority_offer: Option<DiscardedString>,
    low_priority_retry_after_seconds: Option<u64>,
    low_priority_max_wait_seconds: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum UpgradePaths {
    One([DiscardedString; 1]),
    Two([DiscardedString; 2]),
}

impl ReviewedQuotaNotice {
    fn no_priority_offer(&self) -> bool {
        self.low_priority_offer.is_none()
            && self.low_priority_retry_after_seconds.is_none()
            && self.low_priority_max_wait_seconds.is_none()
    }

    fn has_priority_offer(&self) -> bool {
        self.low_priority_offer
            .is_some_and(DiscardedString::is_non_empty)
            && self.low_priority_retry_after_seconds.is_some()
            && self.low_priority_max_wait_seconds.is_some()
    }

    fn is_original(&self) -> bool {
        matches!(self.upgrade_paths, UpgradePaths::One([_])) && self.no_priority_offer()
    }

    fn matches(&self, rate: &RateLimitInfo) -> bool {
        matches!(self.upgrade_paths, UpgradePaths::Two(paths) if paths.into_iter().all(DiscardedString::is_non_empty))
            && !self.unified_rate_limit_fallback_available
            && !self.is_using_overage
            && self.is_using_overage == rate.is_using_overage
            && !self.overage_disabled_reason.is_empty()
            && !self.overage_status.is_empty()
            && !self.rate_limit_type.is_empty()
            && !self.status.is_empty()
            && self.overage_disabled_reason == rate.overage_disabled_reason
            && self.overage_status == rate.overage_status
            && self.rate_limit_type == rate.rate_limit_type
            && self.resets_at == rate.resets_at
            && self.status == rate.status
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorMessage {
    #[serde(rename = "container")]
    _container: (),
    content: [NoticeObject<ReviewedApiErrorTextBlock>; 1],
    #[serde(rename = "context_management")]
    _context_management: (),
    #[serde(rename = "diagnostics")]
    _diagnostics: (),
    id: DiscardedString,
    model: String,
    role: String,
    #[serde(rename = "stop_details")]
    _stop_details: (),
    stop_reason: String,
    stop_sequence: String,
    #[serde(rename = "type")]
    message_type: String,
    #[serde(deserialize_with = "notice_object")]
    usage: ReviewedApiErrorUsage,
}

impl ReviewedApiErrorMessage {
    fn is_reviewed(&self) -> bool {
        self.id.is_non_empty()
            && self.model == "<synthetic>"
            && self.role == "assistant"
            && self.stop_reason == "stop_sequence"
            && self.stop_sequence.is_empty()
            && self.message_type == "message"
            && self.content[0].0.is_reviewed()
            && self.usage.is_zero()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorTextBlock {
    text: DiscardedString,
    #[serde(rename = "type")]
    block_type: String,
}

impl ReviewedApiErrorTextBlock {
    fn is_reviewed(&self) -> bool {
        self.text.is_non_empty() && self.block_type == "text"
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorUsage {
    // When present this field must be JSON null, never a credit amount.
    #[serde(default, rename = "fallback_credit")]
    _fallback_credit: (),
    #[serde(deserialize_with = "notice_object")]
    cache_creation: ReviewedApiErrorCacheCreation,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    #[serde(rename = "inference_geo")]
    _inference_geo: (),
    input_tokens: u64,
    #[serde(rename = "iterations")]
    _iterations: (),
    output_tokens: u64,
    #[serde(rename = "output_tokens_details")]
    _output_tokens_details: (),
    #[serde(deserialize_with = "notice_object")]
    server_tool_use: ReviewedApiErrorServerToolUse,
    #[serde(rename = "service_tier")]
    _service_tier: (),
    #[serde(rename = "speed")]
    _speed: (),
}

impl ReviewedApiErrorUsage {
    fn is_zero(&self) -> bool {
        self.cache_creation_input_tokens == 0
            && self.cache_read_input_tokens == 0
            && self.input_tokens == 0
            && self.output_tokens == 0
            && self.cache_creation.is_zero()
            && self.server_tool_use.is_zero()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorCacheCreation {
    ephemeral_1h_input_tokens: u64,
    ephemeral_5m_input_tokens: u64,
}

impl ReviewedApiErrorCacheCreation {
    fn is_zero(&self) -> bool {
        self.ephemeral_1h_input_tokens == 0 && self.ephemeral_5m_input_tokens == 0
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewedApiErrorServerToolUse {
    web_fetch_requests: u64,
    web_search_requests: u64,
}

impl ReviewedApiErrorServerToolUse {
    fn is_zero(&self) -> bool {
        self.web_fetch_requests == 0 && self.web_search_requests == 0
    }
}

fn is_reviewed_zero_usage_api_error(line: &[u8]) -> bool {
    serde_json::from_slice::<NoticeObject<ReviewedApiErrorEnvelope>>(line)
        .is_ok_and(|NoticeObject(envelope)| envelope.is_reviewed())
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct AssistantContentMetadata {
    code_execution_requests: u64,
    has_unknown_server_tool: bool,
}

impl AssistantContentMetadata {
    fn observe(&mut self, block: RawAssistantContentBlock) {
        if block.block_type.as_deref() != Some("server_tool_use") {
            return;
        }
        let Some(name) = block
            .name
            .filter(|value| value.len() <= MAX_CONTENT_METADATA_BYTES)
        else {
            self.has_unknown_server_tool = true;
            return;
        };
        match name.as_str() {
            "code_execution" | "bash_code_execution" | "text_editor_code_execution" => {
                self.code_execution_requests = self.code_execution_requests.saturating_add(1);
            }
            "web_search" | "web_fetch" => {}
            _ => self.has_unknown_server_tool = true,
        }
    }
}

impl<'de> Deserialize<'de> for AssistantContentMetadata {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_seq(AssistantContentVisitor)
    }
}

struct AssistantContentVisitor;

impl<'de> Visitor<'de> for AssistantContentVisitor {
    type Value = AssistantContentMetadata;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a bounded list of assistant content blocks")
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut metadata = AssistantContentMetadata::default();
        for _ in 0..MAX_ASSISTANT_CONTENT_BLOCKS {
            let Some(block) = sequence.next_element::<RawAssistantContentBlock>()? else {
                return Ok(metadata);
            };
            metadata.observe(block);
        }
        if sequence.next_element::<IgnoredAny>()?.is_some() {
            metadata.has_unknown_server_tool = true;
            while sequence.next_element::<IgnoredAny>()?.is_some() {}
        }
        Ok(metadata)
    }
}

#[derive(Deserialize)]
struct RawAssistantContentBlock {
    #[serde(default, rename = "type")]
    block_type: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

fn normalized_modifier(value: Option<String>) -> Option<String> {
    match value {
        None => None,
        Some(value)
            if !value.is_empty()
                && value.len() <= 32
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || matches!(byte, b'-' | b'_')) =>
        {
            Some(value)
        }
        Some(_) => Some(INVALID_PRICING_MODIFIER.to_owned()),
    }
}

fn normalized_inference_geo(value: Option<String>) -> Option<String> {
    match value.as_deref() {
        Some("") => None,
        _ => normalized_modifier(value),
    }
}

fn reviewed_claude_code_version(value: &str) -> bool {
    REVIEWED_CLAUDE_CODE_VERSIONS.contains(&value)
}

fn valid_provider_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 160
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn valid_model_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn dedupe_key(provider_identifier: &str, salt: &[u8; 32]) -> String {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let hashes = [
        0x243f6a8885a308d3,
        0x13198a2e03707344,
        0xa4093822299f31d0,
        0x082efa98ec4e6c89,
    ]
    .map(|domain| {
        salt.iter()
            .copied()
            .chain(provider_identifier.bytes())
            .fold(OFFSET ^ domain, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(PRIME)
            })
    });
    format!(
        "tg-dedupe-v1:{:016x}{:016x}{:016x}{:016x}",
        hashes[0], hashes[1], hashes[2], hashes[3]
    )
}

fn byte_fingerprint(bytes: &[u8]) -> String {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let hashes = [
        0x243f6a8885a308d3,
        0x13198a2e03707344,
        0xa4093822299f31d0,
        0x082efa98ec4e6c89,
    ]
    .map(|domain| {
        bytes.iter().copied().fold(OFFSET ^ domain, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(PRIME)
        })
    });
    format!(
        "tg-anchor-v1:{:016x}{:016x}{:016x}{:016x}",
        hashes[0], hashes[1], hashes[2], hashes[3]
    )
}

fn composite_pricing_basis(pricing_bases: BTreeSet<String>) -> Option<String> {
    if pricing_bases.is_empty() {
        return None;
    }
    let basis_count = pricing_bases.len();
    let canonical = pricing_bases.into_iter().collect::<Vec<_>>().join(" + ");
    if canonical.len() <= MAX_PRICING_BASIS_BYTES {
        return Some(canonical);
    }
    let bounded = format!(
        "composite-v1:{basis_count}:{}",
        byte_fingerprint(canonical.as_bytes())
    );
    debug_assert!(bounded.len() <= MAX_PRICING_BASIS_BYTES);
    Some(bounded)
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct LocalUsageObservation {
    daily_usage: BTreeMap<Date, DailyUsageEvidence>,
    daily_cost: BTreeMap<Date, DailyCostEvidence>,
    pub(super) top_model_usage: Option<TopModelUsage>,
    pricing_basis: Option<String>,
    scan_status: UsageScanStatus,
    latest_pending_modified_at: Option<OffsetDateTime>,
    latest_error_modified_at: Option<OffsetDateTime>,
    scan_scope_known: bool,
    transcript_source_present: bool,
    aggregate_changed: bool,
    daily_corrections: BTreeMap<Date, ProviderCorrection>,
    pub(super) correction: Option<ProviderCorrection>,
}

impl LocalUsageObservation {
    fn period_scan_status(&self, today: Date, length: i64) -> UsageScanStatus {
        let period_start = (today - Duration::days(length - 1)).midnight().assume_utc();
        if !self.scan_scope_known {
            return self.scan_status;
        }
        if self
            .latest_pending_modified_at
            .is_some_and(|modified_at| modified_at >= period_start)
        {
            return UsageScanStatus::Indexing;
        }
        if self
            .latest_error_modified_at
            .is_some_and(|modified_at| modified_at >= period_start)
        {
            return UsageScanStatus::Unavailable;
        }
        UsageScanStatus::Complete
    }
}

pub(super) fn project_usage_periods(
    local: Option<&LocalUsageObservation>,
    now: OffsetDateTime,
) -> UsagePeriods {
    let evidence = provider_usage_evidence(local, now);
    calculate_usage_periods(&evidence, now)
}

fn provider_usage_evidence(
    local: Option<&LocalUsageObservation>,
    now: OffsetDateTime,
) -> ProviderUsageEvidence {
    let today = utc_ranking_day(now);
    ProviderUsageEvidence {
        provider_reported_tokens: None,
        provider_observed_at: None,
        provider_observed_at_by_day: BTreeMap::new(),
        local_usage_evidence: local.map_or_else(BTreeMap::new, |local| local.daily_usage.clone()),
        local_cost_evidence: local.map_or_else(BTreeMap::new, |local| local.daily_cost.clone()),
        local_evidence_available: local.is_some(),
        local_observed_at: local.map(|_| now),
        pricing_basis: local.and_then(|local| local.pricing_basis.clone()),
        scan_status: local.map_or(UsageScanStatus::Unavailable, |local| local.scan_status),
        today_scan_status: local.map_or(UsageScanStatus::Unavailable, |local| {
            local.period_scan_status(today, 1)
        }),
        seven_day_scan_status: local.map_or(UsageScanStatus::Unavailable, |local| {
            local.period_scan_status(today, 7)
        }),
        thirty_day_scan_status: local.map_or(UsageScanStatus::Unavailable, |local| {
            local.period_scan_status(today, 30)
        }),
    }
}

pub(super) fn scan_local_usage(
    database_path: Option<&Path>,
    now: OffsetDateTime,
) -> Option<LocalUsageObservation> {
    let path = database_path?;
    let roots = accounts::active_roots(path, CodingProvider::Claude)
        .into_iter()
        .map(|root| {
            let probe = accounts::probe_directory(path, &root);
            (root, probe)
        })
        .collect::<Vec<_>>();
    if roots.is_empty() {
        return None;
    }
    let observation = index_local_usage_roots(path, &roots, now, DEFAULT_SCAN_BUDGET)?;
    (observation.transcript_source_present
        && (observation.scan_status == UsageScanStatus::Complete || observation.aggregate_changed))
        .then_some(observation)
}

#[cfg(test)]
fn scan_local_usage_at(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Option<LocalUsageObservation> {
    let observation = index_local_usage_at(database_path, config_root, probe_directory, now)?;
    (observation.transcript_source_present
        && (observation.scan_status == UsageScanStatus::Complete || observation.aggregate_changed))
        .then_some(observation)
}

fn utc_ranking_day(timestamp: OffsetDateTime) -> Date {
    timestamp.to_offset(UtcOffset::UTC).date()
}

fn parse_ranking_day(value: &str) -> Result<Date, ()> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(());
    }
    let year = value.get(0..4).ok_or(())?.parse::<i32>().map_err(|_| ())?;
    let month = value.get(5..7).ok_or(())?.parse::<u8>().map_err(|_| ())?;
    let day = value.get(8..10).ok_or(())?.parse::<u8>().map_err(|_| ())?;
    Date::from_calendar_date(year, time::Month::try_from(month).map_err(|_| ())?, day)
        .map_err(|_| ())
}

fn to_i64(value: u64) -> Result<i64, ()> {
    i64::try_from(value).map_err(|_| ())
}

fn from_i64(value: i64) -> Result<u64, ()> {
    u64::try_from(value).map_err(|_| ())
}

pub(crate) fn usage_index_schema_version(connection: &Connection) -> Result<i64, ()> {
    let exists = connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM sqlite_master
               WHERE type = 'table' AND name = 'touchgrassbar_schema_versions'
             )",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|_| ())?;
    if !exists {
        return Ok(0);
    }
    connection
        .query_row(
            "SELECT version FROM touchgrassbar_schema_versions WHERE module = ?1",
            [USAGE_INDEX_SCHEMA_MODULE],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map(|version| version.unwrap_or(0))
        .map_err(|_| ())
}

fn daily_usage_optional_columns(connection: &Connection) -> Result<(bool, bool, bool), ()> {
    let mut statement = connection
        .prepare("PRAGMA table_info(claude_usage_daily)")
        .map_err(|_| ())?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| ())?;
    let mut has_provenance = false;
    let mut has_source_revision = false;
    let mut has_cost_modeled = false;
    for column in columns {
        match column.map_err(|_| ())?.as_str() {
            "correction_provenance" => has_provenance = true,
            "correction_source_revision" => has_source_revision = true,
            "cost_modeled" => has_cost_modeled = true,
            _ => {}
        }
    }
    Ok((has_provenance, has_source_revision, has_cost_modeled))
}

fn supersede_edges_have_aggregate_applied(connection: &Connection) -> Result<bool, ()> {
    let mut statement = connection
        .prepare("PRAGMA table_info(claude_usage_message_supersedes)")
        .map_err(|_| ())?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|_| ())?;
    for column in columns {
        if column.map_err(|_| ())? == "aggregate_applied" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn usage_index_backup_path(path: &Path, source_version: i64) -> PathBuf {
    path.with_extension(format!("sqlite3.claude-usage-v{source_version}.backup"))
}

fn usage_index_backup_partial_path(path: &Path, source_version: i64) -> PathBuf {
    path.with_extension(format!(
        "sqlite3.claude-usage-v{source_version}.backup.partial"
    ))
}

fn usage_index_backup_is_valid(connection: &Connection, source_version: i64) -> Result<bool, ()> {
    let integrity = connection
        .query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))
        .map_err(|_| ())?;
    Ok(integrity == "ok" && usage_index_schema_version(connection)? == source_version)
}

fn backup_usage_index_before_migration(
    connection: &Connection,
    path: &Path,
    source_version: i64,
) -> Result<(), ()> {
    let backup_path = usage_index_backup_path(path, source_version);
    if backup_path.exists() {
        let valid =
            Connection::open_with_flags(&backup_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .ok()
                .and_then(|backup| usage_index_backup_is_valid(&backup, source_version).ok())
                .unwrap_or(false);
        if valid {
            return Ok(());
        }
        fs::remove_file(&backup_path).map_err(|_| ())?;
    }
    let partial_path = usage_index_backup_partial_path(path, source_version);
    if partial_path.exists() {
        fs::remove_file(&partial_path).map_err(|_| ())?;
    }
    connection
        .backup(rusqlite::MAIN_DB, &partial_path, None)
        .map_err(|_| ())?;
    let backup =
        Connection::open_with_flags(&partial_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| ())?;
    if !usage_index_backup_is_valid(&backup, source_version)? {
        return Err(());
    }
    drop(backup);
    fs::File::open(&partial_path)
        .and_then(|file| file.sync_all())
        .map_err(|_| ())?;
    fs::rename(&partial_path, &backup_path).map_err(|_| ())?;
    let parent = backup_path.parent().ok_or(())?;
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| ())
}

fn ensure_index_schema(connection: &mut Connection, database_path: &Path) -> Result<(), ()> {
    connection
        .busy_timeout(StdDuration::from_secs(2))
        .map_err(|_| ())?;
    connection
        .execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|_| ())?;
    let source_version = usage_index_schema_version(connection)?;
    if source_version > USAGE_INDEX_SCHEMA_VERSION {
        return Err(());
    }
    if source_version == USAGE_INDEX_SCHEMA_VERSION {
        return Ok(());
    }
    backup_usage_index_before_migration(connection, database_path, source_version)?;
    let transaction = connection.transaction().map_err(|_| ())?;
    crate::providers::contributions::install_schema(&transaction).map_err(|_| ())?;
    // Older frames cannot provide an upload key before the parser reads
    // them again. Preserve their salted identity and existing daily totals.
    if source_version > 0
        && !transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('claude_usage_messages')
                 WHERE name='work_key')",
                [],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|_| ())?
    {
        transaction
            .execute_batch("ALTER TABLE claude_usage_messages ADD COLUMN work_key TEXT;")
            .map_err(|_| ())?;
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS claude_usage_frame_sources (
                frame_key TEXT NOT NULL,
                path TEXT NOT NULL,
                PRIMARY KEY(frame_key, path),
                FOREIGN KEY(frame_key) REFERENCES claude_usage_frames(frame_key) ON DELETE CASCADE
             ) STRICT;",
        )
        .map_err(|_| ())?;
    if matches!(source_version, 7 | 8) {
        transaction
            .execute(
                "UPDATE touchgrassbar_schema_versions SET version = ?2 WHERE module = ?1",
                params![USAGE_INDEX_SCHEMA_MODULE, USAGE_INDEX_SCHEMA_VERSION],
            )
            .map_err(|_| ())?;
        return transaction.commit().map_err(|_| ());
    }
    transaction
        .execute_batch(
            "CREATE TABLE IF NOT EXISTS touchgrassbar_schema_versions (
               module TEXT PRIMARY KEY,
               version INTEGER NOT NULL CHECK (version >= 1)
             );
             CREATE TABLE IF NOT EXISTS claude_usage_index_meta (
               key TEXT PRIMARY KEY NOT NULL,
               value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS claude_usage_files (
               path TEXT PRIMARY KEY NOT NULL,
               file_identity TEXT NOT NULL,
               size_bytes INTEGER NOT NULL,
               modified_ns INTEGER NOT NULL,
               parsed_offset INTEGER NOT NULL,
               resume_anchor TEXT,
               parser_version INTEGER NOT NULL,
               completion_state TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS claude_usage_messages (
               frame_key TEXT PRIMARY KEY NOT NULL,
               supersedes_frame_key TEXT,
               message_key TEXT NOT NULL,
               day TEXT NOT NULL,
               observed_at TEXT NOT NULL,
               model TEXT NOT NULL,
               input_tokens INTEGER NOT NULL,
               cache_creation_input_tokens INTEGER NOT NULL,
               cache_read_input_tokens INTEGER NOT NULL,
               output_tokens INTEGER NOT NULL,
               cache_creation_5m_input_tokens INTEGER,
               cache_creation_1h_input_tokens INTEGER,
               service_tier TEXT,
               inference_geo TEXT,
               speed TEXT,
               web_search_requests INTEGER,
               web_fetch_requests INTEGER,
               code_execution_requests INTEGER,
               has_unknown_paid_server_tool INTEGER NOT NULL,
               observed_tokens INTEGER NOT NULL,
               complete INTEGER NOT NULL,
               parser_version INTEGER NOT NULL,
               work_key TEXT
             );
             CREATE INDEX IF NOT EXISTS claude_usage_messages_by_day
               ON claude_usage_messages(day);
             CREATE INDEX IF NOT EXISTS claude_usage_messages_by_message
               ON claude_usage_messages(message_key);
             CREATE INDEX IF NOT EXISTS claude_usage_messages_by_superseded_frame
               ON claude_usage_messages(supersedes_frame_key);
             CREATE TABLE IF NOT EXISTS claude_usage_frames (
               frame_key TEXT PRIMARY KEY NOT NULL,
               day TEXT NOT NULL,
               observed_at TEXT NOT NULL,
               parser_version INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS claude_usage_frames_by_day
               ON claude_usage_frames(day);
             INSERT OR IGNORE INTO claude_usage_frames(
               frame_key, day, observed_at, parser_version
             )
             SELECT frame_key, day, observed_at, parser_version
             FROM claude_usage_messages;
             CREATE TABLE IF NOT EXISTS claude_usage_message_supersedes (
               replacement_frame_key TEXT NOT NULL,
               superseded_frame_key TEXT NOT NULL,
               parser_version INTEGER NOT NULL,
               PRIMARY KEY(replacement_frame_key, superseded_frame_key),
               FOREIGN KEY(replacement_frame_key)
                 REFERENCES claude_usage_messages(frame_key) ON DELETE CASCADE
             );
             CREATE INDEX IF NOT EXISTS claude_usage_supersedes_by_superseded_frame
               ON claude_usage_message_supersedes(superseded_frame_key, parser_version);
             INSERT OR IGNORE INTO claude_usage_message_supersedes(
               replacement_frame_key, superseded_frame_key, parser_version
             )
             SELECT frame_key, supersedes_frame_key, parser_version
             FROM claude_usage_messages
             WHERE supersedes_frame_key IS NOT NULL;
             DROP INDEX IF EXISTS claude_usage_supersedes_by_superseded_frame;
             DROP TABLE IF EXISTS claude_usage_message_supersedes_next;
             CREATE TABLE claude_usage_message_supersedes_next (
               replacement_frame_key TEXT NOT NULL,
               superseded_frame_key TEXT NOT NULL,
               parser_version INTEGER NOT NULL,
               PRIMARY KEY(replacement_frame_key, superseded_frame_key),
               FOREIGN KEY(replacement_frame_key)
                 REFERENCES claude_usage_frames(frame_key) ON DELETE CASCADE
             );
             INSERT OR IGNORE INTO claude_usage_message_supersedes_next(
               replacement_frame_key, superseded_frame_key, parser_version
             )
             SELECT replacement_frame_key, superseded_frame_key, parser_version
             FROM claude_usage_message_supersedes;
             DROP TABLE claude_usage_message_supersedes;
             ALTER TABLE claude_usage_message_supersedes_next
               RENAME TO claude_usage_message_supersedes;
             CREATE INDEX claude_usage_supersedes_by_superseded_frame
               ON claude_usage_message_supersedes(superseded_frame_key, parser_version);
             CREATE TABLE IF NOT EXISTS claude_usage_daily (
               day TEXT PRIMARY KEY NOT NULL,
               observed_tokens INTEGER NOT NULL,
               coverage TEXT NOT NULL CHECK (coverage IN ('complete', 'partial')),
               observed_through TEXT NOT NULL,
               revision INTEGER NOT NULL CHECK (revision >= 1),
               priced_tokens INTEGER NOT NULL DEFAULT 0,
               cost_usd REAL,
               cost_modeled INTEGER NOT NULL DEFAULT 0 CHECK (cost_modeled IN (0, 1)),
               pricing_basis TEXT,
               pricing_fingerprint TEXT,
               correction_provenance TEXT,
               correction_source_revision INTEGER,
               CHECK (
                 (
                   correction_provenance IS NULL
                   AND correction_source_revision IS NULL
                 ) OR (
                   correction_provenance = 'parser-correction'
                   AND correction_source_revision >= 1
                   AND correction_source_revision <= revision
                 )
               )
             );",
        )
        .map_err(|_| ())?;
    let (has_provenance, has_source_revision, has_cost_modeled) =
        daily_usage_optional_columns(&transaction)?;
    if !has_provenance {
        transaction
            .execute_batch(
                "ALTER TABLE claude_usage_daily
                 ADD COLUMN correction_provenance TEXT CHECK (
                   correction_provenance IS NULL
                   OR correction_provenance = 'parser-correction'
                 );",
            )
            .map_err(|_| ())?;
    }
    if !has_source_revision {
        // A legacy marker has no exact source revision. Clear it instead of
        // deriving provenance from the current aggregate revision.
        transaction
            .execute(
                "UPDATE claude_usage_daily SET correction_provenance = NULL",
                [],
            )
            .map_err(|_| ())?;
        transaction
            .execute_batch(
                "ALTER TABLE claude_usage_daily
                 ADD COLUMN correction_source_revision INTEGER CHECK (
                   (
                     correction_provenance IS NULL
                     AND correction_source_revision IS NULL
                   ) OR (
                     correction_provenance = 'parser-correction'
                     AND correction_source_revision >= 1
                     AND correction_source_revision <= revision
                   )
                 );",
            )
            .map_err(|_| ())?;
    }
    if !has_cost_modeled {
        transaction
            .execute_batch(
                "ALTER TABLE claude_usage_daily
                 ADD COLUMN cost_modeled INTEGER NOT NULL DEFAULT 0
                 CHECK (cost_modeled IN (0, 1));",
            )
            .map_err(|_| ())?;
    }
    if !supersede_edges_have_aggregate_applied(&transaction)? {
        // Existing edges predate this proof lifecycle. Mark them as consumed
        // so migration cannot create new correction authority.
        transaction
            .execute_batch(
                "ALTER TABLE claude_usage_message_supersedes
                 ADD COLUMN aggregate_applied INTEGER NOT NULL DEFAULT 1
                 CHECK (aggregate_applied IN (0, 1));",
            )
            .map_err(|_| ())?;
    }
    transaction
        .execute(
            "INSERT INTO touchgrassbar_schema_versions(module, version) VALUES(?1, ?2)
             ON CONFLICT(module) DO UPDATE SET version = excluded.version",
            params![USAGE_INDEX_SCHEMA_MODULE, USAGE_INDEX_SCHEMA_VERSION],
        )
        .map_err(|_| ())?;
    transaction.commit().map_err(|_| ())
}

pub(crate) fn prepare_database(database_path: &Path) -> Result<(), ()> {
    let mut connection = Connection::open(database_path).map_err(|_| ())?;
    ensure_index_schema(&mut connection, database_path)
}

fn salt_to_string(salt: &[u8; 32]) -> String {
    salt.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn salt_from_string(value: &str) -> Option<[u8; 32]> {
    if value.len() != 64 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let mut salt = [0_u8; 32];
    for (index, byte) in salt.iter_mut().enumerate() {
        *byte = u8::from_str_radix(value.get(index * 2..index * 2 + 2)?, 16).ok()?;
    }
    Some(salt)
}

fn load_or_create_dedupe_salt(connection: &Connection) -> Result<[u8; 32], ()> {
    let stored = connection
        .query_row(
            "SELECT value FROM claude_usage_index_meta WHERE key = 'dedupe_salt_v1'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    if let Some(stored) = stored {
        return salt_from_string(&stored).ok_or(());
    }
    let mut salt = [0_u8; 32];
    getrandom::fill(&mut salt).map_err(|_| ())?;
    connection
        .execute(
            "INSERT INTO claude_usage_index_meta(key, value) VALUES('dedupe_salt_v1', ?1)",
            [salt_to_string(&salt)],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    Ok(salt)
}

#[derive(Clone, Debug)]
struct StoredFileSummary {
    identity: String,
    size: u64,
    modified_ns: i64,
    parsed_offset: u64,
    resume_anchor: Option<String>,
    parser_version: i64,
    completion_state: String,
}

impl StoredFileSummary {
    fn needs_work(&self, identity: &str, size: u64, modified_ns: i64) -> bool {
        self.identity != identity
            || self.size != size
            || self.modified_ns != modified_ns
            || self.parser_version != TRANSCRIPT_PARSER_VERSION
            || (self.completion_state != "complete"
                && !(self.completion_state == "error" && self.parsed_offset == size))
    }
}

fn prepare_transcript_replay(connection: &mut Connection) -> Result<(), ()> {
    let transaction = connection.transaction().map_err(|_| ())?;
    // Recheck rejected notices once, even on clients that already ran v2.
    let inserted = transaction.execute(
        "INSERT OR IGNORE INTO claude_usage_index_meta(key, value) VALUES('error_diagnostic_replay_v3', '1')", [],
    ).map_err(|_| ())?;
    if inserted > 0 {
        transaction.execute(
            "UPDATE claude_usage_files SET parsed_offset = 0, resume_anchor = NULL, completion_state = 'indexing' WHERE completion_state = 'error'", [],
        ).map_err(|_| ())?;
    }
    // Replay old files once under the normal scan budget. Keep offsets and
    // parser versions so a missing file cannot invalidate retained totals.
    let inserted = transaction.execute(
        "INSERT OR IGNORE INTO claude_usage_index_meta(key, value) VALUES('frame_source_replay_v1', '1')", [],
    ).map_err(|_| ())?;
    if inserted > 0 {
        transaction.execute(
            "UPDATE claude_usage_files SET file_identity = 'source-replay', resume_anchor = NULL", [],
        ).map_err(|_| ())?;
    }
    transaction.commit().map_err(|_| ())
}

fn load_file_summaries(connection: &Connection) -> Result<BTreeMap<String, StoredFileSummary>, ()> {
    connection
        .prepare(
            "SELECT path, file_identity, size_bytes, modified_ns, parsed_offset,
                    resume_anchor, parser_version, completion_state
             FROM claude_usage_files",
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                StoredFileSummary {
                    identity: row.get(1)?,
                    size: from_i64(row.get(2)?).map_err(|_| rusqlite::Error::InvalidQuery)?,
                    modified_ns: row.get(3)?,
                    parsed_offset: from_i64(row.get(4)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    resume_anchor: row.get(5)?,
                    parser_version: row.get(6)?,
                    completion_state: row.get(7)?,
                },
            ))
        })
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?
        .collect::<Result<BTreeMap<_, _>, _>>()
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })
}

fn file_modified_ns(metadata: &fs::Metadata) -> Result<i64, ()> {
    let duration = metadata
        .modified()
        .map_err(|_| ())?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| ())?;
    i64::try_from(duration.as_nanos()).map_err(|_| ())
}

#[cfg(unix)]
fn file_identity(metadata: &fs::Metadata) -> String {
    use std::os::unix::fs::MetadataExt;
    format!("{}:{}", metadata.dev(), metadata.ino())
}

#[cfg(not(unix))]
fn file_identity(metadata: &fs::Metadata) -> String {
    format!("{}", metadata.len())
}

fn file_resume_anchor(path: &Path, indexed_bytes: u64) -> Result<Option<String>, ()> {
    if indexed_bytes == 0 {
        return Ok(None);
    }
    let sample_length = RESUME_ANCHOR_BYTES.min(indexed_bytes);
    let starts = BTreeSet::from([
        0,
        indexed_bytes / 4,
        indexed_bytes / 2,
        indexed_bytes.saturating_mul(3) / 4,
        indexed_bytes.saturating_sub(sample_length),
    ])
    .into_iter()
    .map(|start| start.min(indexed_bytes.saturating_sub(sample_length)))
    .collect::<BTreeSet<_>>();
    let mut file = fs::File::open(path).map_err(|_| ())?;
    let mut samples = Vec::new();
    for start in starts {
        file.seek(SeekFrom::Start(start)).map_err(|_| ())?;
        let length = sample_length.min(indexed_bytes.saturating_sub(start));
        let mut sample = vec![0_u8; usize::try_from(length).map_err(|_| ())?];
        file.read_exact(&mut sample).map_err(|_| ())?;
        samples.extend_from_slice(&start.to_le_bytes());
        samples.extend_from_slice(&length.to_le_bytes());
        samples.extend_from_slice(&sample);
    }
    Ok(Some(format!(
        "{indexed_bytes}:{}",
        byte_fingerprint(&samples)
    )))
}

fn collect_transcript_files(
    root: &Path,
    files: &mut Vec<PathBuf>,
    started: Instant,
    max_millis: u128,
) -> Result<(), ()> {
    let mut pending = vec![(root.to_path_buf(), 0_u8)];
    while let Some((directory, depth)) = pending.pop() {
        if depth > 32 || files.len() >= 100_000 || started.elapsed().as_millis() >= max_millis {
            return Err(());
        }
        let entries =
            fs::read_dir(directory).map_err(|_| parser_failure(ParserReason::ReadFailed))?;
        for entry in entries {
            if started.elapsed().as_millis() >= max_millis {
                return Err(());
            }
            let entry = entry.map_err(|_| parser_failure(ParserReason::ReadFailed))?;
            let file_type = entry
                .file_type()
                .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                pending.push((entry.path(), depth.saturating_add(1)));
            } else if file_type.is_file()
                && entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "jsonl")
            {
                files.push(entry.path());
            }
        }
    }
    Ok(())
}

#[derive(Clone)]
struct StoredMessage {
    work_key: Option<String>,
    day: Date,
    observed_at: OffsetDateTime,
    model: String,
    usage: ClaudeTokenUsage,
    pricing: ClaudePricingMetadata,
    observed_tokens: u64,
    details_retained: bool,
    complete: bool,
    // Rebuilt from retained copies on each read. A later valid stream update
    // cannot erase a conflict between other copies of this response.
    conflicting_copies: bool,
}

fn execute_transcript_write(
    connection: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<usize, ()> {
    connection
        .prepare_cached(sql)
        .and_then(|mut statement| statement.execute(params))
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })
}

fn chart_root_key(root: &Path) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()))
}

fn store_frame(
    transaction: &rusqlite::Transaction<'_>,
    frame: &NormalizedFrame,
    source: &str,
) -> Result<(), ()> {
    let changed = execute_transcript_write(
        transaction,
        "INSERT INTO claude_usage_frames(frame_key, day, observed_at, parser_version)
             VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(frame_key) DO UPDATE SET
               day=excluded.day,
               observed_at=excluded.observed_at,
               parser_version=excluded.parser_version
             WHERE claude_usage_frames.parser_version != excluded.parser_version",
        params![
            frame.frame_key,
            frame.day.to_string(),
            frame.observed_at.format(&Rfc3339).map_err(|_| ())?,
            TRANSCRIPT_PARSER_VERSION,
        ],
    )?;
    // A copy can add a new account even when the frame already exists.
    execute_transcript_write(
        transaction,
        "INSERT OR IGNORE INTO claude_usage_frame_sources(frame_key, path) VALUES(?1, ?2)",
        params![frame.frame_key, source],
    )?;
    if changed == 0 {
        return Ok(());
    }
    execute_transcript_write(
        transaction,
        "DELETE FROM claude_usage_message_supersedes
             WHERE replacement_frame_key = ?1",
        [&frame.frame_key],
    )?;
    for superseded_frame_key in &frame.supersedes_frame_keys {
        execute_transcript_write(
            transaction,
            "INSERT OR IGNORE INTO claude_usage_message_supersedes(
                   replacement_frame_key, superseded_frame_key, parser_version,
                   aggregate_applied
                 ) VALUES(?1, ?2, ?3, 0)",
            params![
                frame.frame_key,
                superseded_frame_key,
                TRANSCRIPT_PARSER_VERSION
            ],
        )?;
    }
    Ok(())
}

const TRANSCRIPT_WRITE_BATCH_SIZE: usize = 64;

enum PendingFrame {
    Frame(NormalizedFrame),
    Message(Box<NormalizedMessage>),
}

// Keep file I/O and parsing outside the write transaction. Only advance the
// file checkpoint after every batch is durable. Replays use stable frame keys.
fn flush_frames(
    connection: &Connection,
    source: &str,
    pending: &mut Vec<PendingFrame>,
) -> Result<(), ()> {
    if pending.is_empty() {
        return Ok(());
    }
    let transaction = connection.unchecked_transaction().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })?;
    for item in pending.drain(..) {
        match item {
            PendingFrame::Frame(frame) => store_frame(&transaction, &frame, source)?,
            PendingFrame::Message(message) => store_message(&transaction, *message, source)?,
        }
    }
    transaction.commit().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })
}

fn store_message(
    transaction: &rusqlite::Transaction<'_>,
    message: NormalizedMessage,
    source: &str,
) -> Result<(), ()> {
    let observed_tokens = message.usage.observed_tokens().ok_or(())?;
    store_frame(
        transaction,
        &NormalizedFrame {
            frame_key: message.frame_key.clone(),
            supersedes_frame_keys: message.supersedes_frame_keys.clone(),
            day: message.day,
            observed_at: message.observed_at,
        },
        source,
    )?;
    execute_transcript_write(
        transaction,
        "INSERT INTO claude_usage_messages(
               frame_key, supersedes_frame_key, message_key, day, observed_at, model, input_tokens,
               cache_creation_input_tokens, cache_read_input_tokens, output_tokens,
               cache_creation_5m_input_tokens, cache_creation_1h_input_tokens,
               service_tier, inference_geo, speed, web_search_requests,
               web_fetch_requests, code_execution_requests, has_unknown_paid_server_tool,
               observed_tokens, complete, parser_version, work_key
             ) VALUES(
               ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11,
               ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23
             )
             ON CONFLICT(frame_key) DO UPDATE SET
               supersedes_frame_key=NULL,
               message_key=excluded.message_key,
               work_key=excluded.work_key,
               day=excluded.day,
               observed_at=excluded.observed_at,
               model=excluded.model,
               input_tokens=excluded.input_tokens,
               cache_creation_input_tokens=excluded.cache_creation_input_tokens,
               cache_read_input_tokens=excluded.cache_read_input_tokens,
               output_tokens=excluded.output_tokens,
               cache_creation_5m_input_tokens=excluded.cache_creation_5m_input_tokens,
               cache_creation_1h_input_tokens=excluded.cache_creation_1h_input_tokens,
               service_tier=excluded.service_tier,
               inference_geo=excluded.inference_geo,
               speed=excluded.speed,
               web_search_requests=excluded.web_search_requests,
               web_fetch_requests=excluded.web_fetch_requests,
               code_execution_requests=excluded.code_execution_requests,
               has_unknown_paid_server_tool=excluded.has_unknown_paid_server_tool,
               observed_tokens=excluded.observed_tokens,
               complete=excluded.complete,
               parser_version=excluded.parser_version
             WHERE claude_usage_messages.parser_version != excluded.parser_version",
        params![
            message.frame_key,
            Option::<String>::None,
            message.message_key,
            message.day.to_string(),
            message.observed_at.format(&Rfc3339).map_err(|_| {
                failure_capture::database_connection_failure(transaction, "claude-usage-index")
            })?,
            message.model,
            to_i64(message.usage.input)?,
            to_i64(message.usage.cache_creation_input)?,
            to_i64(message.usage.cache_read_input)?,
            to_i64(message.usage.output)?,
            message
                .usage
                .cache_creation_5m_input
                .map(to_i64)
                .transpose()?,
            message
                .usage
                .cache_creation_1h_input
                .map(to_i64)
                .transpose()?,
            message.pricing.service_tier,
            message.pricing.inference_geo,
            message.pricing.speed,
            message
                .pricing
                .web_search_requests
                .map(to_i64)
                .transpose()?,
            message.pricing.web_fetch_requests.map(to_i64).transpose()?,
            message
                .pricing
                .code_execution_requests
                .map(to_i64)
                .transpose()?,
            message.pricing.has_unknown_paid_server_tool,
            to_i64(observed_tokens)?,
            message.complete,
            TRANSCRIPT_PARSER_VERSION,
            message.work_key,
        ],
    )?;
    Ok(())
}

struct FileScanContext<'a> {
    connection: &'a Connection,
    dedupe_salt: &'a [u8; 32],
    cutoff: Date,
    today: Date,
    started: Instant,
    max_millis: u128,
}

fn index_file(
    context: &FileScanContext<'_>,
    path: &Path,
    source: &str,
    stored: Option<&StoredFileSummary>,
    remaining_bytes: &mut u64,
) -> Result<bool, ()> {
    failure_capture::file_seen();
    let metadata = fs::metadata(path).map_err(|_| parser_failure(ParserReason::ReadFailed))?;
    if !metadata.is_file() {
        parser_failure(ParserReason::ReadFailed);
        return Err(());
    }
    let identity = file_identity(&metadata);
    let modified_ns = file_modified_ns(&metadata)?;
    let size = metadata.len();
    let resume_anchor_matches = stored.is_some_and(|stored| {
        stored.resume_anchor.is_some()
            && file_resume_anchor(path, stored.parsed_offset)
                .ok()
                .flatten()
                == stored.resume_anchor
    });
    let can_resume = stored.is_some_and(|stored| {
        stored.identity == identity
            && stored.parser_version == TRANSCRIPT_PARSER_VERSION
            && size >= stored.parsed_offset
            && (size > stored.size || modified_ns == stored.modified_ns)
            && resume_anchor_matches
    });
    let mut parsed_offset = stored
        .filter(|_| can_resume)
        .map_or(0, |stored| stored.parsed_offset);
    let mut parser_complete = stored
        .filter(|_| can_resume)
        .is_none_or(|stored| stored.completion_state != "error");
    let mut file = fs::File::open(path).map_err(|_| parser_failure(ParserReason::ReadFailed))?;
    // Normal checkpoints stop after a newline. A checkpoint inside a line can
    // only come from bounded discard of an oversized rejected record.
    let mut discarding_overlong_line = false;
    if can_resume && parsed_offset > 0 {
        file.seek(SeekFrom::Start(parsed_offset - 1))
            .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
        let mut previous_byte = [0_u8; 1];
        file.read_exact(&mut previous_byte)
            .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
        discarding_overlong_line = previous_byte[0] != b'\n';
        parser_complete &= !discarding_overlong_line;
    }
    file.seek(SeekFrom::Start(parsed_offset))
        .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
    let mut reader = BufReader::new(file);
    let mut pending = Vec::new();
    while parsed_offset < size
        && *remaining_bytes > 0
        && context.started.elapsed().as_millis() < context.max_millis
    {
        if discarding_overlong_line {
            let mut discarded = Vec::new();
            let allowance = (*remaining_bytes).min(64 * 1024);
            let read = reader
                .by_ref()
                .take(allowance)
                .read_until(b'\n', &mut discarded)
                .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
            if read == 0 {
                break;
            }
            let read = u64::try_from(read).map_err(|_| ())?;
            parsed_offset = parsed_offset.checked_add(read).ok_or(())?;
            *remaining_bytes = remaining_bytes.saturating_sub(read);
            discarding_overlong_line = !discarded.ends_with(b"\n");
            continue;
        }
        let read_limit = (*remaining_bytes).min((MAX_TRANSCRIPT_LINE_BYTES as u64) + 1);
        let mut line = Vec::new();
        let bytes = reader
            .by_ref()
            .take(read_limit)
            .read_until(b'\n', &mut line)
            .map_err(|_| parser_failure(ParserReason::ReadFailed))?;
        if bytes == 0 {
            break;
        }
        let bytes = u64::try_from(bytes).map_err(|_| ())?;
        let ends_with_newline = line.ends_with(b"\n");
        if !ends_with_newline {
            if line.len() <= MAX_TRANSCRIPT_LINE_BYTES {
                break;
            }
            parser_failure(ParserReason::RecordTooLarge);
            failure_capture::record_rejected();
            parser_complete = false;
            parsed_offset = parsed_offset.checked_add(bytes).ok_or(())?;
            *remaining_bytes = remaining_bytes.saturating_sub(bytes);
            discarding_overlong_line = true;
            continue;
        }
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        parsed_offset = parsed_offset.checked_add(bytes).ok_or(())?;
        *remaining_bytes = remaining_bytes.saturating_sub(bytes);
        if line.is_empty() {
            continue;
        }
        match parse_transcript_line(&line, context.dedupe_salt) {
            TranscriptLineOutcome::Ignored => {}
            TranscriptLineOutcome::Invalid => parser_complete = false,
            TranscriptLineOutcome::FrameOnly(frame) => {
                if frame.day >= context.cutoff && frame.day <= context.today + Duration::days(1) {
                    pending.push(PendingFrame::Frame(frame));
                }
                parser_complete = false;
            }
            TranscriptLineOutcome::Usage(message) => {
                if message.day >= context.cutoff && message.day <= context.today + Duration::days(1)
                {
                    pending.push(PendingFrame::Message(message));
                } else if message.day > context.today + Duration::days(1) {
                    parser_complete = false;
                }
            }
        }
        if pending.len() == TRANSCRIPT_WRITE_BATCH_SIZE {
            flush_frames(context.connection, source, &mut pending)?;
        }
    }
    flush_frames(context.connection, source, &mut pending)?;
    let completed = parsed_offset == size;
    // A byte or time boundary cannot erase a rejected record from the prefix.
    // The existing error state also records an unfinished file with a rejection.
    let completion_state = if !parser_complete {
        "error"
    } else if completed {
        "complete"
    } else {
        "indexing"
    };
    let resume_anchor = file_resume_anchor(path, parsed_offset)?;
    execute_transcript_write(
        context.connection,
        "INSERT INTO claude_usage_files(
               path, file_identity, size_bytes, modified_ns, parsed_offset, resume_anchor,
               parser_version, completion_state
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(path) DO UPDATE SET
               file_identity=excluded.file_identity,
               size_bytes=excluded.size_bytes,
               modified_ns=excluded.modified_ns,
               parsed_offset=excluded.parsed_offset,
               resume_anchor=excluded.resume_anchor,
               parser_version=excluded.parser_version,
               completion_state=excluded.completion_state",
        params![
            path.to_string_lossy(),
            identity,
            to_i64(size)?,
            modified_ns,
            to_i64(parsed_offset)?,
            resume_anchor,
            TRANSCRIPT_PARSER_VERSION,
            completion_state,
        ],
    )?;
    Ok(completed)
}

#[derive(Default)]
struct DailyAccumulator {
    observed_tokens: u64,
    complete: bool,
    observed_through: Option<OffsetDateTime>,
    priced_tokens: u64,
    cost_usd: f64,
    modeled: bool,
    pricing_rules: BTreeSet<super::pricing::PriceRule>,
}

fn is_earlier_output_snapshot(earlier: &StoredMessage, later: &StoredMessage) -> bool {
    earlier.details_retained
        && later.details_retained
        && earlier.day == later.day
        && earlier.observed_at <= later.observed_at
        && earlier.model == later.model
        && earlier.pricing == later.pricing
        && earlier.usage.input == later.usage.input
        && earlier.usage.cache_creation_input == later.usage.cache_creation_input
        && earlier.usage.cache_read_input == later.usage.cache_read_input
        && earlier.usage.cache_creation_5m_input == later.usage.cache_creation_5m_input
        && earlier.usage.cache_creation_1h_input == later.usage.cache_creation_1h_input
        && earlier.usage.output < later.usage.output
}

fn merge_provider_message(current: StoredMessage, candidate: StoredMessage) -> StoredMessage {
    let conflicting_copies = current.conflicting_copies || candidate.conflicting_copies;
    if current.day == candidate.day && current.observed_tokens == candidate.observed_tokens {
        let details_match = current.model == candidate.model
            && current.usage == candidate.usage
            && current.pricing == candidate.pricing;
        if details_match || !current.details_retained || !candidate.details_retained {
            let complete = current.complete | candidate.complete;
            let observed_at = current.observed_at.max(candidate.observed_at);
            let mut selected = if !current.details_retained && candidate.details_retained {
                candidate
            } else {
                current
            };
            selected.conflicting_copies = conflicting_copies;
            selected.complete = complete && !conflicting_copies;
            selected.observed_at = observed_at;
            return selected;
        }
    }
    let candidate_follows = is_earlier_output_snapshot(&current, &candidate);
    let current_follows = is_earlier_output_snapshot(&candidate, &current);
    let mut selected = if candidate.observed_tokens > current.observed_tokens {
        candidate
    } else {
        current
    };
    selected.conflicting_copies = conflicting_copies || !(candidate_follows || current_follows);
    selected.complete &= !selected.conflicting_copies;
    selected
}

fn load_active_provider_messages(
    connection: &Connection,
    cutoff: Date,
    today: Date,
) -> Result<Vec<StoredMessage>, ()> {
    load_provider_messages(connection, cutoff, today, None)
}

fn load_provider_messages(
    connection: &Connection,
    cutoff: Date,
    today: Date,
    sources: Option<&str>,
) -> Result<Vec<StoredMessage>, ()> {
    // The scan reads the full retained window. Keep frames in message
    // order so SQLite only sorts ties, without sorting all rows on disk.
    let mut statement = connection
        .prepare(
            "SELECT message_key, day, observed_at, model, input_tokens,
                    cache_creation_input_tokens, cache_read_input_tokens, output_tokens,
                    cache_creation_5m_input_tokens, cache_creation_1h_input_tokens,
                    service_tier, inference_geo, speed, web_search_requests,
                    web_fetch_requests, code_execution_requests, has_unknown_paid_server_tool,
                    observed_tokens, complete, work_key
             FROM claude_usage_messages AS message INDEXED BY claude_usage_messages_by_message
             WHERE parser_version = ?1 AND day >= ?2 AND day <= ?3
               AND (?4 IS NULL OR EXISTS (
                 SELECT 1 FROM claude_usage_frame_sources s
                 WHERE s.frame_key = message.frame_key AND s.path IN (SELECT value FROM json_each(?4))
               ))
               AND NOT EXISTS (
                 SELECT 1 FROM claude_usage_message_supersedes AS supersedes
                 WHERE supersedes.superseded_frame_key = message.frame_key
                   AND supersedes.parser_version = ?1
                   AND (?4 IS NULL OR EXISTS (
                     SELECT 1 FROM claude_usage_frame_sources s
                     WHERE s.frame_key = supersedes.replacement_frame_key
                       AND s.path IN (SELECT value FROM json_each(?4))
                   ))
               )
             ORDER BY message_key, frame_key",
        )
        .map_err(|_| ())?;
    let messages = statement
        .query_map(
            params![
                TRANSCRIPT_PARSER_VERSION,
                cutoff.to_string(),
                today.to_string(),
                sources
            ],
            |row| {
                let model: String = row.get(3)?;
                Ok((
                    row.get::<_, String>(0)?,
                    StoredMessage {
                        work_key: row.get(19)?,
                        day: parse_ranking_day(&row.get::<_, String>(1)?)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        observed_at: OffsetDateTime::parse(&row.get::<_, String>(2)?, &Rfc3339)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        details_retained: !model.is_empty(),
                        model,
                        usage: ClaudeTokenUsage {
                            input: from_i64(row.get(4)?)
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            cache_creation_input: from_i64(row.get(5)?)
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            cache_read_input: from_i64(row.get(6)?)
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            output: from_i64(row.get(7)?)
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            cache_creation_5m_input: row
                                .get::<_, Option<i64>>(8)?
                                .map(from_i64)
                                .transpose()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            cache_creation_1h_input: row
                                .get::<_, Option<i64>>(9)?
                                .map(from_i64)
                                .transpose()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        },
                        pricing: ClaudePricingMetadata {
                            service_tier: row.get(10)?,
                            inference_geo: row.get(11)?,
                            speed: row.get(12)?,
                            web_search_requests: row
                                .get::<_, Option<i64>>(13)?
                                .map(from_i64)
                                .transpose()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            web_fetch_requests: row
                                .get::<_, Option<i64>>(14)?
                                .map(from_i64)
                                .transpose()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            code_execution_requests: row
                                .get::<_, Option<i64>>(15)?
                                .map(from_i64)
                                .transpose()
                                .map_err(|_| rusqlite::Error::InvalidQuery)?,
                            has_unknown_paid_server_tool: row.get(16)?,
                        },
                        observed_tokens: from_i64(row.get(17)?)
                            .map_err(|_| rusqlite::Error::InvalidQuery)?,
                        complete: row.get(18)?,
                        conflicting_copies: false,
                    },
                ))
            },
        )
        .map_err(|_| ())?;
    // ORDER BY keeps each message's frames together. Reuse a single group
    // instead of building another sorted index of the entire history.
    let mut messages = messages.peekable();
    let mut provider_messages = Vec::new();
    let mut copies = Vec::new();
    while let Some(message) = messages.next() {
        let (message_key, candidate) = message.map_err(|_| ())?;
        if candidate.details_retained
            && candidate.usage.observed_tokens() != Some(candidate.observed_tokens)
        {
            return Err(());
        }
        copies.push(candidate);
        if matches!(messages.peek(), Some(Ok((next_key, _))) if next_key == &message_key) {
            continue;
        }
        // Sort by parsed time so different UTC offsets agree. Preserve the
        // frame order for ties, including conflicts between earlier copies.
        copies.sort_by_key(|copy| copy.observed_at);
        if let Some(selected) = copies.drain(..).reduce(merge_provider_message) {
            provider_messages.push(selected);
        }
    }
    Ok(provider_messages)
}

fn price_stored_message(
    catalog: &super::pricing::PricingCatalog,
    message: &StoredMessage,
) -> super::pricing::PriceDecision {
    catalog.price_message(
        &message.model,
        message.day,
        super::pricing::BillableUsage {
            input_tokens: message.usage.input,
            cache_creation_input_tokens: message.usage.cache_creation_input,
            cache_creation_5m_input_tokens: message.usage.cache_creation_5m_input,
            cache_creation_1h_input_tokens: message.usage.cache_creation_1h_input,
            cache_read_input_tokens: message.usage.cache_read_input,
            output_tokens: message.usage.output,
            service_tier: message.pricing.service_tier.as_deref(),
            inference_geo: message.pricing.inference_geo.as_deref(),
            speed: message.pricing.speed.as_deref(),
            web_search_requests: message.pricing.web_search_requests,
            web_fetch_requests: message.pricing.web_fetch_requests.unwrap_or(0),
            code_execution_requests: message.pricing.code_execution_requests,
            has_unknown_paid_server_tool: message.pricing.has_unknown_paid_server_tool,
        },
    )
}

#[derive(Clone)]
struct StoredDailyAggregate {
    observed_tokens: u64,
    coverage: String,
    observed_through: OffsetDateTime,
    revision: u64,
    priced_tokens: u64,
    cost_usd: Option<f64>,
    modeled: bool,
    pricing_basis: Option<String>,
    pricing_fingerprint: Option<String>,
    correction: Option<ProviderCorrection>,
}

fn decode_stored_correction(
    provenance: Option<String>,
    source_revision: Option<i64>,
    current_revision: u64,
) -> Result<Option<ProviderCorrection>, ()> {
    match (provenance.as_deref(), source_revision) {
        (None, None) => Ok(None),
        (Some(PARSER_CORRECTION_PROVENANCE), Some(source_revision)) => {
            let source_revision = from_i64(source_revision)?;
            if source_revision == 0 || source_revision > current_revision {
                return Err(());
            }
            Ok(Some(ProviderCorrection::ParserCorrection {
                source_revision,
            }))
        }
        _ => Err(()),
    }
}

fn load_stored_daily_aggregates(
    connection: &Connection,
    cutoff: Date,
    today: Date,
) -> Result<BTreeMap<Date, StoredDailyAggregate>, ()> {
    let mut statement = connection
        .prepare(
            "SELECT day, observed_tokens, coverage, observed_through, revision,
                    priced_tokens, cost_usd, cost_modeled, pricing_basis, pricing_fingerprint,
                    correction_provenance, correction_source_revision
             FROM claude_usage_daily
             WHERE day >= ?1 AND day <= ?2
             ORDER BY day",
        )
        .map_err(|_| ())?;
    let rows = statement
        .query_map(params![cutoff.to_string(), today.to_string()], |row| {
            let revision = from_i64(row.get(4)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok((
                parse_ranking_day(&row.get::<_, String>(0)?)
                    .map_err(|_| rusqlite::Error::InvalidQuery)?,
                StoredDailyAggregate {
                    observed_tokens: from_i64(row.get(1)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    coverage: row.get(2)?,
                    observed_through: OffsetDateTime::parse(&row.get::<_, String>(3)?, &Rfc3339)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    revision,
                    priced_tokens: from_i64(row.get(5)?)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                    cost_usd: row.get(6)?,
                    modeled: row.get(7)?,
                    pricing_basis: row.get(8)?,
                    pricing_fingerprint: row.get(9)?,
                    correction: decode_stored_correction(row.get(10)?, row.get(11)?, revision)
                        .map_err(|_| rusqlite::Error::InvalidQuery)?,
                },
            ))
        })
        .map_err(|_| ())?;
    let mut daily = BTreeMap::new();
    for row in rows {
        let (day, aggregate) = row.map_err(|_| ())?;
        daily.insert(day, aggregate);
    }
    Ok(daily)
}

// A missing transcript that the current parser read completely keeps all of its
// evidence in the index. Only a partial read or an earlier parser version
// leaves evidence that the scan cannot recover.
const UNRECOVERABLE_MISSING_FILE_CONDITION: &str = "completion_state = 'missing'
   AND (parser_version != ?1 OR parsed_offset < size_bytes)";

fn latest_unrecoverable_missing_day(connection: &Connection) -> Result<Option<Date>, ()> {
    let modified_ns = connection
        .query_row(
            &format!(
                "SELECT MAX(modified_ns) FROM claude_usage_files
                 WHERE {UNRECOVERABLE_MISSING_FILE_CONDITION}"
            ),
            [TRANSCRIPT_PARSER_VERSION],
            |row| row.get::<_, Option<i64>>(0),
        )
        .map_err(|_| ())?;
    modified_ns
        .map(|value| {
            OffsetDateTime::from_unix_timestamp_nanos(i128::from(value))
                .map(utc_ranking_day)
                .map_err(|_| ())
        })
        .transpose()
}

fn stored_usage_aggregate_parser_version(connection: &Connection) -> Result<Option<i64>, ()> {
    let stored = connection
        .query_row(
            "SELECT value FROM claude_usage_index_meta WHERE key = ?1",
            [USAGE_AGGREGATE_PARSER_VERSION_KEY],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .map_err(|_| ())?;
    stored
        .map(|value| value.parse::<i64>().map_err(|_| ()))
        .transpose()
}

fn retire_superseded_messages(
    connection: &Connection,
    cutoff: Date,
    today: Date,
) -> Result<(), ()> {
    // The superseded frame can share a message with an active copy. Retire
    // the message only when no active frame still reports that work.
    connection
        .execute(
            "INSERT INTO usage_contributions(provider, day, key, tokens, account)
         SELECT DISTINCT 'claude', old.day, old.work_key, 0, 0
         FROM claude_usage_message_supersedes edge
         JOIN claude_usage_messages old ON old.frame_key = edge.superseded_frame_key
         JOIN claude_usage_frames replacement ON replacement.frame_key = edge.replacement_frame_key
         WHERE edge.aggregate_applied = 0 AND edge.parser_version = ?1
           AND old.parser_version = ?1 AND replacement.parser_version = ?1
           AND old.day BETWEEN ?2 AND ?3 AND old.work_key IS NOT NULL
           AND NOT EXISTS (
             SELECT 1 FROM claude_usage_messages active
             WHERE active.message_key = old.message_key AND active.parser_version = ?1
               AND NOT EXISTS (
                 SELECT 1 FROM claude_usage_message_supersedes supersedes
                 WHERE supersedes.superseded_frame_key = active.frame_key
                   AND supersedes.parser_version = ?1
               )
           )
         ON CONFLICT(provider, day, key) DO UPDATE SET tokens=0, pending=1
         WHERE usage_contributions.tokens > 0",
            params![
                TRANSCRIPT_PARSER_VERSION,
                cutoff.to_string(),
                today.to_string()
            ],
        )
        .map(|_| ())
        .map_err(|_| ())
}

fn load_pending_explicit_supersede_days(
    connection: &Connection,
    cutoff: Date,
    today: Date,
) -> Result<BTreeMap<Date, OffsetDateTime>, ()> {
    let mut statement = connection
        .prepare(
            "SELECT superseded.day, replacement.observed_at
             FROM claude_usage_message_supersedes AS edge
             JOIN claude_usage_frames AS replacement
               ON replacement.frame_key = edge.replacement_frame_key
             JOIN claude_usage_messages AS superseded
               ON superseded.frame_key = edge.superseded_frame_key
             WHERE edge.parser_version = ?1
               AND edge.aggregate_applied = 0
               AND replacement.parser_version = ?1
               AND superseded.parser_version = ?1
               AND superseded.day >= ?2 AND superseded.day <= ?3",
        )
        .map_err(|_| ())?;
    let rows = statement
        .query_map(
            params![
                TRANSCRIPT_PARSER_VERSION,
                cutoff.to_string(),
                today.to_string()
            ],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|_| ())?;
    let mut corrections = BTreeMap::new();
    for row in rows {
        let (day, observed_at) = row.map_err(|_| ())?;
        let day = parse_ranking_day(&day)?;
        let observed_at = OffsetDateTime::parse(&observed_at, &Rfc3339).map_err(|_| ())?;
        corrections
            .entry(day)
            .and_modify(|current: &mut OffsetDateTime| *current = (*current).max(observed_at))
            .or_insert(observed_at);
    }
    Ok(corrections)
}

fn mark_explicit_supersede_edges_applied(
    connection: &Connection,
    cutoff: Date,
    today: Date,
) -> Result<(), ()> {
    connection
        .execute(
            "UPDATE claude_usage_message_supersedes AS edge
             SET aggregate_applied = 1
             WHERE edge.parser_version = ?1
               AND edge.aggregate_applied = 0
               AND EXISTS (
                 SELECT 1
                 FROM claude_usage_frames AS replacement
                 JOIN claude_usage_messages AS superseded
                   ON superseded.frame_key = edge.superseded_frame_key
                 WHERE replacement.frame_key = edge.replacement_frame_key
                   AND replacement.parser_version = ?1
                   AND superseded.parser_version = ?1
                   AND superseded.day >= ?2 AND superseded.day <= ?3
               )",
            params![
                TRANSCRIPT_PARSER_VERSION,
                cutoff.to_string(),
                today.to_string()
            ],
        )
        .map(|_| ())
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })
}

struct RefreshedAggregates {
    changed: bool,
    top_model_usage: Option<TopModelUsage>,
}

fn refresh_daily_aggregates(
    connection: &Connection,
    cutoff: Date,
    today: Date,
    scan_can_prove_complete: bool,
) -> Result<RefreshedAggregates, ()> {
    refresh_daily_aggregates_with_catalog(
        connection,
        cutoff,
        today,
        scan_can_prove_complete,
        super::pricing::catalog(),
    )
}

// Keep this check in the aggregate transaction. Sync can remove work between
// scans. A missing or changed row must still go through the standard upsert.
fn recorded_contributions(
    connection: &Connection,
    messages: &[StoredMessage],
    cutoff: Date,
    today: Date,
) -> rusqlite::Result<Vec<bool>> {
    // Limit both extra memory and the number of rows read. Replay any work
    // outside this prefix as usual.
    let limit = messages.len().min(32_768);
    let mut recorded = vec![false; limit];
    if limit == 0 {
        return Ok(recorded);
    }
    let mut statement = connection.prepare(
        "SELECT key, day, tokens FROM usage_contributions
         WHERE provider = 'claude' AND day BETWEEN ?1 AND ?2 LIMIT ?3",
    )?;
    let mut rows = statement.query(params![cutoff.to_string(), today.to_string(), limit])?;
    let mut by_key = HashMap::with_capacity(limit);
    for (index, message) in messages[..limit].iter().enumerate() {
        if let Some(key) = message.work_key.as_deref() {
            by_key.insert(key, index);
        }
    }
    let mut days = BTreeMap::new();
    while let Some(row) = rows.next()? {
        let Ok(key) = row.get_ref(0)?.as_str() else {
            continue;
        };
        let Some(&index) = by_key.get(key) else {
            continue;
        };
        let message = &messages[index];
        let day = days
            .entry(message.day)
            .or_insert_with(|| message.day.to_string());
        if row.get_ref(1)?.as_str().ok() == Some(day.as_str())
            && row.get::<_, u64>(2)? == message.observed_tokens
        {
            recorded[index] = true;
        }
    }
    Ok(recorded)
}

fn accumulate_message(
    daily: &mut BTreeMap<Date, DailyAccumulator>,
    message: &StoredMessage,
    cost_cutoff: Date,
    pricing_catalog: Option<&super::pricing::PricingCatalog>,
) -> Result<(), ()> {
    let observed_tokens = message.observed_tokens;
    let day = message.day;
    let observed_at = message.observed_at;
    let complete = message.complete;
    let entry = daily.entry(day).or_insert_with(|| DailyAccumulator {
        complete: true,
        ..DailyAccumulator::default()
    });
    entry.observed_tokens = entry
        .observed_tokens
        .checked_add(observed_tokens)
        .ok_or(())?;
    entry.complete &= complete;
    if complete
        && message.details_retained
        && day >= cost_cutoff
        && let Some(catalog) = pricing_catalog
    {
        let decision = price_stored_message(catalog, message);
        entry.pricing_rules.insert(decision.rule);
        if let Some(cost_usd) = decision.cost_usd {
            entry.priced_tokens = entry
                .priced_tokens
                .checked_add(decision.priced_tokens)
                .ok_or(())?;
            entry.cost_usd += cost_usd;
            entry.modeled |= decision.modeled;
        }
    }
    entry.observed_through = Some(
        entry
            .observed_through
            .map_or(observed_at, |current| current.max(observed_at)),
    );
    Ok(())
}

fn refresh_daily_aggregates_with_catalog(
    connection: &Connection,
    cutoff: Date,
    today: Date,
    scan_can_prove_complete: bool,
    pricing_catalog: Option<&super::pricing::PricingCatalog>,
) -> Result<RefreshedAggregates, ()> {
    // A concurrent sync can commit while this pass reads the message index.
    // In WAL mode SQLite cannot promote that older read snapshot to a writer.
    // Reserve the writer before the first read so the busy timeout can apply.
    let transaction =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| {
                failure_capture::database_connection_failure_with_error(
                    connection,
                    "claude-usage-index",
                    &error,
                )
            })?;
    let provider_messages = load_active_provider_messages(&transaction, cutoff, today)?;
    let existing_daily = load_stored_daily_aggregates(&transaction, cutoff, today)?;
    let stored_parser_version = stored_usage_aggregate_parser_version(&transaction)?;
    if stored_parser_version.is_some_and(|version| version > TRANSCRIPT_PARSER_VERSION) {
        return Err(());
    }
    let parser_correction_pending =
        !existing_daily.is_empty() && stored_parser_version != Some(TRANSCRIPT_PARSER_VERSION);
    let unrecoverable_evidence_through = latest_unrecoverable_missing_day(&transaction)?;
    let explicit_corrections = if scan_can_prove_complete {
        load_pending_explicit_supersede_days(&transaction, cutoff, today)?
    } else {
        BTreeMap::new()
    };
    let mut daily = BTreeMap::<Date, DailyAccumulator>::new();
    let mut aggregate_changed = false;
    let cost_cutoff = today - Duration::days(COST_DETAIL_RETENTION_DAYS - 1);
    // Rank today only after resolving copies across the full retention window.
    // Use the same validated messages for the daily totals and the top model.
    let top_model_usage = top_model_usage(&provider_messages, today);
    let recorded =
        recorded_contributions(&transaction, &provider_messages, cutoff, today).unwrap_or_default();
    for (index, message) in provider_messages.into_iter().enumerate() {
        let observed_tokens = message.observed_tokens;
        let day = message.day;
        if observed_tokens > 0
            && let Some(key) = &message.work_key
            && recorded.get(index) != Some(&true)
        {
            contributions::record(
                &transaction,
                CodingProvider::Claude,
                day,
                key,
                observed_tokens,
                contributions::Source::LocalWork,
            )?;
        }
        accumulate_message(&mut daily, &message, cost_cutoff, pricing_catalog)?;
    }
    if scan_can_prove_complete {
        for (day, observed_at) in &explicit_corrections {
            let entry = daily.entry(*day).or_insert_with(|| DailyAccumulator {
                complete: true,
                ..DailyAccumulator::default()
            });
            entry.observed_through = Some(
                entry
                    .observed_through
                    .map_or(*observed_at, |current| current.max(*observed_at)),
            );
        }
        if parser_correction_pending {
            for (day, existing) in &existing_daily {
                let entry = daily.entry(*day).or_insert_with(|| DailyAccumulator {
                    complete: true,
                    ..DailyAccumulator::default()
                });
                entry.observed_through = Some(
                    entry
                        .observed_through
                        .map_or(existing.observed_through, |current| {
                            current.max(existing.observed_through)
                        }),
                );
            }
        }
    } else {
        for (day, existing) in &existing_daily {
            daily.entry(*day).or_insert_with(|| DailyAccumulator {
                complete: false,
                observed_through: Some(existing.observed_through),
                ..DailyAccumulator::default()
            });
        }
    }
    for (day, candidate) in daily {
        let observed_through = candidate.observed_through.ok_or(())?;
        let candidate_pricing_fingerprint = pricing_catalog.and_then(|_| {
            (!candidate.pricing_rules.is_empty()).then(|| {
                let mut fingerprints = candidate
                    .pricing_rules
                    .iter()
                    .map(super::pricing::PriceRule::fingerprint)
                    .collect::<Vec<_>>();
                fingerprints.sort_unstable();
                fingerprints.dedup();
                fingerprints.join(",")
            })
        });
        let candidate_pricing_basis = pricing_catalog
            .filter(|_| candidate.priced_tokens > 0)
            .map(|catalog| catalog.basis().to_owned());
        let candidate_cost_usd = (candidate.priced_tokens > 0).then_some(candidate.cost_usd);
        let evidence_unrecoverable =
            unrecoverable_evidence_through.is_some_and(|through| day <= through);
        let coverage = if scan_can_prove_complete && candidate.complete && !evidence_unrecoverable {
            "complete"
        } else {
            "partial"
        };
        let (
            observed_tokens,
            observed_through,
            revision,
            priced_tokens,
            cost_usd,
            modeled,
            pricing_basis,
            pricing_fingerprint,
            correction,
            row_changed,
        ) = match existing_daily.get(&day) {
            None => (
                candidate.observed_tokens,
                observed_through,
                1,
                candidate.priced_tokens,
                candidate_cost_usd,
                candidate.modeled,
                candidate_pricing_basis,
                candidate_pricing_fingerprint,
                None,
                true,
            ),
            Some(previous) => {
                let lower_correction_allowed = scan_can_prove_complete
                    && !evidence_unrecoverable
                    && (parser_correction_pending || explicit_corrections.contains_key(&day));
                let proven_parser_correction_applied = lower_correction_allowed
                    && candidate.observed_tokens < previous.observed_tokens;
                // A failed file must not freeze pricing for valid current-parser
                // records. An incomplete pass may replace the priced subset only
                // when it covers more tokens; it cannot reduce retained usage or
                // discard a larger previously priced subset during replay.
                let accept_candidate = (scan_can_prove_complete
                    && (lower_correction_allowed
                        || candidate.observed_tokens >= previous.observed_tokens))
                    || candidate.priced_tokens > previous.priced_tokens;
                let observed_tokens = if lower_correction_allowed {
                    candidate.observed_tokens
                } else {
                    previous.observed_tokens.max(candidate.observed_tokens)
                };
                let observed_through = previous.observed_through.max(observed_through);
                let (priced_tokens, cost_usd, modeled, accepted_pricing_basis, pricing_fingerprint) =
                    if accept_candidate {
                        (
                            candidate.priced_tokens,
                            candidate_cost_usd,
                            candidate.modeled,
                            candidate_pricing_basis,
                            candidate_pricing_fingerprint,
                        )
                    } else {
                        (
                            previous.priced_tokens,
                            previous.cost_usd,
                            previous.modeled,
                            previous.pricing_basis.clone(),
                            previous.pricing_fingerprint.clone(),
                        )
                    };
                let material_changed = observed_tokens != previous.observed_tokens
                    || observed_through != previous.observed_through
                    || previous.coverage != coverage
                    || previous.priced_tokens != priced_tokens
                    || previous.cost_usd.map(f64::to_bits) != cost_usd.map(f64::to_bits)
                    || previous.modeled != modeled
                    || previous.pricing_fingerprint != pricing_fingerprint;
                let pricing_basis =
                    if accept_candidate && !material_changed && previous.pricing_basis.is_some() {
                        previous.pricing_basis.clone()
                    } else {
                        accepted_pricing_basis
                    };
                let changed = material_changed || previous.pricing_basis != pricing_basis;
                let revision = previous
                    .revision
                    .checked_add(u64::from(changed))
                    .ok_or(())?;
                let correction = if proven_parser_correction_applied {
                    Some(ProviderCorrection::ParserCorrection {
                        source_revision: revision,
                    })
                } else {
                    previous.correction
                };
                (
                    observed_tokens,
                    observed_through,
                    revision,
                    priced_tokens,
                    cost_usd,
                    modeled,
                    pricing_basis,
                    pricing_fingerprint,
                    correction,
                    changed,
                )
            }
        };
        aggregate_changed |= row_changed;
        let (correction_provenance, correction_source_revision) = match correction {
            Some(ProviderCorrection::ParserCorrection { source_revision }) => (
                Some(PARSER_CORRECTION_PROVENANCE),
                Some(to_i64(source_revision)?),
            ),
            None => (None, None),
        };
        transaction
            .execute(
                "INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision,
                   priced_tokens, cost_usd, cost_modeled, pricing_basis, pricing_fingerprint,
                   correction_provenance, correction_source_revision
                 ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(day) DO UPDATE SET
                   observed_tokens=excluded.observed_tokens,
                   coverage=excluded.coverage,
                   observed_through=excluded.observed_through,
                   revision=excluded.revision,
                   priced_tokens=excluded.priced_tokens,
                   cost_usd=excluded.cost_usd,
                   cost_modeled=excluded.cost_modeled,
                   pricing_basis=excluded.pricing_basis,
                   pricing_fingerprint=excluded.pricing_fingerprint,
                   correction_provenance=excluded.correction_provenance,
                   correction_source_revision=excluded.correction_source_revision",
                params![
                    day.to_string(),
                    to_i64(observed_tokens)?,
                    coverage,
                    observed_through.format(&Rfc3339).map_err(|_| ())?,
                    to_i64(revision)?,
                    to_i64(priced_tokens)?,
                    cost_usd,
                    modeled,
                    pricing_basis,
                    pricing_fingerprint,
                    correction_provenance,
                    correction_source_revision,
                ],
            )
            .map_err(|error| {
                failure_capture::database_connection_failure_with_error(
                    connection,
                    "claude-usage-index",
                    &error,
                )
            })?;
    }
    if scan_can_prove_complete {
        if !explicit_corrections.is_empty() {
            retire_superseded_messages(&transaction, cutoff, today)?;
        }
        mark_explicit_supersede_edges_applied(&transaction, cutoff, today)?;
    }
    match pricing_catalog {
        Some(catalog) => transaction
            .execute(
                "INSERT INTO claude_usage_index_meta(key, value)
                 VALUES('pricing_manifest_fingerprint', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [catalog.semantic_fingerprint()],
            )
            .map_err(|error| {
                failure_capture::database_connection_failure_with_error(
                    connection,
                    "claude-usage-index",
                    &error,
                )
            })?,
        None => transaction
            .execute(
                "DELETE FROM claude_usage_index_meta
                 WHERE key = 'pricing_manifest_fingerprint'",
                [],
            )
            .map_err(|error| {
                failure_capture::database_connection_failure_with_error(
                    connection,
                    "claude-usage-index",
                    &error,
                )
            })?,
    };
    if scan_can_prove_complete {
        transaction
            .execute(
                "INSERT INTO claude_usage_index_meta(key, value)
                 VALUES(?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![
                    USAGE_AGGREGATE_PARSER_VERSION_KEY,
                    TRANSCRIPT_PARSER_VERSION.to_string()
                ],
            )
            .map_err(|error| {
                failure_capture::database_connection_failure_with_error(
                    connection,
                    "claude-usage-index",
                    &error,
                )
            })?;
    }
    transaction.commit().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })?;
    Ok(RefreshedAggregates {
        changed: aggregate_changed,
        top_model_usage,
    })
}

fn prune_expired_index(connection: &Connection, cutoff: Date, today: Date) -> Result<(), ()> {
    let transaction = connection.unchecked_transaction().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })?;
    contributions::prune_expired(&transaction, "claude", cutoff)?;
    transaction
        .execute(
            "DELETE FROM claude_usage_messages WHERE day < ?1 OR day > ?2",
            params![cutoff.to_string(), (today + Duration::days(1)).to_string()],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    transaction
        .execute(
            "DELETE FROM claude_usage_frames WHERE day < ?1 OR day > ?2",
            params![cutoff.to_string(), (today + Duration::days(1)).to_string()],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    transaction
        .execute(
            "DELETE FROM claude_usage_daily WHERE day < ?1 OR day > ?2",
            params![cutoff.to_string(), today.to_string()],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    let cutoff_modified_ns =
        i64::try_from(cutoff.midnight().assume_utc().unix_timestamp_nanos()).map_err(|_| ())?;
    transaction
        .execute(
            "DELETE FROM claude_usage_files WHERE modified_ns < ?1",
            [cutoff_modified_ns],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    transaction.commit().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })
}

fn prune_private_message_details(connection: &Connection, today: Date) -> Result<(), ()> {
    let detail_cutoff = today - Duration::days(COST_DETAIL_RETENTION_DAYS - 1);
    let transaction = connection.unchecked_transaction().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })?;
    transaction
        .execute(
            "UPDATE claude_usage_messages
             SET model = '',
                 input_tokens = 0,
                 cache_creation_input_tokens = 0,
                 cache_read_input_tokens = 0,
                 output_tokens = 0,
                 cache_creation_5m_input_tokens = NULL,
                 cache_creation_1h_input_tokens = NULL,
                 service_tier = NULL,
                 inference_geo = NULL,
                 speed = NULL,
                 web_search_requests = NULL,
                 web_fetch_requests = NULL,
                 code_execution_requests = NULL,
                 has_unknown_paid_server_tool = 0
             WHERE day < ?1 AND (
               model != '' OR input_tokens != 0 OR cache_creation_input_tokens != 0
               OR cache_read_input_tokens != 0 OR output_tokens != 0
               OR cache_creation_5m_input_tokens IS NOT NULL
               OR cache_creation_1h_input_tokens IS NOT NULL
               OR service_tier IS NOT NULL OR inference_geo IS NOT NULL
               OR speed IS NOT NULL OR web_search_requests IS NOT NULL
               OR web_fetch_requests IS NOT NULL OR code_execution_requests IS NOT NULL
               OR has_unknown_paid_server_tool != 0
             )",
            [detail_cutoff.to_string()],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    transaction
        .execute(
            "UPDATE claude_usage_daily
             SET priced_tokens = 0,
                 cost_usd = NULL,
                 cost_modeled = 0,
                 pricing_basis = NULL,
                 pricing_fingerprint = NULL
             WHERE day < ?1 AND (
               priced_tokens != 0 OR cost_usd IS NOT NULL
               OR cost_modeled != 0
               OR pricing_basis IS NOT NULL OR pricing_fingerprint IS NOT NULL
             )",
            [detail_cutoff.to_string()],
        )
        .map_err(|error| {
            failure_capture::database_connection_failure_with_error(
                connection,
                "claude-usage-index",
                &error,
            )
        })?;
    transaction.commit().map_err(|error| {
        failure_capture::database_connection_failure_with_error(
            connection,
            "claude-usage-index",
            &error,
        )
    })
}

struct ScanSummary {
    status: UsageScanStatus,
    scope_known: bool,
    transcript_source_present: bool,
    aggregates: RefreshedAggregates,
}

impl ScanSummary {
    const COMPLETE_UNCHANGED: Self = Self {
        status: UsageScanStatus::Complete,
        scope_known: true,
        transcript_source_present: true,
        aggregates: RefreshedAggregates {
            changed: false,
            top_model_usage: None,
        },
    };
}

fn read_indexed_daily(
    connection: &Connection,
    cutoff: Date,
    today: Date,
    scan: ScanSummary,
) -> Result<LocalUsageObservation, ()> {
    let cost_cutoff = today - Duration::days(COST_DETAIL_RETENTION_DAYS - 1);
    let mut statement = connection
        .prepare(
            "SELECT day, observed_tokens, coverage, observed_through,
                    priced_tokens, cost_usd, cost_modeled, pricing_basis, revision,
                    correction_provenance, correction_source_revision
             FROM claude_usage_daily
             WHERE day >= ?1 AND day <= ?2 ORDER BY day",
        )
        .map_err(|_| ())?;
    let rows = statement
        .query_map(params![cutoff.to_string(), today.to_string()], |row| {
            let day = parse_ranking_day(&row.get::<_, String>(0)?)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let observed_tokens =
                from_i64(row.get(1)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let stored_coverage = match row.get::<_, String>(2)?.as_str() {
                "complete" => UsageCoverage::Complete,
                "partial" => UsageCoverage::Partial,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            let coverage = if scan.scope_known && scan.status == UsageScanStatus::Complete {
                stored_coverage
            } else {
                UsageCoverage::Partial
            };
            let observed_through = OffsetDateTime::parse(&row.get::<_, String>(3)?, &Rfc3339)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            let priced_tokens = from_i64(row.get(4)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let cost_usd = row.get::<_, Option<f64>>(5)?;
            let modeled = row.get::<_, bool>(6)?;
            let pricing_basis = row.get::<_, Option<String>>(7)?;
            let revision = from_i64(row.get(8)?).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let correction = decode_stored_correction(row.get(9)?, row.get(10)?, revision)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            Ok((
                day,
                observed_tokens,
                coverage,
                observed_through,
                priced_tokens,
                cost_usd,
                modeled,
                pricing_basis,
                correction,
            ))
        })
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    let mut daily_usage = BTreeMap::new();
    let mut daily_cost = BTreeMap::new();
    let mut pricing_bases = BTreeSet::new();
    let mut daily_corrections = BTreeMap::new();
    let mut correction = None;
    for (
        day,
        observed_tokens,
        coverage,
        observed_through,
        priced_tokens,
        cost_usd,
        modeled,
        pricing_basis,
        stored_correction,
    ) in rows
    {
        if let Some(stored_correction) = stored_correction {
            daily_corrections.insert(day, stored_correction);
            if day == today {
                correction = Some(stored_correction);
            }
        }
        daily_usage.insert(
            day,
            DailyUsageEvidence {
                unresolved_overlap: false,
                observed_tokens,
                coverage,
                observed_through: Some(observed_through),
            },
        );
        if day >= cost_cutoff && priced_tokens > 0 {
            if let (Some(cost_usd), Some(pricing_basis)) = (cost_usd, pricing_basis) {
                pricing_bases.insert(pricing_basis.clone());
                daily_cost.insert(
                    day,
                    DailyCostEvidence {
                        observed_tokens,
                        priced_tokens,
                        api_equivalent_cost_usd: Some(cost_usd),
                        modeled,
                        complete: priced_tokens == observed_tokens,
                        observed_through: Some(observed_through),
                        priced_observed_through: Some(observed_through),
                        pricing_basis: Some(pricing_basis),
                    },
                );
            }
        }
    }
    let (latest_pending_ns, latest_error_ns) = connection
        .query_row(
            &format!(
                "SELECT
                   MAX(CASE WHEN completion_state = 'indexing'
                     OR (completion_state = 'error' AND parsed_offset < size_bytes)
                     THEN modified_ns END),
                   MAX(CASE
                     WHEN completion_state = 'error'
                       OR ({UNRECOVERABLE_MISSING_FILE_CONDITION})
                     THEN modified_ns
                   END)
                 FROM claude_usage_files"
            ),
            [TRANSCRIPT_PARSER_VERSION],
            |row| Ok((row.get::<_, Option<i64>>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .map_err(|_| ())?;
    let parse_modified = |value: Option<i64>| {
        value
            .map(|value| OffsetDateTime::from_unix_timestamp_nanos(i128::from(value)))
            .transpose()
            .map_err(|_| ())
    };
    let pricing_basis = composite_pricing_basis(pricing_bases);
    Ok(LocalUsageObservation {
        daily_usage,
        daily_cost,
        top_model_usage: scan.aggregates.top_model_usage,
        pricing_basis,
        scan_status: scan.status,
        latest_pending_modified_at: parse_modified(latest_pending_ns)?,
        latest_error_modified_at: parse_modified(latest_error_ns)?,
        scan_scope_known: scan.scope_known,
        transcript_source_present: scan.transcript_source_present,
        aggregate_changed: scan.aggregates.changed,
        daily_corrections,
        correction,
    })
}

fn debug_cost_quality(quality: Option<ApiEquivalentCostQuality>) -> &'static str {
    match quality {
        Some(ApiEquivalentCostQuality::Reconciled) => "reconciled",
        Some(ApiEquivalentCostQuality::Modeled) => "modeled",
        Some(ApiEquivalentCostQuality::LocalOnly) => "local-only",
        None => "unavailable",
    }
}

fn debug_period_line(
    label: &str,
    length: i64,
    today: Date,
    local: &LocalUsageObservation,
    projected: &UsageTotal,
) -> String {
    let days = period_days(today, length, 0).collect::<Vec<_>>();
    let local_tokens = checked_sum(days.iter().filter_map(|day| {
        local
            .daily_usage
            .get(day)
            .map(|detail| &detail.observed_tokens)
    }));
    let priced_tokens = checked_sum(days.iter().filter_map(|day| {
        local
            .daily_cost
            .get(day)
            .map(|detail| &detail.priced_tokens)
    }));
    let (
        availability,
        evidence_basis,
        usage_coverage,
        authoritative_tokens,
        cost,
        quality,
        cost_coverage,
        trend,
    ) = match projected {
        UsageTotal::Current {
            evidence_basis,
            coverage,
            observed_tokens,
            api_equivalent_cost_usd,
            trend_percent,
            api_equivalent_cost_quality,
            api_equivalent_cost_coverage_percent,
            ..
        } => (
            "current",
            format!("{evidence_basis:?}"),
            format!("{coverage:?}"),
            Some(*observed_tokens),
            *api_equivalent_cost_usd,
            debug_cost_quality(*api_equivalent_cost_quality),
            *api_equivalent_cost_coverage_percent,
            *trend_percent,
        ),
        UsageTotal::Stale {
            evidence_basis,
            coverage,
            observed_tokens,
            api_equivalent_cost_usd,
            trend_percent,
            api_equivalent_cost_quality,
            api_equivalent_cost_coverage_percent,
            ..
        } => (
            "stale",
            format!("{evidence_basis:?}"),
            format!("{coverage:?}"),
            Some(*observed_tokens),
            *api_equivalent_cost_usd,
            debug_cost_quality(*api_equivalent_cost_quality),
            *api_equivalent_cost_coverage_percent,
            *trend_percent,
        ),
        UsageTotal::Unavailable => (
            "unavailable",
            "unavailable".to_owned(),
            "unavailable".to_owned(),
            None,
            None,
            "unavailable",
            None,
            None,
        ),
    };
    format!(
        "[TouchGrassBar][claude-usage-report] period={label} availability={availability} evidence_basis={evidence_basis} usage_coverage={usage_coverage} local_detail_tokens={} priced_local_tokens={} authoritative_tokens={} projected_cost_usd={} quality={quality} coverage_percent={} trend_percent={}",
        local_tokens.map_or_else(|| "unavailable".to_owned(), |value| value.to_string()),
        priced_tokens.map_or_else(|| "unavailable".to_owned(), |value| value.to_string()),
        authoritative_tokens.map_or_else(|| "unavailable".to_owned(), |value| value.to_string()),
        cost.map_or_else(|| "unavailable".to_owned(), |value| format!("{value:.6}")),
        cost_coverage.map_or_else(|| "unavailable".to_owned(), |value| format!("{value:.2}")),
        trend.map_or_else(|| "unavailable".to_owned(), |value| format!("{value:.2}")),
    )
}

#[derive(Default)]
struct DebugModelDay {
    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: u64,
    observed_tokens: u64,
    priced_tokens: u64,
    cost_usd: f64,
    detail_complete: bool,
    pricing_rule_fingerprints: BTreeSet<String>,
}

pub(super) fn debug_usage_report(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    let local = index_local_usage_at(database_path, config_root, probe_directory, now).ok_or(())?;
    let periods = project_usage_periods(Some(&local), now);
    let connection = Connection::open(database_path).map_err(|_| ())?;
    let (complete_files, pending_files, error_files, missing_files) = connection
        .query_row(
            "SELECT
               COALESCE(SUM(CASE WHEN completion_state = 'complete' THEN 1 ELSE 0 END), 0),
               COALESCE(SUM(CASE WHEN completion_state = 'indexing'
                 OR (completion_state = 'error' AND parsed_offset < size_bytes)
                 THEN 1 ELSE 0 END), 0),
               COALESCE(SUM(CASE WHEN completion_state = 'error' THEN 1 ELSE 0 END), 0),
               COALESCE(SUM(CASE WHEN completion_state = 'missing' THEN 1 ELSE 0 END), 0)
             FROM claude_usage_files WHERE parser_version = ?1",
            [TRANSCRIPT_PARSER_VERSION],
            |row| {
                Ok((
                    row.get::<_, u64>(0)?,
                    row.get::<_, u64>(1)?,
                    row.get::<_, u64>(2)?,
                    row.get::<_, u64>(3)?,
                ))
            },
        )
        .map_err(|_| ())?;
    let pricing_catalog = super::pricing::catalog();
    let pricing_basis = pricing_catalog.map_or("unavailable", |catalog| catalog.basis());
    let pricing_fingerprint =
        pricing_catalog.map_or("unavailable", |catalog| catalog.semantic_fingerprint());
    let mut lines = vec![format!(
        "[TouchGrassBar][claude-usage-report] token_retention_days={TOKEN_HISTORY_RETENTION_DAYS} private_detail_retention_days={COST_DETAIL_RETENTION_DAYS} pricing_basis={pricing_basis} pricing_fingerprint={pricing_fingerprint} scan={:?} today_scan={:?} seven_day_scan={:?} thirty_day_scan={:?} complete_files={complete_files} pending_files={pending_files} error_files={error_files} missing_files={missing_files}",
        periods.scan_status,
        periods.today_scan_status,
        periods.seven_day_scan_status,
        periods.thirty_day_scan_status,
    )];
    let today = utc_ranking_day(now);
    lines.push(debug_period_line("today", 1, today, &local, &periods.today));
    lines.push(debug_period_line(
        "7-day",
        7,
        today,
        &local,
        &periods.seven_days,
    ));
    lines.push(debug_period_line(
        "30-day",
        30,
        today,
        &local,
        &periods.thirty_days,
    ));

    let detail_cutoff = today - Duration::days(COST_DETAIL_RETENTION_DAYS - 1);
    let mut model_days = BTreeMap::<(Date, String), DebugModelDay>::new();
    for message in load_active_provider_messages(&connection, detail_cutoff, today)? {
        if !message.details_retained {
            continue;
        }
        let observed_tokens = message.observed_tokens;
        let decision = message
            .complete
            .then(|| pricing_catalog.map(|catalog| price_stored_message(catalog, &message)))
            .flatten();
        let entry = model_days
            .entry((message.day, message.model.clone()))
            .or_insert_with(|| DebugModelDay {
                detail_complete: true,
                ..DebugModelDay::default()
            });
        entry.input_tokens = entry
            .input_tokens
            .checked_add(message.usage.input)
            .ok_or(())?;
        entry.cache_creation_input_tokens = entry
            .cache_creation_input_tokens
            .checked_add(message.usage.cache_creation_input)
            .ok_or(())?;
        entry.cache_read_input_tokens = entry
            .cache_read_input_tokens
            .checked_add(message.usage.cache_read_input)
            .ok_or(())?;
        entry.output_tokens = entry
            .output_tokens
            .checked_add(message.usage.output)
            .ok_or(())?;
        entry.observed_tokens = entry
            .observed_tokens
            .checked_add(observed_tokens)
            .ok_or(())?;
        entry.detail_complete &= message.complete;
        if let Some(decision) = decision {
            entry
                .pricing_rule_fingerprints
                .insert(decision.rule.fingerprint());
            if let Some(cost_usd) = decision.cost_usd {
                entry.priced_tokens = entry
                    .priced_tokens
                    .checked_add(decision.priced_tokens)
                    .ok_or(())?;
                entry.cost_usd += cost_usd;
            }
        }
    }
    for ((day, model), detail) in model_days.into_iter().rev() {
        let pricing_status =
            if detail.priced_tokens == detail.observed_tokens && detail.detail_complete {
                "complete"
            } else if detail.priced_tokens > 0 {
                "partial"
            } else {
                "unavailable"
            };
        lines.push(format!(
            "[TouchGrassBar][claude-usage-report] day={day} model={model} observed_tokens={} input_tokens={} cache_creation_input_tokens={} cache_read_input_tokens={} output_tokens={} priced_tokens={} local_cost_usd={:.6} detail_complete={} pricing_status={pricing_status} pricing_rule_count={}",
            detail.observed_tokens,
            detail.input_tokens,
            detail.cache_creation_input_tokens,
            detail.cache_read_input_tokens,
            detail.output_tokens,
            detail.priced_tokens,
            detail.cost_usd,
            detail.detail_complete,
            detail.pricing_rule_fingerprints.len(),
        ));
    }
    Ok(lines.join("\n"))
}

fn index_local_usage_at(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Option<LocalUsageObservation> {
    index_local_usage_with_budget(
        database_path,
        config_root,
        probe_directory,
        now,
        DEFAULT_SCAN_BUDGET,
    )
}

fn read_scan_context(
    connection: &Connection,
    today: Date,
    status: crate::diagnostics::scan::ScanStatus,
) -> Result<crate::diagnostics::scan::UsageScanContext, ()> {
    crate::diagnostics::scan::read(
        crate::providers::CodingProvider::Claude,
        connection,
        today,
        TRANSCRIPT_PARSER_VERSION as u64,
        super::current_pricing_basis(),
        status,
    )
}

fn capture_scan_context(connection: &Connection, today: Date, status: UsageScanStatus) {
    if !failure_capture::needs_usage_scan(Provider::Claude) {
        return;
    }
    use crate::diagnostics::scan::ScanStatus;
    let status = match status {
        UsageScanStatus::Complete => ScanStatus::Complete,
        UsageScanStatus::Indexing => ScanStatus::Indexing,
        UsageScanStatus::Unavailable => ScanStatus::Unavailable,
    };
    if let Ok(context) = read_scan_context(connection, today, status) {
        failure_capture::usage_scan(Provider::Claude, context);
    }
}

fn index_local_usage_with_budget(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
    budget: ScanBudget,
) -> Option<LocalUsageObservation> {
    index_local_usage_roots(
        database_path,
        &[(config_root.to_owned(), probe_directory.to_owned())],
        now,
        budget,
    )
}

fn index_local_usage_roots(
    database_path: &Path,
    roots: &[(PathBuf, PathBuf)],
    now: OffsetDateTime,
    budget: ScanBudget,
) -> Option<LocalUsageObservation> {
    let _failures = failure_capture::ScanFailures::begin();
    let started = Instant::now();
    let max_bytes = budget.max_bytes.min(MAX_TRANSCRIPT_SCAN_BYTES);
    let max_file_bytes = budget.max_file_bytes.min(MAX_TRANSCRIPT_FILE_SCAN_BYTES);
    let max_millis = budget.max_millis.min(MAX_TRANSCRIPT_SCAN_MILLIS);
    let mut connection = Connection::open(database_path)
        .inspect_err(|error| {
            failure_capture::database_failure_with_error(database_path, "claude-usage-index", error)
        })
        .ok()?;
    ensure_index_schema(&mut connection, database_path)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;
    // Use an 8 MiB page cache for repeated message and contribution lookups.
    // The setting expires with this scan connection. SQLite can use its default.
    let _ = connection.pragma_update(None, "cache_size", -8192);
    prepare_transcript_replay(&mut connection)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;
    let dedupe_salt = load_or_create_dedupe_salt(&connection)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;
    let today = utc_ranking_day(now);
    let cutoff = today - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
    prune_expired_index(&connection, cutoff, today)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;

    let stored_files = load_file_summaries(&connection)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;
    let mut files = Vec::new();
    let mut traversal_complete = true;
    let mut probe_exclusion_safe = true;
    let mut available_roots = 0;
    for (config_root, probe) in roots {
        let transcripts = config_root.join("projects");
        if !transcripts.is_dir() {
            continue;
        }
        available_roots += 1;
        let exclusion = super::cli_probe::probe_transcript_exclusion(probe, config_root);
        probe_exclusion_safe &= !matches!(
            &exclusion,
            super::cli_probe::ProbeTranscriptExclusion::UnsafeProject(_)
        );
        let mut discovered = Vec::new();
        traversal_complete &=
            collect_transcript_files(&transcripts, &mut discovered, started, max_millis).is_ok();
        files.extend(
            discovered
                .into_iter()
                .filter(|path| match &exclusion {
                    super::cli_probe::ProbeTranscriptExclusion::None => true,
                    super::cli_probe::ProbeTranscriptExclusion::Exact(excluded) => path != excluded,
                    super::cli_probe::ProbeTranscriptExclusion::UnsafeProject(project) => {
                        !path.starts_with(project)
                    }
                })
                .map(|path| (path, config_root)),
        );
    }
    if available_roots == 0 {
        connection
            .execute(
                "UPDATE claude_usage_files SET completion_state = 'missing'",
                [],
            )
            .inspect_err(|error| {
                failure_capture::database_failure_with_error(
                    database_path,
                    "claude-usage-index",
                    error,
                )
            })
            .ok()?;
        let aggregates = refresh_daily_aggregates(&connection, cutoff, today, false)
            .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
            .ok()?;
        prune_private_message_details(&connection, today)
            .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
            .ok()?;
        return read_indexed_daily(
            &connection,
            cutoff,
            today,
            ScanSummary {
                status: UsageScanStatus::Unavailable,
                scope_known: false,
                transcript_source_present: false,
                aggregates,
            },
        )
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok();
    }
    let cutoff_modified_ns =
        i64::try_from(cutoff.midnight().assume_utc().unix_timestamp_nanos()).ok()?;
    let mut ordered_files = Vec::with_capacity(files.len());
    for (path, root) in files {
        let metadata = fs::metadata(&path)
            .inspect_err(|_| {
                failure_capture::parser(
                    Provider::Claude,
                    TRANSCRIPT_PARSER_VERSION,
                    ParserReason::ReadFailed,
                )
            })
            .ok()?;
        let identity = file_identity(&metadata);
        let modified_ns = file_modified_ns(&metadata).ok()?;
        let path_value = path.to_string_lossy();
        let needs_work = modified_ns >= cutoff_modified_ns
            && stored_files
                .get(path_value.as_ref())
                .is_none_or(|stored| stored.needs_work(&identity, metadata.len(), modified_ns));
        ordered_files.push((needs_work, modified_ns, path, root));
    }
    ordered_files.sort_by_key(|entry| (!entry.0, std::cmp::Reverse(entry.1)));
    if traversal_complete {
        let present = ordered_files
            .iter()
            .map(|(_, _, path, _)| path.to_string_lossy().into_owned())
            .collect::<BTreeSet<_>>();
        for missing in stored_files.keys().filter(|path| !present.contains(*path)) {
            connection
                .execute(
                    "UPDATE claude_usage_files SET completion_state = 'missing' WHERE path = ?1",
                    [missing],
                )
                .inspect_err(|error| {
                    failure_capture::database_failure_with_error(
                        database_path,
                        "claude-usage-index",
                        error,
                    )
                })
                .ok()?;
        }
    }
    let mut remaining_bytes = max_bytes;
    let mut all_complete = traversal_complete;
    let mut failed = !probe_exclusion_safe || available_roots != roots.len();
    let file_scan_context = FileScanContext {
        connection: &connection,
        dedupe_salt: &dedupe_salt,
        cutoff,
        today,
        started,
        max_millis,
    };
    for (_, _, path, root) in ordered_files.iter().filter(|entry| entry.0) {
        if started.elapsed().as_millis() >= max_millis || remaining_bytes == 0 {
            all_complete = false;
            break;
        }
        let allowance = remaining_bytes.min(max_file_bytes);
        let mut file_remaining = allowance;
        let path_value = path.to_string_lossy();
        match index_file(
            &file_scan_context,
            path,
            &chart_root_key(root),
            stored_files.get(path_value.as_ref()),
            &mut file_remaining,
        ) {
            Ok(complete) => all_complete &= complete,
            Err(()) => {
                failed = true;
                all_complete = false;
            }
        }
        remaining_bytes = remaining_bytes.saturating_sub(allowance - file_remaining);
    }
    // Claude Code deletes old transcripts. A missing file cannot be read again,
    // so it must not block the scan. The daily refresh protects its retained days.
    let (pending_files, error_files) = connection
        .query_row(
            "SELECT
               COALESCE(SUM(CASE WHEN completion_state = 'indexing'
                 OR (completion_state = 'error' AND parsed_offset < size_bytes)
                 THEN 1 ELSE 0 END), 0),
               COALESCE(SUM(CASE WHEN completion_state = 'error' THEN 1 ELSE 0 END), 0)
             FROM claude_usage_files",
            [],
            |row| Ok((row.get::<_, u64>(0)?, row.get::<_, u64>(1)?)),
        )
        .inspect_err(|error| {
            failure_capture::database_failure_with_error(database_path, "claude-usage-index", error)
        })
        .unwrap_or((1, 1));
    let scan_status = if failed || error_files > 0 {
        UsageScanStatus::Unavailable
    } else if !all_complete || pending_files > 0 {
        UsageScanStatus::Indexing
    } else {
        UsageScanStatus::Complete
    };
    // A retained error can block repricing without parsing that record again.
    // Report this failed scan through the existing bounded failure queue.
    if scan_status == UsageScanStatus::Unavailable {
        parser_failure(ParserReason::ScanIncomplete);
    }
    // A complete pass in one configuration cannot prove coverage for
    // another configuration or authorize a decrease in its saved usage.
    let covers_retained_sources = stored_files.keys().all(|path| {
        roots
            .iter()
            .any(|(config, _)| Path::new(path).starts_with(config))
    });
    let aggregates = refresh_daily_aggregates(
        &connection,
        cutoff,
        today,
        scan_status == UsageScanStatus::Complete && covers_retained_sources,
    )
    .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
    .ok()?;
    prune_private_message_details(&connection, today)
        .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
        .ok()?;
    capture_scan_context(&connection, today, scan_status);
    debug_usage_event(&format!(
        "scan_completed status={scan_status:?} files={} bytes_read={} elapsed_ms={}",
        ordered_files.len(),
        max_bytes.saturating_sub(remaining_bytes),
        started.elapsed().as_millis()
    ));
    read_indexed_daily(
        &connection,
        cutoff,
        today,
        ScanSummary {
            status: scan_status,
            scope_known: traversal_complete && !failed && probe_exclusion_safe,
            transcript_source_present: true,
            aggregates,
        },
    )
    .inspect_err(|_| failure_capture::database_failure(database_path, "claude-usage-index"))
    .ok()
}

#[cfg(test)]
fn stored_message_count(database_path: &Path) -> u64 {
    Connection::open(database_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(DISTINCT message_key) FROM claude_usage_messages",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[cfg(test)]
fn stored_frame_count(database_path: &Path) -> u64 {
    Connection::open(database_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM claude_usage_frames", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[cfg(test)]
fn stored_supersede_edge_count(database_path: &Path) -> u64 {
    Connection::open(database_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM claude_usage_message_supersedes",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[cfg(test)]
fn stored_file_count(database_path: &Path) -> u64 {
    Connection::open(database_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM claude_usage_files", [], |row| {
            row.get(0)
        })
        .unwrap()
}

#[cfg(test)]
fn stored_daily_revision(database_path: &Path, day: Date) -> u64 {
    Connection::open(database_path)
        .unwrap()
        .query_row(
            "SELECT revision FROM claude_usage_daily WHERE day = ?1",
            [day.to_string()],
            |row| row.get(0),
        )
        .unwrap()
}

#[cfg(test)]
mod tests {

    #[test]
    fn version_eight_replays_files_once_without_losing_retained_days() {
        let fixture = FixtureRoot::new();
        let db = fixture.database();
        let root = fixture.config();
        let file = root.join("projects/example/main.jsonl");
        let roots = [(root.clone(), fixture.probe())];
        write_transcript(
            &file,
            &[transcript_line(
                "before-upgrade",
                now(),
                "claude-sonnet-4-5-20250929",
                usage(123, 0, 0, 0),
            )],
        );
        let scan = || index_local_usage_roots(&db, &roots, now(), DEFAULT_SCAN_BUDGET).unwrap();
        scan();
        let connection = Connection::open(&db).unwrap();
        let sync = || load_daily_usage_history(&connection, now(), now().date(), 1, None).unwrap();
        let before = sync();
        let revision = stored_daily_revision(&db, now().date());
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
             DROP TABLE claude_usage_frame_sources;
             DELETE FROM claude_usage_index_meta WHERE key='frame_source_replay_v1';
             UPDATE touchgrassbar_schema_versions SET version=8 WHERE module='claude-usage-index';",
            )
            .unwrap();

        prepare_database(&db).unwrap();
        let sources = || {
            connection
                .query_row(
                    "SELECT count(*) FROM claude_usage_frame_sources",
                    [],
                    |row| row.get::<_, u64>(0),
                )
                .unwrap()
        };
        assert_eq!(sources(), 0);
        assert_eq!(sync(), before);
        assert_eq!(stored_message_count(&db), 1);

        assert_eq!(scan().scan_status, UsageScanStatus::Complete);
        assert_eq!(sources(), 1);
        assert_eq!(
            connection
                .query_row("SELECT path FROM claude_usage_frame_sources", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            chart_root_key(&root)
        );
        assert_eq!(stored_daily_revision(&db, now().date()), revision);
        assert_eq!(sync(), before);
        connection
            .execute_batch(
                "CREATE TRIGGER reject_replay BEFORE INSERT ON claude_usage_frame_sources
             BEGIN SELECT RAISE(ABORT, 'unexpected duplicate scan'); END;",
            )
            .unwrap();
        assert_eq!(scan().scan_status, UsageScanStatus::Complete);
        assert_eq!(sources(), 1);
        prune_expired_index(
            &connection,
            now().date() + Duration::days(1),
            now().date() + Duration::days(60),
        )
        .unwrap();
        assert_eq!(sources(), 0);
    }

    #[test]
    fn chart_filters_accounts_before_supersession_and_dedup_without_changing_sync() {
        use crate::usage_history::ProviderHistoryDetail;

        let first = FixtureRoot::new();
        let other = FixtureRoot::new();
        let db = first.database();
        let roots = [
            (first.config(), first.probe()),
            (other.config(), other.probe()),
        ];
        let work = |id, tokens, hour| {
            transcript_line(
                id,
                now() - Duration::hours(hour),
                "claude-sonnet-4-5-20250929",
                usage(tokens, 0, 0, 0),
            )
        };
        let shared = work("shared", 100, 1);
        let replacement = work("replacement", 40, 2).replacen(
            r#""timestamp""#,
            r#""supersedes":["frame-original"],"timestamp""#,
            1,
        );
        let first_file = roots[0].0.join("projects/example/main.jsonl");
        let other_file = roots[1].0.join("projects/example/copy.jsonl");
        write_transcript(
            &first_file,
            &[
                shared.clone(),
                work("original", 30, 3),
                work("first", 10, 4),
                work("previous-first", 17, 24 * 59),
            ],
        );
        write_transcript(
            &other_file,
            &[
                shared,
                replacement,
                work("second", 20, 5),
                work("previous-second", 23, 24 * 30),
            ],
        );
        index_local_usage_roots(&db, &roots, now(), DEFAULT_SCAN_BUDGET).unwrap();
        let connection = Connection::open(&db).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE provider_accounts (provider TEXT, slot INTEGER, root TEXT,
                generation INTEGER, managed INTEGER, connected INTEGER);",
            )
            .unwrap();
        for (index, (root, _)) in roots.iter().enumerate() {
            connection
                .execute(
                    "INSERT INTO provider_accounts VALUES ('claude', ?1, ?2, 1, 0, 1)",
                    params![index + 2, root.to_str().unwrap()],
                )
                .unwrap();
        }
        let sync = || load_daily_usage_history(&connection, now(), now().date(), 1, None).unwrap();
        let before = sync();
        let revision = stored_daily_revision(&db, now().date());
        // The chart can still reconstruct every retained account without opening a file.
        fs::remove_file(first_file).unwrap();
        fs::remove_file(other_file).unwrap();
        for (a, b, expected, hours) in [
            (true, true, 170, vec![7, 8, 10, 11]),
            (true, false, 140, vec![8, 9, 11]),
            (false, true, 160, vec![7, 10, 11]),
            (false, false, 0, vec![]),
            (true, true, 170, vec![7, 8, 10, 11]),
        ] {
            connection
                .execute(
                    "UPDATE provider_accounts SET connected=CASE slot WHEN 2 THEN ?1 ELSE ?2 END",
                    params![a, b],
                )
                .unwrap();
            let mut detail = ProviderHistoryDetail::default();
            let daily =
                load_daily_usage_history(&connection, now(), now().date(), 1, Some(&mut detail))
                    .unwrap();
            assert_eq!(sync(), before);
            assert_eq!(stored_daily_revision(&db, now().date()), revision);
            assert_eq!(
                detail.models.iter().map(|m| m.tokens).sum::<u64>(),
                expected
            );
            assert_eq!(detail.hours.iter().map(|h| h.tokens).sum::<u64>(), expected);
            let mut found = detail.hours.iter().map(|h| h.hour).collect::<Vec<_>>();
            found.sort_unstable();
            assert_eq!(found, hours);
            if a && b {
                assert!(detail.connected_periods.is_empty());
            } else if expected == 0 {
                assert_eq!(
                    detail.connected_periods[&CodingProvider::Claude],
                    crate::sanitized::unavailable_periods()
                );
            } else {
                let periods = &detail.connected_periods[&CodingProvider::Claude];
                let prior = if a { 17 } else { 23 };
                assert!(matches!(periods.thirty_days,
                    UsageTotal::Current {trend_previous_tokens: Some(tokens), .. } if tokens == prior));
                for total in [&periods.today, &periods.seven_days, &periods.thirty_days] {
                    assert!(
                        matches!(total, UsageTotal::Current { observed_tokens, .. } if *observed_tokens == expected)
                    );
                }
            }
            if expected == 0 {
                assert!(daily.is_empty());
            } else {
                let UsageTotal::Current {
                    observed_tokens,
                    api_equivalent_cost_usd: Some(cost),
                    ..
                } = daily[0].1
                else {
                    panic!("priced daily usage expected {daily:?}");
                };
                assert_eq!(observed_tokens, expected);
                assert!((cost - expected as f64 * 3e-6).abs() < 1e-12);
                assert!(
                    (cost - detail.hours.iter().filter_map(|h| h.cost).sum::<f64>()).abs() < 1e-12
                );
            }
        }
    }

    #[test]
    fn claude_account_folders_keep_distinct_work_after_disconnect_and_reconnect() {
        use crate::providers::{CodingProvider::Claude, accounts};
        let first = FixtureRoot::new();
        let other = FixtureRoot::new();
        let db = first.database();
        crate::lifecycle::DesktopLifecycle::open(&db).unwrap();
        accounts::set_connected(&db, Claude, 1, false).unwrap();
        accounts::add(&db, Claude, Some(&first.config())).unwrap();
        accounts::add(&db, Claude, Some(&other.config())).unwrap();
        let work = |id, tokens| {
            transcript_line(
                id,
                now(),
                "claude-sonnet-4-20250514",
                usage(tokens, 0, 0, 0),
            )
        };
        let path = first.config().join("projects/project-a/session.jsonl");
        write_transcript(&path, &[work("shared", 100)]);
        write_transcript(
            &other.config().join("projects/project-b/copy.jsonl"),
            &[work("shared", 100), work("other", 40)],
        );
        let total = || {
            scan_local_usage(Some(&db), now()).unwrap().daily_usage[&now().date()].observed_tokens
        };
        assert_eq!(total(), 140);
        accounts::set_connected(&db, Claude, 3, false).unwrap();
        write_transcript(&path, &[work("shared", 100), work("new", 30)]);
        assert_eq!(total(), 170);
        accounts::set_connected(&db, Claude, 3, true).unwrap();
        assert_eq!(total(), 170);
    }

    #[test]
    fn bounded_scan_keeps_a_rejected_record_after_resuming_valid_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let path = config.join("projects/project-a/session.jsonl");
        let rejected = "{invalid json}\n";
        write_transcript(
            &path,
            &[
                rejected.trim_end().to_owned(),
                transcript_line(
                    "valid-after-rejection",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                ),
            ],
        );
        let first = index_local_usage_with_budget(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now(),
            ScanBudget {
                max_bytes: rejected.len() as u64,
                max_file_bytes: rejected.len() as u64,
                max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
            },
        )
        .unwrap();
        assert_ne!(first.scan_status, UsageScanStatus::Complete);
        assert!(first.latest_pending_modified_at.is_some());

        let resumed =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(resumed.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(resumed.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(
            resumed.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        let revision = stored_daily_revision(&fixture.database(), now().date());
        let mut repeated = None;
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            repeated = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now());
        });
        let repeated = repeated.unwrap();
        assert_eq!(repeated.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(repeated.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision
        );
        assert!(failures.iter().any(|failure| matches!(failure,
            crate::diagnostics::Failure::Parser { context, .. }
            if context.reason == ParserReason::ScanIncomplete && context.files_seen == Some(0)
        )));

        write_transcript(
            &path,
            &[transcript_line(
                "valid-after-rejection",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        let corrected =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(corrected.scan_status, UsageScanStatus::Complete);
        assert_eq!(corrected.daily_usage[&now().date()].observed_tokens, 100);
        let revision = stored_daily_revision(&fixture.database(), now().date());
        let repeated =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(repeated.scan_status, UsageScanStatus::Complete);
        assert_eq!(repeated.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision
        );
    }

    #[test]
    fn parser_16_rechecks_a_parser_15_checkpoint_that_lost_its_rejection() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                "{invalid json}".to_owned(),
                transcript_line(
                    "retained-valid-usage",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                ),
            ],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        // A released parser could lose the rejection after a byte boundary and
        // commit a complete file, despite the rejected prefix remaining on disk.
        connection
            .execute_batch(
                "UPDATE claude_usage_files SET parser_version = 15, completion_state = 'complete';
             UPDATE claude_usage_messages SET parser_version = 15;
             UPDATE claude_usage_frames SET parser_version = 15;
             UPDATE claude_usage_daily SET coverage = 'complete';
             INSERT OR REPLACE INTO claude_usage_index_meta(key, value)
             VALUES('usage_aggregate_parser_version', '15');",
            )
            .unwrap();
        drop(connection);

        let recovered =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(recovered.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(recovered.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            recovered.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        let revision = stored_daily_revision(&fixture.database(), now().date());
        let repeated =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(repeated.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision
        );
    }

    #[test]
    fn bounded_scan_discards_the_rest_of_a_rejected_oversized_line() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let path = config.join("projects/project-a/session.jsonl");
        let mut oversized = "x".repeat(MAX_TRANSCRIPT_LINE_BYTES + 1);
        oversized.push_str(&transcript_line(
            "fragment-inside-rejected-line",
            now() - Duration::minutes(4),
            "claude-sonnet-4-20250514",
            usage(999, 0, 0, 0),
        ));
        write_transcript(
            &path,
            &[
                oversized,
                transcript_line(
                    "valid-after-oversized-line",
                    now() - Duration::minutes(3),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                ),
            ],
        );
        index_local_usage_with_budget(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now(),
            ScanBudget {
                max_bytes: MAX_TRANSCRIPT_LINE_BYTES as u64 + 1,
                max_file_bytes: MAX_TRANSCRIPT_LINE_BYTES as u64 + 1,
                max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
            },
        )
        .unwrap();
        let resumed =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(resumed.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(resumed.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(stored_message_count(&fixture.database()), 1);
        let revision = stored_daily_revision(&fixture.database(), now().date());
        let repeated =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(repeated.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision
        );
    }

    #[test]
    fn scan_keeps_unknown_zero_token_metadata_partial_without_source_values() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let rejected = transcript_line(
            "rejected-zero-record",
            now() - Duration::minutes(4),
            "PRIVATE-INVALID-MODEL!",
            usage(0, 0, 0, 0),
        )
        .replacen("2.1.224", "2.1.292", 1);
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                transcript_line(
                    "valid-known-structure",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                )
                .replacen("2.1.224", "2.1.292", 1),
                rejected,
            ],
        );
        let mut observed = None;
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            observed = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now());
        });
        let observed = observed.unwrap();
        assert_eq!(observed.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(observed.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            observed.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert!(failures.iter().any(|failure| matches!(failure,
            crate::diagnostics::Failure::Parser { context, .. }
            if context.reason == ParserReason::InvalidMessageMetadata && context.rejection.as_ref().is_some_and(|detail| detail.field == crate::diagnostics::RejectionField::Model && detail.problem == crate::diagnostics::RejectionProblem::InvalidFormat && detail.token_counters == crate::diagnostics::TokenCounterState::Zero)
        )));
        assert!(
            !serde_json::to_string(&failures)
                .unwrap()
                .contains("PRIVATE-INVALID-MODEL")
        );
        assert_sqlite_artifacts_exclude(&fixture.database(), "PRIVATE-INVALID-MODEL");
    }

    #[test]
    fn out_of_range_sqlite_counters_do_not_discard_adjacent_messages() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let record = |id, tokens| transcript_line(id, now(), "claude-sonnet-4-5-20250929", tokens);
        let too_large = i64::MAX as u64 + 1;
        let records = [
            record("before", usage(20, 0, 0, 0)),
            record("sum", usage(i64::MAX as u64, 0, 0, 1)),
            record("tool", usage(3, 0, 0, 0)).replace(
                r#""web_search_requests":0"#,
                &format!(r#""web_search_requests":{too_large}"#),
            ),
            record("after", usage(30, 0, 0, 0)),
        ];
        write_transcript(&config.join("projects/project-a/session.jsonl"), &records);
        for _ in 0..2 {
            let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .unwrap();
            assert_eq!(local.scan_status, UsageScanStatus::Unavailable);
            assert_eq!(stored_message_count(&fixture.database()), 2);
            assert_eq!(local.daily_usage[&now().date()].observed_tokens, 50);
            assert_eq!(
                local.daily_usage[&now().date()].coverage,
                UsageCoverage::Partial
            );
        }
    }

    #[test]
    fn failed_batch_rolls_back_its_frames_and_replays_without_double_counting() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let records = (0..TRANSCRIPT_WRITE_BATCH_SIZE + 2)
            .map(|index| {
                transcript_line(
                    &format!("message-{index}"),
                    now(),
                    "claude-sonnet-4-5-20250929",
                    usage(100, 0, 0, 0),
                )
            })
            .collect::<Vec<_>>();
        write_transcript(&config.join("projects/project-a/session.jsonl"), &records);
        let mut connection = Connection::open(fixture.database()).unwrap();
        ensure_index_schema(&mut connection, &fixture.database()).unwrap();
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER reject_message BEFORE INSERT ON claude_usage_messages
             WHEN (SELECT count(*) FROM claude_usage_messages) = {}
             BEGIN SELECT RAISE(ABORT, 'message rejected'); END;",
                TRANSCRIPT_WRITE_BATCH_SIZE + 1
            ))
            .unwrap();
        let scan =
            || index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(scan().scan_status, UsageScanStatus::Unavailable);
        assert_eq!(stored_file_count(&fixture.database()), 0);
        assert_eq!(
            stored_frame_count(&fixture.database()),
            TRANSCRIPT_WRITE_BATCH_SIZE as u64
        );
        assert_eq!(
            stored_message_count(&fixture.database()),
            TRANSCRIPT_WRITE_BATCH_SIZE as u64
        );

        connection
            .execute_batch("DROP TRIGGER reject_message")
            .unwrap();
        let resumed = scan();
        assert_eq!(resumed.scan_status, UsageScanStatus::Complete);
        assert_eq!(
            resumed.daily_usage[&now().date()].observed_tokens,
            records.len() as u64 * 100
        );
        assert_eq!(
            stored_message_count(&fixture.database()),
            records.len() as u64
        );
        assert!(!scan().aggregate_changed);
    }

    #[test]
    fn scan_reports_the_original_sqlite_category_when_a_frame_write_fails() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "valid-constrained-frame",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        let mut connection = Connection::open(fixture.database()).unwrap();
        ensure_index_schema(&mut connection, &fixture.database()).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fail_test_frame BEFORE INSERT ON claude_usage_frames
             BEGIN SELECT RAISE(ABORT, 'PRIVATE-SQLITE-DETAIL'); END;",
            )
            .unwrap();
        drop(connection);
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let scan = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .unwrap();
            assert_eq!(scan.scan_status, UsageScanStatus::Unavailable);
        });
        let database = failures
            .iter()
            .find_map(|failure| {
                if let crate::diagnostics::Failure::Database { context, .. } = failure {
                    Some(context)
                } else {
                    None
                }
            })
            .expect("a failed real SQLite write must have a bounded database report");
        assert_eq!(
            database.sqlite_category,
            Some(crate::diagnostics::SqliteCategory::Constraint)
        );
        assert!(
            !serde_json::to_string(&failures)
                .unwrap()
                .contains("PRIVATE-SQLITE-DETAIL")
        );
        assert_eq!(stored_message_count(&fixture.database()), 0);
    }

    #[test]
    fn persistent_scan_error_reports_final_file_and_daily_pricing_state() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let path = config.join("projects/private-project/session.jsonl");
        write_transcript(
            &path,
            &[transcript_line(
                "private-message",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute("UPDATE claude_usage_daily SET priced_tokens = 0, cost_usd = NULL, pricing_basis = NULL", []).unwrap();
        drop(connection);
        use std::io::Write;
        std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{invalid json}\n")
            .unwrap();
        for _ in 0..2 {
            let failures = crate::diagnostics::collect_failures_for_test(|| {
                index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                    .unwrap();
            });
            let scan = failures
                .iter()
                .find_map(|failure| match failure {
                    crate::diagnostics::Failure::Parser { context, .. }
                        if context.reason == ParserReason::ScanIncomplete =>
                    {
                        context.scan.as_ref()
                    }
                    _ => None,
                })
                .expect("a retained error must keep reporting the scan blocker");
            assert_eq!(
                scan.status,
                crate::diagnostics::scan::ScanStatus::Unavailable
            );
            assert_eq!(scan.files.error, 1);
            assert_eq!(scan.days[0].observed_tokens, 100);
            assert_eq!(scan.days[0].priced_tokens, 0);
            assert_eq!(scan.days[0].cost_micros, None);
            assert!(
                !serde_json::to_string(&failures)
                    .unwrap()
                    .contains("private")
            );
        }
    }
    use std::{
        fs,
        path::{Path, PathBuf},
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    use time::{Duration, format_description::well_known::Rfc3339};

    use super::*;
    use crate::daily_usage_aggregate::calculate_daily_usage_aggregates;
    use crate::sanitized::{UsageCoverage, UsageEvidenceBasis, UsageTotal};

    const SALT: [u8; 32] = [0x5a; 32];
    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct FixtureRoot(PathBuf);

    impl FixtureRoot {
        fn new() -> Self {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "touchgrassbar-claude-usage-test-{}-{timestamp}-{}",
                std::process::id(),
                NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn database(&self) -> PathBuf {
            self.0.join("native.sqlite3")
        }

        fn config(&self) -> PathBuf {
            let path = self.0.join("config");
            fs::create_dir_all(path.join("projects")).unwrap();
            path
        }

        fn probe(&self) -> PathBuf {
            self.0.join("probe")
        }
    }

    impl Drop for FixtureRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn now() -> OffsetDateTime {
        OffsetDateTime::parse("2026-08-07T12:00:00Z", &Rfc3339).unwrap()
    }

    #[test]
    fn thirty_day_sync_fixture_keeps_each_day_revision_and_parser_correction() {
        let now = now();
        let first_day = now.date() - Duration::days(1);
        let second_day = now.date() - Duration::days(2);
        let usage = |tokens| DailyUsageEvidence {
            unresolved_overlap: false,
            observed_tokens: tokens,
            coverage: UsageCoverage::Complete,
            observed_through: Some(now - Duration::minutes(1)),
        };
        let local = LocalUsageObservation {
            daily_usage: BTreeMap::from([(first_day, usage(100)), (second_day, usage(200))]),
            daily_cost: BTreeMap::new(),
            top_model_usage: None,
            pricing_basis: None,
            scan_status: UsageScanStatus::Complete,
            latest_pending_modified_at: None,
            latest_error_modified_at: None,
            scan_scope_known: true,
            transcript_source_present: true,
            aggregate_changed: true,
            daily_corrections: BTreeMap::from([
                (
                    first_day,
                    ProviderCorrection::ParserCorrection { source_revision: 2 },
                ),
                (
                    second_day,
                    ProviderCorrection::ParserCorrection { source_revision: 5 },
                ),
            ]),
            correction: None,
        };

        let evidence = provider_usage_evidence(Some(&local), now);
        let daily = calculate_daily_usage_aggregates(&evidence, now, now.date(), 30);

        assert_eq!(daily.len(), 2);
        assert_eq!(
            local.daily_corrections[&first_day],
            ProviderCorrection::ParserCorrection { source_revision: 2 }
        );
        assert_eq!(
            local.daily_corrections[&second_day],
            ProviderCorrection::ParserCorrection { source_revision: 5 }
        );
    }

    #[test]
    fn sqlite_history_loader_keeps_sparse_day_cost_and_correction_evidence() {
        let fixture = FixtureRoot::new();
        prepare_database(&fixture.database()).expect("the Claude index must prepare");
        let connection = Connection::open(fixture.database()).unwrap();
        let priced_day = now().date() - Duration::days(1);
        let unpriced_day = now().date() - Duration::days(3);
        connection
            .execute(
                "INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision,
                   priced_tokens, cost_usd, cost_modeled, pricing_basis,
                   pricing_fingerprint, correction_provenance,
                   correction_source_revision
                 ) VALUES(?1, 100, 'complete', ?2, 2, 100, 1.5, 0,
                          'anthropic-standard-2026-08-07-v1', 'fixture-price',
                          'parser-correction', 2)",
                params![
                    priced_day.to_string(),
                    (now() - Duration::minutes(1)).format(&Rfc3339).unwrap()
                ],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision,
                   priced_tokens, cost_usd, cost_modeled, pricing_basis,
                   pricing_fingerprint, correction_provenance,
                   correction_source_revision
                 ) VALUES(?1, 40, 'partial', ?2, 1, 0, NULL, 0,
                          NULL, NULL, NULL, NULL)",
                params![
                    unpriced_day.to_string(),
                    (now() - Duration::minutes(2)).format(&Rfc3339).unwrap()
                ],
            )
            .unwrap();

        let history = load_daily_usage_history(&connection, now(), now().date(), 30, None)
            .expect("the stored sparse history must load");

        assert_eq!(history.len(), 2);
        let (_, priced, correction) = history
            .iter()
            .find(|(day, _, _)| *day == priced_day)
            .expect("the priced day must remain present");
        assert_eq!(
            *correction,
            Some(ProviderCorrection::ParserCorrection { source_revision: 2 })
        );
        let UsageTotal::Current {
            observed_tokens,
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            ..
        } = priced
        else {
            panic!("the priced day must be current");
        };
        assert_eq!(*observed_tokens, 100);
        assert_eq!(*api_equivalent_cost_usd, Some(1.5));
        assert_eq!(
            api_equivalent_cost_basis.as_deref(),
            Some("anthropic-standard-2026-08-07-v1")
        );

        let (_, unpriced, correction) = history
            .iter()
            .find(|(day, _, _)| *day == unpriced_day)
            .expect("the unpriced sparse day must remain present");
        assert_eq!(*correction, None);
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            api_equivalent_cost_usd,
            ..
        } = unpriced
        else {
            panic!("the sparse day must be current");
        };
        assert_eq!(*coverage, UsageCoverage::Partial);
        assert_eq!(*observed_tokens, 40);
        assert_eq!(*api_equivalent_cost_usd, None);
    }

    fn transcript_line(
        id: &str,
        timestamp: OffsetDateTime,
        model: &str,
        usage: ClaudeTokenUsage,
    ) -> String {
        let cache_creation = usage
            .cache_creation_5m_input
            .zip(usage.cache_creation_1h_input)
            .map(|(five_minutes, one_hour)| {
                format!(
                    r#", "cache_creation":{{"ephemeral_5m_input_tokens":{five_minutes},"ephemeral_1h_input_tokens":{one_hour}}}"#
                )
            })
            .unwrap_or_default();
        format!(
            r#"{{"type":"assistant","uuid":"frame-{id}","timestamp":"{}","version":"2.1.224","sessionId":"PRIVATE-SESSION","cwd":"/PRIVATE/PATH","message":{{"id":"{id}","type":"message","role":"assistant","model":"{model}","content":[{{"type":"text","text":"PRIVATE-CONTENT"}}],"usage":{{"input_tokens":{},"cache_creation_input_tokens":{},"cache_read_input_tokens":{},"output_tokens":{}{cache_creation},"server_tool_use":{{"web_search_requests":0,"web_fetch_requests":0}}}}}}}}"#,
            timestamp.format(&Rfc3339).unwrap(),
            usage.input,
            usage.cache_creation_input,
            usage.cache_read_input,
            usage.output,
        )
    }

    fn api_error_transcript_line() -> String {
        format!(
            r#"{{"cwd":"/PRIVATE/PATH","entrypoint":"cli","error":"PRIVATE-API-ERROR","gitBranch":"PRIVATE-BRANCH","isApiErrorMessage":true,"isSidechain":false,"message":{{"container":null,"content":[{{"text":"PRIVATE-CONTENT","type":"text"}}],"context_management":null,"diagnostics":null,"id":"PRIVATE-API-MESSAGE-ID","model":"<synthetic>","role":"assistant","stop_details":null,"stop_reason":"stop_sequence","stop_sequence":"","type":"message","usage":{{"cache_creation":{{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":0}},"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"inference_geo":null,"input_tokens":0,"iterations":null,"output_tokens":0,"output_tokens_details":null,"server_tool_use":{{"web_fetch_requests":0,"web_search_requests":0}},"service_tier":null,"speed":null}}}},"parentUuid":"PRIVATE-PARENT","sessionId":"PRIVATE-SESSION","session_id":"PRIVATE-SESSION","timestamp":"{}","type":"assistant","userType":"external","uuid":"PRIVATE-API-FRAME-ID","version":"2.1.241"}}"#,
            (now() - Duration::minutes(4)).format(&Rfc3339).unwrap()
        )
    }

    fn claude_code_2_1_258_api_error_transcript_line() -> String {
        api_error_transcript_line()
            .replacen(
                r#""cwd":"/PRIVATE/PATH","#,
                r#""apiErrorStatus":429,"cwd":"/PRIVATE/PATH","#,
                1,
            )
            .replacen(
                r#""gitBranch":"PRIVATE-BRANCH","#,
                r#""errorDetails":"PRIVATE-ERROR-DETAILS","gitBranch":"PRIVATE-BRANCH","#,
                1,
            )
            .replacen(
                r#""sessionId":"PRIVATE-SESSION","#,
                r#""requestId":"PRIVATE-REQUEST","sessionId":"PRIVATE-SESSION","#,
                1,
            )
            .replacen(r#""version":"2.1.241""#, r#""version":"2.1.258""#, 1)
    }

    fn claude_code_2_1_241_transcript_line() -> String {
        format!(
            r#"{{"cwd":"/PRIVATE/PATH","effort":"medium","entrypoint":"cli","gitBranch":"PRIVATE-BRANCH","isSidechain":false,"message":{{"content":[{{"text":"PRIVATE-CONTENT","type":"text"}}],"diagnostics":null,"id":"PRIVATE-VALID-MESSAGE-ID","model":"claude-sonnet-4-5-20250929","role":"assistant","stop_details":null,"stop_reason":"end_turn","stop_sequence":null,"type":"message","usage":{{"cache_creation":{{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":20}},"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"inference_geo":"not_available","input_tokens":10,"iterations":[{{"cache_creation":{{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":20}},"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"input_tokens":10,"output_tokens":40,"type":"message"}}],"output_tokens":40,"output_tokens_details":{{"thinking_tokens":15}},"server_tool_use":{{"web_fetch_requests":0,"web_search_requests":0}},"service_tier":"standard","speed":"standard"}}}},"parentUuid":"PRIVATE-PARENT","requestId":"PRIVATE-REQUEST","sessionId":"PRIVATE-SESSION","session_id":"PRIVATE-SESSION","timestamp":"{}","type":"assistant","userType":"external","uuid":"PRIVATE-VALID-FRAME-ID","version":"2.1.241"}}"#,
            (now() - Duration::minutes(5)).format(&Rfc3339).unwrap()
        )
    }

    fn claude_code_2_1_258_transcript_line() -> String {
        claude_code_2_1_241_transcript_line()
            .replacen(
                r#""cwd":"/PRIVATE/PATH","#,
                r#""apiBlockIndex":0,"cwd":"/PRIVATE/PATH","#,
                1,
            )
            .replacen(r#""version":"2.1.241""#, r#""version":"2.1.258""#, 1)
    }

    // Exact CLI packages serialized these fields from a synthetic localhost
    // Messages stream. No provider credentials or private transcripts were used.
    fn september_claude_transcript_line(version: &str) -> String {
        if version == "2.1.263" {
            return claude_code_2_1_263_transcript_line(true);
        }
        let mut record: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
        record["version"] = serde_json::json!(version);
        record["timestamp"] = serde_json::json!("2026-09-05T11:55:00Z");
        record["message"]["model"] = serde_json::json!("claude-fable-5-1");
        record.as_object_mut().unwrap().remove("session_id");
        record["message"]
            .as_object_mut()
            .unwrap()
            .remove("diagnostics");
        if version == "2.1.236" {
            record.as_object_mut().unwrap().remove("apiBlockIndex");
        }
        record.to_string()
    }

    // Sanitized records from the exact 2.1.263 native package in --bare mode,
    // with an isolated config and synthetic localhost Messages stream. Only
    // identifiers, the path, text, and timestamp were replaced. The stream
    // without iteration data or a request-id header produced the base record.
    // The second stream supplied both and produced the two additions below.
    // Neither run emitted session_id.
    fn claude_code_2_1_263_transcript_line(matching_iteration: bool) -> String {
        let mut record = serde_json::json!({
            "parentUuid": "PRIVATE-PARENT",
            "isSidechain": false,
            "message": {
                "id": "PRIVATE-VALID-MESSAGE-ID",
                "type": "message",
                "role": "assistant",
                "model": "claude-fable-5-1",
                "content": [{"type": "text", "text": "PRIVATE-CONTENT"}],
                "stop_reason": "end_turn",
                "stop_sequence": null,
                "usage": {
                    "input_tokens": 11,
                    "cache_creation_input_tokens": 21,
                    "cache_read_input_tokens": 31,
                    "output_tokens": 41,
                    "output_tokens_details": {"thinking_tokens": 7},
                    "server_tool_use": {"web_search_requests": 0, "web_fetch_requests": 0},
                    "service_tier": "standard",
                    "cache_creation": {
                        "ephemeral_1h_input_tokens": 0,
                        "ephemeral_5m_input_tokens": 21
                    },
                    "inference_geo": "not_available",
                    "iterations": [],
                    "speed": "standard"
                },
                "stop_details": null
            },
            "apiBlockIndex": 0,
            "type": "assistant",
            "uuid": "PRIVATE-VALID-FRAME-ID",
            "timestamp": "2026-09-05T11:55:00Z",
            "effort": "high",
            "userType": "external",
            "entrypoint": "sdk-cli",
            "cwd": "/PRIVATE/PATH",
            "sessionId": "PRIVATE-SESSION",
            "version": "2.1.263",
            "gitBranch": "HEAD"
        });
        if matching_iteration {
            record["requestId"] = serde_json::json!("PRIVATE-REQUEST");
            record["message"]["usage"]["iterations"] = serde_json::json!([{
                "input_tokens": 11,
                "cache_creation_input_tokens": 21,
                "cache_read_input_tokens": 31,
                "output_tokens": 41,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": 21,
                    "ephemeral_1h_input_tokens": 0
                },
                "type": "message"
            }]);
        }
        record.to_string()
    }

    fn write_transcript(path: &Path, lines: &[String]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{}\n", lines.join("\n"))).unwrap();
    }

    fn assert_sqlite_artifacts_exclude(database_path: &Path, forbidden: &str) {
        for suffix in ["", "-wal", "-shm"] {
            let mut artifact = database_path.as_os_str().to_os_string();
            artifact.push(suffix);
            let artifact = PathBuf::from(artifact);
            let Ok(bytes) = fs::read(artifact) else {
                continue;
            };
            assert!(
                !bytes
                    .windows(forbidden.len())
                    .any(|window| window == forbidden.as_bytes()),
                "private content reached a SQLite artifact"
            );
        }
    }

    fn set_modified_at(path: &Path, timestamp: OffsetDateTime) {
        let modified = std::time::SystemTime::UNIX_EPOCH
            + StdDuration::from_secs(u64::try_from(timestamp.unix_timestamp()).unwrap());
        let times = fs::FileTimes::new().set_modified(modified);
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(times)
            .unwrap();
    }

    fn usage(input: u64, cache_creation: u64, cache_read: u64, output: u64) -> ClaudeTokenUsage {
        ClaudeTokenUsage {
            input,
            cache_creation_input: cache_creation,
            cache_read_input: cache_read,
            output,
            cache_creation_5m_input: Some(cache_creation),
            cache_creation_1h_input: Some(0),
        }
    }

    fn pricing_catalog_with_standard_output_rate(
        model_name: &str,
        output_rate: f64,
    ) -> super::super::pricing::PricingCatalog {
        let mut manifest: serde_json::Value =
            serde_json::from_str(super::super::pricing::bundled_manifest_for_test()).unwrap();
        let model = manifest["models"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|model| model["name"].as_str() == Some(model_name))
            .unwrap();
        for period in model["standardPeriods"].as_array_mut().unwrap() {
            period["outputUsdPerMillion"] = serde_json::Value::from(output_rate);
        }
        super::super::pricing::catalog_from_manifest_for_test(
            &serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap()
    }

    fn pricing_catalog_with_basis(basis: &str) -> super::super::pricing::PricingCatalog {
        let mut manifest: serde_json::Value =
            serde_json::from_str(super::super::pricing::bundled_manifest_for_test()).unwrap();
        manifest["basis"] = serde_json::Value::from(basis);
        super::super::pricing::catalog_from_manifest_for_test(
            &serde_json::to_string(&manifest).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn schema_migration_preserves_legacy_supersede_edges_and_forces_parser_rescan() {
        let fixture = FixtureRoot::new();
        let database = fixture.database();
        let mut connection = Connection::open(&database).unwrap();
        ensure_index_schema(&mut connection, &database).unwrap();
        connection
            .execute(
                "INSERT INTO claude_usage_messages(
                   frame_key, supersedes_frame_key, message_key, day, observed_at, model,
                   input_tokens, cache_creation_input_tokens, cache_read_input_tokens,
                   output_tokens, has_unknown_paid_server_tool, observed_tokens, complete,
                   parser_version
                 ) VALUES(
                   'replacement-key', 'superseded-key', 'message-key', '2026-08-07',
                   '2026-08-07T10:00:00Z', 'claude-sonnet-4-5-20250929',
                   1, 0, 0, 1, 0, 2, 1, 1
                 )",
                [],
            )
            .unwrap();
        connection
            .execute_batch(
                "DROP TABLE claude_usage_message_supersedes;
                 DROP TABLE claude_usage_frames;
                 UPDATE touchgrassbar_schema_versions
                 SET version = 1 WHERE module = 'claude-usage-index';",
            )
            .unwrap();

        ensure_index_schema(&mut connection, &database).unwrap();

        assert_eq!(
            usage_index_schema_version(&connection).unwrap(),
            USAGE_INDEX_SCHEMA_VERSION
        );
        assert_eq!(stored_supersede_edge_count(&database), 1);
        assert_eq!(stored_frame_count(&database), 1);
        assert_eq!(
            connection
                .query_row(
                    "SELECT aggregate_applied
                     FROM claude_usage_message_supersedes",
                    [],
                    |row| row.get::<_, u64>(0),
                )
                .unwrap(),
            1
        );
        assert!(usage_index_backup_path(&database, 1).is_file());
        let old_checkpoint = StoredFileSummary {
            identity: "device:inode".to_owned(),
            size: 10,
            modified_ns: 20,
            parsed_offset: 10,
            resume_anchor: Some("anchor".to_owned()),
            parser_version: TRANSCRIPT_PARSER_VERSION - 1,
            completion_state: "complete".to_owned(),
        };
        assert!(old_checkpoint.needs_work("device:inode", 10, 20));
    }

    #[test]
    fn schema_migration_adds_correction_fields_without_inventing_them() {
        let fixture = FixtureRoot::new();
        let database = fixture.database();
        let mut connection = Connection::open(&database).unwrap();
        ensure_index_schema(&mut connection, &database).unwrap();
        connection
            .execute_batch(
                "DROP TABLE claude_usage_daily;
                 CREATE TABLE claude_usage_daily (
                   day TEXT PRIMARY KEY NOT NULL,
                   observed_tokens INTEGER NOT NULL,
                   coverage TEXT NOT NULL CHECK (coverage IN ('complete', 'partial')),
                   observed_through TEXT NOT NULL,
                   revision INTEGER NOT NULL CHECK (revision >= 1),
                   priced_tokens INTEGER NOT NULL DEFAULT 0,
                   cost_usd REAL,
                   pricing_basis TEXT,
                   pricing_fingerprint TEXT
                 );
                 INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision
                 ) VALUES(
                   '2026-08-07', 40, 'complete', '2026-08-07T12:00:00Z', 3
                 );
                 UPDATE touchgrassbar_schema_versions
                 SET version = 3 WHERE module = 'claude-usage-index';",
            )
            .unwrap();

        ensure_index_schema(&mut connection, &database).unwrap();

        assert_eq!(
            usage_index_schema_version(&connection).unwrap(),
            USAGE_INDEX_SCHEMA_VERSION
        );
        let stored = connection
            .query_row(
                "SELECT observed_tokens, revision, cost_modeled,
                        correction_provenance, correction_source_revision
                 FROM claude_usage_daily WHERE day = '2026-08-07'",
                [],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, bool>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<u64>>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(stored, (40, 3, false, None, None));
        assert!(usage_index_backup_path(&database, 3).is_file());
    }

    #[test]
    fn schema_migration_discards_a_marker_without_its_source_revision() {
        let fixture = FixtureRoot::new();
        let database = fixture.database();
        let mut connection = Connection::open(&database).unwrap();
        ensure_index_schema(&mut connection, &database).unwrap();
        connection
            .execute_batch(
                "DROP TABLE claude_usage_daily;
                 CREATE TABLE claude_usage_daily (
                   day TEXT PRIMARY KEY NOT NULL,
                   observed_tokens INTEGER NOT NULL,
                   coverage TEXT NOT NULL CHECK (coverage IN ('complete', 'partial')),
                   observed_through TEXT NOT NULL,
                   revision INTEGER NOT NULL CHECK (revision >= 1),
                   priced_tokens INTEGER NOT NULL DEFAULT 0,
                   cost_usd REAL,
                   pricing_basis TEXT,
                   pricing_fingerprint TEXT,
                   correction_provenance TEXT CHECK (
                     correction_provenance IS NULL
                     OR correction_provenance = 'parser-correction'
                   )
                 );
                 INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision,
                   correction_provenance
                 ) VALUES(
                   '2026-08-07', 40, 'complete', '2026-08-07T12:00:00Z', 3,
                   'parser-correction'
                 );
                 UPDATE touchgrassbar_schema_versions
                 SET version = 4 WHERE module = 'claude-usage-index';",
            )
            .unwrap();

        ensure_index_schema(&mut connection, &database).unwrap();

        let stored = connection
            .query_row(
                "SELECT correction_provenance, correction_source_revision
                 FROM claude_usage_daily WHERE day = '2026-08-07'",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<u64>>(1)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(stored, (None, None));
        assert!(usage_index_backup_path(&database, 4).is_file());
    }

    #[test]
    fn parser_counts_claude_categories_once_and_discards_content() {
        let line = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.224",
          "sessionId":"PRIVATE-SESSION",
          "cwd":"/PRIVATE/PATH",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[{"type":"thinking","thinking":"PRIVATE-CONTENT"}],
            "usage":{
              "input_tokens":10,
              "cache_creation_input_tokens":20,
              "cache_read_input_tokens":30,
              "output_tokens":40,
              "cache_creation":{
                "ephemeral_5m_input_tokens":20,
                "ephemeral_1h_input_tokens":0
              }
            }
          }
        }"#;

        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(line, &SALT) else {
            panic!("supported assistant metadata must parse");
        };

        assert_eq!(message.usage.observed_tokens(), Some(100));
        assert_eq!(message.usage.output, 40);
        assert_eq!(message.day.to_string(), "2026-08-07");
        assert_eq!(message.model, "claude-sonnet-4-20250514");
        assert_eq!(message.pricing.web_search_requests, Some(0));
        assert_eq!(message.pricing.web_fetch_requests, Some(0));
        assert_eq!(message.pricing.code_execution_requests, None);
        assert!(!message.pricing.has_unknown_paid_server_tool);
        let reduced = format!("{message:?}");
        for forbidden in [
            "PRIVATE-CONTENT",
            "PRIVATE-MESSAGE-ID",
            "PRIVATE-SESSION",
            "/PRIVATE/PATH",
        ] {
            assert!(!reduced.contains(forbidden));
        }
    }

    #[test]
    fn parser_marks_unmodeled_nested_beta_usage_metadata_partial() {
        for (case, field) in [
            ("fallback credit", r#""fallback_credit":{"amount":1}"#),
            ("iteration details", r#""iterations":[{"index":1}]"#),
            (
                "output token details",
                r#""output_tokens_details":{"reasoning_tokens":2}"#,
            ),
        ] {
            let line = transcript_line(
                "fixture-unmodeled-beta-usage",
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )
            .replacen(
                "\"server_tool_use\"",
                &format!("{field},\"server_tool_use\""),
                1,
            );

            let TranscriptLineOutcome::Usage(message) =
                parse_transcript_line(line.as_bytes(), &SALT)
            else {
                panic!("{case} must retain known token evidence");
            };

            assert_eq!(message.usage.observed_tokens(), Some(100), "{case}");
            assert!(!message.complete, "{case}");
        }
    }

    #[test]
    fn unknown_usage_counter_is_partial_unpriced_and_absent_from_debug_output() {
        const UNKNOWN_KEY: &str = "future_private_output_tokens";
        const UNKNOWN_VALUE: &str = "918273645";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let line = transcript_line(
            "fixture-unknown-beta-usage",
            now() - Duration::minutes(1),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#""server_tool_use":{"web_search_requests":0,"web_fetch_requests":0}"#,
            &format!(
                r#""{UNKNOWN_KEY}":{UNKNOWN_VALUE},"server_tool_use":{{"web_search_requests":0,"web_fetch_requests":0}}"#
            ),
            1,
        );

        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(line.as_bytes(), &SALT)
        else {
            panic!("an unknown usage counter must retain known token evidence");
        };
        assert_eq!(message.usage.observed_tokens(), Some(2_000_000));
        assert!(!message.complete);
        let normalized_debug = format!("{message:?}");
        assert!(!normalized_debug.contains(UNKNOWN_KEY));
        assert!(!normalized_debug.contains(UNKNOWN_VALUE));

        write_transcript(&config.join("projects/project-a/session.jsonl"), &[line]);
        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("an unknown usage counter must retain known token evidence");
        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 2_000_000);
        assert_eq!(
            local.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        assert!(!local.daily_cost.contains_key(&now().date()));

        let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
            .expect("partial usage must produce a sanitized debug report");
        assert!(report.contains("pricing_status=unavailable"));
        assert!(!report.contains(UNKNOWN_KEY));
        assert!(!report.contains(UNKNOWN_VALUE));
        assert_sqlite_artifacts_exclude(&fixture.database(), UNKNOWN_KEY);
        assert_sqlite_artifacts_exclude(&fixture.database(), UNKNOWN_VALUE);
    }

    #[test]
    fn unknown_nested_usage_fields_are_partial_and_unpriced() {
        const UNKNOWN_KEY: &str = "future_private_billing_counter";
        const UNKNOWN_VALUE: &str = "918273645";
        let cases = [
            (
                "cache-creation",
                r#""ephemeral_5m_input_tokens":20"#,
                format!(r#""{UNKNOWN_KEY}":{UNKNOWN_VALUE},"ephemeral_5m_input_tokens":20"#,),
            ),
            (
                "server-tool-use",
                r#""web_search_requests":0"#,
                format!(r#""{UNKNOWN_KEY}":{UNKNOWN_VALUE},"web_search_requests":0"#),
            ),
        ];

        for (case, marker, replacement) in cases {
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            let line = transcript_line(
                &format!("fixture-unknown-nested-{case}"),
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )
            .replacen(marker, &replacement, 1);
            let TranscriptLineOutcome::Usage(message) =
                parse_transcript_line(line.as_bytes(), &SALT)
            else {
                panic!("unknown nested metadata must retain known token evidence");
            };
            assert_eq!(message.usage.observed_tokens(), Some(100));
            assert!(!message.complete);
            assert_eq!(
                message.pricing.has_unknown_paid_server_tool,
                case == "server-tool-use"
            );
            let normalized_debug = format!("{message:?}");
            assert!(!normalized_debug.contains(UNKNOWN_KEY));
            assert!(!normalized_debug.contains(UNKNOWN_VALUE));

            write_transcript(&config.join("projects/project-a/session.jsonl"), &[line]);
            let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .expect("unknown nested metadata must retain known token evidence");
            assert_eq!(local.daily_usage[&now().date()].observed_tokens, 100);
            assert_eq!(
                local.daily_usage[&now().date()].coverage,
                UsageCoverage::Partial
            );
            assert!(!local.daily_cost.contains_key(&now().date()));

            let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
                .expect("partial usage must produce a sanitized debug report");
            assert!(report.contains("pricing_status=unavailable"));
            assert!(!report.contains(UNKNOWN_KEY));
            assert!(!report.contains(UNKNOWN_VALUE));
            assert_sqlite_artifacts_exclude(&fixture.database(), UNKNOWN_KEY);
            assert_sqlite_artifacts_exclude(&fixture.database(), UNKNOWN_VALUE);
        }
    }

    #[test]
    fn parser_reduces_server_tool_blocks_to_bounded_pricing_signals() {
        for name in [
            "code_execution",
            "bash_code_execution",
            "text_editor_code_execution",
        ] {
            let line = transcript_line(
                "fixture-code-execution",
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 0, 0, 40),
            )
            .replacen(
                r#"{"type":"text","text":"PRIVATE-CONTENT"}"#,
                &format!(
                    r#"{{"type":"server_tool_use","name":"{name}","input":{{"code":"PRIVATE-CONTENT"}}}}"#
                ),
                1,
            );
            let TranscriptLineOutcome::Usage(message) =
                parse_transcript_line(line.as_bytes(), &SALT)
            else {
                panic!("supported server-tool metadata must parse");
            };
            assert_eq!(message.pricing.code_execution_requests, Some(1));
            assert!(!message.pricing.has_unknown_paid_server_tool);
            assert!(!format!("{message:?}").contains("PRIVATE-CONTENT"));
        }

        let unknown = transcript_line(
            "fixture-unknown-server-tool",
            now() - Duration::minutes(1),
            "claude-sonnet-4-5-20250929",
            usage(10, 0, 0, 40),
        )
        .replacen(
            r#"{"type":"text","text":"PRIVATE-CONTENT"}"#,
            r#"{"type":"server_tool_use","name":"advisor","input":{"secret":"PRIVATE-CONTENT"}}"#,
            1,
        );
        let TranscriptLineOutcome::Usage(message) =
            parse_transcript_line(unknown.as_bytes(), &SALT)
        else {
            panic!("unknown server-tool metadata must retain token evidence");
        };
        assert_eq!(message.pricing.code_execution_requests, None);
        assert!(message.pricing.has_unknown_paid_server_tool);
        let reduced = format!("{message:?}");
        assert!(!reduced.contains("advisor"));
        assert!(!reduced.contains("PRIVATE-CONTENT"));
    }

    #[test]
    fn parser_bounds_supersedes_and_content_metadata_lists() {
        let superseded = (0..=MAX_SUPERSEDED_FRAMES)
            .map(|index| format!(r#""frame-{index}""#))
            .collect::<Vec<_>>()
            .join(",");
        let too_many_superseded = transcript_line(
            "fixture-too-many-superseded",
            now() - Duration::minutes(1),
            "claude-sonnet-4-5-20250929",
            usage(10, 0, 0, 40),
        )
        .replacen(
            r#""timestamp""#,
            &format!(r#""supersedes":[{superseded}],"timestamp""#),
            1,
        );
        assert_eq!(
            parse_transcript_line(too_many_superseded.as_bytes(), &SALT),
            TranscriptLineOutcome::Invalid
        );

        let content = std::iter::repeat_n(
            r#"{"type":"text","text":"PRIVATE-CONTENT"}"#,
            MAX_ASSISTANT_CONTENT_BLOCKS + 1,
        )
        .collect::<Vec<_>>()
        .join(",");
        let too_many_blocks = transcript_line(
            "fixture-too-many-blocks",
            now() - Duration::minutes(1),
            "claude-sonnet-4-5-20250929",
            usage(10, 0, 0, 40),
        )
        .replacen(r#"{"type":"text","text":"PRIVATE-CONTENT"}"#, &content, 1);
        let TranscriptLineOutcome::Usage(message) =
            parse_transcript_line(too_many_blocks.as_bytes(), &SALT)
        else {
            panic!("extra content blocks must retain token evidence");
        };
        assert!(message.pricing.has_unknown_paid_server_tool);
        assert!(!format!("{message:?}").contains("PRIVATE-CONTENT"));
    }

    #[test]
    fn parser_ignores_non_assistant_records_and_keeps_unreadable_schemas_frame_only() {
        let user = br#"{"type":"user","message":{"content":"PRIVATE-CONTENT"}}"#;
        assert_eq!(
            parse_transcript_line(user, &SALT),
            TranscriptLineOutcome::Ignored
        );

        // A message this parser cannot read keeps its frame and contributes no
        // tokens, whatever version wrote it.
        let future = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"3.0.0",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-future",
            "usage":{
              "input_tokens":1,
              "cache_creation_input_tokens":0,
              "cache_read_input_tokens":0,
              "output_tokens":1
            }
          }
        }"#;
        assert!(matches!(
            parse_transcript_line(future, &SALT),
            TranscriptLineOutcome::FrameOnly(_)
        ));

        // New metadata does not remove the known counters. Its meaning is
        // unknown, so the record remains partial and unpriced.
        let unreviewed_shape = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.262",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[],
            "usage":{
              "input_tokens":10,
              "cache_creation_input_tokens":0,
              "cache_read_input_tokens":0,
              "output_tokens":40,
              "future_paid_tokens":7
            }
          }
        }"#;
        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(unreviewed_shape, &SALT)
        else {
            panic!("known counters must survive unknown metadata");
        };
        assert_eq!(message.usage.observed_tokens(), Some(50));
        assert!(!message.complete);

        // A record with no readable line at all is still invalid.
        assert_eq!(
            parse_transcript_line(b"{not json", &SALT),
            TranscriptLineOutcome::Invalid
        );
    }

    #[test]
    fn parser_keeps_partial_tokens_when_cache_breakdown_is_invalid() {
        let line = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.224",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[],
            "usage":{
              "input_tokens":1,
              "cache_creation_input_tokens":2,
              "cache_read_input_tokens":3,
              "output_tokens":4,
              "cache_creation":{
                "ephemeral_5m_input_tokens":2,
                "ephemeral_1h_input_tokens":1
              }
            }
          }
        }"#;

        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(line, &SALT) else {
            panic!("valid top-level counters must remain partial evidence");
        };
        assert_eq!(message.usage.observed_tokens(), Some(10));
        assert_eq!(message.usage.cache_creation_5m_input, None);
        assert_eq!(message.usage.cache_creation_1h_input, None);
        assert!(!message.complete);
    }

    #[test]
    fn parser_accepts_verified_claude_code_2_1_223_schema() {
        let line = transcript_line(
            "verified-previous-patch",
            now(),
            "claude-sonnet-4-20250514",
            ClaudeTokenUsage {
                input: 10,
                cache_creation_input: 20,
                cache_read_input: 30,
                output: 40,
                cache_creation_5m_input: Some(20),
                cache_creation_1h_input: Some(0),
            },
        )
        .replace("\"version\":\"2.1.224\"", "\"version\":\"2.1.223\"");

        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(line.as_bytes(), &SALT)
        else {
            panic!("the verified Claude Code 2.1.223 schema must be accepted");
        };
        assert_eq!(message.usage.observed_tokens(), Some(100));
        assert!(message.complete);
    }

    #[test]
    fn parser_accepts_unreviewed_versions_and_marks_nullable_cache_counters_partial() {
        // A later Claude Code release that keeps the reviewed usage shape must
        // keep contributing its tokens. Withholding them would report zero for
        // work that happened.
        let future_patch = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.225",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[],
            "usage":{
              "input_tokens":10,
              "cache_creation_input_tokens":0,
              "cache_read_input_tokens":0,
              "output_tokens":40
            }
          }
        }"#;
        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(future_patch, &SALT)
        else {
            panic!("an unreviewed version with a reviewed shape must keep its tokens");
        };
        assert_eq!(message.usage.observed_tokens(), Some(50));
        assert!(message.complete);

        let nullable = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.224",
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[],
            "usage":{
              "input_tokens":10,
              "cache_creation_input_tokens":null,
              "cache_read_input_tokens":null,
              "output_tokens":40
            }
          }
        }"#;
        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(nullable, &SALT) else {
            panic!("known nullable metadata must retain partial token evidence");
        };
        assert_eq!(message.usage.observed_tokens(), Some(50));
        assert!(!message.complete);
    }

    #[test]
    fn parser_ignores_only_the_reviewed_zero_usage_api_error_shape() {
        let reviewed = api_error_transcript_line();
        assert_eq!(
            parse_transcript_line(reviewed.as_bytes(), &SALT),
            TranscriptLineOutcome::Ignored
        );

        for unreviewed in [
            reviewed.replacen("\"input_tokens\":0", "\"input_tokens\":1", 1),
            reviewed.replacen("\"error\":\"PRIVATE-API-ERROR\",", "", 1),
            reviewed.replacen("<synthetic>", "<different>", 1),
            reviewed.replacen(
                "\"input_tokens\":0",
                "\"future_paid_tokens\":0,\"input_tokens\":0",
                1,
            ),
            reviewed.replacen("\"iterations\":null", "\"iterations\":[]", 1),
            reviewed.replacen(
                "\"text\":\"PRIVATE-CONTENT\",\"type\":\"text\"",
                "\"future_cost\":0,\"text\":\"PRIVATE-CONTENT\",\"type\":\"text\"",
                1,
            ),
            reviewed.replacen(
                "\"timestamp\"",
                "\"supersedes\":[\"frame-other\"],\"timestamp\"",
                1,
            ),
        ] {
            assert!(matches!(
                parse_transcript_line(unreviewed.as_bytes(), &SALT),
                TranscriptLineOutcome::FrameOnly(_)
            ));
        }
    }

    #[test]
    fn parser_ignores_only_the_reviewed_claude_code_2_1_258_api_error_shape() {
        let reviewed = claude_code_2_1_258_api_error_transcript_line();
        assert_eq!(
            parse_transcript_line(reviewed.as_bytes(), &SALT),
            TranscriptLineOutcome::Ignored
        );

        for unreviewed in [
            reviewed.replacen("\"apiErrorStatus\":429", "\"apiErrorStatus\":200", 1),
            reviewed.replacen("\"errorDetails\":\"PRIVATE-ERROR-DETAILS\",", "", 1),
            reviewed.replacen("\"requestId\":\"PRIVATE-REQUEST\",", "", 1),
            reviewed.replacen(
                "\"requestId\":\"PRIVATE-REQUEST\",",
                "\"futureApiField\":true,\"requestId\":\"PRIVATE-REQUEST\",",
                1,
            ),
            reviewed.replacen(
                "\"apiErrorStatus\":429,",
                "\"apiErrorStatus\":429,\"futureApiField\":true,",
                1,
            ),
        ] {
            assert!(matches!(
                parse_transcript_line(unreviewed.as_bytes(), &SALT),
                TranscriptLineOutcome::FrameOnly(_)
            ));
        }

        // The reviewed error shape is recognized by its own fields, so a later
        // Claude Code release carrying it is still ignored rather than counted
        // as an unpriced synthetic message.
        assert_eq!(
            parse_transcript_line(
                reviewed
                    .replacen("\"version\":\"2.1.258\"", "\"version\":\"2.1.262\"", 1)
                    .as_bytes(),
                &SALT
            ),
            TranscriptLineOutcome::Ignored
        );
    }

    #[test]
    fn parser_marks_aborted_wrappers_partial() {
        let aborted = br#"{
          "type":"assistant",
          "uuid":"PRIVATE-FRAME-ID",
          "timestamp":"2026-08-07T10:15:00Z",
          "version":"2.1.224",
          "aborted":true,
          "message":{
            "id":"PRIVATE-MESSAGE-ID",
            "type":"message",
            "role":"assistant",
            "model":"claude-sonnet-4-20250514",
            "content":[],
            "usage":{
              "input_tokens":10,
              "cache_creation_input_tokens":0,
              "cache_read_input_tokens":0,
              "output_tokens":40
            }
          }
        }"#;
        let TranscriptLineOutcome::Usage(message) = parse_transcript_line(aborted, &SALT) else {
            panic!("aborted wrappers must retain partial token evidence");
        };
        assert_eq!(message.usage.observed_tokens(), Some(50));
        assert!(!message.complete);
    }

    #[test]
    fn conflicting_message_copies_keep_the_larger_whole_record_as_partial() {
        let smaller = StoredMessage {
            work_key: None,
            day: now().date() - Duration::days(1),
            observed_at: now() - Duration::days(1),
            model: "claude-sonnet-4-5-20250929".to_owned(),
            usage: usage(40, 0, 0, 0),
            pricing: ClaudePricingMetadata::default(),
            observed_tokens: 40,
            details_retained: true,
            complete: true,
            conflicting_copies: false,
        };
        let larger = StoredMessage {
            work_key: None,
            day: now().date(),
            observed_at: now(),
            model: "claude-sonnet-4-5-20250929".to_owned(),
            usage: usage(100, 0, 0, 0),
            pricing: ClaudePricingMetadata::default(),
            observed_tokens: 100,
            details_retained: true,
            complete: true,
            conflicting_copies: false,
        };

        let merged = merge_provider_message(smaller, larger);

        assert_eq!(merged.day, now().date());
        assert_eq!(merged.usage.observed_tokens(), Some(100));
        assert!(!merged.complete);
    }

    #[test]
    fn reconnect_keeps_usage_from_an_unavailable_claude_configuration_without_recounting_copies() {
        let first = FixtureRoot::new();
        let second = FixtureRoot::new();
        let message = |id, tokens| {
            transcript_line(
                id,
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(tokens, 0, 0, 0),
            )
        };
        let scan = |source: &FixtureRoot, at| {
            scan_local_usage_at(&first.database(), &source.config(), &first.probe(), at).unwrap()
        };
        write_transcript(
            &first.config().join("projects/project-a/session.jsonl"),
            &[message("shared", 100)],
        );
        assert_eq!(
            scan(&first, now()).daily_usage[&now().date()].observed_tokens,
            100
        );
        write_transcript(
            &second.config().join("projects/project-b/session.jsonl"),
            &[message("shared", 100), message("distinct", 40)],
        );
        for source in [&second, &first, &second] {
            let local = scan(source, now());
            let total = project_usage_periods(Some(&local), now()).today;
            assert!(
                matches!(
                    total,
                    UsageTotal::Current {
                        observed_tokens: 140,
                        coverage: UsageCoverage::Partial,
                        api_equivalent_cost_usd: Some(_),
                        ..
                    }
                ),
                "{total:?}"
            );
        }
        let retained = scan(&first, now() + Duration::days(59));
        assert_eq!(retained.daily_usage[&now().date()].observed_tokens, 140);
        let expired = scan(&second, now() + Duration::days(60));
        assert!(!expired.daily_usage.contains_key(&now().date()));
    }

    #[test]
    fn index_deduplicates_provider_messages_globally() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let message = transcript_line(
            "fixture-message-a",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(10, 20, 30, 40),
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            std::slice::from_ref(&message),
        );
        write_transcript(
            &config.join("projects/project-a/subagents/agent.jsonl"),
            &[message],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("synthetic transcript usage must index");
        let periods = project_usage_periods(Some(&local), now());
        let UsageTotal::Current {
            evidence_basis,
            coverage,
            observed_tokens,
            ..
        } = periods.today
        else {
            panic!("today must be available");
        };
        assert_eq!(evidence_basis, UsageEvidenceBasis::LocallyDerived);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(stored_message_count(&fixture.database()), 1);
    }

    #[test]
    fn scan_counts_reviewed_claude_code_2_1_241_usage_once_and_prices_it() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let message = claude_code_2_1_241_transcript_line();
        let TranscriptLineOutcome::Usage(parsed) = parse_transcript_line(message.as_bytes(), &SALT)
        else {
            panic!("the reviewed Claude Code 2.1.241 schema must parse");
        };
        assert_eq!(parsed.usage, usage(10, 20, 30, 40));
        assert_eq!(parsed.usage.observed_tokens(), Some(100));
        assert!(parsed.complete);
        write_transcript(&config.join("projects/project-a/session.jsonl"), &[message]);

        let local = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("known Claude Code 2.1.241 tokens must publish");
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            evidence_basis,
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(evidence_basis, UsageEvidenceBasis::LocallyDerived);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(api_equivalent_cost_usd, Some(0.000_714));
    }

    #[test]
    fn scan_publishes_reviewed_claude_code_2_1_258_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[claude_code_2_1_258_transcript_line()],
        );

        let local = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("known Claude Code 2.1.258 tokens must publish");
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
    }

    #[test]
    fn september_claude_versions_count_and_price_each_message_once() {
        let observed_at = OffsetDateTime::parse("2026-09-05T12:00:00Z", &Rfc3339).unwrap();
        for version in ["2.1.236", "2.1.259", "2.1.260", "2.1.261", "2.1.263"] {
            let (expected_tokens, expected_cost) = if version == "2.1.263" {
                (104, 0.002_430_25)
            } else {
                (100, 0.002_357_5)
            };
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            let message = september_claude_transcript_line(version);
            write_transcript(
                &config.join("projects/project-a/session.jsonl"),
                &[message.clone(), message],
            );
            for _ in 0..2 {
                let local = scan_local_usage_at(
                    &fixture.database(),
                    &config,
                    &fixture.probe(),
                    observed_at,
                )
                .unwrap();
                let UsageTotal::Current {
                    observed_tokens,
                    coverage,
                    api_equivalent_cost_usd,
                    ..
                } = project_usage_periods(Some(&local), observed_at).today
                else {
                    panic!("usage must be available")
                };
                assert_eq!(local.scan_status, UsageScanStatus::Complete, "{version}");
                assert_eq!(observed_tokens, expected_tokens, "{version}");
                assert_eq!(coverage, UsageCoverage::Complete, "{version}");
                assert!(
                    (api_equivalent_cost_usd.unwrap() - expected_cost).abs() < 1e-12,
                    "{version}"
                );
                assert_eq!(stored_message_count(&fixture.database()), 1);
            }
        }
    }

    #[test]
    fn late_september_claude_versions_restore_pricing_without_duplicate_tokens() {
        let observed_at = OffsetDateTime::parse("2026-09-21T12:00:00Z", &Rfc3339).unwrap();
        // These exact versions emitted the same usage shape locally. A fresh
        // 2.1.276 session and retained 2.1.278 records also confirmed the cache
        // split, inclusive thinking output, matching iteration, and standard speed.
        for version in ["2.1.272", "2.1.273", "2.1.274", "2.1.276", "2.1.278"] {
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            let record = claude_code_2_1_263_transcript_line(true)
                .replace("2.1.263", version)
                .replace("2026-09-05", "2026-09-21");
            write_transcript(
                &config.join("projects/project-a/session.jsonl"),
                &[record.clone(), record],
            );
            for _ in 0..2 {
                let local = scan_local_usage_at(
                    &fixture.database(),
                    &config,
                    &fixture.probe(),
                    observed_at,
                )
                .unwrap();
                let UsageTotal::Current {
                    observed_tokens,
                    coverage,
                    api_equivalent_cost_usd,
                    ..
                } = project_usage_periods(Some(&local), observed_at).today
                else {
                    panic!("usage must be available for {version}")
                };
                assert_eq!(observed_tokens, 104, "{version}");
                assert!(
                    api_equivalent_cost_usd.is_some(),
                    "missing cost for {version}"
                );
                assert!((api_equivalent_cost_usd.unwrap() - 0.002_430_25).abs() < 1e-12);
                assert_eq!(coverage, UsageCoverage::Complete, "{version}");
                assert_eq!(stored_message_count(&fixture.database()), 1);
            }
        }
    }

    fn opus_5_5_transcript_line(speed: &str) -> String {
        // Synthetic counters with the shape observed in Claude Code 2.1.280.
        // Iteration and thinking counters repeat parts of the outer usage.
        let mut record: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_263_transcript_line(true)).unwrap();
        record["version"] = serde_json::json!("2.1.280");
        record["timestamp"] = serde_json::json!("2026-09-23T10:00:00Z");
        record["message"]["model"] = serde_json::json!("claude-opus-5-5");
        record["message"]["usage"] = serde_json::json!({
            "input_tokens": 10,
            "cache_creation_input_tokens": 20,
            "cache_read_input_tokens": 30,
            "output_tokens": 40,
            "output_tokens_details": { "thinking_tokens": 15 },
            "cache_creation": {
                "ephemeral_5m_input_tokens": 12,
                "ephemeral_1h_input_tokens": 8
            },
            "server_tool_use": { "web_search_requests": 0, "web_fetch_requests": 0 },
            "service_tier": "standard",
            "inference_geo": "not_available",
            "speed": speed,
            "iterations": [{
                "type": "message",
                "input_tokens": 10,
                "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 30,
                "output_tokens": 40,
                "cache_creation": {
                    "ephemeral_5m_input_tokens": 12,
                    "ephemeral_1h_input_tokens": 8
                }
            }]
        });
        record.to_string()
    }

    #[test]
    fn opus_5_5_counts_usage_once_and_prices_standard_and_fast_transcripts() {
        let observed_at = OffsetDateTime::parse("2026-09-23T12:00:00Z", &Rfc3339).unwrap();
        for (speed, cost) in [("standard", 0.000_970), ("fast", 0.001_940)] {
            let fixture = FixtureRoot::new();
            let record = opus_5_5_transcript_line(speed);
            write_transcript(
                &fixture.config().join("projects/project-a/session.jsonl"),
                &[record.clone(), record],
            );
            for _ in 0..2 {
                let local = scan_local_usage_at(
                    &fixture.database(),
                    &fixture.config(),
                    &fixture.probe(),
                    observed_at,
                )
                .unwrap();
                let UsageTotal::Current {
                    observed_tokens,
                    coverage,
                    api_equivalent_cost_usd,
                    ..
                } = project_usage_periods(Some(&local), observed_at).today
                else {
                    panic!("Opus 5.5 usage must be available");
                };
                assert_eq!(observed_tokens, 100);
                assert_eq!(coverage, UsageCoverage::Complete);
                assert!((api_equivalent_cost_usd.unwrap() - cost).abs() < 1e-12);
                assert_eq!(stored_message_count(&fixture.database()), 1);
            }
        }
    }

    #[test]
    fn opus_5_5_checks_optional_iteration_model_without_adding_usage() {
        for (model, complete) in [
            (serde_json::Value::Null, true),
            (serde_json::json!("claude-opus-5-5"), true),
            (serde_json::json!("claude-opus-5"), false),
            (serde_json::json!(12), false),
        ] {
            let mut record: serde_json::Value =
                serde_json::from_str(&opus_5_5_transcript_line("standard")).unwrap();
            record["message"]["usage"]["iterations"][0]["model"] = model.clone();
            let TranscriptLineOutcome::Usage(message) =
                parse_transcript_line(record.to_string().as_bytes(), &SALT)
            else {
                panic!("Known outer counters must remain available");
            };
            assert_eq!(message.usage.observed_tokens(), Some(100));
            assert_eq!(message.complete, complete, "iteration model: {model}");
        }
    }

    #[test]
    fn opus_5_5_replays_parser_13_unpriced_usage_without_changing_tokens() {
        let fixture = FixtureRoot::new();
        let observed_at = OffsetDateTime::parse("2026-09-23T12:00:00Z", &Rfc3339).unwrap();
        write_transcript(
            &fixture.config().join("projects/project-a/session.jsonl"),
            &[opus_5_5_transcript_line("standard")],
        );
        scan_local_usage_at(
            &fixture.database(),
            &fixture.config(),
            &fixture.probe(),
            observed_at,
        )
        .unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute_batch(
            "UPDATE claude_usage_files SET parser_version = 13;
             UPDATE claude_usage_frames SET parser_version = 13;
             UPDATE claude_usage_messages SET parser_version = 13, complete = 0;
             UPDATE claude_usage_daily SET coverage = 'partial', priced_tokens = 0,
               cost_usd = NULL, pricing_basis = NULL, pricing_fingerprint = NULL;
             UPDATE claude_usage_index_meta SET value = '13' WHERE key = 'usage_aggregate_parser_version';"
        ).unwrap();
        drop(connection);
        let previous_revision = stored_daily_revision(&fixture.database(), observed_at.date());
        for pass in 0..2 {
            let local = scan_local_usage_at(
                &fixture.database(),
                &fixture.config(),
                &fixture.probe(),
                observed_at,
            )
            .unwrap();
            let UsageTotal::Current {
                observed_tokens,
                coverage,
                api_equivalent_cost_usd,
                ..
            } = project_usage_periods(Some(&local), observed_at).today
            else {
                panic!("Replayed Opus 5.5 usage must be available");
            };
            assert_eq!(observed_tokens, 100);
            assert_eq!(coverage, UsageCoverage::Complete);
            assert!((api_equivalent_cost_usd.unwrap() - 0.000_970).abs() < 1e-12);
            assert_eq!(local.aggregate_changed, pass == 0);
            assert_eq!(
                stored_daily_revision(&fixture.database(), observed_at.date()),
                previous_revision + 1
            );
            assert_eq!(stored_message_count(&fixture.database()), 1);
        }
    }

    fn late_september_api_error_transcript_line() -> String {
        let mut record: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_api_error_transcript_line()).unwrap();
        record.as_object_mut().unwrap().remove("session_id");
        record["version"] = serde_json::json!("2.1.276");
        record["apiError"] = serde_json::json!("PRIVATE-API-ERROR");
        record["apiErrorCode"] = serde_json::json!("PRIVATE-API-CODE");
        record["perTurnEffort"] = serde_json::Value::Null;
        record.to_string()
    }

    fn zero_notice() -> serde_json::Value {
        let mut notice: serde_json::Value =
            serde_json::from_str(&api_error_transcript_line()).unwrap();
        let fields = notice.as_object_mut().unwrap();
        fields.remove("session_id");
        fields.remove("error");
        notice["isApiErrorMessage"] = false.into();
        notice["madeBy"] = "PRIVATE-ORIGIN".into();
        notice["dataFlowOn"] = true.into();
        notice["message"]["usage"]["fallback_credit"] = serde_json::Value::Null;
        notice
    }

    fn failed_notice() -> serde_json::Value {
        let mut notice = zero_notice();
        notice["error"] = "PRIVATE-ERROR".into();
        notice["perTurnEffort"] = "medium".into();
        notice["failedResponseHadNoToolCall"] = true.into();
        notice["isApiErrorMessage"] = true.into();
        notice
    }

    fn rate_limit_notice(low_priority: bool) -> serde_json::Value {
        let mut notice = failed_notice();
        notice["apiErrorStatus"] = 429.into();
        notice["apiError"] = "PRIVATE-API-ERROR".into();
        notice["requestId"] = "PRIVATE-REQUEST".into();
        let rate = serde_json::json!({
            "status":"PRIVATE-STATUS", "resetsAt":1234, "rateLimitType":"PRIVATE-TYPE",
            "isUsingOverage":false, "overageStatus":"PRIVATE-OVERAGE",
            "overageDisabledReason":"PRIVATE-REASON"
        });
        notice["apiErrorParams"] = serde_json::json!({"rate_limit_info":rate});
        notice["quotaLimits"] = rate;
        notice["quotaLimits"]["unifiedRateLimitFallbackAvailable"] = false.into();
        notice["quotaLimits"]["upgradePaths"] = serde_json::json!(["PRIVATE-A", "PRIVATE-B"]);
        if low_priority {
            notice.as_object_mut().unwrap().remove("madeBy");
            notice.as_object_mut().unwrap().remove("dataFlowOn");
            notice["session_id"] = notice["sessionId"].clone();
            notice["quotaLimits"]["lowPriorityOffer"] = "PRIVATE-OFFER".into();
            notice["quotaLimits"]["lowPriorityRetryAfterSeconds"] = 12.into();
            notice["quotaLimits"]["lowPriorityMaxWaitSeconds"] = 30.into();
        } else {
            notice["perTurnEffort"] = "high".into();
            notice["apiErrorType"] = "rate_limit_error".into();
            notice["apiErrorParams"]["plan_limit_line"] = "PRIVATE-PLAN".into();
        }
        notice
    }

    #[test]
    fn zero_notices_require_reviewed_metadata_and_explicit_zero_counters() {
        let mut other = failed_notice();
        other["apiError"] = "PRIVATE-API-ERROR".into();
        let parse = |v: &serde_json::Value| parse_transcript_line(v.to_string().as_bytes(), &SALT);
        for notice in [
            zero_notice(),
            failed_notice(),
            other,
            rate_limit_notice(false),
            rate_limit_notice(true),
        ] {
            assert_eq!(parse(&notice), TranscriptLineOutcome::Ignored);
            for (field, value) in [
                ("/message/usage/input_tokens", serde_json::json!(1)),
                (
                    "/message/usage/cache_read_input_tokens",
                    serde_json::json!(null),
                ),
                (
                    "/message/usage/cache_creation/ephemeral_1h_input_tokens",
                    serde_json::json!(1),
                ),
                (
                    "/message/usage/server_tool_use/web_search_requests",
                    serde_json::json!(1),
                ),
                (
                    "/message/usage/fallback_credit",
                    serde_json::json!({"amount":1}),
                ),
                ("/message/stop_reason", serde_json::json!("tool_use")),
            ] {
                let mut bad = notice.clone();
                *bad.pointer_mut(field).unwrap() = value;
                assert!(
                    matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)),
                    "{field}"
                );
            }
            for field in ["supersedes", "aborted", "futureField"] {
                let mut bad = notice.clone();
                bad[field] = match field {
                    "supersedes" => serde_json::json!(["previous"]),
                    _ => true.into(),
                };
                assert!(
                    matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)),
                    "{field}"
                );
            }
            let mut bad = notice;
            bad["message"]["usage"]["futureTokens"] = 1.into();
            assert!(matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)));
        }
        for (field, value) in [
            ("/apiErrorStatus", 200.into()),
            ("/apiErrorType", "future".into()),
            ("/perTurnEffort", "future".into()),
            ("/perTurnEffort", serde_json::json!({"high":null})),
            (
                "/apiErrorType",
                serde_json::json!({"rate_limit_error":null}),
            ),
            (
                "/apiErrorParams/rate_limit_info",
                serde_json::json!([
                    false,
                    "PRIVATE-REASON",
                    "PRIVATE-OVERAGE",
                    "PRIVATE-TYPE",
                    1234,
                    "PRIVATE-STATUS"
                ]),
            ),
            ("/message/usage/cache_creation", serde_json::json!([0, 0])),
            ("/message/usage/server_tool_use", serde_json::json!([0, 0])),
            ("/failedResponseHadNoToolCall", false.into()),
            ("/apiErrorParams/rate_limit_info/resetsAt", 5678.into()),
            (
                "/quotaLimits/upgradePaths",
                serde_json::json!(["a", "b", "c"]),
            ),
        ] {
            let mut bad = rate_limit_notice(false);
            *bad.pointer_mut(field).unwrap() = value;
            assert!(
                matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)),
                "{field}"
            );
        }
        let mut bad = rate_limit_notice(true);
        bad["quotaLimits"]
            .as_object_mut()
            .unwrap()
            .remove("lowPriorityOffer");
        assert!(matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)));
        for field in [
            "/quotaLimits",
            "/apiErrorParams",
            "/apiErrorParams/rate_limit_info",
        ] {
            let mut bad = rate_limit_notice(false);
            bad.pointer_mut(field).unwrap()["futureCost"] = 1.into();
            assert!(matches!(parse(&bad), TranscriptLineOutcome::FrameOnly(_)));
        }
    }

    #[test]
    fn zero_notice_replay_restores_a_failed_checkpoint_without_duplicating_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let valid = claude_code_2_1_258_transcript_line();
        write_transcript(
            &config.join("projects/example/main.jsonl"),
            &[
                valid.clone(),
                zero_notice().to_string(),
                failed_notice().to_string(),
                rate_limit_notice(false).to_string(),
                rate_limit_notice(true).to_string(),
            ],
        );
        let scan =
            || index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let first = scan();
        let mut db = Connection::open(fixture.database()).unwrap();
        // The previous parser kept a rejected notice's frame but no message.
        let salt = load_or_create_dedupe_salt(&db).unwrap();
        let mut unrecognized = zero_notice();
        unrecognized["unrecognized"] = true.into();
        let TranscriptLineOutcome::FrameOnly(frame) =
            parse_transcript_line(unrecognized.to_string().as_bytes(), &salt)
        else {
            panic!("expected an unrecognized synthetic frame");
        };
        let transaction = db.transaction().unwrap();
        store_frame(&transaction, &frame, "test-source").unwrap();
        transaction.commit().unwrap();
        db.execute_batch(
            "DELETE FROM claude_usage_index_meta WHERE key = 'error_diagnostic_replay_v3';
           INSERT OR IGNORE INTO claude_usage_index_meta VALUES('error_diagnostic_replay_v2','1');
           UPDATE claude_usage_files SET completion_state='error';
           UPDATE claude_usage_daily SET coverage='partial';",
        )
        .unwrap();
        let initial_revision = stored_daily_revision(&fixture.database(), now().date());
        let interrupted = index_local_usage_with_budget(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now(),
            ScanBudget {
                max_bytes: valid.len() as u64 + 1,
                ..DEFAULT_SCAN_BUDGET
            },
        )
        .unwrap();
        assert_eq!(interrupted.scan_status, UsageScanStatus::Indexing);
        let recovered = scan();
        assert_eq!(recovered.scan_status, UsageScanStatus::Complete);
        assert_eq!(
            recovered.daily_usage[&now().date()].coverage,
            UsageCoverage::Complete
        );
        assert_eq!(recovered.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(first.daily_cost, recovered.daily_cost);
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(stored_frame_count(&fixture.database()), 2);
        assert!(!scan().aggregate_changed);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            initial_revision + 1
        );
        assert_sqlite_artifacts_exclude(&fixture.database(), "PRIVATE-PLAN");
    }

    #[test]
    fn late_september_zero_usage_errors_do_not_mark_the_scan_unavailable() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let error = late_september_api_error_transcript_line();
        let mut notice: serde_json::Value = serde_json::from_str(&error).unwrap();
        for field in [
            "error",
            "apiError",
            "apiErrorCode",
            "apiErrorStatus",
            "errorDetails",
            "requestId",
        ] {
            notice.as_object_mut().unwrap().remove(field);
        }
        notice["isApiErrorMessage"] = serde_json::json!(false);
        let mut quota: serde_json::Value = serde_json::from_str(&error).unwrap();
        for field in ["apiError", "apiErrorCode", "errorDetails"] {
            quota.as_object_mut().unwrap().remove(field);
        }
        quota["quotaLimits"] = serde_json::json!({
            "isUsingOverage": false,
            "overageDisabledReason": "PRIVATE-REASON",
            "overageStatus": "PRIVATE-STATUS",
            "rateLimitType": "PRIVATE-TYPE",
            "resetsAt": 1789980000u64,
            "status": "PRIVATE-STATUS",
            "unifiedRateLimitFallbackAvailable": false,
            "upgradePaths": ["PRIVATE-PATH"]
        });
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                claude_code_2_1_258_transcript_line(),
                error.clone(),
                notice.to_string(),
                quota.to_string(),
            ],
        );
        let local =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(stored_frame_count(&fixture.database()), 1);
        let report =
            debug_usage_report(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert!(!report.contains("PRIVATE"));
        assert_sqlite_artifacts_exclude(&fixture.database(), "PRIVATE-API-CODE");
        assert_sqlite_artifacts_exclude(&fixture.database(), "PRIVATE-REASON");
        quota["quotaLimits"]["futureTokens"] = serde_json::json!(100);
        assert!(matches!(
            parse_transcript_line(quota.to_string().as_bytes(), &SALT),
            TranscriptLineOutcome::FrameOnly(_)
        ));
        for (field, value) in [
            ("apiError", serde_json::json!(23)),
            ("apiErrorCode", serde_json::json!({"private": true})),
            ("perTurnEffort", serde_json::json!("future")),
            ("futureField", serde_json::json!(true)),
            ("session_id", serde_json::json!("")),
        ] {
            let mut invalid: serde_json::Value = serde_json::from_str(&error).unwrap();
            invalid[field] = value;
            assert!(
                matches!(
                    parse_transcript_line(invalid.to_string().as_bytes(), &SALT),
                    TranscriptLineOutcome::FrameOnly(_)
                ),
                "{field}"
            );
        }
        let mut nonzero: serde_json::Value = serde_json::from_str(&error).unwrap();
        nonzero["message"]["usage"]["input_tokens"] = serde_json::json!(1);
        assert!(matches!(
            parse_transcript_line(nonzero.to_string().as_bytes(), &SALT),
            TranscriptLineOutcome::FrameOnly(_)
        ));
    }

    #[test]
    fn parser_13_reprices_a_parser_12_error_checkpoint_once() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let observed_at = OffsetDateTime::parse("2026-09-21T12:00:00Z", &Rfc3339).unwrap();
        let record = claude_code_2_1_263_transcript_line(true)
            .replace("2.1.263", "2.1.276")
            .replace("2026-09-05", "2026-09-21");
        let error = late_september_api_error_transcript_line()
            .replace(&now().date().to_string(), "2026-09-21");
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[record, error],
        );
        scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute_batch(
            "UPDATE claude_usage_files SET parser_version = 12, completion_state = 'error';
             UPDATE claude_usage_frames SET parser_version = 12;
             UPDATE claude_usage_messages SET parser_version = 12, complete = 0;
             UPDATE claude_usage_daily SET coverage = 'partial', priced_tokens = 0,
               cost_usd = NULL, pricing_basis = NULL, pricing_fingerprint = NULL;
             UPDATE claude_usage_index_meta SET value = '12' WHERE key = 'usage_aggregate_parser_version';"
        ).unwrap();
        drop(connection);
        let previous_revision = stored_daily_revision(&fixture.database(), observed_at.date());
        for pass in 0..2 {
            let local =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                    .unwrap();
            assert_eq!(local.scan_status, UsageScanStatus::Complete);
            let UsageTotal::Current {
                observed_tokens,
                api_equivalent_cost_usd,
                ..
            } = project_usage_periods(Some(&local), observed_at).today
            else {
                panic!("recovered usage must be available")
            };
            assert_eq!(observed_tokens, 104);
            assert!((api_equivalent_cost_usd.unwrap() - 0.002_430_25).abs() < 1e-12);
            assert_eq!(local.aggregate_changed, pass == 0);
            assert_eq!(
                stored_daily_revision(&fixture.database(), observed_at.date()),
                previous_revision + 1
            );
            assert_eq!(stored_message_count(&fixture.database()), 1);
            assert_eq!(stored_frame_count(&fixture.database()), 1);
        }
    }

    #[test]
    fn recovered_usage_keeps_empty_iterations_independent_of_version() {
        for version in ["2.1.263", "2.1.268", "2.1.270", "2.1.999"] {
            let record = claude_code_2_1_263_transcript_line(false).replace("2.1.263", version);
            let TranscriptLineOutcome::Usage(message) =
                parse_transcript_line(record.as_bytes(), &SALT)
            else {
                panic!("known outer counters must survive empty iterations for {version}");
            };
            assert_eq!(message.usage.observed_tokens(), Some(104));
            assert!(!message.complete);
        }
    }

    #[test]
    fn recovered_usage_replays_parser_11_excluded_file_without_duplicate_tokens() {
        let observed_at = OffsetDateTime::parse("2026-09-14T12:00:00Z", &Rfc3339).unwrap();
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let record = claude_code_2_1_263_transcript_line(false)
            .replace("2.1.263", "2.1.270")
            .replace("2026-09-05", "2026-09-10");
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[record.clone(), record],
        );
        scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        // Model a completed parser-11 checkpoint with frames but no counted usage.
        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute_batch(
                "UPDATE claude_usage_files SET parser_version = 11;
            UPDATE claude_usage_frames SET parser_version = 11;
            DELETE FROM claude_usage_messages;
            DELETE FROM claude_usage_daily;",
            )
            .unwrap();
        drop(connection);
        let day = observed_at.date() - Duration::days(4);
        for _ in 0..2 {
            let local =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                    .unwrap();
            assert_eq!(local.daily_usage[&day].observed_tokens, 104);
            assert_eq!(stored_message_count(&fixture.database()), 1);
        }
    }

    #[test]
    fn recovered_usage_diagnostics_identify_day_and_excluded_records() {
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _scan = failure_capture::ScanFailures::begin();
            for day in ["2026-09-10", "2026-09-10", "2026-09-11"] {
                let record = claude_code_2_1_263_transcript_line(false).replace("2026-09-05", day);
                parse_transcript_line(record.as_bytes(), &SALT);
            }
            let mut invalid: serde_json::Value = serde_json::from_str(
                &claude_code_2_1_263_transcript_line(false).replace("2026-09-05", "2026-09-11"),
            )
            .unwrap();
            invalid["message"]["usage"]["input_tokens"] =
                serde_json::json!("PRIVATE-invalid-counter");
            parse_transcript_line(invalid.to_string().as_bytes(), &SALT);
            parse_transcript_line(b"PRIVATE-invalid-json", &SALT);
        });
        let values = serde_json::to_value(&failures).unwrap();
        assert_eq!(values.as_array().unwrap().len(), 4);
        assert_eq!(values[0]["context"]["rankingDay"], "2026-09-10");
        assert_eq!(values[0]["context"]["recordsAffected"], 2);
        assert_eq!(values[0]["context"]["recordsExcluded"], 0);
        assert_eq!(values[1]["context"]["rankingDay"], "2026-09-11");
        assert_eq!(values[1]["context"]["recordsAffected"], 1);
        assert_eq!(values[2]["context"]["rankingDay"], "2026-09-11");
        assert_eq!(values[2]["context"]["recordsAffected"], 1);
        assert_eq!(values[2]["context"]["recordsExcluded"], 1);
        assert_eq!(values[3]["context"]["rankingDay"], serde_json::Value::Null);
        assert_eq!(values[3]["context"]["recordsExcluded"], 1);
        assert!(!values.to_string().contains("PRIVATE"));
    }

    #[test]
    fn failure_diagnostics_count_partial_records_once_and_remove_private_content() {
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _scan = failure_capture::ScanFailures::begin();
            let partial = claude_code_2_1_263_transcript_line(false);
            assert!(matches!(
                parse_transcript_line(partial.as_bytes(), &SALT),
                TranscriptLineOutcome::Usage(_)
            ));
            assert!(matches!(
                parse_transcript_line(b"invalid PRIVATE-CONTENT", &SALT),
                TranscriptLineOutcome::Invalid
            ));
        });
        assert_eq!(failures.len(), 2);
        for failure in &failures {
            let crate::diagnostics::Failure::Parser { context, .. } = failure else {
                panic!("parser failure");
            };
            assert_eq!(
                context.parser_version,
                Some(TRANSCRIPT_PARSER_VERSION as u64)
            );
            assert_eq!(context.source_versions, ["2.1.263"]);
            assert_eq!(context.records_accepted, Some(1));
            assert_eq!(context.records_rejected, Some(1));
        }
        let encoded = serde_json::to_string(&failures).unwrap();
        assert!(encoded.contains("iteration_shape_mismatch"));
        assert!(encoded.contains("invalid_json"));
        assert!(!encoded.contains("PRIVATE"));
        assert!(!encoded.contains("claude-fable"));
    }

    #[test]
    fn unreviewed_or_aborted_usage_alone_has_no_failure_diagnostic() {
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _scan = failure_capture::ScanFailures::begin();
            let unreviewed =
                claude_code_2_1_263_transcript_line(true).replace("2.1.263", "2.1.999");
            assert!(matches!(
                parse_transcript_line(unreviewed.as_bytes(), &SALT),
                TranscriptLineOutcome::Usage(_)
            ));
            let mut aborted: serde_json::Value =
                serde_json::from_str(&claude_code_2_1_263_transcript_line(false)).unwrap();
            aborted["aborted"] = serde_json::json!(true);
            assert!(matches!(
                parse_transcript_line(aborted.to_string().as_bytes(), &SALT),
                TranscriptLineOutcome::Usage(_)
            ));
        });
        assert!(failures.is_empty());
    }

    #[test]
    fn claude_code_2_1_263_empty_iterations_keep_tokens_partial_and_unpriced() {
        let observed_at = OffsetDateTime::parse("2026-09-05T12:00:00Z", &Rfc3339).unwrap();
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let message = claude_code_2_1_263_transcript_line(false);
        let record: serde_json::Value = serde_json::from_str(&message).unwrap();
        assert!(record.get("requestId").is_none());
        assert!(record.get("session_id").is_none());
        assert_eq!(
            record["message"]["usage"]["iterations"],
            serde_json::json!([])
        );
        let TranscriptLineOutcome::Usage(parsed) = parse_transcript_line(message.as_bytes(), &SALT)
        else {
            panic!("the runtime record must retain its known tokens")
        };
        assert_eq!(parsed.usage, usage(11, 21, 31, 41));
        assert!(!parsed.complete);
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[message.clone(), message],
        );

        for _ in 0..2 {
            let local =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                    .unwrap();
            let UsageTotal::Current {
                observed_tokens,
                coverage,
                api_equivalent_cost_usd,
                ..
            } = project_usage_periods(Some(&local), observed_at).today
            else {
                panic!("partial usage must be available")
            };
            assert_eq!(local.scan_status, UsageScanStatus::Complete);
            assert_eq!(observed_tokens, 104);
            assert_eq!(coverage, UsageCoverage::Partial);
            assert_eq!(api_equivalent_cost_usd, None);
            assert!(!local.daily_cost.contains_key(&observed_at.date()));
            assert_eq!(stored_message_count(&fixture.database()), 1);
        }
    }

    #[test]
    fn september_claude_versions_keep_unknown_or_aborted_usage_partial() {
        for version in ["2.1.236", "2.1.259", "2.1.260", "2.1.261", "2.1.263"] {
            let expected_tokens = if version == "2.1.263" { 104 } else { 100 };
            let invalid_output_tokens = if version == "2.1.263" { 42 } else { 41 };
            let original: serde_json::Value =
                serde_json::from_str(&september_claude_transcript_line(version)).unwrap();
            for case in 0..5 {
                let mut record = original.clone();
                match case {
                    0 => record["aborted"] = serde_json::json!(true),
                    1 => record["message"]["usage"]["future_paid_tokens"] = serde_json::json!(999),
                    2 => {
                        record["message"]["usage"]["output_tokens_details"]["thinking_tokens"] =
                            serde_json::json!(invalid_output_tokens)
                    }
                    3 => {
                        record["message"]["usage"]["iterations"][0]["output_tokens"] =
                            serde_json::json!(invalid_output_tokens)
                    }
                    _ => {
                        record["message"]["usage"]["fallback_credit"] =
                            serde_json::json!({"amount": 1})
                    }
                }
                let TranscriptLineOutcome::Usage(parsed) =
                    parse_transcript_line(record.to_string().as_bytes(), &SALT)
                else {
                    panic!("known counters must remain available for {version}")
                };
                assert_eq!(parsed.usage.observed_tokens(), Some(expected_tokens));
                assert!(!parsed.complete, "{version}, case {case}");
            }
        }
    }

    #[test]
    fn parser_10_reprices_a_parser_9_partial_checkpoint_once() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let observed_at = OffsetDateTime::parse("2026-09-05T12:00:00Z", &Rfc3339).unwrap();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[september_claude_transcript_line("2.1.261")],
        );
        scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute_batch(
            "UPDATE claude_usage_files SET parser_version = 9;
             UPDATE claude_usage_frames SET parser_version = 9;
             UPDATE claude_usage_messages SET parser_version = 9, complete = 0;
             UPDATE claude_usage_daily SET coverage = 'partial', priced_tokens = 0, cost_usd = NULL;
             UPDATE claude_usage_index_meta SET value = '9' WHERE key = 'usage_aggregate_parser_version';"
        ).unwrap();
        drop(connection);

        let recovered =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                .unwrap();
        let UsageTotal::Current {
            observed_tokens,
            coverage,
            api_equivalent_cost_usd,
            ..
        } = project_usage_periods(Some(&recovered), observed_at).today
        else {
            panic!("usage must be available")
        };
        assert_eq!(observed_tokens, 100);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert!((api_equivalent_cost_usd.unwrap() - 0.002_357_5).abs() < 1e-12);
        assert!(recovered.aggregate_changed);
        let revision = stored_daily_revision(&fixture.database(), observed_at.date());
        let repeated =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                .unwrap();
        assert!(!repeated.aggregate_changed);
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            revision
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
    }

    #[test]
    fn parser_11_reprices_a_parser_10_claude_code_2_1_263_checkpoint_once() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let observed_at = OffsetDateTime::parse("2026-09-05T12:00:00Z", &Rfc3339).unwrap();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[claude_code_2_1_263_transcript_line(true)],
        );
        scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute_batch(
            "UPDATE claude_usage_files SET parser_version = 10;
             UPDATE claude_usage_frames SET parser_version = 10;
             UPDATE claude_usage_messages SET parser_version = 10, complete = 0;
             UPDATE claude_usage_daily SET coverage = 'partial', priced_tokens = 0,
               cost_usd = NULL, pricing_basis = NULL, pricing_fingerprint = NULL;
             UPDATE claude_usage_index_meta SET value = '10' WHERE key = 'usage_aggregate_parser_version';"
        ).unwrap();
        let previous: (u64, String, Option<f64>, u64) = connection
            .query_row(
                "SELECT observed_tokens, coverage, cost_usd, revision FROM claude_usage_daily",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(previous.0, 104);
        assert_eq!(previous.1, "partial");
        assert_eq!(previous.2, None);
        drop(connection);

        let recovered =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                .unwrap();
        let recovered_today = project_usage_periods(Some(&recovered), observed_at).today;
        let UsageTotal::Current {
            observed_tokens,
            coverage,
            api_equivalent_cost_usd,
            ..
        } = &recovered_today
        else {
            panic!("recovered usage must be available")
        };
        assert_eq!(*observed_tokens, previous.0);
        assert_eq!(*coverage, UsageCoverage::Complete);
        assert!((api_equivalent_cost_usd.unwrap() - 0.002_430_25).abs() < 1e-12);
        assert!(recovered.aggregate_changed);
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            previous.3 + 1
        );

        let repeated =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at)
                .unwrap();
        assert!(!repeated.aggregate_changed);
        assert_eq!(
            project_usage_periods(Some(&repeated), observed_at).today,
            recovered_today
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            previous.3 + 1
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
    }

    #[test]
    fn scan_counts_an_unreviewed_release_that_keeps_the_reviewed_usage_shape() {
        // Claude Code ships faster than this parser is reviewed. A release that
        // keeps the reviewed usage shape must keep contributing Observed
        // Tokens and API-Equivalent Cost. Version review is diagnostic only.
        let unreviewed = claude_code_2_1_258_transcript_line().replacen(
            r#""version":"2.1.258""#,
            r#""version":"2.1.262""#,
            1,
        );
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[unreviewed],
        );

        let local = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("an unreviewed release must still publish its tokens");
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(local.daily_cost[&now().date()].priced_tokens, 100);
    }

    #[test]
    fn scan_keeps_unreviewed_2_1_241_extended_usage_partial_and_unpriced() {
        let reviewed = claude_code_2_1_241_transcript_line();
        let second_iteration = r#",{"cache_creation":{"ephemeral_1h_input_tokens":0,"ephemeral_5m_input_tokens":20},"cache_creation_input_tokens":20,"cache_read_input_tokens":30,"input_tokens":10,"output_tokens":40,"type":"message"}"#;
        for (case, message) in [
            (
                "fallback credit",
                reviewed.replacen(
                    r#""inference_geo""#,
                    r#""fallback_credit":{"amount":1},"inference_geo""#,
                    1,
                ),
            ),
            (
                "mismatched iteration counter",
                reviewed.replacen(
                    r#""output_tokens":40,"type":"message""#,
                    r#""output_tokens":41,"type":"message""#,
                    1,
                ),
            ),
            (
                "unknown iteration field",
                reviewed.replacen(
                    r#""output_tokens":40,"type":"message""#,
                    r#""future_tokens":1,"output_tokens":40,"type":"message""#,
                    1,
                ),
            ),
            (
                "more than one iteration",
                reviewed.replacen(
                    r#"}],"output_tokens":40"#,
                    &format!(r#"}}{second_iteration}],"output_tokens":40"#),
                    1,
                ),
            ),
            (
                "thinking exceeds output",
                reviewed.replacen(r#""thinking_tokens":15"#, r#""thinking_tokens":41"#, 1),
            ),
            (
                "unknown output-token detail",
                reviewed.replacen(
                    r#""thinking_tokens":15"#,
                    r#""future_tokens":1,"thinking_tokens":15"#,
                    1,
                ),
            ),
        ] {
            let TranscriptLineOutcome::Usage(parsed) =
                parse_transcript_line(message.as_bytes(), &SALT)
            else {
                panic!("{case} must retain known top-level token evidence");
            };
            assert_eq!(parsed.usage.observed_tokens(), Some(100), "{case}");
            assert!(!parsed.complete, "{case}");

            let fixture = FixtureRoot::new();
            let config = fixture.config();
            write_transcript(&config.join("projects/project-a/session.jsonl"), &[message]);
            let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .expect("known top-level token evidence must index");
            assert_eq!(
                local.daily_usage[&now().date()].coverage,
                UsageCoverage::Partial,
                "{case}"
            );
            assert!(!local.daily_cost.contains_key(&now().date()), "{case}");
        }
    }

    #[test]
    fn scan_ignores_a_reviewed_api_error_without_losing_valid_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let valid = transcript_line(
            "fixture-valid-before-api-error",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(10, 20, 30, 40),
        )
        .replacen("\"version\":\"2.1.224\"", "\"version\":\"2.1.241\"", 1);
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[valid, api_error_transcript_line()],
        );

        let local = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the reviewed API error must not withhold valid usage");
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(stored_frame_count(&fixture.database()), 1);
        let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the sanitized Claude report must render");
        for forbidden in [
            "/PRIVATE/PATH",
            "PRIVATE-API-ERROR",
            "PRIVATE-API-FRAME-ID",
            "PRIVATE-API-MESSAGE-ID",
            "PRIVATE-BRANCH",
            "PRIVATE-CONTENT",
            "PRIVATE-PARENT",
            "PRIVATE-SESSION",
        ] {
            assert_sqlite_artifacts_exclude(&fixture.database(), forbidden);
            assert!(!report.contains(forbidden));
        }
    }

    #[test]
    fn scan_ignores_a_reviewed_claude_code_2_1_258_api_error() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                claude_code_2_1_258_transcript_line(),
                claude_code_2_1_258_api_error_transcript_line(),
            ],
        );

        let local = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the reviewed Claude Code 2.1.258 API error must not withhold valid usage");
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(stored_frame_count(&fixture.database()), 1);
        let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the sanitized Claude report must render");
        for forbidden in ["PRIVATE-ERROR-DETAILS", "PRIVATE-REQUEST"] {
            assert_sqlite_artifacts_exclude(&fixture.database(), forbidden);
            assert!(!report.contains(forbidden));
        }
    }

    #[test]
    fn parser_upgrade_reindexes_a_previous_2_1_258_error_checkpoint() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let database = fixture.database();
        let transcript = config.join("projects/project-a/session.jsonl");
        write_transcript(
            &transcript,
            &[
                claude_code_2_1_258_transcript_line(),
                claude_code_2_1_258_api_error_transcript_line(),
            ],
        );
        prepare_database(&database).expect("the Claude index must prepare");
        let metadata = fs::metadata(&transcript).unwrap();
        let resume_anchor = file_resume_anchor(&transcript, metadata.len()).unwrap();
        let connection = Connection::open(&database).unwrap();
        connection
            .execute(
                "INSERT INTO claude_usage_files(
                   path, file_identity, size_bytes, modified_ns, parsed_offset,
                   resume_anchor, parser_version, completion_state
                 ) VALUES(?1, ?2, ?3, ?4, ?3, ?5, 7, 'error')",
                params![
                    transcript.to_string_lossy().as_ref(),
                    file_identity(&metadata),
                    i64::try_from(metadata.len()).unwrap(),
                    file_modified_ns(&metadata).unwrap(),
                    resume_anchor,
                ],
            )
            .unwrap();
        drop(connection);

        let local = scan_local_usage_at(&database, &config, &fixture.probe(), now())
            .expect("the parser upgrade must recover the previous error checkpoint");
        let UsageTotal::Current {
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        let connection = Connection::open(database).unwrap();
        let checkpoint = connection
            .query_row(
                "SELECT parser_version, completion_state FROM claude_usage_files",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .unwrap();
        assert_eq!(
            checkpoint,
            (TRANSCRIPT_PARSER_VERSION, "complete".to_owned())
        );
    }

    #[test]
    fn parser_upgrade_reindexes_the_previous_2_1_241_checkpoint_once() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let database = fixture.database();
        let transcript = config.join("projects/project-a/session.jsonl");
        let message = claude_code_2_1_241_transcript_line();
        write_transcript(&transcript, std::slice::from_ref(&message));
        prepare_database(&database).expect("the Claude index must prepare");
        let metadata = fs::metadata(&transcript).unwrap();
        let resume_anchor = file_resume_anchor(&transcript, metadata.len()).unwrap();
        let connection = Connection::open(&database).unwrap();
        let dedupe_salt = load_or_create_dedupe_salt(&connection).unwrap();
        let TranscriptLineOutcome::Usage(previous_message) =
            parse_transcript_line(message.as_bytes(), &dedupe_salt)
        else {
            panic!("the reviewed Claude Code 2.1.241 fixture must parse");
        };
        let day = previous_message.day.to_string();
        let observed_at = previous_message.observed_at.format(&Rfc3339).unwrap();
        let transaction = connection.unchecked_transaction().unwrap();
        transaction
            .execute(
                "INSERT INTO claude_usage_files(
                   path, file_identity, size_bytes, modified_ns, parsed_offset,
                   resume_anchor, parser_version, completion_state
                 ) VALUES(?1, ?2, ?3, ?4, ?3, ?5, 6, 'complete')",
                params![
                    transcript.to_string_lossy().as_ref(),
                    file_identity(&metadata),
                    i64::try_from(metadata.len()).unwrap(),
                    file_modified_ns(&metadata).unwrap(),
                    resume_anchor,
                ],
            )
            .unwrap();
        transaction
            .execute(
                "INSERT INTO claude_usage_frames(
                   frame_key, day, observed_at, parser_version
                 ) VALUES(?1, ?2, ?3, 6)",
                params![previous_message.frame_key, day, observed_at],
            )
            .unwrap();
        transaction
            .execute(
                "INSERT INTO claude_usage_messages(
                   frame_key, supersedes_frame_key, message_key, day, observed_at, model,
                   input_tokens, cache_creation_input_tokens, cache_read_input_tokens,
                   output_tokens, cache_creation_5m_input_tokens,
                   cache_creation_1h_input_tokens, service_tier, inference_geo, speed,
                   web_search_requests, web_fetch_requests, code_execution_requests,
                   has_unknown_paid_server_tool, observed_tokens, complete, parser_version
                 ) VALUES(
                   ?1, NULL, ?2, ?3, ?4, 'claude-sonnet-4-5-20250929',
                   10, 20, 30, 40, 20, 0, 'standard', 'not_available', 'standard',
                   0, 0, NULL, 0, 100, 0, 6
                 )",
                params![
                    previous_message.frame_key,
                    previous_message.message_key,
                    day,
                    observed_at,
                ],
            )
            .unwrap();
        transaction
            .execute(
                "INSERT INTO claude_usage_daily(
                   day, observed_tokens, coverage, observed_through, revision,
                   priced_tokens, cost_usd, cost_modeled, pricing_basis,
                   pricing_fingerprint, correction_provenance,
                   correction_source_revision
                 ) VALUES(
                   ?1, 100, 'partial', ?2, 4, 0, NULL, 0, NULL, NULL, NULL, NULL
                 )",
                params![day, observed_at],
            )
            .unwrap();
        transaction
            .execute(
                "INSERT INTO claude_usage_index_meta(key, value) VALUES(?1, '6')",
                [USAGE_AGGREGATE_PARSER_VERSION_KEY],
            )
            .unwrap();
        transaction.commit().unwrap();

        let previous = connection
            .query_row(
                "SELECT complete, parser_version FROM claude_usage_messages",
                [],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(previous, (false, 6));
        let previous_daily = connection
            .query_row(
                "SELECT coverage, priced_tokens, cost_usd, revision
                 FROM claude_usage_daily WHERE day = ?1",
                [&day],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, Option<f64>>(2)?,
                        row.get::<_, u64>(3)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(previous_daily, ("partial".to_owned(), 0, None, 4));
        drop(connection);

        let local = scan_local_usage_at(&database, &config, &fixture.probe(), now())
            .expect("the parser update must restart the previous checkpoint");
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            coverage,
            observed_tokens,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert_eq!(coverage, UsageCoverage::Complete);
        assert_eq!(observed_tokens, 100);
        assert_eq!(api_equivalent_cost_usd, Some(0.000_714));
        assert!(local.aggregate_changed);
        assert_eq!(local.correction, None);
        let connection = Connection::open(database).unwrap();
        assert_eq!(
            stored_usage_aggregate_parser_version(&connection).unwrap(),
            Some(TRANSCRIPT_PARSER_VERSION)
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM claude_usage_messages", [], |row| {
                    row.get::<_, u64>(0)
                })
                .unwrap(),
            1
        );
        let current_message = connection
            .query_row(
                "SELECT complete, parser_version FROM claude_usage_messages",
                [],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(current_message, (true, TRANSCRIPT_PARSER_VERSION));
        let current_daily = connection
            .query_row(
                "SELECT coverage, priced_tokens, cost_usd, revision
                 FROM claude_usage_daily WHERE day = ?1",
                [&day],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, u64>(1)?,
                        row.get::<_, Option<f64>>(2)?,
                        row.get::<_, u64>(3)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            current_daily,
            ("complete".to_owned(), 100, Some(0.000_714), 5)
        );
        let first_revision = stored_daily_revision(&fixture.database(), now().date());
        drop(connection);

        let unchanged = scan_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("a complete unchanged scan must retain the indexed usage");
        assert!(
            !unchanged.aggregate_changed,
            "an unchanged checkpoint must not apply the same parser correction twice"
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            first_revision
        );
        let connection = Connection::open(fixture.database()).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM claude_usage_messages", [], |row| {
                    row.get::<_, u64>(0)
                })
                .unwrap(),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT coverage, priced_tokens, cost_usd, revision
                     FROM claude_usage_daily WHERE day = ?1",
                    [&day],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, Option<f64>>(2)?,
                            row.get::<_, u64>(3)?,
                        ))
                    },
                )
                .unwrap(),
            current_daily
        );
    }

    #[test]
    fn explicit_root_scan_withholds_only_a_missing_transcript_source() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                transcript_line(
                    "fixture-valid-message",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-5-20250929",
                    usage(10, 20, 30, 40),
                ),
                "{invalid-json".to_owned(),
            ],
        );

        let partial = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("a parser failure must retain valid lower-bound evidence");
        assert_eq!(partial.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(partial.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            partial.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );

        fs::remove_dir_all(config.join("projects")).unwrap();
        assert!(
            scan_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(1),
            )
            .is_none(),
            "a missing transcript source must preserve the adapter cache"
        );
    }

    #[test]
    fn unchanged_partial_scan_publishes_only_after_daily_aggregate_changes() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let first_message = transcript_line(
            "fixture-partial-first",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(100, 0, 0, 0),
        );
        let invalid = "{invalid-json".to_owned();
        write_transcript(&transcript, &[first_message.clone(), invalid.clone()]);

        let first = scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("new partial evidence must publish once");
        assert_eq!(first.scan_status, UsageScanStatus::Unavailable);
        assert!(first.aggregate_changed);
        assert_eq!(first.daily_usage[&now().date()].observed_tokens, 100);

        assert!(
            scan_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(1),
            )
            .is_none(),
            "an unchanged partial retry must retain the older cache observation time"
        );
        let internal = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(2),
        )
        .expect("the debug index path must keep the internal partial observation");
        assert_eq!(internal.daily_usage[&now().date()].observed_tokens, 100);
        assert!(!internal.aggregate_changed);

        let appended_message = transcript_line(
            "fixture-partial-appended",
            now() - Duration::minutes(1),
            "claude-sonnet-4-5-20250929",
            usage(50, 0, 0, 0),
        );
        write_transcript(&transcript, &[first_message, invalid, appended_message]);
        let extended = scan_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(3),
        )
        .expect("larger partial evidence must publish once");
        assert_eq!(extended.scan_status, UsageScanStatus::Unavailable);
        assert!(extended.aggregate_changed);
        assert_eq!(extended.daily_usage[&now().date()].observed_tokens, 150);

        assert!(
            scan_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(4),
            )
            .is_none(),
            "the larger partial total must not refresh again without a change"
        );
    }

    #[test]
    fn pricing_survives_an_unreviewed_cli_version() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let record = claude_code_2_1_258_transcript_line().replace("2.1.258", "2.1.999");
        write_transcript(&config.join("projects/project/session.jsonl"), &[record]);
        let local =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            local.daily_usage[&now().date()].coverage,
            UsageCoverage::Complete
        );
        let cost = &local.daily_cost[&now().date()];
        assert_eq!(cost.priced_tokens, 100);
        assert!((cost.api_equivalent_cost_usd.unwrap() - 0.000_714).abs() < 1e-12);
    }

    #[test]
    fn empty_iterations_need_an_independent_complete_copy_even_on_end_turn() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let path = config.join("projects/example/main.jsonl");
        let mut record: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
        record["version"] = "2.1.345".into();
        record["message"]["usage"]["fallback_credit"] = serde_json::Value::Null;
        record["message"]["content"] = serde_json::json!([{
            "type": "thinking", "thinking": "", "signature": "PRIVATE-SIGNATURE"
        }]);
        record["message"]["usage"]["output_tokens_details"]["thinking_tokens"] = 0.into();
        let mut incomplete = record.clone();
        incomplete["uuid"] = "partial-frame".into();
        incomplete["message"]["usage"]["iterations"] = serde_json::json!([]);
        let day = now().date();
        let scan =
            || index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();

        // Claude Code 2.1.345 can write this shape with or without prior
        // compaction data. A request ID and end_turn cannot distinguish them.
        write_transcript(&path, &[incomplete.to_string()]);
        let first = scan();
        assert_eq!(first.scan_status, UsageScanStatus::Complete);
        assert_eq!(first.daily_usage[&day].observed_tokens, 100);
        assert_eq!(first.daily_usage[&day].coverage, UsageCoverage::Partial);
        assert!(!first.daily_cost.contains_key(&day));
        let revision = stored_daily_revision(&fixture.database(), day);
        assert!(!scan().aggregate_changed);

        // A new frame for the same provider message can supply the missing
        // breakdown even when no further output tokens were generated.
        write_transcript(&path, &[incomplete.to_string(), record.to_string()]);
        let recovered = scan();
        assert_eq!(recovered.daily_usage[&day].observed_tokens, 100);
        assert_eq!(
            recovered.daily_usage[&day].coverage,
            UsageCoverage::Complete
        );
        assert_eq!(recovered.daily_cost[&day].priced_tokens, 100);
        assert!(!scan().aggregate_changed);
        assert_eq!(
            stored_daily_revision(&fixture.database(), day),
            revision + 1
        );
        assert_sqlite_artifacts_exclude(&fixture.database(), "PRIVATE-SIGNATURE");
    }

    #[test]
    fn pricing_recovers_when_a_final_stream_record_is_appended() {
        for layout in ["append", "copies", "reverse-copies", "same-time"] {
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            let first_path = config.join(if layout == "reverse-copies" {
                "projects/z/subagents/early.jsonl"
            } else {
                "projects/a/early.jsonl"
            });
            let final_path = if layout == "append" {
                first_path.clone()
            } else {
                config.join(if layout == "reverse-copies" {
                    "projects/a/final.jsonl"
                } else {
                    "projects/z/subagents/final.jsonl"
                })
            };
            let mut early: serde_json::Value =
                serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
            early["uuid"] = serde_json::json!("stream-early-frame");
            early["message"]["usage"]["output_tokens"] = serde_json::json!(1);
            early["message"]["usage"]["iterations"] = serde_json::json!([]);
            early["message"]["usage"]["output_tokens_details"] =
                serde_json::json!({"thinking_tokens": 0});
            write_transcript(&first_path, &[early.to_string()]);
            let first =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
            assert_eq!(first.daily_usage[&now().date()].observed_tokens, 61);

            let mut final_record: serde_json::Value =
                serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
            let final_time = now() - Duration::minutes(if layout == "same-time" { 5 } else { 1 });
            final_record["timestamp"] = serde_json::json!(final_time.format(&Rfc3339).unwrap());
            if layout == "append" {
                write_transcript(&final_path, &[early.to_string(), final_record.to_string()]);
            } else {
                write_transcript(&final_path, &[final_record.to_string()]);
            }
            let final_usage =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
            assert_eq!(final_usage.daily_usage[&now().date()].observed_tokens, 100);
            assert_eq!(
                final_usage.daily_usage[&now().date()].coverage,
                UsageCoverage::Complete
            );
            assert_eq!(final_usage.daily_cost[&now().date()].priced_tokens, 100);
            assert!(
                (final_usage.daily_cost[&now().date()]
                    .api_equivalent_cost_usd
                    .unwrap()
                    - 0.000_714)
                    .abs()
                    < 1e-12
            );
            let revision = stored_daily_revision(&fixture.database(), now().date());
            let repeated =
                scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
            assert_eq!(repeated.daily_cost, final_usage.daily_cost);
            assert_eq!(
                stored_daily_revision(&fixture.database(), now().date()),
                revision
            );
            let connection = Connection::open(fixture.database()).unwrap();
            let (_, history) =
                crate::providers::load_chart_history(&connection, now(), now().date()).unwrap();
            assert_eq!(
                history.hours.iter().map(|part| part.tokens).sum::<u64>(),
                100
            );
            assert!(
                (history
                    .hours
                    .iter()
                    .filter_map(|part| part.cost)
                    .sum::<f64>()
                    - 0.000_714)
                    .abs()
                    < 1e-12
            );
        }
    }

    #[test]
    fn pricing_keeps_conflicting_stream_copies_unpriced_in_every_order() {
        let base = StoredMessage {
            work_key: None,
            day: now().date(),
            observed_at: now() - Duration::minutes(3),
            model: "claude-sonnet-4-5-20250929".to_owned(),
            usage: usage(10, 20, 30, 1),
            pricing: ClaudePricingMetadata::default(),
            observed_tokens: 61,
            details_retained: true,
            complete: true,
            conflicting_copies: false,
        };
        for conflict_kind in ["input", "model", "speed"] {
            let mut conflict = base.clone();
            conflict.observed_at += Duration::minutes(1);
            match conflict_kind {
                "input" => conflict.usage.input = 11,
                "model" => conflict.model = "claude-opus-5".to_owned(),
                "speed" => conflict.pricing.speed = Some("fast".to_owned()),
                _ => unreachable!(),
            }
            conflict.observed_tokens = conflict.usage.observed_tokens().unwrap();
            let final_record = StoredMessage {
                observed_at: now() - Duration::minutes(1),
                usage: usage(10, 20, 30, 40),
                observed_tokens: 100,
                ..base.clone()
            };
            for [a, b, c] in [
                [0, 1, 2],
                [0, 2, 1],
                [1, 0, 2],
                [1, 2, 0],
                [2, 0, 1],
                [2, 1, 0],
            ] {
                let records = [base.clone(), conflict.clone(), final_record.clone()];
                let merged = merge_provider_message(
                    merge_provider_message(records[a].clone(), records[b].clone()),
                    records[c].clone(),
                );
                assert_eq!(merged.observed_tokens, 100);
                assert!(!merged.complete, "{conflict_kind}, {a}/{b}/{c}");
            }
            let pair = merge_provider_message(base.clone(), conflict);
            assert!(!pair.complete, "{conflict_kind}");
        }
    }

    #[test]
    fn pricing_does_not_control_token_coverage_when_cache_duration_is_missing() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let record = transcript_line(
            "missing-ttl",
            now(),
            "claude-sonnet-4-5-20250929",
            ClaudeTokenUsage {
                cache_creation_5m_input: None,
                cache_creation_1h_input: None,
                ..usage(10, 20, 30, 40)
            },
        );
        write_transcript(&config.join("projects/project/session.jsonl"), &[record]);
        let local =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            local.daily_usage[&now().date()].coverage,
            UsageCoverage::Complete
        );
        assert!(!local.daily_cost.contains_key(&now().date()));
    }

    #[test]
    fn pricing_replays_parser_14_unpriced_records_once() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let record = claude_code_2_1_258_transcript_line().replace("2.1.258", "2.1.999");
        write_transcript(&config.join("projects/project/session.jsonl"), &[record]);
        scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection.execute_batch(
            "UPDATE claude_usage_files SET parser_version = 14;
             UPDATE claude_usage_frames SET parser_version = 14;
             UPDATE claude_usage_messages SET parser_version = 14, complete = 0;
             UPDATE claude_usage_daily SET coverage = 'partial', priced_tokens = 0,
               cost_usd = NULL, cost_modeled = 0, pricing_basis = NULL, pricing_fingerprint = NULL;
             UPDATE claude_usage_index_meta SET value = '14' WHERE key = 'usage_aggregate_parser_version';"
        ).unwrap();
        drop(connection);
        let before = stored_daily_revision(&fixture.database(), now().date());
        let recovered =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(recovered.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(recovered.daily_cost[&now().date()].priced_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            before + 1
        );
        let repeated =
            scan_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(repeated.daily_cost, recovered.daily_cost);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            before + 1
        );
    }

    #[test]
    fn metadata_rejection_identifies_field_and_counter_state() {
        let mut value: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
        value["message"].as_object_mut().unwrap().remove("model");
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _scan = failure_capture::ScanFailures::begin();
            assert!(matches!(
                parse_transcript_line(value.to_string().as_bytes(), &[7; 32]),
                TranscriptLineOutcome::FrameOnly(_)
            ));
        });
        let report = serde_json::to_value(&failures[0]).unwrap();
        assert_eq!(
            report["context"]["rejection"],
            serde_json::json!({
                "field": "model", "problem": "missing", "tokenCounters": "nonzero"
            })
        );
    }

    #[test]
    fn metadata_rejection_details_are_bounded_and_keep_distinct_scan_groups() {
        let fixture: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
        for (pointer, value, field, problem) in [
            ("/aborted", serde_json::json!(null), "aborted", "null"),
            (
                "/aborted",
                serde_json::json!("PRIVATE"),
                "aborted",
                "wrong_type",
            ),
            ("/message", serde_json::json!(null), "message", "null"),
            ("/message", serde_json::json!([]), "message", "wrong_type"),
            (
                "/message/id",
                serde_json::json!("PRIVATE /path"),
                "message_id",
                "invalid_format",
            ),
            (
                "/message/type",
                serde_json::json!("PRIVATE"),
                "message_type",
                "unexpected_value",
            ),
            (
                "/message/role",
                serde_json::json!("PRIVATE"),
                "message_role",
                "unexpected_value",
            ),
            ("/message/model", serde_json::json!(null), "model", "null"),
            (
                "/message/model",
                serde_json::json!(5),
                "model",
                "wrong_type",
            ),
            (
                "/message/model",
                serde_json::json!("<synthetic>"),
                "model",
                "invalid_format",
            ),
        ] {
            let mut record = fixture.clone();
            if pointer == "/aborted" {
                record["aborted"] = value;
            } else {
                *record.pointer_mut(pointer).unwrap() = value;
            }
            let failures = crate::diagnostics::collect_failures_for_test(|| {
                assert!(matches!(
                    parse_transcript_line(record.to_string().as_bytes(), &[7; 32]),
                    TranscriptLineOutcome::FrameOnly(_)
                ));
            });
            let result = serde_json::to_value(&failures[0]).unwrap();
            assert_eq!(result["context"]["rejection"]["field"], field);
            assert_eq!(result["context"]["rejection"]["problem"], problem);
            assert!(!result.to_string().contains("PRIVATE"));
        }
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _scan = failure_capture::ScanFailures::begin();
            for (usage, expected) in [
                (serde_json::json!(null), "absent"),
                (serde_json::json!({"input_tokens": -1}), "invalid"),
                (
                    serde_json::json!({"input_tokens": 12, "output_tokens": 0}),
                    "partial",
                ),
                (
                    serde_json::json!({"input_tokens": 0, "output_tokens": 0, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}),
                    "zero",
                ),
                (
                    serde_json::json!({"input_tokens": 12, "output_tokens": 0, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0}),
                    "nonzero",
                ),
            ] {
                let mut record = fixture.clone();
                record["message"].as_object_mut().unwrap().remove("model");
                record["message"]["usage"] = usage;
                assert_eq!(
                    serde_json::to_value(rejected_counter_state(&record)).unwrap(),
                    expected
                );
                for _ in 0..2 {
                    parse_transcript_line(record.to_string().as_bytes(), &[7; 32]);
                }
            }
        });
        assert_eq!(failures.len(), 5);
        for failure in failures {
            let result = serde_json::to_value(failure).unwrap();
            assert_eq!(result["context"]["recordsAffected"], 2);
            assert_eq!(result["context"]["recordsExcluded"], 2);
        }
    }

    #[test]
    fn rejected_usage_diagnostics_identify_fixed_fields_without_source_values() {
        let fixture: serde_json::Value =
            serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
        for (pointer, bad, expected) in [
            (
                "/message/usage/input_tokens",
                serde_json::json!("PRIVATE-SECRET"),
                ParserReason::InvalidInputCounter,
            ),
            (
                "/message/usage/output_tokens",
                serde_json::json!(-1),
                ParserReason::InvalidOutputCounter,
            ),
            (
                "/message/usage/cache_read_input_tokens",
                serde_json::json!({"private":true}),
                ParserReason::InvalidCacheReadCounter,
            ),
            (
                "/message/usage/cache_creation_input_tokens",
                serde_json::json!(false),
                ParserReason::InvalidCacheWriteCounter,
            ),
            (
                "/message/content",
                serde_json::json!("PRIVATE-CONTENT"),
                ParserReason::InvalidMessageContent,
            ),
            (
                "/message/model",
                serde_json::json!(5),
                ParserReason::InvalidMessageMetadata,
            ),
            (
                "/message/usage/speed",
                serde_json::json!(12),
                ParserReason::InvalidUsageMetadata,
            ),
            (
                "/timestamp",
                serde_json::json!("PRIVATE-TIMESTAMP"),
                ParserReason::InvalidTimestamp,
            ),
            (
                "/version",
                serde_json::json!({}),
                ParserReason::InvalidAssistantEnvelope,
            ),
        ] {
            let mut value = fixture.clone();
            *value.pointer_mut(pointer).unwrap() = bad;
            let failures = crate::diagnostics::collect_failures_for_test(|| {
                assert!(!matches!(
                    parse_transcript_line(value.to_string().as_bytes(), &[7; 32]),
                    TranscriptLineOutcome::Usage(_)
                ));
            });
            let crate::diagnostics::Failure::Parser { context, .. } = &failures[0] else {
                panic!("parser failure required")
            };
            assert_eq!(context.reason, expected, "{pointer}");
            assert_eq!(context.records_excluded, Some(1));
            assert!(
                !serde_json::to_string(&failures)
                    .unwrap()
                    .contains("PRIVATE")
            );
        }
    }

    #[test]
    fn retained_error_diagnostics_replay_once_without_changing_known_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let valid = claude_code_2_1_258_transcript_line();
        let mut invalid: serde_json::Value = serde_json::from_str(&valid).unwrap();
        invalid["uuid"] = serde_json::json!("invalid-fixture-frame");
        invalid["message"].as_object_mut().unwrap().remove("model");
        write_transcript(
            &config.join("projects/project/failed.jsonl"),
            &[valid.clone(), invalid.to_string()],
        );
        write_transcript(&config.join("projects/project/valid.jsonl"), &[valid]);
        let before =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let revision = stored_daily_revision(&fixture.database(), now().date());
        let mut connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute(
                "DELETE FROM claude_usage_index_meta WHERE key = 'error_diagnostic_replay_v3'",
                [],
            )
            .unwrap();
        connection.execute("INSERT OR IGNORE INTO claude_usage_index_meta(key, value) VALUES('error_diagnostic_replay_v2', '1')", []).unwrap();
        let good_offset: i64 = connection
            .query_row(
                "SELECT parsed_offset FROM claude_usage_files WHERE completion_state = 'complete'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        prepare_transcript_replay(&mut connection).unwrap();
        assert_eq!(connection.query_row("SELECT parsed_offset FROM claude_usage_files WHERE completion_state = 'indexing'", [], |row| row.get::<_, i64>(0)).unwrap(), 0);
        assert_eq!(connection.query_row("SELECT parsed_offset FROM claude_usage_files WHERE completion_state = 'complete'", [], |row| row.get::<_, i64>(0)).unwrap(), good_offset);
        drop(connection);
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let after = index_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(1),
            )
            .unwrap();
            assert_eq!(
                after.daily_usage[&now().date()].observed_tokens,
                before.daily_usage[&now().date()].observed_tokens
            );
            assert_eq!(after.daily_cost, before.daily_cost);
        });
        assert!(failures.iter().any(|failure| matches!(failure, crate::diagnostics::Failure::Parser { context, .. } if context.reason == ParserReason::InvalidMessageMetadata && context.rejection.as_ref().is_some_and(|detail| detail.field == RejectionField::Model && detail.problem == RejectionProblem::Missing && detail.token_counters == TokenCounterState::Nonzero) && context.records_excluded == Some(1))));
        let repeated = crate::diagnostics::collect_failures_for_test(|| {
            index_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(2),
            )
            .unwrap();
        });
        assert!(!repeated.iter().any(|failure| matches!(failure, crate::diagnostics::Failure::Parser { context, .. } if context.reason == ParserReason::InvalidMessageMetadata && context.rejection.as_ref().is_some_and(|detail| detail.field == RejectionField::Model && detail.problem == RejectionProblem::Missing && detail.token_counters == TokenCounterState::Nonzero))));
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision
        );
    }

    #[test]
    fn parser_replay_recovers_pricing_despite_an_unrelated_invalid_record() {
        for (replay, aggregate_parser, retained_tokens) in [
            (true, Some(14_i64), 100_u64),
            (false, None, 200),
            (false, Some(TRANSCRIPT_PARSER_VERSION), 200),
        ] {
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            write_transcript(
                &config.join("projects/project/valid.jsonl"),
                &[claude_code_2_1_258_transcript_line()],
            );
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
            let connection = Connection::open(fixture.database()).unwrap();
            if replay {
                connection
                    .execute_batch(
                        "UPDATE claude_usage_files SET parser_version = 14;
                     UPDATE claude_usage_frames SET parser_version = 14;
                     UPDATE claude_usage_messages SET parser_version = 14, complete = 0;",
                    )
                    .unwrap();
            }
            connection.execute(
                "UPDATE claude_usage_daily SET observed_tokens = ?1, coverage = 'partial', priced_tokens = 0,
                   cost_usd = NULL, cost_modeled = 0, pricing_basis = NULL, pricing_fingerprint = NULL",
                [retained_tokens],
            ).unwrap();
            connection
                .execute(
                    "DELETE FROM claude_usage_index_meta WHERE key = ?1",
                    [USAGE_AGGREGATE_PARSER_VERSION_KEY],
                )
                .unwrap();
            if let Some(version) = aggregate_parser {
                connection
                    .execute(
                        "INSERT INTO claude_usage_index_meta(key, value) VALUES(?1, ?2)",
                        params![USAGE_AGGREGATE_PARSER_VERSION_KEY, version.to_string()],
                    )
                    .unwrap();
            }
            drop(connection);
            let mut invalid: serde_json::Value =
                serde_json::from_str(&claude_code_2_1_258_transcript_line()).unwrap();
            invalid["uuid"] = serde_json::json!("invalid-fixture-frame");
            invalid["message"]["usage"]["input_tokens"] = serde_json::json!("invalid-counter");
            write_transcript(
                &config.join("projects/project/invalid.jsonl"),
                &[invalid.to_string()],
            );
            let recovered = index_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(1),
            )
            .unwrap();
            assert_eq!(recovered.scan_status, UsageScanStatus::Unavailable);
            assert_eq!(
                recovered.daily_usage[&now().date()].observed_tokens,
                retained_tokens
            );
            let connection = Connection::open(fixture.database()).unwrap();
            let messages =
                load_active_provider_messages(&connection, now().date(), now().date()).unwrap();
            assert_eq!(messages.len(), 1);
            assert!(messages[0].complete);
            assert_eq!(messages[0].observed_tokens, 100);
            let catalog = super::super::pricing::catalog().unwrap();
            let price = price_stored_message(catalog, &messages[0]);
            assert_eq!(price.priced_tokens, 100);
            assert!(price.cost_usd.is_some());
            assert!(
                recovered.daily_cost.get(&now().date()).is_some_and(|cost| {
                    cost.priced_tokens == 100 && cost.api_equivalent_cost_usd.is_some()
                }),
                "valid replayed usage must recover pricing despite an unrelated invalid record"
            );
            assert_eq!(
                recovered.daily_usage[&now().date()].coverage,
                UsageCoverage::Partial
            );
            assert_eq!(recovered.correction, None);
            assert_eq!(
                stored_usage_aggregate_parser_version(&connection).unwrap(),
                aggregate_parser
            );
            let revision = stored_daily_revision(&fixture.database(), now().date());
            drop(connection);
            let repeated = index_local_usage_at(
                &fixture.database(),
                &config,
                &fixture.probe(),
                now() + Duration::minutes(2),
            )
            .unwrap();
            assert_eq!(repeated.daily_cost, recovered.daily_cost);
            assert!(!repeated.aggregate_changed);
            assert_eq!(
                stored_daily_revision(&fixture.database(), now().date()),
                revision
            );
            // A later incomplete pass with less priced detail must keep the
            // larger accepted subset and must not lower the retained token count.
            let connection = Connection::open(fixture.database()).unwrap();
            connection
                .execute("UPDATE claude_usage_messages SET complete = 0", [])
                .unwrap();
            let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
            assert!(
                !refresh_daily_aggregates(&connection, cutoff, now().date(), false)
                    .unwrap()
                    .changed
            );
            assert_eq!(
                stored_daily_revision(&fixture.database(), now().date()),
                revision
            );
        }
    }

    #[test]
    fn incomplete_scan_extends_existing_priced_evidence_without_duplicate_revisions() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let path = config.join("projects/project/session.jsonl");
        let first = transcript_line(
            "first-priced",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(100, 0, 0, 0),
        );
        let invalid = "{invalid-json".to_owned();
        write_transcript(&path, &[first.clone(), invalid.clone()]);
        let initial =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        assert_eq!(initial.daily_cost[&now().date()].priced_tokens, 100);
        let revision = stored_daily_revision(&fixture.database(), now().date());
        write_transcript(
            &path,
            &[
                first,
                invalid,
                transcript_line(
                    "second-priced",
                    now() - Duration::minutes(1),
                    "claude-sonnet-4-5-20250929",
                    usage(50, 0, 0, 0),
                ),
            ],
        );
        let extended = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .unwrap();
        assert_eq!(extended.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(extended.daily_usage[&now().date()].observed_tokens, 150);
        assert_eq!(extended.daily_cost[&now().date()].priced_tokens, 150);
        assert!(
            (extended.daily_cost[&now().date()]
                .api_equivalent_cost_usd
                .unwrap()
                - 0.000_45)
                .abs()
                < 1e-12
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision + 1
        );
        let repeated = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(2),
        )
        .unwrap();
        assert_eq!(repeated.daily_cost, extended.daily_cost);
        assert!(!repeated.aggregate_changed);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            revision + 1
        );
    }

    #[test]
    fn index_deduplicates_different_frames_for_one_provider_message() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let larger = transcript_line(
            "fixture-shared-message",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(100, 0, 0, 0),
        )
        .replacen(
            "\"uuid\":\"frame-fixture-shared-message\"",
            "\"uuid\":\"frame-copy-a\"",
            1,
        );
        let smaller = transcript_line(
            "fixture-shared-message",
            now() - Duration::minutes(4),
            "claude-sonnet-4-20250514",
            usage(40, 0, 0, 0),
        )
        .replacen(
            "\"uuid\":\"frame-fixture-shared-message\"",
            "\"uuid\":\"frame-copy-b\"",
            1,
        );
        write_transcript(&config.join("projects/project-a/session.jsonl"), &[larger]);
        write_transcript(
            &config.join("projects/project-b/subagents/agent.jsonl"),
            &[smaller],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("different frames for one provider message must index");

        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            local.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
        assert_eq!(stored_frame_count(&fixture.database()), 2);
    }

    #[test]
    fn claude_grouping_is_private_to_each_mac_and_upload_keys_are_scoped_to_the_day() {
        let keys = |mac: &FixtureRoot, time: OffsetDateTime| {
            let config = mac.config();
            let line = transcript_line(
                "private-message",
                time,
                "claude-sonnet-4-20250514",
                usage(50, 0, 0, 0),
            );
            write_transcript(&config.join("projects/example/session.jsonl"), &[line]);
            index_local_usage_at(&mac.database(), &config, &mac.probe(), now()).unwrap();
            let db = Connection::open(mac.database()).unwrap();
            let local: String = db
                .query_row("SELECT message_key FROM claude_usage_messages", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let work: String = db
                .query_row(
                    "SELECT key FROM usage_contributions WHERE provider='claude'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            (local, work)
        };
        let (first_local, first_work) = keys(&FixtureRoot::new(), now());
        let (other_local, other_work) = keys(&FixtureRoot::new(), now());
        assert_ne!(first_local, other_local);
        assert_eq!(first_work, other_work);
        assert_ne!(
            first_work,
            keys(&FixtureRoot::new(), now() - Duration::days(1)).1
        );
    }

    #[test]
    fn both_macs_upload_one_key_and_supersession_retires_it_even_while_offline() {
        let first = FixtureRoot::new();
        let second = FixtureRoot::new();
        let scan = |mac: &FixtureRoot, lines: &[String]| {
            let config = mac.config();
            write_transcript(&config.join("projects/example/session.jsonl"), lines);
            index_local_usage_at(&mac.database(), &config, &mac.probe(), now()).unwrap();
            contributions::pending_upload(
                &mac.database(),
                now() - Duration::days(1),
                now(),
                CodingProvider::Claude,
            )
        };
        let work = |id, tokens| {
            transcript_line(
                id,
                now(),
                "claude-sonnet-4-20250514",
                usage(tokens, 0, 0, 0),
            )
        };
        let shared = work("private-original", 100);
        let before = scan(&first, std::slice::from_ref(&shared));
        assert_eq!(before, scan(&second, std::slice::from_ref(&shared)));
        assert_eq!(before.len(), 1);
        assert_eq!(before[0]["tokens"], 100);
        assert!(!before[0].to_string().contains("private"));
        let replacement = work("replacement", 40).replacen(
            r#""timestamp""#,
            r#""supersedes":["frame-private-original"],"timestamp""#,
            1,
        );
        let corrected = scan(&first, &[shared.clone(), replacement.clone()]);
        assert_eq!(corrected.len(), 2);
        assert!(
            corrected
                .iter()
                .any(|entry| entry["key"] == before[0]["key"]
                    && entry["tokens"] == 0
                    && entry["superseded"] == true)
        );
        assert!(corrected.iter().any(|entry| entry["tokens"] == 40));
        let surviving = shared.replace("frame-private-original", "frame-copy");
        let retained = scan(&second, &[shared, surviving, replacement]);
        assert!(
            retained
                .iter()
                .any(|entry| entry["key"] == before[0]["key"] && entry["tokens"] == 100)
        );

        let later = now() + Duration::days(65);
        index_local_usage_at(&first.database(), &first.config(), &first.probe(), later).unwrap();
        assert_eq!(
            contributions::pending_upload(
                &first.database(),
                now() - Duration::days(1),
                later,
                CodingProvider::Claude
            ),
            corrected
        );
    }

    #[test]
    fn history_expiry_keeps_only_the_pending_work_that_can_still_sync() {
        use crate::lifecycle::{DesktopLifecycle, ProfileActivation};
        use crate::{sanitized::unavailable_state, usage_sync};
        for (generation, first_day) in [(1, 29), (2, 0), (3, 0)] {
            let fixture = FixtureRoot::new();
            if generation == 2 {
                DesktopLifecycle::open(&fixture.database())
                    .unwrap()
                    .activate_existing_profile("Test", "TG-ABC234", ProfileActivation::Pair)
                    .unwrap();
            }
            let config = fixture.config();
            let work = |id, days| {
                transcript_line(
                    id,
                    now() - Duration::days(days),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                )
            };
            write_transcript(
                &config.join("projects/example/session.jsonl"),
                &[work("before", first_day + 1), work("eligible", first_day)],
            );
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
            let mut connection = Connection::open(fixture.database()).unwrap();
            let days = |db: &Connection| {
                db.prepare(
                    "SELECT day FROM usage_contributions WHERE provider='claude' ORDER BY day",
                )
                .unwrap()
                .query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .collect::<Result<Vec<_>, _>>()
                .unwrap()
            };
            assert_eq!(days(&connection).len(), 2);
            usage_sync::install_usage_sync_schema(&connection).unwrap();
            let tx = connection.transaction().unwrap();
            usage_sync::activate_generation(&tx, generation).unwrap();
            let activated_at = if generation <= 2 {
                now()
            } else {
                now() - Duration::days(1)
            };
            usage_sync::capture_generation_baselines(
                &tx,
                generation,
                &unavailable_state(1),
                activated_at,
                activated_at,
            )
            .unwrap();
            tx.commit().unwrap();
            let later = now() + Duration::days(65);
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), later).unwrap();
            assert_eq!(
                days(&connection),
                vec![(now().date() - Duration::days(first_day)).to_string()]
            );
        }
    }

    #[test]
    fn refresh_skips_identical_work_and_replays_changed_or_missing_contributions() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-work",
                now() - Duration::minutes(10),
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        let refresh = || {
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .expect("refresh must succeed")
        };
        let initial = refresh();
        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute_batch(
                "UPDATE usage_contributions SET pending = 0;
             CREATE TRIGGER reject_redundant_insert BEFORE INSERT ON usage_contributions
             WHEN EXISTS (SELECT 1 FROM usage_contributions
                WHERE provider = NEW.provider AND day = NEW.day
                  AND key = NEW.key AND tokens = NEW.tokens)
             BEGIN SELECT RAISE(ABORT, 'unexpected duplicate'); END;",
            )
            .unwrap();
        for (change, expected) in [
            ("SELECT 1", (100, 0)),
            ("UPDATE usage_contributions SET tokens = 50", (100, 1)),
            (
                "UPDATE usage_contributions SET tokens = 150, pending = 0",
                (150, 0),
            ),
            ("UPDATE usage_contributions SET tokens = 0", (0, 0)),
            ("DELETE FROM usage_contributions", (100, 1)),
        ] {
            connection.execute_batch(change).unwrap();
            let current = refresh();
            assert_eq!(current.daily_usage, initial.daily_usage);
            assert_eq!(current.daily_cost, initial.daily_cost);
            let actual: (u64, u64) = connection
                .query_row(
                    "SELECT tokens, pending FROM usage_contributions WHERE provider = 'claude'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .unwrap();
            assert_eq!(actual, expected, "{change}");
        }
    }

    #[test]
    fn index_excludes_superseded_frames_before_message_deduplication() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let old = transcript_line(
            "fixture-old-message",
            now() - Duration::minutes(10),
            "claude-sonnet-4-20250514",
            usage(100, 0, 0, 0),
        );
        let new = transcript_line(
            "fixture-new-message",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(40, 0, 0, 0),
        )
        .replacen(
            "\"timestamp\"",
            "\"supersedes\":[\"frame-fixture-old-message\"],\"timestamp\"",
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[old, new],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("superseding metadata must index");
        let UsageTotal::Current {
            observed_tokens, ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };
        assert_eq!(observed_tokens, 40);
        assert_eq!(stored_supersede_edge_count(&fixture.database()), 1);
    }

    #[test]
    fn correction_source_survives_increase_and_accepts_a_late_older_superseder() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let old = transcript_line(
            "fixture-staged-old",
            now() - Duration::minutes(10),
            "claude-sonnet-4-20250514",
            usage(100, 0, 0, 0),
        );
        write_transcript(&transcript, std::slice::from_ref(&old));
        let first = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the original frame must index");
        assert_eq!(first.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(first.correction, None);
        let first_revision = stored_daily_revision(&fixture.database(), now().date());

        let replacement = transcript_line(
            "fixture-staged-new",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(40, 0, 0, 0),
        )
        .replacen(
            "\"timestamp\"",
            "\"supersedes\":[\"frame-fixture-staged-old\"],\"timestamp\"",
            1,
        );
        write_transcript(&transcript, &[old.clone(), replacement.clone()]);
        let corrected = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("a complete supersede scan must replace the old aggregate");

        assert_eq!(corrected.scan_status, UsageScanStatus::Complete);
        assert_eq!(corrected.daily_usage[&now().date()].observed_tokens, 40);
        let correction_revision = stored_daily_revision(&fixture.database(), now().date());
        assert_eq!(
            corrected.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: correction_revision
            })
        );
        assert!(correction_revision > first_revision);
        assert_eq!(stored_supersede_edge_count(&fixture.database()), 1);

        let retried = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(2),
        )
        .expect("the correction marker must survive an unchanged retry");
        assert_eq!(
            retried.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: correction_revision
            })
        );

        let ordinary = transcript_line(
            "fixture-staged-ordinary",
            now() - Duration::minutes(3),
            "claude-sonnet-4-20250514",
            usage(10, 0, 0, 0),
        );
        write_transcript(&transcript, &[old.clone(), replacement.clone(), ordinary]);
        let increased = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(3),
        )
        .expect("an ordinary increase must keep the correction source revision");
        let increased_revision = stored_daily_revision(&fixture.database(), now().date());
        assert_eq!(increased.daily_usage[&now().date()].observed_tokens, 50);
        assert!(increased_revision > correction_revision);
        assert_eq!(
            increased.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: correction_revision
            })
        );

        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute(
                "DELETE FROM claude_usage_frames
                 WHERE frame_key IN (
                   SELECT frame_key FROM claude_usage_messages
                   WHERE day = ?1 AND observed_tokens = 10
                 )",
                [now().date().to_string()],
            )
            .unwrap();
        connection
            .execute(
                "DELETE FROM claude_usage_messages
                 WHERE day = ?1 AND observed_tokens = 10",
                [now().date().to_string()],
            )
            .unwrap();
        let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
        assert_eq!(
            load_active_provider_messages(&connection, cutoff, now().date())
                .unwrap()
                .into_iter()
                .map(|message| message.observed_tokens)
                .sum::<u64>(),
            40
        );
        refresh_daily_aggregates(&connection, cutoff, now().date(), true).unwrap();
        let unproved_decrease = read_indexed_daily(
            &connection,
            cutoff,
            now().date(),
            ScanSummary::COMPLETE_UNCHANGED,
        )
        .expect("an unproved decrease must keep the accepted lower bound");
        assert_eq!(
            unproved_decrease.daily_usage[&now().date()].observed_tokens,
            50
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            increased_revision
        );
        assert_eq!(
            unproved_decrease.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: correction_revision
            })
        );
        drop(connection);

        let newer_replacement = transcript_line(
            "fixture-staged-newer",
            now() - Duration::minutes(20),
            "claude-sonnet-4-20250514",
            usage(20, 0, 0, 0),
        )
        .replacen(
            "\"timestamp\"",
            "\"supersedes\":[\"frame-fixture-staged-new\"],\"timestamp\"",
            1,
        );
        write_transcript(&transcript, &[old, replacement, newer_replacement]);
        let newer_correction = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(5),
        )
        .expect("a late-scanned correction must replace the source revision");
        let newer_revision = stored_daily_revision(&fixture.database(), now().date());
        assert_eq!(
            newer_correction.daily_usage[&now().date()].observed_tokens,
            20
        );
        assert!(newer_revision > increased_revision);
        assert_eq!(
            newer_correction.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: newer_revision
            })
        );
    }

    #[test]
    fn edge_only_invalid_replacement_is_retained_without_lowering_an_unavailable_scan() {
        const PRIVATE_INVALID_USAGE: &str = "PRIVATE-INVALID-USAGE";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let old = transcript_line(
            "fixture-edge-only-old",
            now() - Duration::minutes(10),
            "claude-sonnet-4-5-20250929",
            usage(100, 0, 0, 0),
        );
        write_transcript(&transcript, std::slice::from_ref(&old));
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the original frame must index");
        let first_revision = stored_daily_revision(&fixture.database(), now().date());

        let invalid_replacement = transcript_line(
            "fixture-edge-only-new",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(40, 0, 0, 0),
        )
        .replacen(
            "\"timestamp\"",
            "\"supersedes\":[\"frame-fixture-edge-only-old\"],\"timestamp\"",
            1,
        )
        .replacen(
            "\"input_tokens\":40",
            &format!("\"input_tokens\":\"{PRIVATE_INVALID_USAGE}\""),
            1,
        );
        let equal_unpriced_usage = transcript_line(
            "fixture-edge-only-unpriced",
            now() - Duration::minutes(4),
            "claude-unknown-model",
            usage(100, 0, 0, 0),
        );
        write_transcript(
            &transcript,
            &[old, invalid_replacement, equal_unpriced_usage],
        );
        let unavailable = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("trusted outer metadata must retain the previous lower bound");

        assert_eq!(unavailable.scan_status, UsageScanStatus::Unavailable);
        assert_eq!(unavailable.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            unavailable.daily_usage[&now().date()].coverage,
            UsageCoverage::Partial
        );
        assert_eq!(unavailable.daily_cost[&now().date()].priced_tokens, 100);
        assert!(stored_daily_revision(&fixture.database(), now().date()) > first_revision);
        assert_eq!(stored_message_count(&fixture.database()), 2);
        assert_eq!(stored_frame_count(&fixture.database()), 3);
        assert_eq!(stored_supersede_edge_count(&fixture.database()), 1);
        assert_sqlite_artifacts_exclude(&fixture.database(), PRIVATE_INVALID_USAGE);
    }

    #[test]
    fn completed_parser_correction_can_lower_but_an_incomplete_scan_cannot() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-parser-correction",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(40, 0, 0, 0),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the current parser record must index");

        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute(
                "UPDATE claude_usage_daily SET observed_tokens = 100 WHERE day = ?1",
                [now().date().to_string()],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE claude_usage_index_meta SET value = ?2 WHERE key = ?1",
                params![
                    USAGE_AGGREGATE_PARSER_VERSION_KEY,
                    (TRANSCRIPT_PARSER_VERSION - 1).to_string()
                ],
            )
            .unwrap();
        let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);

        refresh_daily_aggregates(&connection, cutoff, now().date(), false).unwrap();
        let incomplete = connection
            .query_row(
                "SELECT observed_tokens, coverage, revision, correction_provenance,
                        correction_source_revision
                 FROM claude_usage_daily
                 WHERE day = ?1",
                [now().date().to_string()],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<u64>>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(incomplete.0, 100);
        assert_eq!(incomplete.1, "partial");
        assert_eq!(incomplete.3, None);
        assert_eq!(incomplete.4, None);

        refresh_daily_aggregates(&connection, cutoff, now().date(), true).unwrap();
        let completed = connection
            .query_row(
                "SELECT observed_tokens, coverage, revision, correction_provenance,
                        correction_source_revision
                 FROM claude_usage_daily
                 WHERE day = ?1",
                [now().date().to_string()],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, u64>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<u64>>(4)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(completed.0, 40);
        assert_eq!(completed.1, "complete");
        assert!(completed.2 > incomplete.2);
        assert_eq!(completed.3.as_deref(), Some(PARSER_CORRECTION_PROVENANCE));
        assert_eq!(completed.4, Some(completed.2));
        assert_eq!(
            stored_usage_aggregate_parser_version(&connection).unwrap(),
            Some(TRANSCRIPT_PARSER_VERSION)
        );

        let observation = read_indexed_daily(
            &connection,
            cutoff,
            now().date(),
            ScanSummary::COMPLETE_UNCHANGED,
        )
        .unwrap();
        assert_eq!(
            observation.correction,
            Some(ProviderCorrection::ParserCorrection {
                source_revision: completed.2
            })
        );

        refresh_daily_aggregates(&connection, cutoff, now().date(), true).unwrap();
        let unchanged = connection
            .query_row(
                "SELECT revision, correction_provenance, correction_source_revision
                 FROM claude_usage_daily
                 WHERE day = ?1",
                [now().date().to_string()],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<u64>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(unchanged.0, completed.2);
        assert_eq!(unchanged.1.as_deref(), Some(PARSER_CORRECTION_PROVENANCE));
        assert_eq!(unchanged.2, Some(completed.2));

        refresh_daily_aggregates(&connection, cutoff, now().date(), false).unwrap();
        let later_revision = connection
            .query_row(
                "SELECT revision, correction_provenance, correction_source_revision
                 FROM claude_usage_daily
                 WHERE day = ?1",
                [now().date().to_string()],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<u64>>(2)?,
                    ))
                },
            )
            .unwrap();
        assert!(later_revision.0 > unchanged.0);
        assert_eq!(
            later_revision.1.as_deref(),
            Some(PARSER_CORRECTION_PROVENANCE)
        );
        assert_eq!(later_revision.2, Some(completed.2));
    }

    #[test]
    fn index_excludes_all_superseded_frames_before_nested_message_deduplication() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let shared_smaller = transcript_line(
            "fixture-shared-message",
            now() - Duration::minutes(12),
            "claude-sonnet-4-20250514",
            usage(100, 0, 0, 0),
        )
        .replacen(
            "\"uuid\":\"frame-fixture-shared-message\"",
            "\"uuid\":\"frame-copy-a\"",
            1,
        );
        let shared_larger = transcript_line(
            "fixture-shared-message",
            now() - Duration::minutes(11),
            "claude-sonnet-4-20250514",
            usage(200, 0, 0, 0),
        )
        .replacen(
            "\"uuid\":\"frame-fixture-shared-message\"",
            "\"uuid\":\"frame-copy-b\"",
            1,
        );
        let other = transcript_line(
            "fixture-other-message",
            now() - Duration::minutes(10),
            "claude-sonnet-4-20250514",
            usage(300, 0, 0, 0),
        );
        let replacement = transcript_line(
            "fixture-replacement-message",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(40, 0, 0, 0),
        )
        .replacen(
            "\"timestamp\"",
            "\"supersedes\":[\"frame-copy-b\",\"frame-fixture-other-message\"],\"timestamp\"",
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[shared_smaller, shared_larger, other, replacement],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("all supersede edges must apply before provider-message deduplication");

        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 140);
        assert_eq!(
            local.daily_usage[&now().date()].coverage,
            UsageCoverage::Complete
        );
        assert_eq!(stored_supersede_edge_count(&fixture.database()), 2);
    }

    #[test]
    fn disappearing_transcripts_do_not_reduce_daily_usage_or_revision() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        write_transcript(
            &transcript,
            &[transcript_line(
                "fixture-message-a",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(10, 20, 30, 40),
            )],
        );
        let first = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("first scan must work");
        let first_revision = stored_daily_revision(&fixture.database(), now().date());
        assert_eq!(first.daily_usage[&now().date()].observed_tokens, 100);

        fs::remove_file(transcript).unwrap();
        let second = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("missing files must preserve indexed evidence");

        // The current parser read the whole file, so the index keeps all of
        // its evidence. Claude Code cleanup must not block the scan or cost.
        assert_eq!(second.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            second.daily_usage[&now().date()].coverage,
            first.daily_usage[&now().date()].coverage
        );
        assert_eq!(second.scan_status, UsageScanStatus::Complete);
        assert_eq!(
            second.daily_cost.get(&now().date()),
            first.daily_cost.get(&now().date())
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            first_revision
        );
    }

    #[test]
    fn a_missing_earlier_parser_transcript_keeps_its_days_and_allows_recent_cost() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let old_day = now().date() - Duration::days(3);
        let deleted = config.join("projects/project-a/deleted.jsonl");
        let present = config.join("projects/project-a/present.jsonl");
        write_transcript(
            &deleted,
            &[transcript_line(
                "fixture-deleted-message",
                now() - Duration::days(3),
                "claude-sonnet-4-5-20250929",
                usage(10, 0, 30, 60),
            )],
        );
        write_transcript(
            &present,
            &[transcript_line(
                "fixture-present-message",
                now() - Duration::minutes(5),
                "claude-sonnet-4-5-20250929",
                usage(1, 0, 3, 6),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the first scan must work");

        // Model an index that an earlier parser wrote while an older CLI
        // version kept the recent day unpriced.
        let earlier_parser = TRANSCRIPT_PARSER_VERSION - 1;
        let old_modified_ns =
            i64::try_from(old_day.midnight().assume_utc().unix_timestamp_nanos()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute_batch(&format!(
                "UPDATE claude_usage_files SET parser_version = {earlier_parser};
                 UPDATE claude_usage_messages SET parser_version = {earlier_parser};
                 UPDATE claude_usage_frames SET parser_version = {earlier_parser};
                 UPDATE claude_usage_daily
                   SET priced_tokens = 0, cost_usd = NULL, cost_modeled = 0,
                       pricing_basis = NULL, pricing_fingerprint = NULL,
                       coverage = 'partial';
                 UPDATE claude_usage_index_meta SET value = '{earlier_parser}'
                   WHERE key = '{USAGE_AGGREGATE_PARSER_VERSION_KEY}';"
            ))
            .unwrap();
        connection
            .execute(
                "UPDATE claude_usage_files SET modified_ns = ?1 WHERE path = ?2",
                params![old_modified_ns, deleted.to_string_lossy()],
            )
            .unwrap();
        drop(connection);
        let old_revision = stored_daily_revision(&fixture.database(), old_day);
        fs::remove_file(&deleted).unwrap();

        let recovered = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("a missing transcript must not make the scan unavailable");

        assert_eq!(recovered.scan_status, UsageScanStatus::Complete);
        assert_eq!(recovered.daily_usage[&now().date()].observed_tokens, 10);
        assert_eq!(
            recovered.daily_usage[&now().date()].coverage,
            UsageCoverage::Complete
        );
        assert_eq!(recovered.daily_cost[&now().date()].priced_tokens, 10);
        assert!(
            recovered.daily_cost[&now().date()]
                .api_equivalent_cost_usd
                .is_some()
        );
        // The deleted file cannot be read again. Its day keeps the known
        // tokens and is not reported as a parser correction.
        assert_eq!(recovered.daily_usage[&old_day].observed_tokens, 100);
        assert_eq!(
            recovered.daily_usage[&old_day].coverage,
            UsageCoverage::Partial
        );
        assert!(!recovered.daily_corrections.contains_key(&old_day));
        assert_eq!(recovered.correction, None);
        assert_eq!(
            stored_daily_revision(&fixture.database(), old_day),
            old_revision
        );
        let connection = Connection::open(fixture.database()).unwrap();
        assert_eq!(
            stored_usage_aggregate_parser_version(&connection).unwrap(),
            Some(TRANSCRIPT_PARSER_VERSION)
        );
        drop(connection);

        let recent_revision = stored_daily_revision(&fixture.database(), now().date());
        let repeated = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(2),
        )
        .expect("the repeated scan must work");
        assert_eq!(repeated.scan_status, UsageScanStatus::Complete);
        assert_eq!(repeated.daily_usage[&old_day].observed_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            recent_revision
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), old_day),
            old_revision
        );
    }

    #[test]
    fn same_inode_rewrites_restart_from_the_beginning() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let first = transcript_line(
            "fixture-message-a",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(100, 0, 0, 0),
        );
        let second = transcript_line(
            "fixture-message-b",
            now() - Duration::minutes(5),
            "claude-sonnet-4-20250514",
            usage(200, 0, 0, 0),
        );
        assert_eq!(first.len(), second.len());
        write_transcript(&transcript, &[first]);
        let initial = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("first scan must work");
        assert_eq!(initial.daily_usage[&now().date()].observed_tokens, 100);

        std::thread::sleep(std::time::Duration::from_millis(2));
        write_transcript(&transcript, &[second]);
        let rescanned = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("same-inode rewrites must rescan");

        assert_eq!(rescanned.daily_usage[&now().date()].observed_tokens, 300);
    }

    #[test]
    fn truncate_and_regrow_restarts_when_the_index_anchor_changes() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        write_transcript(
            &transcript,
            &[transcript_line(
                "fixture-message-a",
                now() - Duration::minutes(5),
                "claude-sonnet-4-5-20250929",
                usage(100, 0, 0, 0),
            )],
        );
        let initial = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("first scan must work");
        assert_eq!(initial.daily_usage[&now().date()].observed_tokens, 100);

        std::thread::sleep(std::time::Duration::from_millis(2));
        write_transcript(
            &transcript,
            &[
                transcript_line(
                    "fixture-message-b",
                    now() - Duration::minutes(4),
                    "claude-sonnet-4-5-20250929",
                    usage(200, 0, 0, 0),
                ),
                transcript_line(
                    "fixture-message-c",
                    now() - Duration::minutes(3),
                    "claude-sonnet-4-5-20250929",
                    usage(300, 0, 0, 0),
                ),
            ],
        );
        let rescanned = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("a changed append anchor must force a full rescan");

        assert_eq!(rescanned.daily_usage[&now().date()].observed_tokens, 600);
    }

    #[test]
    fn index_retains_sixty_days_and_reports_a_best_effort_partial_trend() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                transcript_line(
                    "fixture-current",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-20250514",
                    usage(200, 0, 0, 0),
                ),
                transcript_line(
                    "fixture-previous",
                    now() - Duration::days(30),
                    "claude-sonnet-4-20250514",
                    usage(100, 0, 0, 0),
                ),
            ],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("60-day token history must index");
        assert_eq!(
            local.daily_usage[&(now().date() - Duration::days(30))].observed_tokens,
            100
        );
        let periods = project_usage_periods(Some(&local), now());
        let UsageTotal::Current {
            observed_tokens,
            trend_percent,
            trend_previous_tokens,
            ..
        } = periods.thirty_days
        else {
            panic!("30-day usage must be available");
        };
        assert_eq!(observed_tokens, 200);
        assert_eq!(trend_previous_tokens, Some(100));
        assert_eq!(trend_percent, Some(100.0));
    }

    #[test]
    fn index_retains_checkpoints_for_the_sixty_day_trend_window() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let timestamp = now() - Duration::days(40);
        write_transcript(
            &transcript,
            &[transcript_line(
                "fixture-previous-period",
                timestamp,
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        set_modified_at(&transcript, timestamp);
        let first = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("a previous-period transcript must index");
        assert_eq!(first.daily_usage[&timestamp.date()].observed_tokens, 100);

        let second = index_local_usage_with_budget(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
            ScanBudget {
                max_bytes: 0,
                max_file_bytes: MAX_TRANSCRIPT_FILE_SCAN_BYTES,
                max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
            },
        )
        .expect("an unchanged retained checkpoint must need no scan bytes");

        assert_eq!(second.scan_status, UsageScanStatus::Complete);
        assert_eq!(second.daily_usage[&timestamp.date()].observed_tokens, 100);
        assert_eq!(stored_file_count(&fixture.database()), 1);
    }

    #[test]
    fn new_previous_period_messages_extend_the_retained_deduplicated_union() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let day = now().date() - Duration::days(40);
        let timestamp = now() - Duration::days(40);
        let first_transcript = config.join("projects/project-a/session.jsonl");
        write_transcript(
            &first_transcript,
            &[transcript_line(
                "fixture-retained-message",
                timestamp,
                "claude-sonnet-4-5-20250929",
                usage(100, 0, 0, 0),
            )],
        );
        set_modified_at(&first_transcript, timestamp);
        let first = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the first previous-period message must index");
        assert_eq!(first.daily_usage[&day].observed_tokens, 100);

        let retained = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(1),
        )
        .expect("a normal refresh must retain previous-period evidence");
        assert_eq!(retained.daily_usage[&day].observed_tokens, 100);

        let second_transcript = config.join("projects/project-b/session.jsonl");
        let retained_copy = transcript_line(
            "fixture-retained-message",
            timestamp,
            "claude-sonnet-4-5-20250929",
            usage(100, 0, 0, 0),
        )
        .replacen(
            "\"uuid\":\"frame-fixture-retained-message\"",
            "\"uuid\":\"frame-retained-copy\"",
            1,
        );
        write_transcript(
            &second_transcript,
            &[
                retained_copy,
                transcript_line(
                    "fixture-new-message",
                    timestamp + Duration::minutes(1),
                    "claude-sonnet-4-5-20250929",
                    usage(50, 0, 0, 0),
                ),
            ],
        );
        set_modified_at(&second_transcript, now() + Duration::minutes(2));
        let extended = index_local_usage_at(
            &fixture.database(),
            &config,
            &fixture.probe(),
            now() + Duration::minutes(2),
        )
        .expect("new previous-period evidence must extend the retained union");

        assert_eq!(extended.daily_usage[&day].observed_tokens, 150);
        assert_eq!(extended.daily_usage[&day].coverage, UsageCoverage::Complete);
        assert!(!extended.daily_cost.contains_key(&day));
        assert_eq!(stored_message_count(&fixture.database()), 2);
        assert_eq!(stored_frame_count(&fixture.database()), 3);
        let connection = Connection::open(fixture.database()).unwrap();
        let private_cost = connection
            .query_row(
                "SELECT priced_tokens, cost_usd, pricing_basis, pricing_fingerprint
                 FROM claude_usage_daily WHERE day = ?1",
                [day.to_string()],
                |row| {
                    Ok((
                        row.get::<_, u64>(0)?,
                        row.get::<_, Option<f64>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(private_cost, (0, None, None, None));
        let retained_private_details = connection
            .query_row(
                "SELECT COUNT(*) FROM claude_usage_messages
                 WHERE day = ?1 AND (
                   model != '' OR input_tokens != 0 OR cache_creation_input_tokens != 0
                   OR cache_read_input_tokens != 0 OR output_tokens != 0
                   OR cache_creation_5m_input_tokens IS NOT NULL
                   OR cache_creation_1h_input_tokens IS NOT NULL
                   OR service_tier IS NOT NULL OR inference_geo IS NOT NULL
                   OR speed IS NOT NULL OR web_search_requests IS NOT NULL
                   OR web_fetch_requests IS NOT NULL OR code_execution_requests IS NOT NULL
                   OR has_unknown_paid_server_tool != 0
                 )",
                [day.to_string()],
                |row| row.get::<_, u64>(0),
            )
            .unwrap();
        assert_eq!(retained_private_details, 0);
    }

    #[test]
    fn index_skips_files_older_than_the_sixty_day_history_window() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = config.join("projects/project-a/session.jsonl");
        let timestamp = now() - Duration::days(61);
        write_transcript(
            &transcript,
            &[transcript_line(
                "fixture-expired",
                timestamp,
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 0),
            )],
        );
        set_modified_at(&transcript, timestamp);

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("expired transcripts must not make the scan fail");

        assert_eq!(local.scan_status, UsageScanStatus::Complete);
        assert!(local.daily_usage.is_empty());
        assert_eq!(stored_file_count(&fixture.database()), 0);
    }

    #[test]
    fn index_prices_null_server_tool_usage_but_not_incomplete_counters() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let no_tool = transcript_line(
            "fixture-no-server-tool",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#""server_tool_use":{"web_search_requests":0,"web_fetch_requests":0}"#,
            r#""server_tool_use":null"#,
            1,
        );
        let incomplete_counters = transcript_line(
            "fixture-incomplete-server-tool",
            now() - Duration::minutes(4),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#""server_tool_use":{"web_search_requests":0,"web_fetch_requests":0}"#,
            r#""server_tool_use":{"web_search_requests":0}"#,
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[no_tool, incomplete_counters],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("nullable no-tool usage and incomplete counters must retain token evidence");
        let detail = &local.daily_cost[&now().date()];

        assert_eq!(detail.observed_tokens, 4_000_000);
        assert_eq!(detail.priced_tokens, 2_000_000);
        assert_eq!(detail.api_equivalent_cost_usd, Some(18.0));
        assert!(!detail.complete);
    }

    #[test]
    fn index_omits_code_execution_cost_without_persisting_or_reporting_content() {
        const PRIVATE_CODE: &str = "PRIVATE-SERVER-CODE-CONTENT";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let code_execution = transcript_line(
            "fixture-code-execution",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#"{"type":"text","text":"PRIVATE-CONTENT"}"#,
            &format!(
                r#"{{"type":"server_tool_use","name":"code_execution","input":{{"code":"{PRIVATE_CODE}"}}}}"#
            ),
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[code_execution],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("code-execution metadata must retain token evidence");
        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 2_000_000);
        assert!(!local.daily_cost.contains_key(&now().date()));
        let connection = Connection::open(fixture.database()).unwrap();
        let pricing_signal = connection
            .query_row(
                "SELECT code_execution_requests, has_unknown_paid_server_tool
                 FROM claude_usage_messages",
                [],
                |row| Ok((row.get::<_, Option<u64>>(0)?, row.get::<_, bool>(1)?)),
            )
            .unwrap();
        assert_eq!(pricing_signal, (Some(1), false));
        drop(connection);

        let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
            .expect("code-execution usage must produce a sanitized report");
        assert!(report.contains("pricing_status=unavailable"));
        assert!(!report.contains(PRIVATE_CODE));
        assert_sqlite_artifacts_exclude(&fixture.database(), PRIVATE_CODE);
    }

    #[test]
    fn index_prices_known_messages_and_keeps_unknown_models_unpriced() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                transcript_line(
                    "fixture-priced",
                    now() - Duration::minutes(5),
                    "claude-sonnet-4-5-20250929",
                    usage(1_000_000, 0, 0, 1_000_000),
                ),
                transcript_line(
                    "fixture-unpriced",
                    now() - Duration::minutes(4),
                    "claude-unknown-model",
                    usage(500_000, 0, 0, 500_000),
                ),
            ],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("known and unknown synthetic messages must index");
        let detail = &local.daily_cost[&now().date()];
        assert_eq!(detail.observed_tokens, 3_000_000);
        assert_eq!(detail.priced_tokens, 2_000_000);
        assert!(!detail.complete);
        assert_eq!(detail.api_equivalent_cost_usd, Some(18.0));
        assert_eq!(
            local.pricing_basis.as_deref(),
            Some("anthropic-standard-2026-12-22-v1")
        );

        let UsageTotal::Current {
            observed_tokens,
            api_equivalent_cost_usd,
            api_equivalent_cost_quality,
            api_equivalent_cost_coverage_percent,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must be available");
        };
        assert_eq!(observed_tokens, 3_000_000);
        assert_eq!(api_equivalent_cost_usd, Some(27.0));
        assert_eq!(
            api_equivalent_cost_quality,
            Some(ApiEquivalentCostQuality::Modeled)
        );
        let cost_coverage = api_equivalent_cost_coverage_percent.expect("partial price coverage");
        assert!((cost_coverage - (200.0 / 3.0)).abs() < 0.001);
    }

    #[test]
    fn catalog_update_reprices_retained_haiku_without_reparsing_or_recounting() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let observed_at = OffsetDateTime::parse("2026-10-09T12:00:00Z", &Rfc3339).unwrap();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "retained-haiku-usage",
                observed_at - Duration::minutes(5),
                "claude-haiku-5-5",
                usage(1_000, 0, 0, 200),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        let mut previous_manifest: serde_json::Value =
            serde_json::from_str(super::super::pricing::bundled_manifest_for_test()).unwrap();
        previous_manifest["basis"] = serde_json::json!("anthropic-standard-2026-09-30-v1");
        previous_manifest["models"]
            .as_array_mut()
            .unwrap()
            .retain(|model| model["name"] != "claude-haiku-5-5");
        let previous_catalog =
            super::super::pricing::catalog_from_manifest_for_test(&previous_manifest.to_string())
                .unwrap();
        refresh_daily_aggregates_with_catalog(
            &connection,
            observed_at.date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1),
            observed_at.date(),
            true,
            Some(&previous_catalog),
        )
        .unwrap();
        let before_revision = stored_daily_revision(&fixture.database(), observed_at.date());
        let checkpoint: u64 = connection
            .query_row("SELECT parsed_offset FROM claude_usage_files", [], |row| {
                row.get(0)
            })
            .unwrap();
        let old_priced_tokens: u64 = connection
            .query_row("SELECT priced_tokens FROM claude_usage_daily", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(old_priced_tokens, 0);
        drop(connection);

        let unchanged_scan = || {
            index_local_usage_with_budget(
                &fixture.database(),
                &config,
                &fixture.probe(),
                observed_at,
                ScanBudget {
                    max_bytes: 0,
                    max_file_bytes: MAX_TRANSCRIPT_FILE_SCAN_BYTES,
                    max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
                },
            )
            .unwrap()
        };
        let repriced = unchanged_scan();
        assert_eq!(repriced.scan_status, UsageScanStatus::Complete);
        assert_eq!(
            repriced.daily_usage[&observed_at.date()].observed_tokens,
            1_200
        );
        assert_eq!(
            repriced.daily_cost[&observed_at.date()].priced_tokens,
            1_200
        );
        assert!(
            repriced.daily_cost[&observed_at.date()]
                .api_equivalent_cost_usd
                .unwrap()
                > 0.0
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            before_revision + 1
        );
        let repeated = unchanged_scan();
        assert_eq!(
            repeated.daily_usage[&observed_at.date()].observed_tokens,
            1_200
        );
        assert_eq!(
            repeated.daily_cost[&observed_at.date()].api_equivalent_cost_usd,
            repriced.daily_cost[&observed_at.date()].api_equivalent_cost_usd
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            before_revision + 1
        );
        let after_checkpoint: u64 = Connection::open(fixture.database())
            .unwrap()
            .query_row("SELECT parsed_offset FROM claude_usage_files", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(after_checkpoint, checkpoint);
    }

    #[test]
    fn catalog_update_reprices_retained_sonnet_cache_reads_once_without_reparsing() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let observed_at = OffsetDateTime::parse("2026-10-09T12:00:00Z", &Rfc3339).unwrap();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "retained-sonnet-cache-usage",
                observed_at - Duration::minutes(5),
                "claude-sonnet-5-5",
                usage(0, 0, 1_000, 0),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), observed_at).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        let mut previous_manifest: serde_json::Value =
            serde_json::from_str(super::super::pricing::bundled_manifest_for_test()).unwrap();
        previous_manifest["basis"] = serde_json::json!("anthropic-standard-2026-09-30-v1");
        let sonnet = previous_manifest["models"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|model| model["name"] == "claude-sonnet-5-5")
            .unwrap();
        sonnet["standardPeriods"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        sonnet["standardPeriods"][0]["effectiveUntil"] = serde_json::Value::Null;
        let previous_catalog =
            super::super::pricing::catalog_from_manifest_for_test(&previous_manifest.to_string())
                .unwrap();
        refresh_daily_aggregates_with_catalog(
            &connection,
            observed_at.date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1),
            observed_at.date(),
            true,
            Some(&previous_catalog),
        )
        .unwrap();
        let before_revision = stored_daily_revision(&fixture.database(), observed_at.date());
        let checkpoint: u64 = connection
            .query_row("SELECT parsed_offset FROM claude_usage_files", [], |row| {
                row.get(0)
            })
            .unwrap();
        let old_cost: f64 = connection
            .query_row("SELECT cost_usd FROM claude_usage_daily", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert!((old_cost - 0.000_2).abs() < 1e-12);
        drop(connection);

        let unchanged_scan = || {
            index_local_usage_with_budget(
                &fixture.database(),
                &config,
                &fixture.probe(),
                observed_at,
                ScanBudget {
                    max_bytes: 0,
                    max_file_bytes: MAX_TRANSCRIPT_FILE_SCAN_BYTES,
                    max_millis: MAX_TRANSCRIPT_SCAN_MILLIS,
                },
            )
            .unwrap()
        };
        let repriced = unchanged_scan();
        assert_eq!(repriced.scan_status, UsageScanStatus::Complete);
        assert_eq!(
            repriced.daily_usage[&observed_at.date()].observed_tokens,
            1_000
        );
        assert_eq!(
            repriced.daily_cost[&observed_at.date()].priced_tokens,
            1_000
        );
        assert!(
            (repriced.daily_cost[&observed_at.date()]
                .api_equivalent_cost_usd
                .unwrap()
                - 0.000_1)
                .abs()
                < 1e-12
        );
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            before_revision + 1
        );
        let repeated = unchanged_scan();
        assert_eq!(repeated.daily_usage, repriced.daily_usage);
        assert_eq!(repeated.daily_cost, repriced.daily_cost);
        assert_eq!(
            stored_daily_revision(&fixture.database(), observed_at.date()),
            before_revision + 1
        );
        let after_checkpoint: u64 = Connection::open(fixture.database())
            .unwrap()
            .query_row("SELECT parsed_offset FROM claude_usage_files", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(after_checkpoint, checkpoint);
    }

    #[test]
    fn unavailable_geo_uses_persisted_modeled_global_cost() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let transcript = transcript_line(
            "fixture-unavailable-geo",
            now() - Duration::minutes(5),
            "claude-opus-4-8",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#""server_tool_use""#,
            r#""service_tier":"standard","inference_geo":"not_available","speed":"standard","server_tool_use""#,
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript],
        );

        let indexed = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("unavailable geo must retain a modeled standard cost");
        let detail = &indexed.daily_cost[&now().date()];
        assert_eq!(detail.observed_tokens, 2_000_000);
        assert_eq!(detail.priced_tokens, 2_000_000);
        assert_eq!(detail.api_equivalent_cost_usd, Some(30.0));
        assert!(detail.modeled);

        let restored = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the modeled marker must survive a cached scan");
        assert!(restored.daily_cost[&now().date()].modeled);
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            api_equivalent_cost_quality,
            api_equivalent_cost_coverage_percent,
            ..
        } = project_usage_periods(Some(&restored), now()).today
        else {
            panic!("today must be available");
        };
        assert_eq!(api_equivalent_cost_usd, Some(30.0));
        assert_eq!(
            api_equivalent_cost_quality,
            Some(ApiEquivalentCostQuality::Modeled)
        );
        assert_eq!(api_equivalent_cost_coverage_percent, Some(100.0));
        assert!(
            Connection::open(fixture.database())
                .unwrap()
                .query_row(
                    "SELECT cost_modeled FROM claude_usage_daily WHERE day = ?1",
                    [now().date().to_string()],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap()
        );
    }

    #[test]
    fn malformed_present_pricing_modifier_omits_cost_without_persisting_value() {
        const PRIVATE_MODIFIER: &str = "PRIVATE-MODIFIER";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let malformed = transcript_line(
            "fixture-malformed-modifier",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        )
        .replacen(
            r#""server_tool_use""#,
            &format!(r#""service_tier":"{PRIVATE_MODIFIER}","server_tool_use""#),
            1,
        );
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[malformed],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("malformed pricing metadata must retain token evidence");

        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 2_000_000);
        assert!(!local.daily_cost.contains_key(&now().date()));
        assert_sqlite_artifacts_exclude(&fixture.database(), PRIVATE_MODIFIER);
    }

    #[test]
    fn fable_5_2_catalog_recovers_retained_cost_without_a_rescan() {
        assert_catalog_recovery(
            "2026-11-09T12:00:00Z",
            "anthropic-standard-2026-10-09-v1",
            [
                ("claude-fable-5-2", "standard"),
                ("claude-fable-5-2", "fast"),
            ],
            3.6,
        );
    }

    #[test]
    fn claude_5_6_catalog_recovers_retained_cost_without_a_rescan() {
        assert_catalog_recovery(
            "2026-12-21T12:00:00Z",
            "anthropic-standard-2026-11-13-v1",
            [
                ("claude-opus-5-6", "standard"),
                ("claude-sonnet-5-6", "standard"),
            ],
            0.9,
        );
    }

    fn assert_catalog_recovery(
        timestamp: &str,
        old_basis: &str,
        requests: [(&str, &str); 2],
        expected_cost: f64,
    ) {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let now = OffsetDateTime::parse(timestamp, &Rfc3339).unwrap();
        let transcript = config.join("projects/project-a/session.jsonl");
        let messages = requests.map(|(model, speed)| {
            let mut message: serde_json::Value = serde_json::from_str(&transcript_line(
                &format!("{model}-{speed}"),
                now - Duration::minutes(5),
                model,
                usage(100_000, 0, 0, 10_000),
            ))
            .unwrap();
            message["message"]["usage"]["speed"] = serde_json::json!(speed);
            message.to_string()
        });
        write_transcript(&transcript, &messages);
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        let read = || {
            connection
                .query_row(
                    "SELECT observed_tokens, priced_tokens, cost_usd, revision, pricing_basis
                 FROM claude_usage_daily WHERE day = ?1",
                    [now.date().to_string()],
                    |row| {
                        Ok((
                            row.get::<_, u64>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, Option<f64>>(2)?,
                            row.get::<_, u64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                        ))
                    },
                )
                .unwrap()
        };
        let cutoff = now.date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
        let mut old: serde_json::Value =
            serde_json::from_str(super::super::pricing::bundled_manifest_for_test()).unwrap();
        old["basis"] = serde_json::json!(old_basis);
        old["models"]
            .as_array_mut()
            .unwrap()
            .retain(|model| !requests.iter().any(|(name, _)| model["name"] == *name));
        let old = super::super::pricing::catalog_from_manifest_for_test(&old.to_string()).unwrap();
        refresh_daily_aggregates_with_catalog(&connection, cutoff, now.date(), true, Some(&old))
            .unwrap();
        let unpriced = read();
        assert_eq!(unpriced.0, 220_000);
        assert_eq!(unpriced.1, 0);
        assert_eq!(unpriced.2, None);
        let read_checkpoint = || {
            connection
                .query_row("SELECT parsed_offset FROM claude_usage_files", [], |row| {
                    row.get::<_, u64>(0)
                })
                .unwrap()
        };
        let checkpoint = read_checkpoint();

        fs::remove_file(&transcript).unwrap();
        let current = super::super::pricing::catalog().unwrap();
        refresh_daily_aggregates_with_catalog(&connection, cutoff, now.date(), true, Some(current))
            .unwrap();
        let recovered = read();
        assert_eq!(recovered.0, unpriced.0, "token totals must not change");
        assert_eq!(recovered.1, recovered.0);
        assert!((recovered.2.unwrap() - expected_cost).abs() < 1e-12);
        assert_eq!(recovered.3, unpriced.3 + 1);
        assert_eq!(recovered.4.as_deref(), Some(current.basis()));
        assert_eq!(read_checkpoint(), checkpoint);
        refresh_daily_aggregates_with_catalog(&connection, cutoff, now.date(), true, Some(current))
            .unwrap();
        assert_eq!(
            read(),
            recovered,
            "repeat repricing must not add a revision"
        );
    }

    #[test]
    fn catalog_refresh_revises_only_days_with_changed_applicable_rules() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-priced",
                now() - Duration::minutes(5),
                "claude-sonnet-4-5-20250929",
                usage(1_000_000, 0, 0, 1_000_000),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the priced message must index");

        let connection = Connection::open(fixture.database()).unwrap();
        let read_daily = || {
            connection
                .query_row(
                    "SELECT observed_tokens, priced_tokens, cost_usd, revision,
                            pricing_fingerprint
                     FROM claude_usage_daily WHERE day = ?1",
                    [now().date().to_string()],
                    |row| {
                        Ok((
                            row.get::<_, u64>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, Option<f64>>(2)?,
                            row.get::<_, u64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                        ))
                    },
                )
                .unwrap()
        };
        let read_catalog_fingerprint = || {
            connection
                .query_row(
                    "SELECT value FROM claude_usage_index_meta
                     WHERE key = 'pricing_manifest_fingerprint'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .unwrap()
        };
        let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
        let initial = read_daily();
        assert_eq!(initial.0, 2_000_000);
        assert_eq!(initial.1, 2_000_000);
        assert_eq!(initial.2, Some(18.0));

        let base_catalog = super::super::pricing::catalog().unwrap();
        let unrelated_catalog =
            pricing_catalog_with_standard_output_rate("claude-haiku-4-5-20251001", 6.0);
        assert_eq!(unrelated_catalog.basis(), base_catalog.basis());
        assert_ne!(
            unrelated_catalog.semantic_fingerprint(),
            base_catalog.semantic_fingerprint()
        );
        refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            true,
            Some(&unrelated_catalog),
        )
        .unwrap();
        assert_eq!(read_daily(), initial);
        assert_eq!(
            read_catalog_fingerprint(),
            unrelated_catalog.semantic_fingerprint()
        );

        let applicable_catalog =
            pricing_catalog_with_standard_output_rate("claude-sonnet-4-5-20250929", 16.0);
        refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            true,
            Some(&applicable_catalog),
        )
        .unwrap();
        let repriced = read_daily();
        assert_eq!(repriced.0, initial.0);
        assert_eq!(repriced.1, initial.1);
        assert_eq!(repriced.2, Some(19.0));
        assert_eq!(repriced.3, initial.3 + 1);
        assert_ne!(repriced.4, initial.4);
        assert_eq!(
            read_catalog_fingerprint(),
            applicable_catalog.semantic_fingerprint()
        );

        refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            true,
            Some(&applicable_catalog),
        )
        .unwrap();
        assert_eq!(read_daily(), repriced);
    }

    #[test]
    fn catalog_basis_only_change_keeps_unchanged_daily_basis_and_revision() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-basis-only",
                now() - Duration::minutes(5),
                "claude-sonnet-4-5-20250929",
                usage(1_000_000, 0, 0, 1_000_000),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the priced message must index");

        let connection = Connection::open(fixture.database()).unwrap();
        let read_daily = || {
            connection
                .query_row(
                    "SELECT observed_tokens, priced_tokens, cost_usd, revision,
                            pricing_basis, pricing_fingerprint
                     FROM claude_usage_daily WHERE day = ?1",
                    [now().date().to_string()],
                    |row| {
                        Ok((
                            row.get::<_, u64>(0)?,
                            row.get::<_, u64>(1)?,
                            row.get::<_, Option<f64>>(2)?,
                            row.get::<_, u64>(3)?,
                            row.get::<_, Option<String>>(4)?,
                            row.get::<_, Option<String>>(5)?,
                        ))
                    },
                )
                .unwrap()
        };
        let initial = read_daily();
        let changed_basis = pricing_catalog_with_basis("anthropic-standard-2026-09-23-v2");
        let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);

        refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            true,
            Some(&changed_basis),
        )
        .unwrap();

        assert_eq!(read_daily(), initial);
    }

    #[test]
    fn mixed_retained_price_books_keep_bounded_provenance_during_incomplete_scan() {
        const NEW_BASIS: &str = "anthropic-standard-2026-12-22-v2";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let old_day = now().date() - Duration::days(1);
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-old-basis",
                now() - Duration::days(1),
                "claude-sonnet-4-5-20250929",
                usage(1_000_000, 0, 0, 1_000_000),
            )],
        );
        let indexed = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the old price-book day must index");
        let old_basis = indexed.pricing_basis.expect("old price-book basis");

        let connection = Connection::open(fixture.database()).unwrap();
        let salt = load_or_create_dedupe_salt(&connection).unwrap();
        let new_line = transcript_line(
            "fixture-new-basis",
            now() - Duration::minutes(5),
            "claude-sonnet-4-5-20250929",
            usage(1_000_000, 0, 0, 1_000_000),
        );
        let TranscriptLineOutcome::Usage(message) =
            parse_transcript_line(new_line.as_bytes(), &salt)
        else {
            panic!("the new price-book message must parse");
        };
        let transaction = connection.unchecked_transaction().unwrap();
        store_message(&transaction, *message, "test-source").unwrap();
        transaction.commit().unwrap();
        let new_catalog = pricing_catalog_with_basis(NEW_BASIS);
        let cutoff = now().date() - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
        refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            true,
            Some(&new_catalog),
        )
        .unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT pricing_basis FROM claude_usage_daily WHERE day = ?1",
                    [old_day.to_string()],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
            old_basis
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT pricing_basis FROM claude_usage_daily WHERE day = ?1",
                    [now().date().to_string()],
                    |row| row.get::<_, String>(0),
                )
                .unwrap(),
            NEW_BASIS
        );

        let aggregates = refresh_daily_aggregates_with_catalog(
            &connection,
            cutoff,
            now().date(),
            false,
            Some(&new_catalog),
        )
        .unwrap();
        let local = read_indexed_daily(
            &connection,
            cutoff,
            now().date(),
            ScanSummary {
                status: UsageScanStatus::Unavailable,
                scope_known: false,
                transcript_source_present: true,
                aggregates,
            },
        )
        .unwrap();
        let expected_basis = format!("{old_basis} + {NEW_BASIS}");
        assert_eq!(
            local.pricing_basis.as_deref(),
            Some(expected_basis.as_str())
        );
        assert!(expected_basis.len() <= 256);
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            ..
        } = project_usage_periods(Some(&local), now()).today
        else {
            panic!("today must retain its own price book");
        };
        assert_eq!(api_equivalent_cost_usd, Some(18.0));
        assert_eq!(api_equivalent_cost_basis.as_deref(), Some(NEW_BASIS));
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            ..
        } = project_usage_periods(Some(&local), now()).seven_days
        else {
            panic!("mixed retained price books must keep seven-day cost");
        };
        assert!(api_equivalent_cost_usd.is_some());
        assert_eq!(
            api_equivalent_cost_basis.as_deref(),
            Some(expected_basis.as_str())
        );
    }

    #[test]
    fn quota_probe_transcript_is_excluded_even_when_cleanup_is_pending() {
        const PROBE_SESSION: &str = "11111111-1111-4111-8111-111111111111";

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let probe = fixture.probe();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "fixture-user-message",
                now() - Duration::minutes(5),
                "claude-sonnet-4-20250514",
                usage(10, 20, 30, 40),
            )],
        );
        let first = index_local_usage_at(&fixture.database(), &config, &probe, now())
            .expect("the user transcript must index before the quota probe");
        assert_eq!(first.daily_usage[&now().date()].observed_tokens, 100);
        let first_revision = stored_daily_revision(&fixture.database(), now().date());

        fs::create_dir_all(&probe).unwrap();
        fs::write(
            probe.join(super::super::cli_probe::PROBE_SESSION_MARKER),
            format!("{PROBE_SESSION}\n"),
        )
        .unwrap();
        let transcript = super::super::cli_probe::pending_probe_transcript(&probe, &config)
            .expect("the marker must resolve the exact probe transcript");
        write_transcript(
            &transcript,
            &[transcript_line(
                "fixture-probe-message",
                now() - Duration::minutes(1),
                "claude-sonnet-4-20250514",
                usage(500, 0, 0, 500),
            )],
        );

        let local = index_local_usage_at(
            &fixture.database(),
            &config,
            &probe,
            now() + Duration::minutes(1),
        )
        .expect("an existing transcript root must return an observation");
        assert_eq!(local.daily_usage[&now().date()].observed_tokens, 100);
        assert_eq!(
            stored_daily_revision(&fixture.database(), now().date()),
            first_revision
        );
        assert_eq!(stored_message_count(&fixture.database()), 1);
    }

    #[test]
    fn invalid_probe_marker_excludes_its_project_and_marks_the_scan_unavailable() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let probe = fixture.probe();
        fs::create_dir_all(&probe).unwrap();
        fs::write(
            probe.join(super::super::cli_probe::PROBE_SESSION_MARKER),
            "invalid-private-marker\n",
        )
        .unwrap();
        let project = match super::super::cli_probe::probe_transcript_exclusion(&probe, &config) {
            super::super::cli_probe::ProbeTranscriptExclusion::UnsafeProject(project) => project,
            _ => panic!("an invalid marker must fail closed for its project"),
        };
        write_transcript(
            &project.join("session.jsonl"),
            &[transcript_line(
                "fixture-probe-message",
                now() - Duration::minutes(1),
                "claude-sonnet-4-20250514",
                usage(500, 0, 0, 500),
            )],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &probe, now())
            .expect("an unsafe marker must return an unavailable observation");

        assert_eq!(local.scan_status, UsageScanStatus::Unavailable);
        assert!(local.daily_usage.is_empty());
        assert_eq!(stored_message_count(&fixture.database()), 0);
    }

    fn count_message_reads(connection: &Connection) -> std::sync::Arc<AtomicU64> {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        use std::sync::Arc;

        let reads = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&reads);
        connection.authorizer(Some(move |ctx: AuthContext<'_>| {
            if let AuthAction::Read {
                table_name: "claude_usage_messages",
                column_name: "observed_tokens",
            } = ctx.action
            {
                counter.fetch_add(1, Ordering::Relaxed);
            }
            Authorization::Allow
        }));
        reads
    }

    #[test]
    fn concurrent_sync_cannot_leave_the_claude_header_behind_the_message_index() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        use std::sync::Arc;

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "work",
                now(),
                "claude-sonnet-4-5-20250929",
                usage(120, 0, 0, 0),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        connection
            .execute_batch(
                "PRAGMA journal_mode=WAL;
            CREATE TABLE sync_progress(value INTEGER);
            UPDATE claude_usage_daily SET coverage='partial';",
            )
            .unwrap();
        let path = fixture.database();
        let attempted = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let triggered = Arc::clone(&attempted);
        // Try a sync commit after the scan has read its first table, before
        // the transaction writes the aggregate. No timer or scheduling race.
        connection.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(
                ctx.action,
                AuthAction::Read {
                    table_name: "claude_usage_daily",
                    ..
                }
            ) && !triggered.swap(true, Ordering::Relaxed)
            {
                let other = Connection::open(&path).unwrap();
                other.busy_timeout(std::time::Duration::ZERO).unwrap();
                let _ = other.execute("INSERT INTO sync_progress VALUES(1)", []);
            }
            Authorization::Allow
        }));
        let today = now().date();
        let result = refresh_daily_aggregates(&connection, today - Duration::days(59), today, true);
        assert!(attempted.load(Ordering::Relaxed));
        assert!(result.is_ok());
        let today_row: (u64, String, u64) = connection.query_row(
            "SELECT observed_tokens, coverage, priced_tokens FROM claude_usage_daily WHERE day=?1",
            [today.to_string()], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))
        ).unwrap();
        assert_eq!(today_row, (120, "complete".into(), 120));
        // A waiting upload can continue after the aggregate commits.
        Connection::open(fixture.database())
            .unwrap()
            .execute("INSERT INTO sync_progress VALUES(2)", [])
            .unwrap();
    }

    #[test]
    fn refresh_reads_retained_messages_once_for_totals_and_top_model() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let model = "claude-sonnet-4-5-20250929";
        let earlier = transcript_line(
            "first",
            now() - Duration::minutes(1),
            model,
            usage(5, 0, 0, 10),
        );
        let later = transcript_line("first", now(), model, usage(5, 0, 0, 35))
            .replace("frame-first", "frame-later");
        let other = transcript_line("second", now(), model, usage(60, 0, 0, 0));
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[later, other, earlier],
        );
        let first =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        let reads = count_message_reads(&connection);
        let today = now().date();
        let cutoff = today - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
        let aggregates = refresh_daily_aggregates(&connection, cutoff, today, true).unwrap();
        let repeated = read_indexed_daily(
            &connection,
            cutoff,
            today,
            ScanSummary {
                aggregates,
                ..ScanSummary::COMPLETE_UNCHANGED
            },
        )
        .unwrap();
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        assert!(!repeated.aggregate_changed);
        assert_eq!(first.daily_usage, repeated.daily_usage);
        assert_eq!(first.top_model_usage, repeated.top_model_usage);
        assert_eq!(repeated.daily_usage[&today].observed_tokens, 100);
        assert_eq!(repeated.top_model_usage.unwrap().observed_tokens, 100);
    }

    #[test]
    fn chart_skips_disabled_claude_then_reads_retained_messages_once_on_reenable() {
        use crate::providers::CodingProvider;
        use crate::sanitized::ProviderPresentation;

        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "today",
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )],
        );
        let local =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let mut provider = ProviderPresentation::unavailable(CodingProvider::Claude);
        provider.usage = project_usage_periods(Some(&local), now());
        let connection = Connection::open(fixture.database()).unwrap();
        let reads = count_message_reads(&connection);
        let disabled = crate::usage_history::load(
            &connection,
            now(),
            std::slice::from_ref(&provider),
            &BTreeSet::from([CodingProvider::Codex]),
        )
        .unwrap();
        assert_eq!(disabled.scopes.len(), 1);
        assert!(disabled.scopes[0].top_models.today.is_none());
        assert_eq!(reads.load(Ordering::Relaxed), 0);

        let enabled = BTreeSet::from([CodingProvider::Claude]);
        let history =
            crate::usage_history::load(&connection, now(), &[provider], &enabled).unwrap();
        assert_eq!(history.scopes[0].top_models.today, local.top_model_usage);
        assert_eq!(
            history.scopes[1]
                .top_models
                .today
                .as_ref()
                .unwrap()
                .observed_tokens,
            100
        );
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn chart_and_sync_reject_invalid_retained_messages_outside_the_chart_period() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "retained",
                now() - Duration::days(40),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )],
        );
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        assert_eq!(
            connection
                .execute("UPDATE claude_usage_messages SET observed_tokens = -1", [])
                .unwrap(),
            1
        );
        assert!(
            crate::usage_history::load(
                &connection,
                now(),
                &[],
                &BTreeSet::from([CodingProvider::Claude]),
            )
            .is_err()
        );
        for length in [30, 60] {
            assert!(
                crate::providers::load_daily_usage_history(
                    &connection,
                    now(),
                    now().date(),
                    length
                )
                .is_err()
            );
        }
    }

    #[test]
    fn hourly_usage_deduplicates_copied_messages_and_preserves_model_and_cost() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        let at = now() - Duration::minutes(1);
        let records = [
            transcript_line(
                "first-hour",
                at - Duration::hours(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            ),
            transcript_line(
                "second-hour",
                at,
                "claude-sonnet-4-20250514",
                usage(100, 0, 0, 100),
            ),
        ];
        write_transcript(&config.join("projects/project-a/session.jsonl"), &records);
        write_transcript(&config.join("projects/project-b/copy.jsonl"), &records);
        index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();
        let connection = Connection::open(fixture.database()).unwrap();
        let (_, history) =
            crate::providers::load_chart_history(&connection, now(), now().date()).unwrap();
        let rows = history.hours;
        assert_eq!(rows.iter().map(|r| r.tokens).sum::<u64>(), 300);
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .any(|r| r.hour == (at - Duration::hours(1)).hour()
                    && r.tokens == 100
                    && r.display.as_deref() == Some("Claude Sonnet 4.5")
                    && r.cost.is_some_and(|v| v > 0.0))
        );
        assert!(rows.iter().any(|r| r.hour == at.hour() && r.tokens == 200));
    }

    #[test]
    fn top_model_usage_uses_only_the_current_utc_ranking_day() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[
                transcript_line(
                    "today",
                    now() - Duration::minutes(1),
                    "claude-sonnet-4-5-20250929",
                    usage(10, 20, 30, 40),
                ),
                transcript_line(
                    "yesterday",
                    now() - Duration::days(1),
                    "claude-sonnet-4-20250514",
                    usage(5_000, 0, 0, 5_000),
                ),
            ],
        );
        let now = OffsetDateTime::parse("2026-08-08T01:00:00+02:00", &Rfc3339).unwrap();

        let local =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now).unwrap();

        assert_eq!(
            local.top_model_usage,
            Some(TopModelUsage {
                model: Some("Claude Sonnet 4.5".to_owned()),
                observed_tokens: 100,
            })
        );
        assert_eq!(
            local
                .daily_usage
                .values()
                .map(|day| day.observed_tokens)
                .sum::<u64>(),
            10_100
        );
    }

    #[test]
    fn top_model_usage_excludes_current_day_copies_rejected_by_retained_history() {
        for previous_day_age in [1, COST_DETAIL_RETENTION_DAYS + 1] {
            let fixture = FixtureRoot::new();
            let config = fixture.config();
            let previous_day = now() - Duration::days(previous_day_age);
            write_transcript(
                &config.join("projects/project-a/session.jsonl"),
                &[
                    transcript_line(
                        "copied-message",
                        previous_day,
                        "claude-sonnet-4-5-20250929",
                        usage(500, 0, 0, 500),
                    ),
                    transcript_line(
                        "copied-message",
                        now() - Duration::minutes(1),
                        "claude-sonnet-4-5-20250929",
                        usage(50, 0, 0, 50),
                    )
                    .replace("frame-copied-message", "frame-current-copy"),
                ],
            );

            let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
                .unwrap();

            assert_eq!(
                local.daily_usage[&previous_day.date()].observed_tokens,
                1_000
            );
            assert!(!local.daily_usage.contains_key(&now().date()));
            assert_eq!(local.top_model_usage, None);

            let connection = Connection::open(fixture.database()).unwrap();
            let (_, history) =
                crate::providers::load_chart_history(&connection, now(), now().date()).unwrap();
            assert!(history.hours.is_empty());
            assert!(
                history
                    .models
                    .iter()
                    .all(|model| model.day == previous_day.date())
            );
            assert_eq!(history.models.len(), usize::from(previous_day_age == 1));
        }
    }

    #[test]
    fn top_model_usage_is_absent_when_only_yesterday_has_usage() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/session.jsonl"),
            &[transcript_line(
                "yesterday",
                now() - Duration::days(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )],
        );

        let local =
            index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now()).unwrap();

        assert_eq!(local.top_model_usage, None);
        assert_eq!(
            local.daily_usage[&(now().date() - Duration::days(1))].observed_tokens,
            100
        );
    }

    #[test]
    fn debug_report_shows_sanitized_period_and_model_day_totals() {
        let fixture = FixtureRoot::new();
        let config = fixture.config();
        write_transcript(
            &config.join("projects/project-a/PRIVATE-SESSION.jsonl"),
            &[transcript_line(
                "PRIVATE-MESSAGE-ID",
                now() - Duration::minutes(1),
                "claude-sonnet-4-5-20250929",
                usage(10, 20, 30, 40),
            )],
        );

        let local = index_local_usage_at(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the synthetic usage index must load");
        assert_eq!(
            local
                .top_model_usage
                .as_ref()
                .and_then(|top| top.model.as_deref()),
            Some("Claude Sonnet 4.5")
        );
        assert_eq!(
            local
                .top_model_usage
                .as_ref()
                .map(|top| top.observed_tokens),
            Some(100)
        );

        let report = debug_usage_report(&fixture.database(), &config, &fixture.probe(), now())
            .expect("the synthetic usage report must render");

        assert!(report.contains("[TouchGrassBar][claude-usage-report]"));
        assert!(report.contains("period=today"));
        assert!(report.contains("authoritative_tokens=100"));
        assert!(report.contains("model=claude-sonnet-4-5-20250929"));
        assert!(report.contains("observed_tokens=100"));
        for forbidden in [
            "PRIVATE-MESSAGE-ID",
            "PRIVATE-SESSION",
            "PRIVATE-CONTENT",
            "/PRIVATE/PATH",
        ] {
            assert!(!report.contains(forbidden));
        }
    }
}
