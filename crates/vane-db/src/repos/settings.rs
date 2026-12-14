//! Global application settings; notification credentials use sealed envelopes.
use crate::{DbError, error::Result};
use sqlx::PgPool;

/// Notification values are encrypted; never format raw setting values.
pub struct PolicyRow {
    pub id: uuid::Uuid,
    pub kind: vane_core::operator::PolicyKind,
    pub value: String,
}

pub async fn policies_in_tx(conn: &mut sqlx::PgConnection) -> Result<Vec<PolicyRow>> {
    let rows: Vec<(uuid::Uuid, String, String)> = sqlx::query_as(
        "SELECT id, key, value FROM application_settings WHERE key = ANY($1::varchar[]) ORDER BY key",
    )
    .bind(vane_core::operator::PolicyKind::ALL.map(|kind| kind.as_str()).to_vec())
    .fetch_all(conn).await?;
    rows.into_iter()
        .map(|(id, key, value)| {
            let kind = vane_core::operator::PolicyKind::ALL
                .into_iter()
                .find(|kind| kind.as_str() == key)
                .ok_or_else(|| DbError::invariant("unknown operator policy key"))?;
            Ok(PolicyRow { id, kind, value })
        })
        .collect()
}

/// Serialize policy writes with the revision trigger, then compare this
/// setting's UUID. Changing another policy does not invalidate an editor.
/// The new UUID also binds a freshly encrypted notification envelope.
pub async fn set_policy(
    pool: &PgPool,
    kind: vane_core::operator::PolicyKind,
    expected: Option<uuid::Uuid>,
    replacement: Option<(uuid::Uuid, String)>,
) -> Result<bool> {
    replace_setting(pool, kind.as_str(), expected, replacement).await
}

const NAS_KEY: &str = "nas_address";

pub async fn nas_address(conn: &mut sqlx::PgConnection) -> Result<Option<(uuid::Uuid, String)>> {
    Ok(
        sqlx::query_as("SELECT id,value FROM application_settings WHERE key=$1")
            .bind(NAS_KEY)
            .fetch_optional(conn)
            .await?,
    )
}

pub async fn set_nas_address(
    pool: &PgPool,
    expected: Option<uuid::Uuid>,
    replacement: (uuid::Uuid, String),
) -> Result<bool> {
    replace_setting(pool, NAS_KEY, expected, Some(replacement)).await
}

async fn replace_setting(
    pool: &PgPool,
    key: &str,
    expected: Option<uuid::Uuid>,
    replacement: Option<(uuid::Uuid, String)>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT revision FROM route_config_state WHERE singleton = TRUE FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let current: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM application_settings WHERE key = $1")
            .bind(key)
            .fetch_optional(&mut *tx)
            .await?;
    if current != expected {
        return Ok(false);
    }
    if let Some((id, value)) = replacement {
        sqlx::query("INSERT INTO application_settings(id,key,value) VALUES ($1,$2,$3) ON CONFLICT(key) DO UPDATE SET id=EXCLUDED.id,value=EXCLUDED.value,updated_at=now()")
            .bind(id).bind(key).bind(value).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM application_settings WHERE key = $1")
            .bind(key)
            .execute(&mut *tx)
            .await?;
    }
    // NAS addresses participate in the same snapshot but are not policy trigger keys.
    if key == NAS_KEY {
        sqlx::query("UPDATE route_config_state SET revision=revision+1 WHERE singleton=TRUE")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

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

/// Organizer provider credentials are sealed by the server with this row UUID.
pub async fn organizer_ai(pool: &PgPool) -> Result<Option<(uuid::Uuid, String)>> {
    Ok(
        sqlx::query_as("SELECT id,value FROM application_settings WHERE key='organizer_ai'")
            .fetch_optional(pool)
            .await?,
    )
}
pub async fn set_organizer_ai(
    pool: &PgPool,
    expected: Option<uuid::Uuid>,
    replacement: Option<(uuid::Uuid, String)>,
) -> Result<bool> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT revision FROM route_config_state WHERE singleton=TRUE FOR UPDATE")
        .execute(&mut *tx)
        .await?;
    let current: Option<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM application_settings WHERE key='organizer_ai'")
            .fetch_optional(&mut *tx)
            .await?;
    if current != expected {
        return Ok(false);
    }
    if let Some((id, value)) = replacement {
        sqlx::query("INSERT INTO application_settings(id,key,value) VALUES($1,'organizer_ai',$2) ON CONFLICT(key) DO UPDATE SET id=EXCLUDED.id,value=EXCLUDED.value,updated_at=now()").bind(id).bind(value).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM application_settings WHERE key='organizer_ai'")
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(true)
}

const ORGANIZER_WRITE: &str = "organizer_write";

pub async fn organizer_write(pool: &PgPool) -> Result<(Option<uuid::Uuid>, bool)> {
    let row: Option<(uuid::Uuid, String)> =
        sqlx::query_as("SELECT id,value FROM application_settings WHERE key=$1")
            .bind(ORGANIZER_WRITE)
            .fetch_optional(pool)
            .await?;
    Ok(row.map_or((None, false), |(id, value)| (Some(id), value == "true")))
}

pub async fn set_organizer_write(
    pool: &PgPool,
    expected: Option<uuid::Uuid>,
    enabled: bool,
) -> Result<bool> {
    replace_setting(
        pool,
        ORGANIZER_WRITE,
        expected,
        Some((uuid::Uuid::now_v7(), enabled.to_string())),
    )
    .await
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
