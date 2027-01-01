//! AI providers the person set up, and what the AI used: the settings
//! screen's lists and the month's spend. Keys are never here.

use std::time::{Duration, SystemTime};

use rusqlite::params;

use crate::{Error, Result, Store, seconds, time};

/// Where a provider's key is read from when a request is made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFrom {
    /// The macOS Keychain, under the app's AI service and the vendor.
    Keychain,
    /// The vendor's usual environment variable, read at launch.
    Environment,
    /// No key: a server on this Mac, or Bedrock's AWS profile.
    None,
}

impl KeyFrom {
    const fn key(self) -> &'static str {
        match self {
            Self::Keychain => "keychain",
            Self::Environment => "environment",
            Self::None => "none",
        }
    }

    fn from_key(key: &str) -> Result<Self> {
        match key {
            "keychain" => Ok(Self::Keychain),
            "environment" => Ok(Self::Environment),
            "none" => Ok(Self::None),
            other => Err(Error::Unreadable(
                format!("an AI key kept in “{other}”").into_boxed_str(),
            )),
        }
    }
}

/// Which of two models answers, once the person has a cheaper one beside
/// the one they chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// The cheaper first, and the other where it isn't sure.
    First,
    /// The one they chose, always.
    Stronger,
    /// The cheaper, always.
    Cheaper,
}

impl Tier {
    const fn key(self) -> &'static str {
        match self {
            Self::First => "first",
            Self::Stronger => "stronger",
            Self::Cheaper => "cheaper",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Self::First, Self::Stronger, Self::Cheaper]
            .into_iter()
            .find(|tier| tier.key() == key)
    }
}

/// A provider's last check that passed.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub at: SystemTime,
    /// The model it asked, as `vendor/model`.
    pub model: Box<str>,
    /// The reply, as the provider gave it.
    pub reply: Box<str>,
    pub elapsed: Duration,
    pub cost_usd: Option<f64>,
}

/// A provider the person set up.
#[derive(Debug, Clone, PartialEq)]
pub struct AiProvider {
    /// rig's vendor id, such as `anthropic`.
    pub vendor: Box<str>,
    pub key_from: KeyFrom,
    /// Where requests go, when not the vendor's usual address.
    pub address: Option<Box<str>>,
    pub checked: Option<Check>,
}

/// One request the AI made, as its reply reported it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AiUse<'a> {
    pub at: SystemTime,
    /// The job's key, such as `answers`.
    pub job: &'a str,
    /// The model, as `vendor/model`.
    pub model: &'a str,
    pub tokens_in: Option<u64>,
    /// Those of `tokens_in` the provider had kept, which cost a fraction.
    pub tokens_cached: Option<u64>,
    pub tokens_out: Option<u64>,
    pub cost_usd: Option<f64>,
}

/// What one job used over a span. Requests without a price (local models,
/// unlisted ones) count, at no cost; tokens a reply didn't report, as none.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct JobSpend {
    /// The job's key, such as `answers`.
    pub job: Box<str>,
    pub requests: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub usd: f64,
}

/// What the AI used over a span, per job, in job-key order.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AiSpend {
    pub by_job: Vec<JobSpend>,
}

impl AiSpend {
    /// The whole span's cost.
    #[must_use]
    pub fn total_usd(&self) -> f64 {
        self.by_job.iter().map(|job| job.usd).sum()
    }

    /// What `job` used, if it was used at all.
    #[must_use]
    pub fn job(&self, job: &str) -> Option<&JobSpend> {
        self.by_job.iter().find(|spend| &*spend.job == job)
    }
}

/// A token count as SQLite stores it; one past `i64` (never seen) as none.
fn tokens(count: Option<u64>) -> Option<i64> {
    count.and_then(|count| i64::try_from(count).ok())
}

impl Store {
    /// The providers set up, by vendor.
    pub fn ai_providers(&self) -> Result<Vec<AiProvider>> {
        let mut statement = self.db.prepare(
            "SELECT vendor, key_from, address, checked_at, check_model, check_reply, check_ms, check_usd
               FROM ai_provider ORDER BY added_at, vendor",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
                row.get::<_, Option<f64>>(7)?,
            ))
        })?;
        rows.map(|row| {
            let (vendor, key_from, address, at, model, reply, ms, usd) = row?;
            let checked = match (at, model) {
                (Some(at), Some(model)) => Some(Check {
                    at: time(at),
                    model: model.into_boxed_str(),
                    reply: reply.unwrap_or_default().into_boxed_str(),
                    elapsed: Duration::from_millis(
                        ms.and_then(|ms| u64::try_from(ms).ok()).unwrap_or(0),
                    ),
                    cost_usd: usd,
                }),
                _ => None,
            };
            Ok(AiProvider {
                vendor: vendor.into_boxed_str(),
                key_from: KeyFrom::from_key(&key_from)?,
                address: address.map(String::into_boxed_str),
                checked,
            })
        })
        .collect()
    }

    /// Sets up `vendor`, or changes it, with the check it just passed.
    pub fn keep_ai_provider(
        &self,
        vendor: &str,
        key_from: KeyFrom,
        address: Option<&str>,
        check: &Check,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO ai_provider
                 (vendor, key_from, address, checked_at, check_model, check_reply, check_ms, check_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (vendor) DO UPDATE SET
                 key_from = excluded.key_from, address = excluded.address,
                 checked_at = excluded.checked_at, check_model = excluded.check_model,
                 check_reply = excluded.check_reply, check_ms = excluded.check_ms,
                 check_usd = excluded.check_usd",
            params![
                vendor,
                key_from.key(),
                address,
                seconds(check.at),
                &*check.model,
                &*check.reply,
                i64::try_from(check.elapsed.as_millis()).unwrap_or(i64::MAX),
                check.cost_usd,
            ],
        )?;
        Ok(())
    }

    /// Removes `vendor`, and every job's choice of one of its models.
    /// Returns whether it was set up.
    pub fn forget_ai_provider(&mut self, vendor: &str) -> Result<bool> {
        let tx = self.db.transaction()?;
        let removed = tx.execute("DELETE FROM ai_provider WHERE vendor = ?1", [vendor])?;
        tx.execute(
            "DELETE FROM setting WHERE (key LIKE 'ai.job.%' OR key LIKE 'ai.first.%') \
             AND value LIKE ?1 ESCAPE '\\'",
            [format!(
                "{}/%",
                vendor
                    .replace('\\', "\\\\")
                    .replace('%', "\\%")
                    .replace('_', "\\_")
            )],
        )?;
        tx.commit()?;
        Ok(removed > 0)
    }

    /// The model `job` uses, as `vendor/model`, if one was chosen.
    pub fn ai_job_model(&self, job: &str) -> Result<Option<Box<str>>> {
        self.setting(&format!("ai.job.{job}"))
    }

    /// Chooses `model` (`vendor/model`) for `job`.
    pub fn set_ai_job_model(&self, job: &str, model: &str) -> Result<()> {
        self.set_setting(&format!("ai.job.{job}"), model)
    }

    /// Whether a cheaper model is beside `job`'s, and which of the two
    /// answers: `None` until the person turns it on. One this version
    /// doesn't know is as if off.
    pub fn ai_tier(&self, job: &str) -> Result<Option<Tier>> {
        let kept = self.setting(&format!("ai.tier.{job}"))?;
        Ok(kept.as_deref().and_then(Tier::from_key))
    }

    /// Turns it on for `job`, or off with `None`.
    pub fn set_ai_tier(&self, job: &str, tier: Option<Tier>) -> Result<()> {
        let key = format!("ai.tier.{job}");
        match tier {
            Some(tier) => self.set_setting(&key, tier.key()),
            None => self.forget_setting(&key),
        }
    }

    /// The cheaper model picked for `job`, as `vendor/model`.
    pub fn ai_first_model(&self, job: &str) -> Result<Option<Box<str>>> {
        self.setting(&format!("ai.first.{job}"))
    }

    pub fn set_ai_first_model(&self, job: &str, model: &str) -> Result<()> {
        self.set_setting(&format!("ai.first.{job}"), model)
    }

    /// The monthly limit in USD, if one was set.
    pub fn ai_limit_usd(&self) -> Result<Option<f64>> {
        Ok(self
            .setting("ai.limit_usd")?
            .and_then(|value| value.parse::<f64>().ok())
            .filter(|limit| limit.is_finite() && *limit >= 0.0))
    }

    pub fn set_ai_limit_usd(&self, limit: f64) -> Result<()> {
        self.set_setting("ai.limit_usd", &limit.to_string())
    }

    /// No monthly limit: AI may spend without one.
    pub fn clear_ai_limit_usd(&self) -> Result<()> {
        self.db
            .execute("DELETE FROM setting WHERE key = 'ai.limit_usd'", [])?;
        Ok(())
    }

    /// Records one request the AI made.
    pub fn ai_used(&self, used: &AiUse<'_>) -> Result<()> {
        self.db.execute(
            "INSERT INTO ai_use (at, job, model, tokens_in, tokens_cached, tokens_out, cost_usd)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                seconds(used.at),
                used.job,
                used.model,
                tokens(used.tokens_in),
                tokens(used.tokens_cached),
                tokens(used.tokens_out),
                used.cost_usd,
            ],
        )?;
        Ok(())
    }

    /// What the AI used from `since` on.
    pub fn ai_spend_since(&self, since: SystemTime) -> Result<AiSpend> {
        let mut statement = self.db.prepare(
            "SELECT job, count(*), coalesce(sum(tokens_in), 0), coalesce(sum(tokens_out), 0),
                    coalesce(sum(cost_usd), 0)
               FROM ai_use WHERE at >= ?1 GROUP BY job ORDER BY job",
        )?;
        let rows = statement.query_map([seconds(since)], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, f64>(4)?,
            ))
        })?;
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        let by_job = rows
            .map(|row| {
                let (job, requests, tokens_in, tokens_out, usd) = row?;
                Ok(JobSpend {
                    job: job.into_boxed_str(),
                    requests: count(requests),
                    tokens_in: count(tokens_in),
                    tokens_out: count(tokens_out),
                    usd,
                })
            })
            .collect::<Result<_>>()?;
        Ok(AiSpend { by_job })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_provider_still_had_is_counted_apart() {
        let store = Store::open_in_memory().unwrap();
        for cached in [Some(4_000), None] {
            let used = AiUse {
                at: SystemTime::now(),
                job: "answers",
                model: "anthropic/claude-sonnet-5-5",
                tokens_in: Some(6_000),
                tokens_cached: cached,
                tokens_out: Some(500),
                cost_usd: None,
            };
            store.ai_used(&used).unwrap();
        }
        let (told, cached): (i64, i64) = store
            .db
            .query_row(
                "SELECT sum(tokens_in), sum(tokens_cached) FROM ai_use",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((told, cached), (12_000, 4_000));
    }
}
