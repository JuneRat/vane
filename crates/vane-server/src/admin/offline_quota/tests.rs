use super::*;
use serde_json::json;

#[test]
fn quota_cache_preserves_success_on_failure_and_limits_all_refresh_attempts() {
    let now = Instant::now();
    let mut cached = Cached::default();
    assert!(cached.due(false, now));
    cached.attempted = Some(now);
    cached.complete(Ok(serde_json::from_value(json!({
        "count": "18446744073709551615", "used": 0, "surplus": null,
        "package": [{"name": "测试配额", "count": 0, "expire_info": [
            {"surplus": 0, "expire_time": 0}, {"expire_time": 18446744073709551615u64},
            {"surplus": "10", "expire_time": "1796342400"}
        ]}]
    }))
    .unwrap()));
    let success = serde_json::to_value(&cached.snapshot).unwrap();
    assert_eq!(success["quota"]["count"], "18446744073709551615");
    assert_eq!(success["quota"]["used"], "0");
    assert!(success["quota"]["surplus"].is_null());
    let details = &success["quota"]["package"][0]["expire_info"];
    assert!(details[0]["expires_at"].is_null());
    assert!(details[1]["expires_at"].is_null());
    assert!(details[2]["expires_at"].as_str().unwrap().ends_with('Z'));
    assert!(!cached.due(true, now + Duration::from_secs(59)));
    assert!(cached.due(true, now + Duration::from_secs(60)));
    assert!(!cached.due(false, now + Duration::from_secs(299)));
    assert!(cached.due(false, now + Duration::from_secs(300)));

    let later = now + Duration::from_secs(60);
    cached.attempted = Some(later);
    cached.complete(Err(ApiError::internal("SECRET UPSTREAM BODY")));
    let failed = serde_json::to_value(&cached.snapshot).unwrap();
    assert_eq!(failed["quota"], success["quota"]);
    assert_eq!(failed["updated_at"], success["updated_at"]);
    assert!(!failed.to_string().contains("SECRET"));
    for manual in [false, true] {
        assert!(!cached.due(manual, later + Duration::from_secs(59)));
        assert!(cached.due(manual, later + Duration::from_secs(60)));
    }
    cached.complete(Ok(serde_json::from_value(
        json!({"count":0,"used":0,"surplus":0,"package":[]}),
    )
    .unwrap()));
    assert!(cached.snapshot.error.is_none());
    assert_eq!(cached.snapshot.quota.unwrap().surplus.as_deref(), Some("0"));
}
