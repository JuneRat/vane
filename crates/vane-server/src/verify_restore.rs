//! Recovery-only entry point. Opening a pool does not migrate or bootstrap the app.

use std::{env, path::PathBuf};
use vane_core::operator::PolicyKind;
use vane_core::{
    crypto::{MasterKey, RowAad, load_existing_master_key},
    ids::AccountId,
};
use vane_db::repos::{accounts, events, media_servers, organizer_recovery, settings};
use vane_drivers::open115::events::EventCookie;
use vane_server::operator::Overrides;

pub(super) async fn run() -> Result<(), &'static str> {
    let database = env::var("VANE_DATABASE_URL").map_err(|_| "VANE_DATABASE_URL is required")?;
    let data_dir = PathBuf::from(env::var_os("VANE_DATA_DIR").ok_or("VANE_DATA_DIR is required")?);
    let spec = env::var("VANE_MASTER_KEY").unwrap_or_default();
    let key = load_existing_master_key(Some(&spec), &data_dir)
        .map_err(|_| "cannot read recovery key material")?;
    let pool = vane_db::connect(&database)
        .await
        .map_err(|_| "cannot connect to the restored database")?;
    let accounts = accounts::list_for_restore(&pool)
        .await
        .map_err(|_| "cannot read accounts")?;
    let servers = media_servers::list(&pool)
        .await
        .map_err(|_| "cannot read media servers")?;
    let cookies = events::cookie_envelopes(&pool)
        .await
        .map_err(|_| "cannot read event source credentials")?;
    let has_settings: bool =
        sqlx::query_scalar("SELECT to_regclass('public.application_settings') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .map_err(|_| "cannot inspect restored settings")?;
    let policies = if has_settings {
        let mut conn = pool
            .acquire()
            .await
            .map_err(|_| "cannot read restored settings")?;
        settings::policies_in_tx(&mut conn)
            .await
            .map_err(|_| "cannot read restored settings")?
    } else {
        Vec::new()
    };
    let notification_count = policies
        .iter()
        .filter(|row| row.kind == PolicyKind::Notifications)
        .count();
    let counts = (
        accounts.len(),
        servers.len(),
        cookies.len(),
        notification_count,
    );
    for account in accounts {
        account
            .into_domain(&key)
            .map_err(|_| "account credential or record is invalid")?;
    }
    for server in servers {
        server
            .into_domain(&key)
            .map_err(|_| "media server credential or record is invalid")?;
    }
    for (account, envelope) in cookies {
        verify_event_cookie(&key, AccountId::from_uuid(account), &envelope)?;
    }
    Overrides::decode(policies, &key)
        .map_err(|_| "operator policy credential or record is invalid")?;
    if counts == (0, 0, 0, 0) {
        return Err("no stored credentials available to verify the key");
    }
    vane_db::repos::recovery::verify_restore(&pool)
        .await
        .map_err(|_| "recovery admission record is invalid")?;
    vane_db::repos::credential_recovery_authorizations::verify_restore(&pool)
        .await
        .map_err(|_| "recovery authorization audit is invalid")?;
    let catalogue = vane_cloud::recovery_journal::Catalogue::new(
        vane_db::repos::credential_recovery_dispositions::catalogue(&pool)
            .await
            .map_err(|_| "credential recovery audit is invalid")?,
    )
    .map_err(|_| "credential recovery catalogue is invalid")?;
    let journal_count = vane_server::token::verify_journal_readonly_with_catalogue(
        &data_dir,
        std::sync::Arc::new(key),
        catalogue,
    )
    .map_err(|_| "credential recovery files are invalid")?;
    vane_db::repos::library_intent_recovery::verify_restore(&pool)
        .await
        .map_err(|_| "local intent recovery audit is invalid")?;
    vane_db::repos::sync_tasks::verify_lifecycle(&pool)
        .await
        .map_err(|_| "resource retirement record is invalid")?;
    vane_db::repos::library_requests::verify_restore(&pool)
        .await
        .map_err(|_| "library request recovery record is invalid")?;
    vane_db::repos::library_observations::verify_restore(&pool)
        .await
        .map_err(|_| "library observation recovery record is invalid")?;
    let has_grants: bool =
        sqlx::query_scalar("SELECT to_regclass('public.proxy_grants') IS NOT NULL")
            .fetch_one(&pool)
            .await
            .map_err(|_| "proxy grant verification failed")?;
    if has_grants {
        vane_db::repos::proxy_grants::list(&pool)
            .await
            .map_err(|_| "proxy grant record is invalid")?;
    }
    let organizer = organizer_recovery::verify(&pool)
        .await
        .map_err(|_| "organizer recovery record or binding is invalid")?;
    println!(
        "Credentials verified: {} accounts, {} media servers, {} event sources, {} notification settings",
        counts.0, counts.1, counts.2, counts.3
    );
    if journal_count > 0 {
        println!(
            "Credential recovery files verified: {journal_count} pending accounts (not replayed)"
        );
    }
    if !organizer.is_empty() {
        println!(
            "Organizer records verified: {} rules, {} previews, {} executions, {} checkpoints, {} controls, {} completions, {} sync requests",
            organizer
                .get("organizer_rules")
                .copied()
                .unwrap_or_default(),
            organizer.get("organizer_runs").copied().unwrap_or_default(),
            organizer
                .get("organizer_executions")
                .copied()
                .unwrap_or_default(),
            organizer
                .get("organizer_execution_checkpoints")
                .copied()
                .unwrap_or_default(),
            organizer
                .get("organizer_execution_controls")
                .copied()
                .unwrap_or_default(),
            organizer
                .get("organizer_sync_completions")
                .copied()
                .unwrap_or_default(),
            organizer
                .get("organizer_sync_requests")
                .copied()
                .unwrap_or_default()
        );
    }
    Ok(())
}

fn verify_event_cookie(
    key: &MasterKey,
    account: AccountId,
    envelope: &[u8],
) -> Result<(), &'static str> {
    let invalid = "event source credential or record is invalid";
    let bytes = key
        .open(envelope, &RowAad::EventCookie(account))
        .map_err(|_| invalid)?;
    let cookie = String::from_utf8(bytes).map_err(|_| invalid)?;
    EventCookie::new(&cookie).map_err(|_| invalid)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vane_core::crypto::Argon2Params;

    const COOKIE: &[u8] = b"UID=123_A1; CID=drill-cid; SEID=drill-seid; KID=drill-kid";

    #[test]
    fn cookie_recovery_checks_key_mode_identity_and_tampering_without_leaking_secrets() {
        let account = AccountId::generate();
        for key in [
            MasterKey::from_high_entropy([42; 32]),
            MasterKey::from_passphrase("drill", &[7; 16], Argon2Params::fast_for_tests()).unwrap(),
        ] {
            let mut envelope = key.seal(COOKIE, &RowAad::EventCookie(account)).unwrap();
            assert_eq!(verify_event_cookie(&key, account, &envelope), Ok(()));
            let wrong_row = AccountId::generate();
            assert_eq!(
                verify_event_cookie(&key, wrong_row, &envelope),
                Err("event source credential or record is invalid")
            );
            let wrong_key = MasterKey::from_high_entropy([99; 32]);
            assert!(verify_event_cookie(&wrong_key, account, &envelope).is_err());
            envelope[30] ^= 1;
            assert_eq!(
                verify_event_cookie(&key, account, &envelope),
                Err("event source credential or record is invalid")
            );
            let wrong_aad = key.seal(COOKIE, &RowAad::Account(account)).unwrap();
            assert!(verify_event_cookie(&key, account, &wrong_aad).is_err());
            for invalid in [b"not a cookie".as_slice(), &[255]] {
                let envelope = key.seal(invalid, &RowAad::EventCookie(account)).unwrap();
                assert!(verify_event_cookie(&key, account, &envelope).is_err());
            }
        }
    }
}
