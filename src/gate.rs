use anyhow::{bail, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub used_percent: f64,
    pub window_duration_mins: i64,
    pub resets_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RateLimits {
    pub primary: Window,
    pub secondary: Window,
    pub ordinary_usage_allowed: Option<bool>,
    pub rate_limit_reached_type: Option<String>,
}

fn window(v: &Value, name: &str) -> Result<Window> {
    let w = v
        .get(name)
        .ok_or_else(|| anyhow::anyhow!("rate limits missing `{name}`"))?;
    let used = w
        .get("usedPercent")
        .and_then(Value::as_f64)
        .ok_or_else(|| anyhow::anyhow!("`{name}.usedPercent` missing"))?;
    let mins = w
        .get("windowDurationMins")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow::anyhow!("`{name}.windowDurationMins` missing"))?;
    let resets = w
        .get("resetsAt")
        .and_then(Value::as_i64)
        .ok_or_else(|| anyhow::anyhow!("`{name}.resetsAt` missing"))?;
    if !(0.0..=100.0).contains(&used) {
        bail!("`{name}.usedPercent` out of range: {used}");
    }
    Ok(Window {
        used_percent: used,
        window_duration_mins: mins,
        resets_at: resets,
    })
}

impl RateLimits {
    pub fn from_value(v: &Value) -> Result<Self> {
        let rl = v.get("rateLimits").unwrap_or(v);
        Ok(Self {
            primary: window(rl, "primary")?,
            secondary: window(rl, "secondary")?,
            ordinary_usage_allowed: v
                .get("ordinaryUsageAllowed")
                .and_then(Value::as_bool),
            rate_limit_reached_type: rl
                .get("rateLimitReachedType")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    /// Conservative gate: both windows below 100, no reached type, and
    /// ordinaryUsageAllowed (if present) is not false.
    pub fn can_fire(&self) -> bool {
        self.primary.used_percent < 100.0
            && self.secondary.used_percent < 100.0
            && self.rate_limit_reached_type.is_none()
            && self.ordinary_usage_allowed != Some(false)
    }

    /// When the relevant window has reset. Normally the 5-hour (primary) window;
    /// the weekly (secondary) window only binds when it is exhausted or a limit
    /// type is reported. A schedule created while usage is healthy still targets
    /// the next 5-hour reset, so it starts from a fresh window.
    pub fn binding_reset_epoch(&self) -> i64 {
        let mut resets = Vec::new();
        if self.primary.used_percent >= 100.0 {
            resets.push(self.primary.resets_at);
        }
        if self.secondary.used_percent >= 100.0 {
            resets.push(self.secondary.resets_at);
        }
        if resets.is_empty() {
            if self.rate_limit_reached_type.is_some() {
                resets.push(self.primary.resets_at.max(self.secondary.resets_at));
            } else {
                resets.push(self.primary.resets_at);
            }
        }
        resets.into_iter().max().unwrap_or(self.primary.resets_at)
    }

    pub fn gate_at(&self, margin_min: i64) -> DateTime<Utc> {
        let now = Utc::now();
        DateTime::<Utc>::from_timestamp(self.binding_reset_epoch(), 0)
            .unwrap_or(now)
            .max(now)
            + Duration::minutes(margin_min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample(primary: f64, secondary: f64, reached: Option<&str>) -> Value {
        json!({
            "ordinaryUsageAllowed": true,
            "rateLimits": {
                "primary": {"usedPercent": primary, "windowDurationMins": 300, "resetsAt": 2000000000},
                "secondary": {"usedPercent": secondary, "windowDurationMins": 10080, "resetsAt": 2000600000},
                "rateLimitReachedType": reached,
                "planType": "plus"
            }
        })
    }

    #[test]
    fn parses_and_gates() {
        let rl = RateLimits::from_value(&sample(0.0, 96.0, None)).unwrap();
        assert!(rl.can_fire());
        let rl = RateLimits::from_value(&sample(100.0, 10.0, None)).unwrap();
        assert!(!rl.can_fire());
        let rl = RateLimits::from_value(&sample(0.0, 0.0, Some("primary"))).unwrap();
        assert!(!rl.can_fire());
    }

    #[test]
    fn gate_targets_primary_unless_secondary_binds() {
        let rl = RateLimits::from_value(&sample(0.0, 96.0, None)).unwrap();
        let t = rl.gate_at(2);
        assert_eq!(t.timestamp(), rl.primary.resets_at + 120);
        let rl = RateLimits::from_value(&sample(0.0, 100.0, None)).unwrap();
        let t = rl.gate_at(2);
        assert_eq!(t.timestamp(), rl.secondary.resets_at + 120);
        let rl = RateLimits::from_value(&sample(100.0, 10.0, None)).unwrap();
        let t = rl.gate_at(2);
        assert_eq!(t.timestamp(), rl.primary.resets_at + 120);
    }

    #[test]
    fn rejects_out_of_range() {
        assert!(RateLimits::from_value(&sample(101.0, 0.0, None)).is_err());
    }
}
