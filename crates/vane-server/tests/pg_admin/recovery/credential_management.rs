//! HTTP confirmations, persisted navigation and independent terminal recovery.
use super::*;
use vane_db::repos::credential_recovery_dispositions as receipts;
use vane_server::credential_recovery::pending_count_for_test;

const ACTION: &str = "supersede_by_reauthorization";
async fn phase(
    fx: &Fixture,
    account: AccountId,
    phase: &str,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    admin_call(
        fx.app.clone(),
        "POST",
        &format!("/api/v1/recovery/credentials/{account}/{phase}"),
        Some(TOKEN),
        body,
    )
    .await
}
fn confirm(review: &serde_json::Value) -> serde_json::Value {
    json!({"epoch":review["review"]["epoch"],"evidence_hash":review["evidence_hash"],"action":ACTION,"acknowledge_current_state":true})
}
async fn inventory(fx: &Fixture) -> serde_json::Value {
    let (status, body) = admin_call(
        fx.app.clone(),
        "GET",
        "/api/v1/recovery/credentials",
        Some(TOKEN),
        None,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    body
}
fn originals(fx: &Fixture) -> std::collections::BTreeMap<String, Vec<u8>> {
    std::fs::read_dir(format!("{}/token-recovery", fx.root()))
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            (
                entry.file_name().into_string().unwrap(),
                std::fs::read(entry.path()).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
#[ignore]
async fn recovery_management_phases_require_new_evidence_and_keep_historical_navigation() {
    event_cases::with_event_database(|pool| async move {
        let (fx,account,bytes)=credential_journals::held_pending(&pool).await;
        let listed=inventory(&fx).await;
        assert_eq!(listed["records"],json!([{"account_id":account.as_uuid(),"pending":true,"preparation_id":null,"completion_id":null,"source_count":0,"attempt_count":0}]));
        assert_eq!(phase(&fx,account,"review",None).await.0,409);
        credential_journals::fresh(&pool,&fx,account).await;
        let (status,checked)=phase(&fx,account,"review",None).await;assert_eq!(status,200);
        let stale=confirm(&checked);
        credential_journals::fresh(&pool,&fx,account).await;
        assert_eq!(phase(&fx,account,"prepare",Some(stale)).await.0,409);
        assert!(receipts::catalogue(&pool).await.unwrap().is_empty());
        let (_,checked)=phase(&fx,account,"review",None).await;
        let (status,prepared)=phase(&fx,account,"prepare",Some(confirm(&checked))).await;assert_eq!(status,200,"{prepared}");
        assert!(prepared["receipt_hash"].as_str().unwrap().len()==64);
        let prep=prepared["preparation"]["id"].clone();
        let listed=inventory(&fx).await;assert_eq!(listed["records"][0]["preparation_id"],prep);assert_eq!(listed["records"][0]["source_count"],2);
        let (status,checked)=phase(&fx,account,"copy-review",None).await;assert_eq!(status,200,"{checked}");assert_eq!(checked["actions"],json!(["copy"]));
        let old=confirm(&checked);
        let (status,copied)=phase(&fx,account,"copy",Some(old.clone())).await;assert_eq!(status,200,"{copied}");assert_eq!(copied["attempt"]["ordinal"],0);
        assert_eq!(phase(&fx,account,"copy",Some(old.clone())).await.0,409);
        assert_eq!(phase(&fx,account,"complete",Some(old)).await.0,409);
        let (_,checked)=phase(&fx,account,"copy-review",None).await;assert_eq!(checked["actions"],json!(["complete"]));
        let (status,completed)=phase(&fx,account,"complete",Some(confirm(&checked))).await;assert_eq!(status,200,"{completed}");
        assert_eq!(pending_count_for_test(&fx.app),0);
        let files=originals(&fx);assert_eq!(files[&format!("{account}.pending")],bytes);
        let old_epoch=completed["completion"]["review"]["epoch"].clone();
        let fx=held_restart_with(&pool,fx,Some(Uuid::now_v7())).await;
        let listed=inventory(&fx).await;assert!(listed["accounts"].as_array().unwrap().is_empty());assert_eq!(listed["records"].as_array().unwrap().len(),1);assert_eq!(listed["records"][0]["completion_id"],completed["completion"]["id"]);assert_ne!(listed["epoch"],old_epoch);
        assert_eq!(phase(&fx,account,"settlement-review",Some(json!({"preparation_id":prep}))).await.0,409);
        credential_journals::fresh(&pool,&fx,account).await;
        let (status,checked)=phase(&fx,account,"settlement-review",Some(json!({"preparation_id":prep}))).await;assert_eq!(status,200,"{checked}");assert_eq!(checked["review"]["epoch"],listed["epoch"]);
        let mut body=confirm(&checked);body["preparation_id"]=prep;
        let (status,resumed)=phase(&fx,account,"settle",Some(body)).await;assert_eq!(status,200,"{resumed}");assert_eq!(resumed,completed);
        assert_eq!(originals(&fx),files);assert_eq!(receipts::catalogue(&pool).await.unwrap().len(),1);
        let whole=review(&fx.app).await;assert_eq!(whole["blockers"]["credential_preparations"],0);assert!(whole["blockers"].get("credential_journal").is_none());assert!(!recovery::allowed(&pool).await.unwrap());
        for value in [listed,prepared,copied,completed,checked,resumed] {for secret in ["journal-old-access","journal-old-refresh","fresh-auth-access","fresh-auth-refresh"] {assert!(!value.to_string().contains(secret));}}
        fx.app.shutdown(Duration::from_secs(2)).await;
    }).await;
}

#[tokio::test]
#[ignore]
async fn recovery_management_rejects_missing_ack_bad_actions_paths_and_identity_without_file_effects()
 {
    event_cases::with_event_database(|pool| async move {
        let (fx, account, _) = credential_journals::held_pending(&pool).await;
        credential_journals::fresh(&pool, &fx, account).await;
        let before = originals(&fx);
        let (_, checked) = phase(&fx, account, "review", None).await;
        for endpoint in ["prepare", "copy", "complete", "settle"] {
            let mut body = confirm(&checked);
            if endpoint == "settle" {
                body["preparation_id"] = json!(Uuid::now_v7());
            }
            for token in [None, Some("wrong")] {
                assert_eq!(
                    admin_call(
                        fx.app.clone(),
                        "POST",
                        &format!("/api/v1/recovery/credentials/{account}/{endpoint}"),
                        token,
                        Some(body.clone())
                    )
                    .await
                    .0,
                    401
                );
            }
            let mut bad = body.clone();
            bad["acknowledge_current_state"] = json!(false);
            assert_eq!(phase(&fx, account, endpoint, Some(bad)).await.0, 400);
            let mut bad = body.clone();
            bad["epoch"] = json!(Uuid::nil());
            assert_eq!(phase(&fx, account, endpoint, Some(bad)).await.0, 400);
            let mut bad = body.clone();
            bad["evidence_hash"] = json!("bad");
            assert_eq!(phase(&fx, account, endpoint, Some(bad)).await.0, 400);
            let mut bad = body.clone();
            bad["action"] = json!("delete");
            assert_eq!(phase(&fx, account, endpoint, Some(bad)).await.0, 422);
            let mut bad = body.clone();
            bad["path"] = json!("/data/private.pending");
            assert_eq!(phase(&fx, account, endpoint, Some(bad)).await.0, 422);
        }
        assert_eq!(
            phase(
                &fx,
                account,
                "settlement-review",
                Some(json!({"preparation_id":Uuid::nil()}))
            )
            .await
            .0,
            400
        );
        assert_eq!(
            phase(&fx, AccountId::from_uuid(Uuid::nil()), "copy-review", None)
                .await
                .0,
            400
        );
        *fx.storage.probe_identity.lock().unwrap() = Some("67890".into());
        assert_eq!(
            phase(&fx, account, "prepare", Some(confirm(&checked)))
                .await
                .0,
            409
        );
        assert!(receipts::catalogue(&pool).await.unwrap().is_empty());
        assert_eq!(originals(&fx), before);
        assert_eq!(pending_count_for_test(&fx.app), 1);
        assert!(!recovery::allowed(&pool).await.unwrap());
        fx.app.shutdown(Duration::from_secs(2)).await;
    })
    .await;
}
