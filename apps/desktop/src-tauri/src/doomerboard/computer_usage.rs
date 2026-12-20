use std::collections::{BTreeMap, BTreeSet};

use convex::Value;
use schemars::JsonSchema;
use serde::Serialize;
use time::OffsetDateTime;

use super::{
    ConvexCall, DoomerboardReadCancellation, DoomerboardReason, DoomerboardScopeV1,
    DoomerboardStage, HttpDoomerboardTransport, TransportError, exact_keys,
    nonnegative_safe_integer, parse_cost, parse_function_result,
};
use crate::profile::{ComputerPlatform, Secret};

pub(crate) const COMPUTER_USAGE_CONTRACT_VERSION: u8 = 1;
const COMPUTER_USAGE_QUERY: &str = "computerUsage:current";
const MAX_COMPUTERS: usize = 33;
// Three provider scopes and three windows.
const SELECTIONS: usize = 9;

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUsageTotalV1 {
    pub scope: DoomerboardScopeV1,
    #[schemars(range(min = 1, max = 30))]
    pub window_days: u8,
    /// Null means no upload for this provider and period. An upload can report zero.
    #[schemars(range(min = 0, max = 9007199254740991_u64))]
    pub observed_tokens: Option<u64>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileUsageTotalV1 {
    pub scope: DoomerboardScopeV1,
    #[schemars(range(min = 1, max = 30))]
    pub window_days: u8,
    #[schemars(range(min = 0, max = 9007199254740991_u64))]
    pub observed_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_equivalent_cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 0, max = 100))]
    pub api_equivalent_cost_coverage_percent: Option<f64>,
}

#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComputerUsageV1 {
    #[schemars(range(min = 1, max = 9007199254740991_u64))]
    pub generation: u64,
    pub platform: ComputerPlatform,
    pub current: bool,
    #[schemars(length(max = 9))]
    pub usage: Vec<ComputerUsageTotalV1>,
}

/// The usage of each computer on the Profile. It is private to the Profile.
#[derive(Clone, Debug, JsonSchema, PartialEq, Serialize)]
#[serde(
    rename_all = "kebab-case",
    rename_all_fields = "camelCase",
    tag = "status"
)]
pub enum ComputerUsageViewV1 {
    Ready {
        contract_version: u8,
        #[schemars(length(min = 2, max = 33))]
        computers: Vec<ComputerUsageV1>,
        #[schemars(length(max = 9))]
        total: Vec<ProfileUsageTotalV1>,
    },
    Unavailable {
        contract_version: u8,
    },
}

impl ComputerUsageViewV1 {
    pub(crate) fn unavailable() -> Self {
        Self::Unavailable {
            contract_version: COMPUTER_USAGE_CONTRACT_VERSION,
        }
    }
}

pub(super) fn read(
    transport: &HttpDoomerboardTransport,
    session: &Secret,
    now: OffsetDateTime,
) -> Result<ComputerUsageViewV1, TransportError> {
    let result = transport.authenticated_call(
        session,
        ConvexCall::Query {
            arguments: BTreeMap::from([(
                "rankingDay".to_owned(),
                Value::String(now.date().to_string()),
            )]),
            function_name: COMPUTER_USAGE_QUERY,
        },
        // A cancelable read replaces a broken connection after a failure.
        Some(&DoomerboardReadCancellation::default()),
    )?;
    parse_function_result(result, |value| {
        parse_view(value).ok_or(TransportError::failure(
            DoomerboardStage::Response,
            DoomerboardReason::InvalidResponse,
        ))
    })
}

fn parse_view(value: Value) -> Option<ComputerUsageViewV1> {
    let object = match value {
        // The Profile has one computer, or the server has no score for today.
        Value::Null => return Some(ComputerUsageViewV1::unavailable()),
        Value::Object(object) => object,
        _ => return None,
    };
    if !exact_keys(&object, ["computers", "total"]) {
        return None;
    }
    let (Value::Array(computers), Value::Array(total)) =
        (object.get("computers")?, object.get("total")?)
    else {
        return None;
    };
    let computers = computers
        .iter()
        .map(parse_computer)
        .collect::<Option<Vec<_>>>()?;
    let generations = computers
        .iter()
        .map(|computer| computer.generation)
        .collect::<BTreeSet<_>>();
    if !(2..=MAX_COMPUTERS).contains(&computers.len())
        || generations.len() != computers.len()
        || computers.iter().filter(|computer| computer.current).count() != 1
    {
        return None;
    }
    let total = total
        .iter()
        .map(|value| {
            let Value::Object(object) = value else {
                return None;
            };
            if !exact_keys(
                object,
                ["apiEquivalentCost", "observedTokens", "scope", "windowDays"],
            ) {
                return None;
            }
            let usage = parse_usage(object)?;
            let (api_equivalent_cost_usd, api_equivalent_cost_coverage_percent) =
                parse_cost(object.get("apiEquivalentCost")?)?;
            Some(ProfileUsageTotalV1 {
                scope: usage.scope,
                window_days: usage.window_days,
                observed_tokens: usage.observed_tokens?,
                api_equivalent_cost_usd,
                api_equivalent_cost_coverage_percent,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    if !covers_each_selection(total.iter().map(|usage| (usage.scope, usage.window_days))) {
        return None;
    }
    Some(ComputerUsageViewV1::Ready {
        contract_version: COMPUTER_USAGE_CONTRACT_VERSION,
        computers,
        total,
    })
}

fn parse_computer(value: &Value) -> Option<ComputerUsageV1> {
    let Value::Object(object) = value else {
        return None;
    };
    if !exact_keys(object, ["current", "generation", "platform", "usage"]) {
        return None;
    }
    let Value::Boolean(current) = object.get("current")? else {
        return None;
    };
    let platform = match object.get("platform")? {
        Value::String(platform) if platform == "macos" => ComputerPlatform::Macos,
        Value::String(platform) if platform == "linux" => ComputerPlatform::Linux,
        // A newer server can name a platform that this app does not know.
        Value::Null | Value::String(_) => ComputerPlatform::Unknown,
        _ => return None,
    };
    let Value::Array(usage) = object.get("usage")? else {
        return None;
    };
    let usage = usage
        .iter()
        .map(|value| match value {
            Value::Object(object)
                if exact_keys(object, ["observedTokens", "scope", "windowDays"]) =>
            {
                parse_usage(object)
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    if !covers_each_selection(usage.iter().map(|usage| (usage.scope, usage.window_days))) {
        return None;
    }
    Some(ComputerUsageV1 {
        generation: object
            .get("generation")
            .and_then(nonnegative_safe_integer)
            .filter(|generation| *generation > 0)?,
        // Settings uses the local OS even if the server still has an older value.
        platform: if *current {
            ComputerPlatform::current()
        } else {
            platform
        },
        current: *current,
        usage,
    })
}

fn parse_usage(object: &BTreeMap<String, Value>) -> Option<ComputerUsageTotalV1> {
    let scope = match object.get("scope")? {
        Value::String(scope) if scope == "claude" => DoomerboardScopeV1::Claude,
        Value::String(scope) if scope == "codex" => DoomerboardScopeV1::Codex,
        Value::String(scope) if scope == "combined" => DoomerboardScopeV1::Combined,
        _ => return None,
    };
    let window_days = match object
        .get("windowDays")
        .and_then(nonnegative_safe_integer)?
    {
        days @ (1 | 7 | 30) => days as u8,
        _ => return None,
    };
    Some(ComputerUsageTotalV1 {
        scope,
        window_days,
        observed_tokens: match object.get("observedTokens")? {
            Value::Null => None,
            value => Some(nonnegative_safe_integer(value)?),
        },
    })
}

fn covers_each_selection(selections: impl Iterator<Item = (DoomerboardScopeV1, u8)>) -> bool {
    let selections = selections.collect::<Vec<_>>();
    selections.len() == SELECTIONS
        && selections.into_iter().collect::<BTreeSet<_>>().len() == SELECTIONS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
        Value::Object(
            entries
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        )
    }

    fn usage(tokens: f64, priced: bool) -> Value {
        let mut rows = Vec::new();
        for scope in ["codex", "claude", "combined"] {
            for days in [1.0, 7.0, 30.0] {
                let Value::Object(mut row) = object([
                    ("observedTokens", Value::Float64(tokens)),
                    ("scope", Value::String(scope.to_owned())),
                    ("windowDays", Value::Float64(days)),
                ]) else {
                    unreachable!()
                };
                if priced {
                    row.insert(
                        "apiEquivalentCost".to_owned(),
                        object([
                            ("coveragePercent", Value::Null),
                            ("micros", Value::Float64(2_500_000.0)),
                            ("pricingBasis", Value::String("test".to_owned())),
                            ("quality", Value::String("reconciled".to_owned())),
                        ]),
                    );
                }
                rows.push(Value::Object(row));
            }
        }
        Value::Array(rows)
    }

    fn computer(generation: f64, platform: Value, current: bool) -> Value {
        object([
            ("current", Value::Boolean(current)),
            ("generation", Value::Float64(generation)),
            ("platform", platform),
            ("usage", usage(60.0, false)),
        ])
    }

    fn view(computers: Vec<Value>) -> Value {
        object([
            ("computers", Value::Array(computers)),
            ("total", usage(120.0, true)),
        ])
    }

    fn first_row<'a>(source: &'a mut Value, key: &str) -> &'a mut BTreeMap<String, Value> {
        let Value::Object(object) = source else {
            unreachable!()
        };
        let Some(Value::Array(rows)) = object.get_mut(key) else {
            unreachable!()
        };
        let Value::Object(row) = &mut rows[0] else {
            unreachable!()
        };
        row
    }

    #[test]
    fn distinguishes_no_upload_from_a_reported_zero() {
        let mut mac = computer(1.0, Value::Null, true);
        for (tokens, expected) in [
            (Value::Null, serde_json::Value::Null),
            (Value::Int64(0), 0.into()),
        ] {
            first_row(&mut mac, "usage").insert("observedTokens".into(), tokens);
            let parsed = parse_computer(&mac).expect("valid computer usage");
            let serialized = serde_json::to_value(parsed).unwrap();
            assert_eq!(
                serialized["usage"][0].get("observedTokens"),
                Some(&expected)
            );
        }
        first_row(&mut mac, "usage").remove("observedTokens");
        assert_eq!(parse_computer(&mac), None);
        for invalid in [
            Value::Int64(-1),
            Value::Float64(0.5),
            Value::Int64(9_007_199_254_740_992),
        ] {
            first_row(&mut mac, "usage").insert("observedTokens".into(), invalid);
            assert_eq!(parse_computer(&mac), None);
        }
    }

    #[test]
    fn keeps_price_coverage_and_requires_a_numeric_profile_total() {
        let mut response = view(vec![
            computer(1.0, Value::Null, true),
            computer(2.0, Value::Null, false),
        ]);
        let Some(Value::Object(cost)) =
            first_row(&mut response, "total").get_mut("apiEquivalentCost")
        else {
            unreachable!()
        };
        cost.insert("coveragePercent".into(), Value::Float64(14.25));
        cost.insert("quality".into(), Value::String("modeled".into()));
        let parsed = parse_view(response.clone()).expect("valid partial price");
        let serialized = serde_json::to_value(parsed).unwrap();
        assert_eq!(serialized["total"][0]["apiEquivalentCostUsd"], 2.5);
        assert_eq!(
            serialized["total"][0]["apiEquivalentCostCoveragePercent"],
            14.25
        );
        first_row(&mut response, "total").insert("observedTokens".into(), Value::Null);
        assert_eq!(parse_view(response), None);
    }

    #[test]
    fn uses_the_local_platform_for_this_computer_like_settings() {
        for platform in [
            Value::Null,
            Value::from("macos"),
            Value::from("linux"),
            Value::from("windows"),
        ] {
            let current = parse_computer(&computer(1.0, platform, true)).unwrap();
            assert_eq!(current.platform, ComputerPlatform::current());
        }
        assert_eq!(
            parse_computer(&computer(1.0, Value::Boolean(true), true)),
            None
        );
    }

    #[test]
    fn parses_the_total_and_each_computer() {
        let parsed = parse_view(view(vec![
            computer(1.0, Value::Null, true),
            computer(2.0, Value::String("linux".to_owned()), false),
            computer(3.0, Value::Null, false),
            computer(4.0, Value::String("windows".to_owned()), false),
            computer(5.0, Value::String("macos".to_owned()), false),
        ]));
        let Some(ComputerUsageViewV1::Ready {
            computers, total, ..
        }) = parsed
        else {
            panic!("usage by computer must be ready");
        };
        assert_eq!(
            computers
                .iter()
                .map(|computer| (computer.generation, computer.platform, computer.current))
                .collect::<Vec<_>>(),
            [
                (1, ComputerPlatform::current(), true),
                (2, ComputerPlatform::Linux, false),
                (3, ComputerPlatform::Unknown, false),
                (4, ComputerPlatform::Unknown, false),
                (5, ComputerPlatform::Macos, false),
            ]
        );
        assert!(
            computers
                .iter()
                .flat_map(|computer| &computer.usage)
                .all(|usage| usage.observed_tokens == Some(60))
        );
        assert!(total.iter().all(|usage| {
            usage.observed_tokens == 120 && usage.api_equivalent_cost_usd == Some(2.5)
        }));
    }

    #[test]
    fn a_profile_without_a_breakdown_is_unavailable() {
        assert_eq!(
            parse_view(Value::Null),
            Some(ComputerUsageViewV1::unavailable())
        );
    }

    #[test]
    fn rejects_an_inconsistent_response() {
        let mac = || computer(1.0, Value::Null, true);
        for computers in [
            vec![],
            vec![mac()],
            vec![mac(), computer(1.0, Value::Null, false)],
            vec![mac(), computer(2.0, Value::Null, true)],
            vec![
                computer(1.0, Value::Null, false),
                computer(2.0, Value::Null, false),
            ],
            vec![mac(), computer(0.0, Value::Null, false)],
            vec![mac(), computer(2.0, Value::Boolean(true), false)],
        ] {
            assert_eq!(parse_view(view(computers)), None);
        }

        let Value::Object(mut missing_period) =
            view(vec![mac(), computer(2.0, Value::Null, false)])
        else {
            unreachable!()
        };
        let Some(Value::Array(total)) = missing_period.get_mut("total") else {
            unreachable!()
        };
        total.pop();
        assert_eq!(parse_view(Value::Object(missing_period)), None);

        let Value::Object(mut extra_field) = view(vec![mac(), computer(2.0, Value::Null, false)])
        else {
            unreachable!()
        };
        extra_field.insert("deviceId".to_owned(), Value::String("private".to_owned()));
        assert_eq!(parse_view(Value::Object(extra_field)), None);
    }
}
