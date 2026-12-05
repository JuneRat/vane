//! Global 115 application configuration; no credentials are stored here.
use crate::{DbError, error::Result};
use sqlx::PgPool;

/// Read the saved App ID, validating stored values before use.
pub async fn open115_app_id(pool: &PgPool) -> Result<Option<u64>> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT value FROM application_settings WHERE key = 'open115_app_id'")
            .fetch_optional(pool)
            .await?;
    value.map(|v| parse_app_id(&v)).transpose()
}

/// Require a positive decimal u64, without accepting signs or whitespace.
pub fn parse_app_id(value: &str) -> Result<u64> {
    if !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_digit())
        && let Ok(id) = value.parse::<u64>()
        && id > 0
    {
        return Ok(id);
    }
    Err(DbError::invariant("App ID must be a positive decimal u64"))
}

/// Set the App ID, or remove it to disable new OpenAPI authorizations.
pub async fn set_open115_app_id(pool: &PgPool, value: Option<u64>) -> Result<()> {
    match value {
        Some(id) => {
            let value = id.to_string();
            parse_app_id(&value)?;
            sqlx::query("INSERT INTO application_settings (key, value) VALUES ('open115_app_id', $1) ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()")
                .bind(value).execute(pool).await?;
        }
        None => {
            sqlx::query("DELETE FROM application_settings WHERE key = 'open115_app_id'")
                .execute(pool)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn app_id_is_positive_lossless_decimal() {
        assert_eq!(parse_app_id("18446744073709551615").unwrap(), u64::MAX);
        for value in [
            "",
            "0",
            "-1",
            "+1",
            " 1",
            "1 ",
            "1.0",
            "1e9",
            "18446744073709551616",
        ] {
            assert!(parse_app_id(value).is_err());
        }
    }
}
