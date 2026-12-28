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
    /// Usually the 5-hour window. An account may have only one window, and Codex may
    /// report the weekly one here: go by `window_duration_mins`, not by the slot.
    pub primary: Option<Window>,
    /// Usually the weekly window.
    pub secondary: Option<Window>,
    pub ordinary_usage_allowed: Option<bool>,
    pub rate_limit_reached_type: Option<String>,
}

/// `None` when the account has no such window (null or left out).
fn window(v: &Value, name: &str) -> Result<Option<Window>> {
    let Some(w) = v.get(name).filter(|w| !w.is_null()) else {
        return Ok(None);
    };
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
    Ok(Some(Window {
        used_percent: used,
        window_duration_mins: mins,
        resets_at: resets,
    }))
}

impl RateLimits {
    pub fn from_value(v: &Value) -> Result<Self> {
        let rl = v.get("rateLimits").unwrap_or(v);
        let (primary, secondary) = (window(rl, "primary")?, window(rl, "secondary")?);
        // With no window there is no telling whether the account is limited.
        if primary.is_none() && secondary.is_none() {
            bail!("Codex reported no usage window for this account");
        }
        Ok(Self {
            primary,
            secondary,
            ordinary_usage_allowed: v
                .get("ordinaryUsageAllowed")
                .and_then(Value::as_bool),
            rate_limit_reached_type: rl
                .get("rateLimitReachedType")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }

    fn windows(&self) -> impl Iterator<Item = &Window> {
        self.primary.iter().chain(&self.secondary)
    }

    /// Conservative gate: every window below 100, no reached type, and
    /// ordinaryUsageAllowed (if present) is not false.
    pub fn can_fire(&self) -> bool {
        self.windows().all(|w| w.used_percent < 100.0)
            && self.rate_limit_reached_type.is_none()
            && self.ordinary_usage_allowed != Some(false)
    }

    /// When the relevant window has reset. Normally the shorter (5-hour) window; the
    /// weekly one only binds when it is exhausted, a limit type is reported, or it is
    /// the only one. A schedule created while usage is healthy still targets the next
    /// reset, so it starts from a fresh window.
    pub fn binding_reset_epoch(&self) -> i64 {
        let latest = |all: bool| {
            self.windows().filter(|w| all || w.used_percent >= 100.0).map(|w| w.resets_at).max()
        };
        latest(false)
            .or_else(|| self.rate_limit_reached_type.as_ref().and_then(|_| latest(true)))
            .or_else(|| self.windows().min_by_key(|w| w.window_duration_mins).map(|w| w.resets_at))
            .unwrap_or_default()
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
        assert_eq!(t.timestamp(), rl.primary.as_ref().unwrap().resets_at + 120);
        let rl = RateLimits::from_value(&sample(0.0, 100.0, None)).unwrap();
        let t = rl.gate_at(2);
        assert_eq!(t.timestamp(), rl.secondary.as_ref().unwrap().resets_at + 120);
        let rl = RateLimits::from_value(&sample(100.0, 10.0, None)).unwrap();
        let t = rl.gate_at(2);
        assert_eq!(t.timestamp(), rl.primary.as_ref().unwrap().resets_at + 120);
    }

    #[test]
    fn an_account_with_only_a_weekly_window_works() {
        // As reported by accounts with no 5-hour limit: weekly in the first slot.
        let weekly = |used: f64, slot: &str, other: &str| {
            json!({"rateLimits": {
                slot: {"usedPercent": used, "windowDurationMins": 10080, "resetsAt": 2000600000},
                other: null,
                "rateLimitReachedType": null
            }})
        };
        for (slot, other) in [("primary", "secondary"), ("secondary", "primary")] {
            let rl = RateLimits::from_value(&weekly(40.0, slot, other)).unwrap();
            assert!(rl.can_fire());
            assert_eq!(rl.gate_at(2).timestamp(), 2000600000 + 120);
            let rl = RateLimits::from_value(&weekly(100.0, slot, other)).unwrap();
            assert!(!rl.can_fire());
            assert_eq!(rl.gate_at(2).timestamp(), 2000600000 + 120);
        }
        // Left out altogether reads the same as null.
        let v = json!({"rateLimits": {"primary": {"usedPercent": 1, "windowDurationMins": 10080, "resetsAt": 5}}});
        assert!(RateLimits::from_value(&v).unwrap().secondary.is_none());
    }

    #[test]
    fn the_shorter_window_is_the_next_reset_whichever_slot_it_is_in() {
        let mut v = sample(10.0, 20.0, None);
        let rl = v["rateLimits"].as_object_mut().unwrap();
        let (p, s) = (rl["primary"].take(), rl["secondary"].take());
        rl.insert("primary".into(), s);
        rl.insert("secondary".into(), p);
        assert_eq!(RateLimits::from_value(&v).unwrap().binding_reset_epoch(), 2000000000);
    }

    #[test]
    fn no_window_at_all_is_an_error_never_a_go() {
        let v = json!({"ordinaryUsageAllowed": true, "rateLimits": {"primary": null, "secondary": null}});
        assert!(RateLimits::from_value(&v).is_err());
    }

    #[test]
    fn rejects_out_of_range() {
        assert!(RateLimits::from_value(&sample(101.0, 0.0, None)).is_err());
    }
}
