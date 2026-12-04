//! Durable revision for the authorization-bearing proxy routing snapshot.

use sqlx::PgConnection;

use crate::error::{DbError, Result};

/// Read the current revision inside the caller's snapshot transaction.
pub async fn revision_in_tx(conn: &mut PgConnection) -> Result<u64> {
    let revision: i64 =
        sqlx::query_scalar("SELECT revision FROM route_config_state WHERE singleton = TRUE")
            .fetch_one(&mut *conn)
            .await?;
    u64::try_from(revision).map_err(|_| DbError::invariant("route config revision is negative"))
}
