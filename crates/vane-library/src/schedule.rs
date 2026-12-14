//! UTC cron identities and coalescing. Adapters persist the cursor atomically
//! with admission; no clock, database or network is owned by this module.
use chrono::{DateTime, Utc};
use cron::Schedule;
use uuid::Uuid;

use crate::{Error, Request};

pub fn normalize(field: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    CronSchedule::parse_field(field, trimmed).map(|schedule| schedule.expression)
}

/// A normalized expression and its parsed UTC schedule for one poll.
pub struct CronSchedule {
    expression: String,
    schedule: Schedule,
}

impl CronSchedule {
    pub fn parse(raw: &str) -> Result<Self, Error> {
        Self::parse_field("cron", raw.trim()).map_err(|_| Error::Invalid)
    }

    fn parse_field(field: &str, trimmed: &str) -> Result<Self, String> {
        if trimmed.len() > 256 {
            return Err(format!("{field} exceeds 256 bytes"));
        }
        let normalized = match trimmed.split_whitespace().count() {
            5 => format!("0 {trimmed}"),
            6 | 7 => trimmed.to_owned(),
            n => return Err(format!("{field} must have 5, 6 or 7 fields (got {n})")),
        };
        if normalized.len() > 256 {
            return Err(format!("{field} exceeds 256 bytes"));
        }
        let schedule = normalized
            .parse::<Schedule>()
            .map_err(|_| format!("invalid {field}"))?;
        Ok(Self {
            expression: normalized,
            schedule,
        })
    }

    pub fn expression(&self) -> &str {
        &self.expression
    }

    /// Strictly after now, without enumerating missed intervals.
    pub fn next_after(&self, now: i64) -> Result<Option<i64>, Error> {
        let now = DateTime::<Utc>::from_timestamp(now, 0).ok_or(Error::Invalid)?;
        Ok(self.schedule.after(&now).next().map(|t| t.timestamp()))
    }

    pub fn trigger(self, generation: Uuid, due_at: i64) -> Result<Trigger, Error> {
        if generation.is_nil() || due_at < 1 || self.next_after(due_at - 1)? != Some(due_at) {
            return Err(Error::Invalid);
        }
        Ok(Trigger {
            generation,
            expression: self.expression,
            due_at,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(try_from = "TriggerWire")]
pub struct Trigger {
    generation: Uuid,
    expression: String,
    due_at: i64,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TriggerWire {
    generation: Uuid,
    expression: String,
    due_at: i64,
}
impl TryFrom<TriggerWire> for Trigger {
    type Error = Error;
    fn try_from(w: TriggerWire) -> Result<Self, Error> {
        Self::new(w.generation, w.expression, w.due_at)
    }
}
impl Trigger {
    pub fn new(generation: Uuid, expression: String, due_at: i64) -> Result<Self, Error> {
        let schedule = CronSchedule::parse(&expression)?;
        if schedule.expression() != expression {
            return Err(Error::Invalid);
        }
        schedule.trigger(generation, due_at)
    }
    pub fn generation(&self) -> Uuid {
        self.generation
    }
    pub fn expression(&self) -> &str {
        &self.expression
    }
    pub fn due_at(&self) -> i64 {
        self.due_at
    }
    pub fn key(&self) -> String {
        format!("cron:{}:{}", self.generation, self.due_at)
    }
}

#[async_trait::async_trait]
pub trait Store: Send + Sync {
    /// Initialize/reset the durable cursor, or atomically accept its oldest
    /// overdue trigger and advance to the next future time. Busy/capacity retain
    /// the cursor. The current binding is captured within that same transaction.
    async fn poll(&self, task: Uuid, revision: &str, now: i64) -> Result<Option<Request>, Error>;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overdue_intervals_coalesce_and_identity_survives_serialization() {
        let schedule = CronSchedule::parse("*/5 * * * *").unwrap();
        let expression = schedule.expression().to_owned();
        let due = schedule.next_after(1_800_000_000).unwrap().unwrap();
        let trigger = Trigger::new(Uuid::now_v7(), expression.clone(), due).unwrap();
        let restored: Trigger =
            serde_json::from_value(serde_json::to_value(&trigger).unwrap()).unwrap();
        assert_eq!(trigger, restored);
        assert_eq!(trigger.key(), restored.key());
        let next = schedule.next_after(due + 3601).unwrap().unwrap();
        assert!(next > due + 3601);
        assert_eq!(schedule.next_after(next - 1).unwrap(), Some(next));
        assert!(Trigger::new(trigger.generation(), expression, due + 1).is_err());
    }
    #[test]
    fn persisted_triggers_require_canonical_text_and_an_exact_due_time() {
        let generation = Uuid::now_v7();
        let schedule = CronSchedule::parse("  */5 * * * *  ").unwrap();
        let due = schedule.next_after(1_800_000_000).unwrap().unwrap();
        let trigger = schedule.trigger(generation, due).unwrap();
        assert_eq!(trigger.expression(), "0 */5 * * * *");
        for expr in ["*/5 * * * *", " 0 */5 * * * *", ""] {
            assert!(Trigger::new(generation, expr.into(), due).is_err());
        }
        assert!(
            CronSchedule::parse(trigger.expression())
                .unwrap()
                .trigger(generation, due + 1)
                .is_err()
        );
    }

    #[test]
    fn exhausted_schedule_and_invalid_restore() {
        assert_eq!(
            CronSchedule::parse("0 0 0 1 1 * 2020")
                .unwrap()
                .next_after(1_800_000_000)
                .unwrap(),
            None
        );
        let invalid = serde_json::json!({"generation":Uuid::nil(),"expression":"* * * * * *","due_at":1_800_000_000});
        assert!(serde_json::from_value::<Trigger>(invalid).is_err());
    }
    #[test]
    fn five_field_cron_is_normalised_and_invalid_expressions_are_refused() {
        assert_eq!(
            normalize("cron_expr", "*/30 * * * *").unwrap(),
            "0 */30 * * * *"
        );
        assert_eq!(
            normalize("cron_expr", "  0 5 * * * *  ").unwrap(),
            "0 5 * * * *"
        );
        assert_eq!(
            normalize("cron_expr", "0 0 3 1 * * 2027").unwrap(),
            "0 0 3 1 * * 2027"
        );
        assert_eq!(normalize("cron_expr", "   ").unwrap(), "", "blank clears");
        let err = normalize("cron_expr", "every tuesday").unwrap_err();
        assert!(err.contains("5, 6 or 7 fields"), "{err}");
        let err = normalize("cron_expr", "* * * *").unwrap_err();
        assert!(err.contains("5, 6 or 7 fields"), "{err}");
        let err = normalize("cron_expr", "99 * * * * *").unwrap_err();
        assert!(err.contains("invalid cron_expr"), "{err}");
        let err = normalize("cron_expr", "0 0 3 * * 8").unwrap_err();
        assert!(err.contains("invalid cron_expr"), "{err}");
    }

    #[test]
    fn cron_errors_name_the_field_being_validated() {
        // The same grammar serves two columns; a 400 must point at the key
        // the client actually sent.
        let err = normalize("incremental_cron_expr", "* * * *").unwrap_err();
        assert!(
            err.contains("incremental_cron_expr must have 5, 6 or 7 fields"),
            "{err}"
        );
        assert!(!err.contains("invalid cron_expr"), "{err}");
        let err = normalize("incremental_cron_expr", "99 * * * * *").unwrap_err();
        assert!(err.contains("invalid incremental_cron_expr"), "{err}");
        // The string "cron_expr" is a substring of "incremental_cron_expr",
        // so assert on the word boundary too.
        assert!(!err.contains("invalid cron_expr "), "{err}");
        assert!(!err.contains(" cron_expr "), "{err}");
    }
}
