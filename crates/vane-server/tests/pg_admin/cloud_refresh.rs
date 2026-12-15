use super::*;
use vane_cloud::{
    account::{QuotaParams, RateLimits},
    quota::{BreakerState, Domain},
};
use vane_db::PgCredentialStore;
use vane_server::AccountDirectory;

async fn policy(app: &vane_server::App, account: AccountId, seconds: u64) {
    let limits = RateLimits::from_params(QuotaParams {
        sync_cooldown_secs: seconds,
        ..QuotaParams::DEFAULT
    })
    .unwrap();
    accounts::set_limits(&app.pool, account, limits)
        .await
        .unwrap();
    let info = vane_server::PgAccountDirectory::new(app.pool.clone())
        .info(account)
        .await
        .unwrap();
    app.governor
        .configure_versioned(account, info.quota_revision(), info.limits());
}

async fn expire(app: &vane_server::App, account: AccountId) {
    let store = PgCredentialStore::new(app.pool.clone(), app.key.clone());
    let stored = store.load(account).await.unwrap();
    store
        .store_refreshed(account, stored.token_version(), &creds("EXPIRED", "RT", -1))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore]
async fn cancelled_proactive_refresh_retains_both_cooldowns() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = create_account(&fx.app, "refresh-refusal").await;
        policy(&fx.app, account, 317).await;
        expire(&fx.app, account).await;
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        *fx.storage.refresh_release.lock().unwrap() = Some(release.clone());
        fx.storage.on_refresh({
            let entered = entered.clone();
            move || entered.notify_one()
        });
        fx.storage
            .queue_refresh(Err(DriverErrorKind::RefreshThrottled.into()));
        let source = fx.app.engine.creds.clone();
        let caller = tokio::spawn(async move { source.load(account).await });
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        release.add_permits(1);
        assert!(
            until(
                || async {
                    accounts::quota_state(&pool, account)
                        .await
                        .unwrap()
                        .is_some_and(|row| row.refresh_cooldown_until.is_some())
                },
                Duration::from_secs(5)
            )
            .await
        );
        let row = accounts::quota_state(&pool, account)
            .await
            .unwrap()
            .unwrap();
        let state = fx.app.governor.breaker_state(account, Domain::Sync);
        let factor = fx.app.governor.factor(account, Domain::Sync);
        policy(&fx.app, account, 1800).await;
        let again = fx.app.engine.creds.load(account).await;
        fx.app.shutdown(Duration::from_secs(2)).await;
        assert!(
            row.sync_cooldown_until.is_some(),
            "refresh refusal lost sync deadline after caller cancellation"
        );
        assert_eq!(state, BreakerState::Open);
        assert_eq!(factor, 1.0);
        assert_eq!(
            row.refresh_cooldown_until.unwrap() - row.sync_cooldown_until.unwrap(),
            time::Duration::seconds(600 - 317)
        );
        assert!(row.playback_cooldown_until.is_none());
        assert!(again.is_err());
        assert_eq!(fx.storage.refresh_calls(), 1);

        let Fixture {
            app: previous,
            env,
            storage,
            _dir,
            _wire,
            tag: _,
        } = fx;
        let open115 = previous.open115.clone();
        drop(previous);
        let restarted = bootstrap_app_with_services(
            env,
            open115,
            storage.clone(),
            Some(Arc::new(vane_server::events::EventService::with_client(
                vane_drivers::open115::events::EventClient::with_bases(
                    &_wire.uri(),
                    &_wire.uri(),
                    &_wire.uri(),
                )
                .unwrap(),
            ))),
            None,
        )
        .await;
        vane_server::library::suspend_for_test(&restarted).await;
        assert!(restarted.engine.creds.load(account).await.is_err());
        assert_eq!(
            restarted.governor.breaker_state(account, Domain::Sync),
            BreakerState::Open
        );
        assert_eq!(restarted.governor.factor(account, Domain::Sync), 1.0);
        let after = accounts::quota_state(&pool, account)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.refresh_cooldown_until, row.refresh_cooldown_until);
        assert_eq!(after.sync_cooldown_until, row.sync_cooldown_until);
        assert_eq!(storage.refresh_calls(), 1);
        restarted.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}

#[tokio::test]
#[ignore]
async fn refusal_storage_failure_retries_fixed_pair_without_another_refresh() {
    event_cases::with_event_database(|pool| async move {
        let (fx, _wire) = fixture_with(&pool, |wire| Box::pin(mount_instant_flow(wire))).await;
        vane_server::library::suspend_for_test(&fx.app).await;
        let account = create_account(&fx.app, "failed-refusal").await;
        policy(&fx.app, account, 317).await;
        expire(&fx.app, account).await;
        sqlx::query("ALTER TABLE account_quota_states ADD CONSTRAINT fixture_refusal_failure CHECK (refresh_cooldown_until IS NULL)").execute(&pool).await.unwrap();
        fx.storage.queue_refresh(Err(DriverErrorKind::RefreshThrottled.into()));
        assert!(fx.app.engine.creds.load(account).await.is_err());
        let observed = fx.app.governor.observe_cooldowns(account);
        fx.app.governor.align_cooldowns(observed, None, None);
        assert_eq!(fx.app.governor.breaker_state(account, Domain::Sync), BreakerState::Open);
        assert!(fx.app.governor.pending_cooldowns(account).is_empty(), "generic sinks must not see a paired refresh incident");
        assert_eq!(fx.app.governor.flush_cooldowns(&vane_server::PgAccountDirectory::new(pool.clone())).await, 0);
        let before = accounts::quota_state(&pool, account).await.unwrap();
        assert!(before.is_none_or(|row| row.sync_cooldown_until.is_none() && row.refresh_cooldown_until.is_none()), "atomic failure committed one deadline");
        let token_before = accounts::get(&pool, account).await.unwrap().unwrap().token_version;
        policy(&fx.app, account, 1800).await;
        assert!(fx.app.engine.creds.load(account).await.is_err());
        assert_eq!(fx.storage.refresh_calls(), 1);
        sqlx::query("ALTER TABLE account_quota_states DROP CONSTRAINT fixture_refusal_failure").execute(&pool).await.unwrap();
        assert!(fx.app.engine.creds.load(account).await.is_err());
        let row = accounts::quota_state(&pool, account).await.unwrap().unwrap();
        assert_eq!(row.refresh_cooldown_until.unwrap() - row.sync_cooldown_until.unwrap(), time::Duration::seconds(600 - 317));
        assert_eq!(accounts::get(&pool, account).await.unwrap().unwrap().token_version, token_before);
        assert_eq!(fx.app.governor.factor(account, Domain::Sync), 1.0);
        assert_eq!(fx.storage.refresh_calls(), 1);
        fx.app.shutdown(Duration::from_secs(2)).await;

        // PostgreSQL stores timestamps at microsecond precision.
        let playback = now().replace_microsecond(123_456).unwrap() + time::Duration::hours(1);
        let snapshot = serde_json::json!({"fixture":"must-survive"});
        accounts::set_playback_cooldown(&pool, account, Some(playback)).await.unwrap();
        accounts::update_window_snapshot(&pool, account, &snapshot).await.unwrap();
        let account_before = accounts::get(&pool, account).await.unwrap().unwrap();
        accounts::extend_refresh_refusal(&pool, account, row.refresh_cooldown_until.unwrap() - time::Duration::seconds(10), row.sync_cooldown_until.unwrap() - time::Duration::seconds(10)).await.unwrap();
        let after = accounts::quota_state(&pool, account).await.unwrap().unwrap();
        let account_after = accounts::get(&pool, account).await.unwrap().unwrap();
        assert_eq!(after.refresh_cooldown_until, row.refresh_cooldown_until);
        assert_eq!(after.sync_cooldown_until, row.sync_cooldown_until);
        assert_eq!(after.playback_cooldown_until, Some(playback));
        assert_eq!(after.window_snapshot, snapshot);
        assert_eq!(account_after.token_version, account_before.token_version);
        assert_eq!(account_after.quota_revision, account_before.quota_revision);
        assert_eq!(account_after.credentials_enc, account_before.credentials_enc);
    }).await;
}
