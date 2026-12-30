//! Quotas on the agent client protocol and in Gemini's final stream result.
//! A plain HTTP 429, short throttling, and a busy model are not evidence
//! that the user's allowance was spent.
use super::{MAX_WAIT_MS, Provider, Timestamp, Value};

fn instant(value: &Value) -> Option<u64> {
    let stamp: Timestamp = value.as_str()?.parse().ok()?;
    u64::try_from(stamp.as_millisecond()).ok()
}

/// A protobuf RetryInfo delay, rounded up so a fraction is never lost.
fn wait(value: &Value) -> Option<u64> {
    let text = value.as_str()?.strip_suffix('s')?;
    let (whole, part) = match text.split_once('.') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (text, ""),
    };
    if whole.is_empty()
        || !whole.bytes().all(|b| b.is_ascii_digit())
        || part.len() > 9
        || !part.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let seconds = whole.parse::<u64>().ok()?;
    seconds
        .checked_add(u64::from(part.bytes().any(|b| b != b'0')))?
        .checked_mul(1000)
}

pub(super) fn limit(provider: Provider, error: &Value, now: u64) -> Option<Option<u64>> {
    // Authentication failures have their own sign-in button.
    if error["code"] == -32000 {
        return None;
    }
    let reset = match provider {
        Provider::Gemini => gemini(error, now)?,
        Provider::Copilot => {
            let data = &error["data"];
            let quota = data["errorType"] == "quota"
                || data["errorType"] == "rate_limit"
                    && data["errorCode"] == "user_weekly_rate_limited";
            if !quota || data["eligibleForAutoSwitch"] == true {
                return None;
            }
            instant(&data["resetsAt"]).or_else(|| instant(&data["resetDate"]))
        }
        _ => return None,
    };
    Some(reset.filter(|&at| at > now && at - now <= MAX_WAIT_MS))
}

fn gemini(error: &Value, now: u64) -> Option<Option<u64>> {
    // Gemini can put the provider's JSON inside the protocol's details or message.
    let detail = &error["data"]["details"];
    let said = detail.as_str().or_else(|| error["message"].as_str());
    let nested: Option<Value> = said
        .filter(|s| s.trim_start().starts_with('{') && s.len() <= 64 * 1024)
        .and_then(|s| serde_json::from_str(s).ok());
    let body = match &nested {
        Some(value) if value["error"].is_object() => &value["error"],
        Some(value) => value,
        None if detail.is_object() => detail,
        None if error["data"]["details"].is_array() => &error["data"],
        None => error,
    };
    let details = || body["details"].as_array().into_iter().flatten();
    let typed = |kind: &str| details().find(|d| d["@type"] == kind);
    let info = typed("type.googleapis.com/google.rpc.ErrorInfo");
    let reason = info.and_then(|i| i["reason"].as_str());
    if reason.is_some_and(|r| r != "QUOTA_EXHAUSTED") {
        return None;
    }
    let violation = typed("type.googleapis.com/google.rpc.QuotaFailure");
    let daily = violation.is_some_and(|d| {
        d["violations"].as_array().into_iter().flatten().any(|v| {
            v["quotaId"]
                .as_str()
                .is_some_and(|name| name.contains("Daily") || name.contains("PerDay"))
        })
    });
    let message = if nested.is_none() && detail.is_string() {
        said
    } else {
        body["message"].as_str().or(said)
    };
    if !daily
        && reason.is_none()
        && message != Some("You have exhausted your daily quota on this model.")
    {
        return None;
    }
    let reported = info.and_then(|i| {
        let metadata = &i["metadata"];
        instant(&metadata["quotaResetTimeStamp"])
            .or_else(|| instant(&metadata["quotaResetTimestamp"]))
    });
    let after = typed("type.googleapis.com/google.rpc.RetryInfo")
        .and_then(|d| wait(&d["retryDelay"]))
        .and_then(|delay| now.checked_add(delay));
    Some(reported.or(after))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: u64 = 1_800_000_000_000;

    #[test]
    fn only_typed_gemini_quota_failures_have_a_retry_time() {
        let known = |error: Value| limit(Provider::Gemini, &error, NOW);
        let quota =
            json!({"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"QUOTA_EXHAUSTED"});
        let retry =
            json!({"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1234.1s"});
        let response = json!({"error":{"code":429,"details":[quota,retry]}});
        let expected = Some(Some(NOW + 1_235_000));
        assert_eq!(known(response["error"].clone()), expected);
        assert_eq!(
            known(json!({"code":-32603,"data":{"details":response.to_string()}})),
            expected
        );
        let daily = json!({"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":"RequestsPerDay"}]});
        assert_eq!(known(json!({"details":[daily]})), Some(None));
        assert_eq!(
            known(json!({"message":"You have exhausted your daily quota on this model."})),
            Some(None)
        );
        for reason in [
            "RATE_LIMIT_EXCEEDED",
            "MODEL_CAPACITY_EXHAUSTED",
            "INSUFFICIENT_G1_CREDITS_BALANCE",
        ] {
            let mut other = quota.clone();
            other["reason"] = reason.into();
            assert_eq!(known(json!({"details":[other,retry]})), None);
        }
        assert_eq!(
            known(json!({"code":429,"message":"Rate limit exceeded. Try again later."})),
            None
        );
        assert_eq!(known(json!({"code":-32000,"details":[quota,retry]})), None);
        assert_eq!(known(json!({"details":[retry]})), None);
        let invalid =
            json!({"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"1.s"});
        assert_eq!(known(json!({"details":[quota,invalid]})), Some(None));
        assert_eq!(wait(&json!("1s")), Some(1000));
        assert_eq!(wait(&json!("1.000000001s")), Some(2000));
        for bad in [
            "",
            "1m",
            "-1s",
            "1.s",
            ".9s",
            "4.5.4s",
            "1.1234567890s",
            "18446744073709551615s",
        ] {
            assert_eq!(wait(&json!(bad)), None);
        }
    }

    #[test]
    fn copilot_needs_an_explicit_quota_or_weekly_limit() {
        let known = |data: Value| limit(Provider::Copilot, &json!({"data":data}), NOW);
        let stamp = |ms| Timestamp::from_millisecond(ms as i64).unwrap().to_string();
        let quota = json!({"errorType":"quota","resetDate":stamp(NOW+120_000)});
        assert_eq!(known(quota), Some(Some(NOW + 120_000)));
        assert_eq!(
            known(json!({"errorType":"quota","resetDate":stamp(NOW-1)})),
            Some(None)
        );
        assert_eq!(
            known(json!({"errorType":"quota","resetDate":stamp(NOW+MAX_WAIT_MS+1)})),
            Some(None)
        );
        assert_eq!(
            known(json!({"errorType":"rate_limit","errorCode":"user_weekly_rate_limited"})),
            Some(None)
        );
        assert_eq!(
            known(json!({"errorType":"rate_limit","errorCode":"rate_limited"})),
            None
        );
        assert_eq!(known(json!({"errorType":"context_limit"})), None);
    }
}
