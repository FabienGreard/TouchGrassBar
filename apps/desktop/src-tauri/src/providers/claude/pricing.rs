use crate::diagnostics::{PricingReason, Provider};
use crate::providers::failure_capture;
use std::{collections::BTreeSet, sync::OnceLock};

use serde::Deserialize;
use time::{Date, Month};

const ANTHROPIC_STANDARD_PRICING_JSON: &str =
    include_str!("../../../pricing/anthropic-standard.json");
/// Anthropic documents a cache read at 0.1x the base input price, with
/// two exceptions. Fable and Mythos 5.1 and 5.2 use 0.025x. Opus and Sonnet
/// 5.5 and 5.6 use 0.05x. The parser rejects other multipliers.
const STANDARD_CACHE_READ_MULTIPLIER: f64 = 0.1;
const DOCUMENTED_CACHE_READ_MULTIPLIERS: [f64; 3] = [STANDARD_CACHE_READ_MULTIPLIER, 0.025, 0.05];

const PRICING_RULES_FINGERPRINT: &str = "service-tier-default-standard;priority-standard-rate;missing-speed-modeled-standard;fast-batch-unavailable;missing-paid-metadata-unavailable;web-fetch-no-extra-charge;missing-code-execution-counter-zero;positive-code-execution-unavailable;unknown-paid-tool-unavailable;prompt-tier-includes-input-and-cache-excludes-output";

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawPricingManifest {
    schema_version: u32,
    basis: String,
    batch_factor: f64,
    us_inference_factor: f64,
    web_search_usd_per_thousand: f64,
    models: Vec<RawPricedModel>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawPricedModel {
    name: String,
    aliases: Vec<String>,
    supports_us_inference: bool,
    standard_periods: Vec<RawPricePeriod>,
    fast_periods: Vec<RawPricePeriod>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawPricePeriod {
    effective_from: String,
    effective_until: Option<String>,
    input_usd_per_million: f64,
    cache_write_5m_usd_per_million: f64,
    cache_write_1h_usd_per_million: f64,
    cache_read_usd_per_million: f64,
    cache_read_multiplier: Option<f64>,
    output_usd_per_million: f64,
    long_prompt: Option<RawLongPromptPrice>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RawLongPromptPrice {
    above_prompt_tokens: u64,
    input_usd_per_million: f64,
    cache_write_5m_usd_per_million: f64,
    cache_write_1h_usd_per_million: f64,
    cache_read_usd_per_million: f64,
    cache_read_multiplier: Option<f64>,
    output_usd_per_million: f64,
}

#[derive(Clone, Copy)]
struct LongPromptPrice {
    above_prompt_tokens: u64,
    rates: [f64; 5],
}

#[derive(Clone)]
pub(super) struct PricingCatalog {
    basis: String,
    semantic_fingerprint: String,
    batch_factor: f64,
    us_inference_factor: f64,
    web_search_usd_per_thousand: f64,
    models: Vec<PricedModel>,
}

#[derive(Clone)]
struct PricedModel {
    names: Vec<String>,
    supports_us_inference: bool,
    standard_periods: Vec<PriceCatalogEntry>,
    fast_periods: Vec<PriceCatalogEntry>,
}

#[derive(Clone, Copy)]
struct PriceCatalogEntry {
    effective_from: Date,
    effective_until: Option<Date>,
    input_usd_per_million: f64,
    cache_write_5m_usd_per_million: f64,
    cache_write_1h_usd_per_million: f64,
    cache_read_usd_per_million: f64,
    output_usd_per_million: f64,
    long_prompt: Option<LongPromptPrice>,
}

impl PriceCatalogEntry {
    fn applies_to(self, day: Date) -> bool {
        day >= self.effective_from && self.effective_until.is_none_or(|until| day < until)
    }

    fn contains(self, other: Self) -> bool {
        other.effective_from >= self.effective_from
            && match (self.effective_until, other.effective_until) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(outer), Some(inner)) => inner <= outer,
            }
    }

    fn for_prompt_length(self, prompt_tokens: u64) -> Self {
        let Some(tier) = self
            .long_prompt
            .filter(|tier| prompt_tokens > tier.above_prompt_tokens)
        else {
            return self;
        };
        Self {
            input_usd_per_million: tier.rates[0],
            cache_write_5m_usd_per_million: tier.rates[1],
            cache_write_1h_usd_per_million: tier.rates[2],
            cache_read_usd_per_million: tier.rates[3],
            output_usd_per_million: tier.rates[4],
            ..self
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct BillableUsage<'a> {
    pub(super) input_tokens: u64,
    pub(super) cache_creation_input_tokens: u64,
    pub(super) cache_creation_5m_input_tokens: Option<u64>,
    pub(super) cache_creation_1h_input_tokens: Option<u64>,
    pub(super) cache_read_input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) service_tier: Option<&'a str>,
    pub(super) inference_geo: Option<&'a str>,
    pub(super) speed: Option<&'a str>,
    pub(super) web_search_requests: Option<u64>,
    pub(super) web_fetch_requests: u64,
    pub(super) code_execution_requests: Option<u64>,
    pub(super) has_unknown_paid_server_tool: bool,
}

impl BillableUsage<'_> {
    fn prompt_tokens(self) -> Option<u64> {
        self.input_tokens
            .checked_add(self.cache_creation_input_tokens)?
            .checked_add(self.cache_read_input_tokens)
    }

    fn observed_tokens(self) -> Option<u64> {
        self.prompt_tokens()?.checked_add(self.output_tokens)
    }

    fn cache_creation_split(self) -> Option<(u64, u64)> {
        match (
            self.cache_creation_5m_input_tokens,
            self.cache_creation_1h_input_tokens,
        ) {
            (Some(five_minutes), Some(one_hour))
                if five_minutes.checked_add(one_hour)? == self.cache_creation_input_tokens =>
            {
                Some((five_minutes, one_hour))
            }
            (None, None) if self.cache_creation_input_tokens == 0 => Some((0, 0)),
            _ => None,
        }
    }
}

// Keep the exact rate bits so the daily aggregate can hash each distinct
// rule once, even when the messages have different token counts.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum PriceRule {
    Unavailable(&'static str),
    Priced {
        geo_modeled: bool,
        speed_modeled: bool,
        input: Option<u64>,
        cache_write_5m: Option<u64>,
        cache_write_1h: Option<u64>,
        cache_read: Option<u64>,
        output: Option<u64>,
        web_search: Option<u64>,
    },
}

impl PriceRule {
    pub(super) fn fingerprint(&self) -> String {
        match self {
            Self::Unavailable(reason) => stable_fingerprint(&format!("unavailable:{reason}")),
            Self::Priced {
                geo_modeled,
                speed_modeled,
                input,
                cache_write_5m,
                cache_write_1h,
                cache_read,
                output,
                web_search,
            } => {
                let rate = |value: &Option<u64>| {
                    value.map_or_else(|| "unused".to_owned(), |bits| format!("{bits:016x}"))
                };
                // Preserve the stored fingerprint format, including the optional
                // suffix for assumed standard speed.
                stable_fingerprint(&format!(
                    "priced:geo={}:input={}:cache-write-5m={}:cache-write-1h={}:cache-read={}:output={}:web-search={}{}",
                    if *geo_modeled {
                        "assumed-global"
                    } else {
                        "reported"
                    },
                    rate(input),
                    rate(cache_write_5m),
                    rate(cache_write_1h),
                    rate(cache_read),
                    rate(output),
                    rate(web_search),
                    if *speed_modeled {
                        ";speed=assumed-standard"
                    } else {
                        ""
                    },
                ))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PriceDecision {
    pub(super) cost_usd: Option<f64>,
    pub(super) modeled: bool,
    pub(super) priced_tokens: u64,
    pub(super) rule: PriceRule,
}

impl PriceDecision {
    fn unavailable(reason: &'static str) -> Self {
        Self {
            cost_usd: None,
            modeled: false,
            priced_tokens: 0,
            rule: PriceRule::Unavailable(reason),
        }
    }
}

impl PricingCatalog {
    pub(super) fn basis(&self) -> &str {
        &self.basis
    }

    pub(super) fn semantic_fingerprint(&self) -> &str {
        &self.semantic_fingerprint
    }

    pub(super) fn canonical_model_name(&self, model_name: &str) -> Option<&str> {
        self.models
            .iter()
            .find(|model| model.names.iter().any(|name| name == model_name))
            .and_then(|model| model.names.first())
            .map(String::as_str)
    }

    pub(super) fn price_message(
        &self,
        model_name: &str,
        day: Date,
        usage: BillableUsage<'_>,
    ) -> PriceDecision {
        self.price_message_inner(model_name, day, usage)
            .unwrap_or_else(|reason| {
                let reason_code = match reason {
                    "token-overflow" => PricingReason::CounterOverflow,
                    "missing-cache-write-split" => PricingReason::MissingCacheWriteSplit,
                    "missing-web-search-usage" => PricingReason::MissingWebSearchUsage,
                    "unpriced-code-execution" => PricingReason::UnpricedCodeExecution,
                    "unknown-paid-server-tool" => PricingReason::UnknownPaidServerTool,
                    "unknown-model" => PricingReason::UnknownModel,
                    "missing-effective-price" => PricingReason::MissingEffectivePrice,
                    "unknown-service-tier" => PricingReason::UnknownServiceTier,
                    "unknown-inference-geo" => PricingReason::UnknownInferenceGeo,
                    "fast-batch-combination" => PricingReason::FastBatchCombination,
                    "missing-fast-price" => PricingReason::MissingFastPrice,
                    "unknown-speed" => PricingReason::UnknownSpeed,
                    _ => PricingReason::InvalidCost,
                };
                failure_capture::pricing_with_model(
                    Provider::Claude,
                    Some(day),
                    reason_code,
                    Some(self.basis()),
                    Some(model_name),
                );
                PriceDecision::unavailable(reason)
            })
    }

    fn price_message_inner(
        &self,
        model_name: &str,
        day: Date,
        usage: BillableUsage<'_>,
    ) -> Result<PriceDecision, &'static str> {
        let observed_tokens = usage.observed_tokens().ok_or("token-overflow")?;
        let prompt_tokens = usage.prompt_tokens().ok_or("token-overflow")?;
        let (cache_write_5m, cache_write_1h) = usage
            .cache_creation_split()
            .ok_or("missing-cache-write-split")?;
        let web_search_requests = usage
            .web_search_requests
            .ok_or("missing-web-search-usage")?;
        let code_execution_requests = usage.code_execution_requests.unwrap_or(0);
        if code_execution_requests > 0 {
            return Err("unpriced-code-execution");
        }
        if usage.has_unknown_paid_server_tool {
            return Err("unknown-paid-server-tool");
        }
        let model = self
            .models
            .iter()
            .find(|model| model.names.iter().any(|name| name == model_name))
            .ok_or("unknown-model")?;
        let standard_entry = model
            .standard_periods
            .iter()
            .copied()
            .find(|entry| entry.applies_to(day))
            .ok_or("missing-effective-price")?;
        let tier_factor = match usage.service_tier {
            None | Some("standard" | "priority") => 1.0,
            Some("batch") => self.batch_factor,
            Some(_) => return Err("unknown-service-tier"),
        };
        // Claude Code subscription logs can omit the inference location. Use
        // the standard global rate, but retain that this rate was modeled.
        let (geo_factor, geo_modeled) = match (model.supports_us_inference, usage.inference_geo) {
            (true, Some("global")) => (1.0, false),
            (true, Some("us")) => (self.us_inference_factor, false),
            (true, None | Some("not_available")) => (1.0, true),
            (false, None | Some("global" | "not_available")) => (1.0, false),
            (_, Some(_)) => return Err("unknown-inference-geo"),
        };
        let applicable_fast_entry = model
            .fast_periods
            .iter()
            .copied()
            .find(|entry| entry.applies_to(day));
        let speed_modeled = usage.speed.is_none() && applicable_fast_entry.is_some();
        let entry = match usage.speed {
            Some("standard") => standard_entry,
            Some("fast") => {
                if usage.service_tier == Some("batch") {
                    return Err("fast-batch-combination");
                }
                applicable_fast_entry.ok_or("missing-fast-price")?
            }
            None => standard_entry,
            Some(_) => return Err("unknown-speed"),
        }
        .for_prompt_length(prompt_tokens);
        let modeled = geo_modeled || speed_modeled;
        let token_factor = tier_factor * geo_factor;
        let per_million = |tokens: u64, rate: f64| (tokens as f64 / 1_000_000.0) * rate;
        let token_cost = token_factor
            * (per_million(usage.input_tokens, entry.input_usd_per_million)
                + per_million(cache_write_5m, entry.cache_write_5m_usd_per_million)
                + per_million(cache_write_1h, entry.cache_write_1h_usd_per_million)
                + per_million(
                    usage.cache_read_input_tokens,
                    entry.cache_read_usd_per_million,
                )
                + per_million(usage.output_tokens, entry.output_usd_per_million));
        let web_search_cost =
            (web_search_requests as f64 / 1_000.0) * self.web_search_usd_per_thousand;
        let cost_usd = token_cost + web_search_cost;
        if !cost_usd.is_finite() {
            return Err("non-finite-cost");
        }
        let applicable_rate =
            |tokens: u64, rate: f64| (tokens > 0).then_some((rate * token_factor).to_bits());
        let rule = PriceRule::Priced {
            geo_modeled,
            speed_modeled,
            input: applicable_rate(usage.input_tokens, entry.input_usd_per_million),
            cache_write_5m: applicable_rate(cache_write_5m, entry.cache_write_5m_usd_per_million),
            cache_write_1h: applicable_rate(cache_write_1h, entry.cache_write_1h_usd_per_million),
            cache_read: applicable_rate(
                usage.cache_read_input_tokens,
                entry.cache_read_usd_per_million,
            ),
            output: applicable_rate(usage.output_tokens, entry.output_usd_per_million),
            web_search: (web_search_requests > 0)
                .then_some(self.web_search_usd_per_thousand.to_bits()),
        };
        let _ = usage.web_fetch_requests;
        Ok(PriceDecision {
            cost_usd: Some(cost_usd),
            modeled,
            priced_tokens: observed_tokens,
            rule,
        })
    }
}

pub(super) fn catalog() -> Option<&'static PricingCatalog> {
    static CATALOG: OnceLock<Result<PricingCatalog, ()>> = OnceLock::new();
    let catalog = CATALOG
        .get_or_init(|| parse_pricing_manifest(ANTHROPIC_STANDARD_PRICING_JSON))
        .as_ref()
        .ok();
    if catalog.is_none() {
        failure_capture::pricing(
            Provider::Claude,
            None,
            PricingReason::CatalogUnavailable,
            None,
        );
    }
    catalog
}

#[cfg(test)]
pub(super) fn bundled_manifest_for_test() -> &'static str {
    ANTHROPIC_STANDARD_PRICING_JSON
}

#[cfg(test)]
pub(super) fn catalog_from_manifest_for_test(value: &str) -> Result<PricingCatalog, ()> {
    parse_pricing_manifest(value)
}

fn parse_pricing_manifest(source: &str) -> Result<PricingCatalog, ()> {
    let raw: RawPricingManifest = serde_json::from_str(source).map_err(|_| ())?;
    if raw.schema_version != 1
        || !valid_basis(&raw.basis)
        || !valid_factor(raw.batch_factor, 0.0, 1.0)
        || !valid_factor(raw.us_inference_factor, 1.0, f64::INFINITY)
        || !valid_rate(raw.web_search_usd_per_thousand)
    {
        return Err(());
    }
    let mut known_names = BTreeSet::new();
    let mut models = Vec::with_capacity(raw.models.len());
    for model in raw.models {
        let mut names = Vec::with_capacity(model.aliases.len() + 1);
        names.push(model.name);
        names.extend(model.aliases);
        if names
            .iter()
            .any(|name| !valid_model_name(name) || !known_names.insert(name.clone()))
        {
            return Err(());
        }
        let standard_periods = parse_price_periods(model.standard_periods, false)?;
        let fast_periods = parse_price_periods(model.fast_periods, true)?;
        if standard_periods.is_empty()
            || fast_periods.iter().any(|fast| {
                !standard_periods
                    .iter()
                    .copied()
                    .any(|standard| standard.contains(*fast))
            })
        {
            return Err(());
        }
        models.push(PricedModel {
            names,
            supports_us_inference: model.supports_us_inference,
            standard_periods,
            fast_periods,
        });
    }
    if models.is_empty() {
        return Err(());
    }
    let semantic_fingerprint = pricing_manifest_fingerprint(
        &raw.basis,
        raw.batch_factor,
        raw.us_inference_factor,
        raw.web_search_usd_per_thousand,
        &models,
    );
    Ok(PricingCatalog {
        basis: raw.basis,
        semantic_fingerprint,
        batch_factor: raw.batch_factor,
        us_inference_factor: raw.us_inference_factor,
        web_search_usd_per_thousand: raw.web_search_usd_per_thousand,
        models,
    })
}

fn parse_price_periods(
    periods: Vec<RawPricePeriod>,
    allow_empty: bool,
) -> Result<Vec<PriceCatalogEntry>, ()> {
    if periods.is_empty() {
        return allow_empty.then_some(Vec::new()).ok_or(());
    }
    let mut periods = periods
        .into_iter()
        .map(|period| {
            let effective_from = parse_ranking_day(&period.effective_from)?;
            let effective_until = period
                .effective_until
                .as_deref()
                .map(parse_ranking_day)
                .transpose()?;
            let rates = [
                period.input_usd_per_million,
                period.cache_write_5m_usd_per_million,
                period.cache_write_1h_usd_per_million,
                period.cache_read_usd_per_million,
                period.output_usd_per_million,
            ];
            if effective_until.is_some_and(|until| until <= effective_from)
                || !valid_token_rates(rates, period.cache_read_multiplier)
            {
                return Err(());
            }
            let long_prompt = period
                .long_prompt
                .map(|tier| {
                    let rates = [
                        tier.input_usd_per_million,
                        tier.cache_write_5m_usd_per_million,
                        tier.cache_write_1h_usd_per_million,
                        tier.cache_read_usd_per_million,
                        tier.output_usd_per_million,
                    ];
                    if tier.above_prompt_tokens == 0
                        || !valid_token_rates(rates, tier.cache_read_multiplier)
                    {
                        return Err(());
                    }
                    Ok(LongPromptPrice {
                        above_prompt_tokens: tier.above_prompt_tokens,
                        rates,
                    })
                })
                .transpose()?;
            Ok(PriceCatalogEntry {
                effective_from,
                effective_until,
                input_usd_per_million: period.input_usd_per_million,
                cache_write_5m_usd_per_million: period.cache_write_5m_usd_per_million,
                cache_write_1h_usd_per_million: period.cache_write_1h_usd_per_million,
                cache_read_usd_per_million: period.cache_read_usd_per_million,
                output_usd_per_million: period.output_usd_per_million,
                long_prompt,
            })
        })
        .collect::<Result<Vec<_>, ()>>()?;
    periods.sort_by_key(|period| period.effective_from);
    if periods.windows(2).any(|pair| {
        pair[0]
            .effective_until
            .is_none_or(|until| pair[1].effective_from < until)
    }) {
        return Err(());
    }
    Ok(periods)
}

fn pricing_manifest_fingerprint(
    basis: &str,
    batch_factor: f64,
    us_inference_factor: f64,
    web_search_usd_per_thousand: f64,
    models: &[PricedModel],
) -> String {
    let mut model_parts = models
        .iter()
        .map(|model| {
            let mut names = model.names.clone();
            names.sort();
            format!(
                "{}|us={}|standard={}|fast={}",
                names.join(","),
                model.supports_us_inference,
                period_fingerprint_parts(&model.standard_periods),
                period_fingerprint_parts(&model.fast_periods),
            )
        })
        .collect::<Vec<_>>();
    model_parts.sort();
    stable_fingerprint(&format!(
        "basis={basis}|rules={PRICING_RULES_FINGERPRINT}|batch={:016x}|us={:016x}|web={:016x}|{}",
        batch_factor.to_bits(),
        us_inference_factor.to_bits(),
        web_search_usd_per_thousand.to_bits(),
        model_parts.join("||"),
    ))
}

fn period_fingerprint_parts(periods: &[PriceCatalogEntry]) -> String {
    periods
        .iter()
        .map(|period| {
            let mut part = format!(
                "{}|{}|{:016x}|{:016x}|{:016x}|{:016x}|{:016x}",
                period.effective_from,
                period
                    .effective_until
                    .map_or_else(|| "open".to_owned(), |until| until.to_string()),
                period.input_usd_per_million.to_bits(),
                period.cache_write_5m_usd_per_million.to_bits(),
                period.cache_write_1h_usd_per_million.to_bits(),
                period.cache_read_usd_per_million.to_bits(),
                period.output_usd_per_million.to_bits(),
            );
            if let Some(tier) = period.long_prompt {
                part.push_str(&format!(
                    "|prompt-above={}|{}",
                    tier.above_prompt_tokens,
                    tier.rates
                        .map(|rate| format!("{:016x}", rate.to_bits()))
                        .join("|"),
                ));
            }
            part
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn stable_fingerprint(canonical: &str) -> String {
    let hash = canonical
        .bytes()
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("fnv1a64:{hash:016x}")
}

fn valid_factor(value: f64, lower_exclusive: f64, upper_inclusive: f64) -> bool {
    value.is_finite() && value > lower_exclusive && value <= upper_inclusive
}

fn valid_rate(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

fn valid_token_rates(rates: [f64; 5], cache_read_multiplier: Option<f64>) -> bool {
    let multiplier = cache_read_multiplier.unwrap_or(STANDARD_CACHE_READ_MULTIPLIER);
    DOCUMENTED_CACHE_READ_MULTIPLIERS
        .into_iter()
        .any(|documented| approximately_equal(multiplier, documented))
        && rates.into_iter().all(valid_rate)
        && approximately_equal(rates[1], rates[0] * 1.25)
        && approximately_equal(rates[2], rates[0] * 2.0)
        && approximately_equal(rates[3], rates[0] * multiplier)
}

fn approximately_equal(left: f64, right: f64) -> bool {
    (left - right).abs() <= 1e-12 * left.abs().max(right.abs()).max(1.0)
}

fn valid_basis(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_model_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'))
}

fn parse_ranking_day(value: &str) -> Result<Date, ()> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return Err(());
    }
    let year = value.get(0..4).ok_or(())?.parse::<i32>().map_err(|_| ())?;
    let month = value.get(5..7).ok_or(())?.parse::<u8>().map_err(|_| ())?;
    let day = value.get(8..10).ok_or(())?.parse::<u8>().map_err(|_| ())?;
    Date::from_calendar_date(year, Month::try_from(month).map_err(|_| ())?, day).map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(value: &str) -> Date {
        parse_ranking_day(value).expect("valid test date")
    }

    fn usage() -> BillableUsage<'static> {
        BillableUsage {
            input_tokens: 1_000_000,
            cache_creation_input_tokens: 0,
            cache_creation_5m_input_tokens: Some(0),
            cache_creation_1h_input_tokens: Some(0),
            cache_read_input_tokens: 0,
            output_tokens: 1_000_000,
            service_tier: Some("standard"),
            inference_geo: Some("global"),
            speed: Some("standard"),
            web_search_requests: Some(0),
            web_fetch_requests: 0,
            code_execution_requests: Some(0),
            has_unknown_paid_server_tool: false,
        }
    }

    fn assert_cost(decision: PriceDecision, expected: f64) {
        let actual = decision.cost_usd.expect("priced usage");
        assert!((actual - expected).abs() < 1e-10, "{actual} != {expected}");
        assert!(decision.rule.fingerprint().starts_with("fnv1a64:"));
    }

    #[test]
    fn retained_rules_keep_the_existing_fingerprints_when_token_counts_change() {
        let catalog = catalog().unwrap();
        let day = date("2026-12-17");
        let counters = BillableUsage {
            input_tokens: 10,
            cache_creation_input_tokens: 20,
            cache_creation_5m_input_tokens: Some(20),
            cache_read_input_tokens: 30,
            output_tokens: 40,
            inference_geo: None,
            speed: None,
            ..usage()
        };
        let sonnet = "claude-sonnet-4-5-20250929";
        let first = catalog.price_message(sonnet, day, counters);
        let second = catalog.price_message(
            sonnet,
            day,
            BillableUsage {
                output_tokens: 20,
                ..counters
            },
        );
        assert_ne!(first.cost_usd, second.cost_usd);
        assert_eq!(first.rule, second.rule);
        // These are the persisted fingerprints from the v0.4.1 index.
        assert_eq!(first.rule.fingerprint(), "fnv1a64:0a77818157c473b1");
        for (model, expected) in [
            ("claude-opus-5-5", "fnv1a64:9f79ecbd8367f0ed"),
            ("claude-unknown-model", "fnv1a64:0186d3afb05ff025"),
        ] {
            assert_eq!(
                catalog
                    .price_message(model, day, counters)
                    .rule
                    .fingerprint(),
                expected
            );
        }
    }

    #[test]
    fn bundled_manifest_is_valid_and_has_a_semantic_fingerprint() {
        let manifest = parse_pricing_manifest(ANTHROPIC_STANDARD_PRICING_JSON)
            .expect("valid bundled manifest");
        let changed_basis = parse_pricing_manifest(&ANTHROPIC_STANDARD_PRICING_JSON.replacen(
            "anthropic-standard-2026-12-22-v1",
            "anthropic-standard-2026-12-22-v2",
            1,
        ))
        .expect("valid changed basis");

        assert_eq!(manifest.basis(), "anthropic-standard-2026-12-22-v1");
        assert!(manifest.semantic_fingerprint().starts_with("fnv1a64:"));
        assert_ne!(
            manifest.semantic_fingerprint(),
            changed_basis.semantic_fingerprint()
        );
        assert_eq!(manifest.models.len(), 24);
    }

    #[test]
    fn manifest_rejects_unknown_fields_bad_cache_rates_and_overlaps() {
        let unknown_field = ANTHROPIC_STANDARD_PRICING_JSON.replacen(
            "\"schemaVersion\": 1,",
            "\"schemaVersion\": 1, \"unexpected\": true,",
            1,
        );
        let bad_cache_rate = ANTHROPIC_STANDARD_PRICING_JSON.replacen(
            "\"cacheWrite5mUsdPerMillion\": 12.5",
            "\"cacheWrite5mUsdPerMillion\": 12.6",
            1,
        );
        let mut overlap: serde_json::Value =
            serde_json::from_str(ANTHROPIC_STANDARD_PRICING_JSON).unwrap();
        let duplicate_period = overlap["models"][0]["standardPeriods"][0].clone();
        overlap["models"][0]["standardPeriods"]
            .as_array_mut()
            .unwrap()
            .push(duplicate_period);

        assert!(parse_pricing_manifest(&unknown_field).is_err());
        assert!(parse_pricing_manifest(&bad_cache_rate).is_err());
        assert!(parse_pricing_manifest(&overlap.to_string()).is_err());
    }

    #[test]
    fn cache_read_multiplier_must_be_a_documented_anthropic_rate() {
        let undocumented_multiplier = ANTHROPIC_STANDARD_PRICING_JSON.replacen(
            "\"cacheReadMultiplier\": 0.025",
            "\"cacheReadMultiplier\": 0.075",
            1,
        );
        let rate_without_its_declared_multiplier = ANTHROPIC_STANDARD_PRICING_JSON.replacen(
            "\"cacheReadUsdPerMillion\": 0.25,\n          \"cacheReadMultiplier\": 0.025,",
            "\"cacheReadUsdPerMillion\": 0.25,",
            1,
        );
        let standard_rate_claiming_the_reduced_multiplier = ANTHROPIC_STANDARD_PRICING_JSON
            .replacen(
                "\"cacheReadUsdPerMillion\": 0.5,",
                "\"cacheReadUsdPerMillion\": 0.5, \"cacheReadMultiplier\": 0.025,",
                1,
            );

        assert!(parse_pricing_manifest(&undocumented_multiplier).is_err());
        assert!(parse_pricing_manifest(&rate_without_its_declared_multiplier).is_err());
        assert!(parse_pricing_manifest(&standard_rate_claiming_the_reduced_multiplier).is_err());
    }

    #[test]
    fn long_prompt_rates_validate_cache_rules_and_enter_the_catalog_fingerprint() {
        let original = parse_pricing_manifest(ANTHROPIC_STANDARD_PRICING_JSON).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(ANTHROPIC_STANDARD_PRICING_JSON).unwrap();
        let haiku_index = manifest["models"]
            .as_array()
            .unwrap()
            .iter()
            .position(|model| model["name"] == "claude-haiku-5-5")
            .unwrap();
        for (field, value) in [
            ("abovePromptTokens", serde_json::json!(0)),
            ("cacheWrite5mUsdPerMillion", serde_json::json!(0.7)),
            ("cacheWrite1hUsdPerMillion", serde_json::json!(1.1)),
            ("cacheReadUsdPerMillion", serde_json::json!(0.1)),
            ("cacheReadMultiplier", serde_json::json!(0.075)),
            ("unreviewedRule", serde_json::json!(true)),
        ] {
            let mut invalid = manifest.clone();
            invalid["models"][haiku_index]["standardPeriods"][0]["longPrompt"][field] = value;
            assert!(
                parse_pricing_manifest(&invalid.to_string()).is_err(),
                "{field}"
            );
        }
        for (field, value) in [
            ("abovePromptTokens", serde_json::json!(100_001)),
            ("outputUsdPerMillion", serde_json::json!(2.6)),
        ] {
            let mut changed = manifest.clone();
            changed["models"][haiku_index]["standardPeriods"][0]["longPrompt"][field] = value;
            let changed = parse_pricing_manifest(&changed.to_string()).unwrap();
            assert_ne!(
                original.semantic_fingerprint(),
                changed.semantic_fingerprint()
            );
        }
    }

    #[test]
    fn opus_and_sonnet_5_6_use_claude_api_prices_from_launch() {
        let catalog = catalog().unwrap();
        let launch = date("2026-12-21");
        let request = BillableUsage {
            input_tokens: 200_000,
            cache_creation_input_tokens: 300_000,
            cache_creation_5m_input_tokens: Some(200_000),
            cache_creation_1h_input_tokens: Some(100_000),
            cache_read_input_tokens: 300_000,
            output_tokens: 100_000,
            ..usage()
        };
        for (model, cost) in [("claude-opus-5-6", 4.66), ("claude-sonnet-5-6", 2.33)] {
            let price = |day, usage| catalog.price_message(model, day, usage);
            assert!(price(date("2026-12-20"), request).cost_usd.is_none());
            let standard = price(launch, request);
            assert_eq!(standard.priced_tokens, 900_000);
            assert_cost(standard, cost);
            assert_cost(
                price(
                    launch,
                    BillableUsage {
                        service_tier: Some("batch"),
                        inference_geo: Some("us"),
                        ..request
                    },
                ),
                cost * 0.5 * 1.1,
            );
            let fast = price(
                launch,
                BillableUsage {
                    speed: Some("fast"),
                    ..request
                },
            );
            assert!(fast.cost_usd.is_none());
            assert_eq!(fast.priced_tokens, 0);
        }
    }

    #[test]
    fn fable_and_mythos_5_2_price_all_token_categories_from_launch() {
        let manifest = catalog().expect("bundled catalog");
        let launch_day = date("2026-11-09");
        let all_buckets = BillableUsage {
            cache_creation_input_tokens: 300_000,
            cache_creation_5m_input_tokens: Some(200_000),
            cache_creation_1h_input_tokens: Some(100_000),
            cache_read_input_tokens: 300_000,
            input_tokens: 200_000,
            output_tokens: 100_000,
            ..usage()
        };

        for model in ["claude-fable-5-2", "claude-mythos-5-2"] {
            assert!(
                manifest
                    .price_message(model, date("2026-11-08"), all_buckets)
                    .cost_usd
                    .is_none()
            );
            for (service_tier, inference_geo, speed, expected) in [
                ("standard", "global", "standard", 9.26),
                ("standard", "global", "fast", 18.52),
                ("standard", "us", "fast", 20.372),
                ("batch", "global", "standard", 4.63),
            ] {
                let decision = manifest.price_message(
                    model,
                    launch_day,
                    BillableUsage {
                        service_tier: Some(service_tier),
                        inference_geo: Some(inference_geo),
                        speed: Some(speed),
                        ..all_buckets
                    },
                );
                assert_eq!(decision.priced_tokens, 900_000);
                assert_cost(decision, expected);
            }
        }
    }

    #[test]
    fn prices_the_reduced_fable_5_1_cache_read_rate() {
        let manifest = catalog().expect("bundled catalog");

        for model in ["claude-fable-5-1", "claude-mythos-5-1"] {
            let decision = manifest.price_message(
                model,
                date("2026-09-01"),
                BillableUsage {
                    input_tokens: 1_000_000,
                    cache_creation_input_tokens: 2_000_000,
                    cache_creation_5m_input_tokens: Some(1_000_000),
                    cache_creation_1h_input_tokens: Some(1_000_000),
                    cache_read_input_tokens: 1_000_000,
                    output_tokens: 1_000_000,
                    ..usage()
                },
            );

            // 10 input + 12.50 5m write + 20 1h write + 0.25 cache read + 50 output.
            assert_cost(decision.clone(), 92.75);
            assert_eq!(decision.priced_tokens, 5_000_000);
        }

        // The launch day is inclusive; the day before it has no bundled rule.
        assert!(
            manifest
                .price_message("claude-fable-5-1", date("2026-08-31"), usage())
                .cost_usd
                .is_none()
        );
    }

    #[test]
    fn prices_the_reduced_opus_5_5_cache_read_rate() {
        let manifest = catalog().expect("bundled catalog");
        let all_buckets = BillableUsage {
            input_tokens: 1_000_000,
            cache_creation_input_tokens: 2_000_000,
            cache_creation_5m_input_tokens: Some(1_000_000),
            cache_creation_1h_input_tokens: Some(1_000_000),
            cache_read_input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..usage()
        };

        // 4 input + 5 5m write + 8 1h write + 0.20 cache read + 20 output.
        let standard = manifest.price_message("claude-opus-5-5", date("2026-09-22"), all_buckets);
        assert_cost(standard.clone(), 37.2);
        assert_eq!(standard.priced_tokens, 5_000_000);

        // 8 input + 10 5m write + 16 1h write + 0.40 cache read + 40 output.
        assert_cost(
            manifest.price_message(
                "claude-opus-5-5",
                date("2026-09-22"),
                BillableUsage {
                    speed: Some("fast"),
                    ..all_buckets
                },
            ),
            74.4,
        );

        for (service_tier, inference_geo, speed, expected) in [
            ("batch", "global", "standard", 18.6),
            ("standard", "us", "standard", 40.92),
            ("standard", "us", "fast", 81.84),
        ] {
            assert_cost(
                manifest.price_message(
                    "claude-opus-5-5",
                    date("2026-09-22"),
                    BillableUsage {
                        service_tier: Some(service_tier),
                        inference_geo: Some(inference_geo),
                        speed: Some(speed),
                        ..all_buckets
                    },
                ),
                expected,
            );
        }

        // The launch day is inclusive; the day before it has no bundled rule.
        assert!(
            manifest
                .price_message("claude-opus-5-5", date("2026-09-21"), usage())
                .cost_usd
                .is_none()
        );
    }

    #[test]
    fn sonnet_5_5_prices_cache_buckets_and_modifiers_from_launch() {
        let manifest = catalog().expect("bundled catalog");
        let all_buckets = BillableUsage {
            input_tokens: 1_000_000,
            cache_creation_input_tokens: 2_000_000,
            cache_creation_5m_input_tokens: Some(1_000_000),
            cache_creation_1h_input_tokens: Some(1_000_000),
            cache_read_input_tokens: 1_000_000,
            output_tokens: 1_000_000,
            ..usage()
        };
        // 2 input + 2.50 5m write + 4 1h write + 0.20 read + 10 output.
        for (service_tier, inference_geo, expected) in [
            ("standard", "global", 18.7),
            ("batch", "global", 9.35),
            ("standard", "us", 20.57),
        ] {
            let decision = manifest.price_message(
                "claude-sonnet-5-5",
                date("2026-09-28"),
                BillableUsage {
                    service_tier: Some(service_tier),
                    inference_geo: Some(inference_geo),
                    ..all_buckets
                },
            );
            assert_cost(decision.clone(), expected);
            assert_eq!(decision.priced_tokens, 5_000_000);
        }
        assert!(
            manifest
                .price_message("claude-sonnet-5-5", date("2026-09-27"), all_buckets)
                .cost_usd
                .is_none()
        );
        assert!(
            manifest
                .price_message(
                    "claude-sonnet-5-5",
                    date("2026-09-28"),
                    BillableUsage {
                        speed: Some("fast"),
                        ..all_buckets
                    },
                )
                .cost_usd
                .is_none()
        );
    }

    #[test]
    fn haiku_5_5_price_regression_uses_the_full_prompt_at_the_inclusive_boundary() {
        let manifest = catalog().expect("bundled catalog");
        let at_boundary = BillableUsage {
            input_tokens: 20_000,
            cache_creation_input_tokens: 40_000,
            cache_creation_5m_input_tokens: Some(20_000),
            cache_creation_1h_input_tokens: Some(20_000),
            cache_read_input_tokens: 40_000,
            output_tokens: 200_000,
            ..usage()
        };
        // The 100,000-token prompt includes both cache categories. Output does
        // not select the tier. All categories use one rate for this request.
        let boundary = manifest.price_message("claude-haiku-5-5", date("2026-10-07"), at_boundary);
        assert_cost(boundary.clone(), 0.1089);
        assert_eq!(boundary.priced_tokens, 300_000);
        assert!(!boundary.modeled);

        for (over_boundary, expected) in [
            (
                BillableUsage {
                    input_tokens: 20_001,
                    ..at_boundary
                },
                0.5445005,
            ),
            (
                BillableUsage {
                    cache_creation_input_tokens: 40_001,
                    cache_creation_5m_input_tokens: Some(20_001),
                    ..at_boundary
                },
                0.544500625,
            ),
            (
                BillableUsage {
                    cache_creation_input_tokens: 40_001,
                    cache_creation_1h_input_tokens: Some(20_001),
                    ..at_boundary
                },
                0.544501,
            ),
            (
                BillableUsage {
                    cache_read_input_tokens: 40_001,
                    ..at_boundary
                },
                0.54450005,
            ),
        ] {
            let decision =
                manifest.price_message("claude-haiku-5-5", date("2026-10-07"), over_boundary);
            assert_cost(decision.clone(), expected);
            assert_eq!(decision.priced_tokens, 300_001);
            assert_ne!(decision.rule.fingerprint(), boundary.rule.fingerprint());
        }
        assert!(
            manifest
                .price_message("claude-haiku-5-5", date("2026-10-06"), at_boundary)
                .cost_usd
                .is_none()
        );
    }

    #[test]
    fn haiku_5_5_price_regression_prices_each_request_and_keeps_modifiers() {
        let manifest = catalog().expect("bundled catalog");
        let small = BillableUsage {
            input_tokens: 100_000,
            output_tokens: 100,
            ..usage()
        };
        let large = BillableUsage {
            input_tokens: 100_001,
            ..small
        };
        let first = manifest.price_message("claude-haiku-5-5", date("2026-10-08"), small);
        assert_cost(first.clone(), 0.01005);
        assert_cost(
            manifest.price_message("claude-haiku-5-5", date("2026-10-08"), large),
            0.0502505,
        );
        assert_eq!(
            first,
            manifest.price_message("claude-haiku-5-5", date("2026-10-08"), small)
        );
        for (service_tier, inference_geo, expected) in [
            ("batch", "global", 0.02512525),
            ("standard", "us", 0.05527555),
            ("priority", "global", 0.0502505),
        ] {
            assert_cost(
                manifest.price_message(
                    "claude-haiku-5-5",
                    date("2026-10-08"),
                    BillableUsage {
                        service_tier: Some(service_tier),
                        inference_geo: Some(inference_geo),
                        ..large
                    },
                ),
                expected,
            );
        }
        let modeled = manifest.price_message(
            "claude-haiku-5-5",
            date("2026-10-08"),
            BillableUsage {
                inference_geo: None,
                ..small
            },
        );
        assert_cost(modeled.clone(), 0.01005);
        assert!(modeled.modeled);
    }

    #[test]
    fn sonnet_5_5_price_regression_dates_the_cache_read_change() {
        let manifest = catalog().expect("bundled catalog");
        let cache_only = BillableUsage {
            input_tokens: 0,
            cache_read_input_tokens: 1_000_000,
            output_tokens: 0,
            ..usage()
        };
        let before = manifest.price_message("claude-sonnet-5-5", date("2026-10-06"), cache_only);
        let after = manifest.price_message("claude-sonnet-5-5", date("2026-10-07"), cache_only);
        assert_cost(before.clone(), 0.2);
        assert_cost(after.clone(), 0.1);
        assert_eq!(before.priced_tokens, after.priced_tokens);
        assert_ne!(before.rule.fingerprint(), after.rule.fingerprint());

        // A dated cache-only change must not reprice a request without a hit.
        assert_eq!(
            manifest.price_message("claude-sonnet-5-5", date("2026-10-06"), usage()),
            manifest.price_message("claude-sonnet-5-5", date("2026-10-07"), usage()),
        );
    }

    #[test]
    fn prices_five_minute_and_one_hour_cache_writes_separately() {
        let manifest = catalog().expect("bundled catalog");
        let decision = manifest.price_message(
            "claude-sonnet-4-6",
            date("2026-08-01"),
            BillableUsage {
                cache_creation_input_tokens: 2_000_000,
                cache_creation_5m_input_tokens: Some(1_000_000),
                cache_creation_1h_input_tokens: Some(1_000_000),
                cache_read_input_tokens: 1_000_000,
                ..usage()
            },
        );

        assert_cost(decision.clone(), 28.05);
        assert_eq!(decision.priced_tokens, 5_000_000);
    }

    #[test]
    fn applies_effective_dates_and_exclusive_end_dates() {
        let manifest = catalog().expect("bundled catalog");

        assert_cost(
            manifest.price_message("claude-sonnet-5", date("2026-08-31"), usage()),
            12.0,
        );
        assert_cost(
            manifest.price_message("claude-sonnet-5", date("2026-09-01"), usage()),
            12.0,
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-1-20250805",
                date("2026-08-04"),
                BillableUsage {
                    inference_geo: None,
                    ..usage()
                },
            ),
            90.0,
        );
        assert_eq!(
            manifest
                .price_message(
                    "claude-opus-4-1-20250805",
                    date("2026-08-05"),
                    BillableUsage {
                        inference_geo: None,
                        ..usage()
                    },
                )
                .cost_usd,
            None
        );
    }

    #[test]
    fn unknown_model_failure_includes_the_bounded_model_name() {
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            assert!(
                catalog()
                    .unwrap()
                    .price_message("claude-future-99", date("2026-09-24"), usage())
                    .cost_usd
                    .is_none()
            );
        });
        let crate::diagnostics::Failure::Pricing { context, .. } = &failures[0] else {
            panic!("pricing failure required")
        };
        assert_eq!(context.model.as_deref(), Some("claude-future-99"));
    }

    #[test]
    fn omits_cost_for_unknown_models_modifiers_and_missing_paid_metadata() {
        let manifest = catalog().expect("bundled catalog");
        let day = date("2026-08-01");
        let cases = [
            ("unknown-model", BillableUsage { ..usage() }),
            (
                "claude-sonnet-4-6",
                BillableUsage {
                    service_tier: Some("private"),
                    ..usage()
                },
            ),
            (
                "claude-sonnet-4-6",
                BillableUsage {
                    inference_geo: Some("eu"),
                    ..usage()
                },
            ),
            (
                "claude-sonnet-4-6",
                BillableUsage {
                    speed: Some("turbo"),
                    ..usage()
                },
            ),
            (
                "claude-sonnet-4-6",
                BillableUsage {
                    web_search_requests: None,
                    ..usage()
                },
            ),
            (
                "claude-sonnet-4-6",
                BillableUsage {
                    cache_creation_input_tokens: 1,
                    cache_creation_5m_input_tokens: None,
                    cache_creation_1h_input_tokens: None,
                    ..usage()
                },
            ),
        ];

        for (model, usage) in cases {
            let decision = manifest.price_message(model, day, usage);
            assert_eq!(decision.cost_usd, None);
            assert_eq!(decision.priced_tokens, 0);
            assert!(decision.rule.fingerprint().starts_with("fnv1a64:"));
        }
    }

    #[test]
    fn applies_fast_batch_and_us_factors() {
        let manifest = catalog().expect("bundled catalog");
        let day = date("2026-08-01");

        assert_cost(
            manifest.price_message("claude-opus-4-8", day, usage()),
            30.0,
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-8",
                day,
                BillableUsage {
                    speed: Some("fast"),
                    ..usage()
                },
            ),
            60.0,
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-8",
                day,
                BillableUsage {
                    service_tier: Some("batch"),
                    ..usage()
                },
            ),
            15.0,
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-8",
                day,
                BillableUsage {
                    inference_geo: Some("us"),
                    ..usage()
                },
            ),
            33.0,
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-8",
                day,
                BillableUsage {
                    service_tier: Some("batch"),
                    inference_geo: Some("us"),
                    ..usage()
                },
            ),
            16.5,
        );
        assert_eq!(
            manifest
                .price_message(
                    "claude-opus-4-8",
                    day,
                    BillableUsage {
                        service_tier: Some("batch"),
                        speed: Some("fast"),
                        ..usage()
                    },
                )
                .cost_usd,
            None
        );
    }

    #[test]
    fn pricing_uses_a_modeled_standard_rate_when_speed_is_missing() {
        let catalog = catalog().unwrap();
        let day = date("2026-09-23");
        let standard = catalog.price_message("claude-opus-5-5", day, usage());
        let assumed = catalog.price_message(
            "claude-opus-5-5",
            day,
            BillableUsage {
                speed: None,
                ..usage()
            },
        );
        assert_cost(assumed.clone(), 24.0);
        assert!(assumed.modeled);
        assert_eq!(assumed.priced_tokens, 2_000_000);
        assert_ne!(assumed.rule.fingerprint(), standard.rule.fingerprint());
    }

    #[test]
    fn uses_modeled_standard_price_when_supported_model_geo_is_unavailable() {
        let manifest = catalog().expect("bundled catalog");
        for inference_geo in [None, Some("not_available")] {
            let decision = manifest.price_message(
                "claude-opus-4-8",
                date("2026-08-01"),
                BillableUsage {
                    inference_geo,
                    ..usage()
                },
            );

            assert!(decision.modeled);
            assert_cost(decision, 30.0);
        }
    }

    #[test]
    fn applies_fast_mode_end_dates() {
        let manifest = catalog().expect("bundled catalog");
        let fast = BillableUsage {
            speed: Some("fast"),
            ..usage()
        };

        assert_cost(
            manifest.price_message("claude-opus-4-6", date("2026-06-28"), fast),
            180.0,
        );
        assert_eq!(
            manifest
                .price_message("claude-opus-4-6", date("2026-06-29"), fast)
                .cost_usd,
            None
        );
        assert_cost(
            manifest.price_message(
                "claude-opus-4-6",
                date("2026-06-29"),
                BillableUsage {
                    speed: Some("standard"),
                    ..usage()
                },
            ),
            30.0,
        );
    }

    #[test]
    fn adds_web_search_and_does_not_add_web_fetch() {
        let manifest = catalog().expect("bundled catalog");
        let day = date("2026-08-01");
        let with_search = manifest.price_message(
            "claude-sonnet-4-6",
            day,
            BillableUsage {
                web_search_requests: Some(2),
                web_fetch_requests: 99,
                ..usage()
            },
        );

        assert_cost(with_search, 18.02);
        assert_cost(
            manifest.price_message(
                "claude-sonnet-4-6",
                day,
                BillableUsage {
                    code_execution_requests: None,
                    ..usage()
                },
            ),
            18.0,
        );
        assert_eq!(
            manifest
                .price_message(
                    "claude-sonnet-4-6",
                    day,
                    BillableUsage {
                        code_execution_requests: Some(1),
                        ..usage()
                    },
                )
                .cost_usd,
            None
        );
        assert_eq!(
            manifest
                .price_message(
                    "claude-sonnet-4-6",
                    day,
                    BillableUsage {
                        has_unknown_paid_server_tool: true,
                        ..usage()
                    },
                )
                .cost_usd,
            None
        );
    }
    #[test]
    fn pricing_failure_keeps_reason_without_assigning_current_parser_to_retained_usage() {
        let catalog = catalog().unwrap();
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let decision = catalog.price_message(
                "PRIVATE-MODEL",
                Date::from_calendar_date(2026, time::Month::September, 5).unwrap(),
                BillableUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    web_search_requests: Some(0),
                    ..BillableUsage::default()
                },
            );
            assert_eq!(decision.cost_usd, None);
        });
        let [crate::diagnostics::Failure::Pricing { context, .. }] = failures.as_slice() else {
            panic!("one pricing failure");
        };
        assert_eq!(context.reason, PricingReason::UnknownModel);
        assert_eq!(context.parser_version, None);
        assert_eq!(context.observed_tokens, None);
        assert_eq!(context.catalog_version.as_deref(), Some(catalog.basis()));
        assert!(
            !serde_json::to_string(&failures)
                .unwrap()
                .contains("PRIVATE")
        );
    }
}
