//! Coding-plan subscription quota pollers.
//!
//! These endpoints are read with the same plan key used for inference and cost
//! no tokens. Each parser returns clock-relative windows; selection compares
//! remaining fractions only, because requests, tokens and credits are not
//! interchangeable units. The operator-facing rules are in
//! `docs/model-routing.md` ("Provider selection").

use std::time::{Duration, Instant};

use jiff::{Timestamp, civil::DateTime, tz::Offset};
use serde_json::Value;

use crate::capacity::UsageWindow;
use crate::config::Provider;

/// How long one quota call may take before the health loop gives up on it.
pub const QUOTA_TIMEOUT: Duration = Duration::from_secs(10);

const SESSION: Duration = Duration::from_secs(5 * 60 * 60);
const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MONTH: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// One window as the upstream reported it, before conversion to `Instant`.
#[derive(Debug, Clone, PartialEq)]
pub struct QuotaWindow {
    pub duration: Duration,
    pub remaining_fraction: f64,
    pub reset_at: Option<Timestamp>,
}

impl QuotaWindow {
    /// A window whose reset already passed yields `None`, so stale data cannot
    /// keep a provider in the usage class until the next poll.
    pub fn into_usage_window(self) -> Option<UsageWindow> {
        let now_wall = crate::util::now_utc();
        let now = Instant::now();
        let reset_at = match self.reset_at {
            Some(reset) => {
                let delta = Duration::try_from(reset.duration_since(now_wall)).ok()?;
                Some(now.checked_add(delta)?)
            }
            None => None,
        };
        Some(UsageWindow {
            duration: self.duration,
            remaining_fraction: self.remaining_fraction.clamp(0.0, 1.0),
            reset_at,
            observed_at: now,
        })
    }
}

/// Quota endpoint and whether the key travels as a Bearer token. Zhipu's
/// monitor endpoint reads the raw key in `Authorization`.
pub fn endpoint(provider: &Provider) -> Option<(String, bool)> {
    let base = provider.base_url.trim_end_matches('/');
    match provider.vendor.as_deref()? {
        "kimi-code" => Some((format!("{base}/usages"), true)),
        "minimax" => Some((
            format!("{}/backend/account/token_plan/remains_percent", root(base)),
            true,
        )),
        "stepfun" => Some((format!("{base}/usage"), true)),
        "mimo" => Some((format!("{base}/platform/token_plan"), true)),
        "zhipu" => {
            let root = base.strip_suffix("/api/coding/paas/v4").unwrap_or(base);
            Some((format!("{root}/api/monitor/usage/quota/limit"), false))
        }
        _ => None,
    }
}

fn root(base: &str) -> &str {
    base.strip_suffix("/v1").unwrap_or(base)
}

fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    match value {
        Value::Number(number) => number.as_f64().filter(|number| number.is_finite()),
        Value::String(text) => text
            .trim()
            .trim_end_matches('%')
            .parse::<f64>()
            .ok()
            .filter(|number| number.is_finite()),
        _ => None,
    }
}

fn fraction(remaining: f64, total: f64) -> Option<f64> {
    (total > 0.0).then(|| (remaining / total).clamp(0.0, 1.0))
}

fn timestamp_rfc3339(value: Option<&Value>) -> Option<Timestamp> {
    crate::util::parse_rfc3339(value?.as_str()?)
}

fn timestamp_millis(value: Option<&Value>) -> Option<Timestamp> {
    let number = number(value)?;
    let millis = if number.abs() >= 1_000_000_000_000.0 {
        number
    } else {
        number * 1000.0
    };
    Timestamp::from_millisecond(millis as i64).ok()
}

fn timestamp_text(value: Option<&Value>) -> Option<Timestamp> {
    let civil = DateTime::strptime("%Y-%m-%d %H:%M:%S", value?.as_str()?).ok()?;
    Offset::UTC.to_timestamp(civil).ok()
}

/// Kimi Code: `usage` is the weekly pool and `limits[]` carries the rolling
/// 5-hour window (300 minutes).
pub fn parse_kimi(value: &Value) -> Vec<QuotaWindow> {
    let mut windows = Vec::new();
    if let Some(usage) = value.get("usage")
        && let (Some(limit), Some(remaining)) =
            (number(usage.get("limit")), number(usage.get("remaining")))
        && let Some(remaining_fraction) = fraction(remaining, limit)
    {
        windows.push(QuotaWindow {
            duration: WEEK,
            remaining_fraction,
            reset_at: timestamp_rfc3339(usage.get("resetTime")),
        });
    }
    if let Some(limits) = value.get("limits").and_then(Value::as_array) {
        for entry in limits {
            let window = entry.get("window");
            let units = number(window.and_then(|window| window.get("duration"))).unwrap_or(0.0);
            let minutes = match window
                .and_then(|window| window.get("timeUnit"))
                .and_then(Value::as_str)
            {
                Some("TIME_UNIT_HOUR") => units * 60.0,
                Some("TIME_UNIT_DAY") => units * 24.0 * 60.0,
                _ => units,
            };
            let detail = entry.get("detail").unwrap_or(entry);
            let (Some(limit), Some(remaining)) =
                (number(detail.get("limit")), number(detail.get("remaining")))
            else {
                continue;
            };
            let Some(remaining_fraction) = fraction(remaining, limit) else {
                continue;
            };
            windows.push(QuotaWindow {
                duration: if minutes > 0.0 {
                    Duration::try_from_secs_f64((minutes * 60.0).trunc()).unwrap_or(SESSION)
                } else {
                    SESSION
                },
                remaining_fraction,
                reset_at: timestamp_rfc3339(detail.get("resetTime")),
            });
        }
    }
    windows
}

fn percent_used(value: Option<&Value>) -> Option<f64> {
    number(value).map(|percent| (percent / 100.0).clamp(0.0, 1.0))
}

/// MiniMax M Plan: one general pool with a 5-hour and a weekly window.
pub fn parse_minimax(value: &Value) -> Vec<QuotaWindow> {
    if value
        .get("base_resp")
        .and_then(|base| base.get("status_code"))
        .and_then(Value::as_i64)
        .is_some_and(|code| code != 0)
    {
        return Vec::new();
    }
    let mut windows = Vec::new();
    let Some(entries) = value.get("model_remains").and_then(Value::as_array) else {
        return windows;
    };
    for entry in entries {
        let session_status = entry
            .get("current_interval_status")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        if session_status != 3
            && let Some(used) = percent_used(entry.get("current_interval_used_percent"))
        {
            windows.push(QuotaWindow {
                duration: SESSION,
                remaining_fraction: if session_status == 2 { 0.0 } else { 1.0 - used },
                reset_at: timestamp_millis(entry.get("end_time")),
            });
        }
        let weekly_status = entry
            .get("current_weekly_status")
            .and_then(Value::as_i64)
            .unwrap_or(1);
        if weekly_status != 3
            && let Some(used) = percent_used(entry.get("current_weekly_used_percent"))
        {
            windows.push(QuotaWindow {
                duration: WEEK,
                remaining_fraction: if weekly_status == 2 { 0.0 } else { 1.0 - used },
                reset_at: timestamp_millis(entry.get("weekly_end_time")),
            });
        }
    }
    windows
}

/// StepFun Step Plan: one credit bucket per subscription (plus any refill
/// packs), reported as totals and remaining credits.
pub fn parse_stepfun(value: &Value) -> Vec<QuotaWindow> {
    let Some(quota) = value.get("quota") else {
        return Vec::new();
    };
    let allowed = quota
        .get("allowed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    if !allowed {
        return vec![QuotaWindow {
            duration: MONTH,
            remaining_fraction: 0.0,
            reset_at: None,
        }];
    }
    let Some(buckets) = quota.get("credit_buckets").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut total = 0.0;
    let mut remaining = 0.0;
    let mut reset_at: Option<Timestamp> = None;
    for bucket in buckets {
        let (Some(bucket_total), Some(bucket_remaining)) =
            (number(bucket.get("total")), number(bucket.get("remaining")))
        else {
            continue;
        };
        total += bucket_total;
        remaining += bucket_remaining;
        for key in ["resets_at_ms", "expires_at_ms"] {
            if let Some(value) = timestamp_millis(bucket.get(key)) {
                reset_at = Some(reset_at.map_or(value, |current| current.min(value)));
            }
        }
    }
    let Some(remaining_fraction) = fraction(remaining, total) else {
        return Vec::new();
    };
    vec![QuotaWindow {
        duration: MONTH,
        remaining_fraction,
        reset_at,
    }]
}

/// Xiaomi MiMo Token Plan: one credit pool per billing period.
pub fn parse_mimo(value: &Value) -> Vec<QuotaWindow> {
    let Some(quota) = value.get("quota") else {
        return Vec::new();
    };
    let Some(total) = number(quota.get("total_credits")) else {
        return Vec::new();
    };
    let remaining = number(quota.get("remaining_credits"))
        .or_else(|| number(quota.get("used_credits")).map(|used| total - used));
    let Some(remaining_fraction) = remaining.and_then(|remaining| fraction(remaining, total))
    else {
        return Vec::new();
    };
    let period = value.get("period");
    let start = timestamp_text(period.and_then(|period| period.get("start_at")));
    let end = timestamp_text(period.and_then(|period| period.get("end_at")));
    let duration = start
        .zip(end)
        .and_then(|(start, end)| Duration::try_from(end.duration_since(start)).ok())
        .unwrap_or(MONTH);
    vec![QuotaWindow {
        duration,
        remaining_fraction,
        reset_at: end,
    }]
}

fn zhipu_window_duration(limit: &Value) -> Duration {
    match number(limit.get("unit")) {
        Some(unit) if (unit - 3.0).abs() < f64::EPSILON => return SESSION,
        Some(unit) if (unit - 6.0).abs() < f64::EPSILON => return WEEK,
        _ => {}
    }
    match number(limit.get("number")) {
        Some(number) if (number - 5.0).abs() < f64::EPSILON => return SESSION,
        Some(number) if (number - 1.0).abs() < f64::EPSILON => return WEEK,
        _ => {}
    }
    match limit.get("type").and_then(Value::as_str) {
        Some("TIME_LIMIT") => SESSION,
        Some("TOKENS_LIMIT") => WEEK,
        _ => SESSION,
    }
}

/// Zhipu GLM Coding Plan: `limits[]` reports the 5-hour and weekly windows as
/// percentages, with optional absolute counters.
pub fn parse_zhipu(value: &Value) -> Vec<QuotaWindow> {
    let Some(limits) = value
        .get("data")
        .and_then(|data| data.get("limits"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut windows = Vec::new();
    for limit in limits {
        let remaining_fraction = if let Some(remaining) = number(limit.get("remaining")) {
            number(limit.get("usage"))
                .or_else(|| number(limit.get("number")))
                .and_then(|total| fraction(remaining, total))
        } else if let (Some(usage), Some(current)) = (
            number(limit.get("usage")),
            number(limit.get("currentValue")),
        ) {
            fraction(usage - current, usage)
        } else {
            percent_used(limit.get("percentage")).map(|used| 1.0 - used)
        };
        let Some(remaining_fraction) = remaining_fraction else {
            continue;
        };
        windows.push(QuotaWindow {
            duration: zhipu_window_duration(limit),
            remaining_fraction,
            reset_at: timestamp_millis(limit.get("nextResetTime")),
        });
    }
    windows
}

fn parse(vendor: &str, value: &Value) -> Vec<QuotaWindow> {
    match vendor {
        "kimi-code" => parse_kimi(value),
        "minimax" => parse_minimax(value),
        "stepfun" => parse_stepfun(value),
        "mimo" => parse_mimo(value),
        "zhipu" => parse_zhipu(value),
        _ => Vec::new(),
    }
}

/// Fetch and convert the provider's current quota snapshot.
pub async fn fetch_usage(
    http: &reqwest::Client,
    provider: &Provider,
    key: &str,
) -> Result<Vec<UsageWindow>, String> {
    let (url, bearer) = endpoint(provider).ok_or_else(|| {
        format!(
            "vendor '{}' has no quota endpoint",
            provider.vendor.as_deref().unwrap_or("-")
        )
    })?;
    let request = http.get(&url).timeout(QUOTA_TIMEOUT);
    let request = if bearer {
        request.header(reqwest::header::AUTHORIZATION, format!("Bearer {key}"))
    } else {
        request.header(reqwest::header::AUTHORIZATION, key)
    };
    let response = request
        .send()
        .await
        .map_err(|error| format!("request to {url} failed: {error}"))?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("cannot read {url}: {error}"))?;
    if !status.is_success() {
        return Err(format!("{url} returned http_{}", status.as_u16()));
    }
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{url} returned invalid JSON: {error}"))?;
    let windows: Vec<UsageWindow> = parse(provider.vendor.as_deref().unwrap_or(""), &value)
        .into_iter()
        .filter_map(QuotaWindow::into_usage_window)
        .collect();
    if windows.is_empty() {
        return Err(format!("{url} returned no usable quota window"));
    }
    Ok(windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn remaining(windows: &[QuotaWindow]) -> Vec<(u64, f64)> {
        windows
            .iter()
            .map(|window| (window.duration.as_secs(), window.remaining_fraction))
            .collect()
    }

    #[test]
    fn endpoints_follow_each_vendor_layout() {
        let provider = |vendor: &str, base: &str| Provider {
            id: vendor.into(),
            vendor: Some(vendor.into()),
            base_url: base.into(),
            anthropic_base_url: None,
            responses_base_url: None,
            api_key_env: "K".into(),
            auth: "api_key".into(),
            billing: None,
            protocols: vec!["chat".into()],
            quirks: None,
        };
        assert_eq!(
            endpoint(&provider("kimi-code", "https://api.kimi.com/coding/v1")),
            Some(("https://api.kimi.com/coding/v1/usages".into(), true))
        );
        assert_eq!(
            endpoint(&provider("minimax", "https://api.minimax.cn/v1")),
            Some((
                "https://api.minimax.cn/backend/account/token_plan/remains_percent".into(),
                true
            ))
        );
        assert_eq!(
            endpoint(&provider("stepfun", "https://api.stepfun.com/step_plan/v1")),
            Some(("https://api.stepfun.com/step_plan/v1/usage".into(), true))
        );
        assert_eq!(
            endpoint(&provider("mimo", "https://token-plan-cn.xiaomimimo.com/v1")),
            Some((
                "https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan".into(),
                true
            ))
        );
        assert_eq!(
            endpoint(&provider(
                "zhipu",
                "https://open.bigmodel.cn/api/coding/paas/v4"
            )),
            Some((
                "https://open.bigmodel.cn/api/monitor/usage/quota/limit".into(),
                false
            ))
        );
    }

    #[test]
    fn kimi_reads_weekly_and_five_hour_windows() {
        let value = json!({
            "usage": {"limit": "100", "remaining": "74", "resetTime": "2099-01-08T00:00:00Z"},
            "limits": [{
                "window": {"duration": 300, "timeUnit": "TIME_UNIT_MINUTE"},
                "detail": {"limit": "100", "remaining": "85", "resetTime": "2099-01-02T05:00:00Z"}
            }]
        });
        let windows = parse_kimi(&value);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].duration, WEEK);
        assert!((windows[0].remaining_fraction - 0.74).abs() < 1e-9);
        assert_eq!(windows[1].duration, SESSION);
        assert!((windows[1].remaining_fraction - 0.85).abs() < 1e-9);
    }

    #[test]
    fn minimax_reads_both_windows_and_skips_unlimited() {
        let value = json!({
            "model_remains": [{
                "model_name": "general",
                "current_interval_used_percent": "8%",
                "current_interval_status": 1,
                "end_time": 4070908800000i64,
                "current_weekly_used_percent": "19%",
                "current_weekly_status": 2,
                "weekly_end_time": 4071513600i64
            }],
            "base_resp": {"status_code": 0}
        });
        let windows = parse_minimax(&value);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].duration, SESSION);
        assert_eq!(windows[0].reset_at.unwrap().as_second(), 4070908800);
        assert!((windows[0].remaining_fraction - 0.92).abs() < 1e-9);
        assert_eq!(windows[1].duration, WEEK);
        assert_eq!(windows[1].reset_at.unwrap().as_second(), 4071513600);
        assert_eq!(windows[1].remaining_fraction, 0.0);

        let unlimited = json!({
            "model_remains": [{
                "current_interval_used_percent": "0%",
                "current_interval_status": 3,
                "current_weekly_used_percent": "10%",
                "current_weekly_status": 3
            }],
            "base_resp": {"status_code": 0}
        });
        assert!(parse_minimax(&unlimited).is_empty());
    }

    #[test]
    fn stepfun_sums_credit_buckets_and_honours_denial() {
        let value = json!({
            "quota": {
                "allowed": true,
                "credit_buckets": [
                    {"type": "subscription", "total": "1000", "remaining": "600", "expires_at_ms": 4070908800000i64},
                    {"type": "refill", "total": "1000", "remaining": "200", "expires_at_ms": 4070908800000i64}
                ]
            }
        });
        let windows = parse_stepfun(&value);
        assert_eq!(windows.len(), 1);
        assert!((windows[0].remaining_fraction - 0.4).abs() < 1e-9);

        let denied = json!({"quota": {"allowed": false, "credit_buckets": []}});
        assert_eq!(
            remaining(&parse_stepfun(&denied)),
            vec![(MONTH.as_secs(), 0.0)]
        );
    }

    #[test]
    fn mimo_reads_the_period_pool() {
        let value = json!({
            "object": "token_plan",
            "plan_code": "pro",
            "period": {"start_at": "2026-09-21 23:59:59", "end_at": "2027-09-21 23:59:59"},
            "quota": {"total_credits": 10000000, "used_credits": 1500000, "remaining_credits": 8500000}
        });
        let windows = parse_mimo(&value);
        assert_eq!(windows.len(), 1);
        assert!((windows[0].remaining_fraction - 0.85).abs() < 1e-9);
        assert_eq!(windows[0].duration, Duration::from_secs(365 * 86400));
        assert_eq!(
            windows[0].reset_at.unwrap().to_string(),
            "2027-09-21T23:59:59Z"
        );
    }

    #[test]
    fn zhipu_reads_percentage_and_absolute_counters() {
        let value = json!({
            "code": 200,
            "data": {
                "level": "pro",
                "limits": [
                    {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 70, "nextResetTime": 4070908800000i64},
                    {"type": "TOKENS_LIMIT", "unit": 6, "number": 1, "usage": 1000, "currentValue": 250, "nextResetTime": 4070908800000i64}
                ]
            }
        });
        let windows = parse_zhipu(&value);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].duration, SESSION);
        assert!((windows[0].remaining_fraction - 0.3).abs() < 1e-9);
        assert_eq!(windows[1].duration, WEEK);
        assert!((windows[1].remaining_fraction - 0.75).abs() < 1e-9);
    }

    #[test]
    fn an_ended_window_is_dropped() {
        let value = json!({
            "config": {},
            "usage": {"limit": "100", "remaining": "50", "resetTime": "2020-01-08T00:00:00Z"},
            "limits": []
        });
        let windows: Vec<UsageWindow> = parse_kimi(&value)
            .into_iter()
            .filter_map(QuotaWindow::into_usage_window)
            .collect();
        assert!(windows.is_empty());
    }
}
