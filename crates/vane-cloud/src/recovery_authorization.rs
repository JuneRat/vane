//! Checked evidence of explicit reauthorization in one held recovery epoch.
use crate::account::UserIdentity;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use vane_core::ids::AccountId;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum AuthorizationError {
    #[error("recovery authorization evidence is invalid")]
    Invalid,
    #[error("recovery authorization no longer matches the current binding")]
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationSnapshot {
    pub version: u32,
    pub epoch: Uuid,
    pub account_id: Uuid,
    pub auth_session_id: Uuid,
    pub token_version: String,
    pub user_id: String,
    pub credential_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authorization {
    snapshot: AuthorizationSnapshot,
    token_version: u64,
}

pub fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Authorization {
    pub fn restore(snapshot: AuthorizationSnapshot) -> Result<Self, AuthorizationError> {
        let token_version = snapshot
            .token_version
            .parse::<u64>()
            .map_err(|_| AuthorizationError::Invalid)?;
        if snapshot.version != 1
            || snapshot.epoch.is_nil()
            || snapshot.account_id.is_nil()
            || snapshot.auth_session_id.is_nil()
            || !(1..=i64::MAX as u64).contains(&token_version)
            || token_version.to_string() != snapshot.token_version
            || !valid_digest(&snapshot.credential_digest)
        {
            return Err(AuthorizationError::Invalid);
        }
        UserIdentity::parse(&snapshot.user_id).map_err(|_| AuthorizationError::Invalid)?;
        Ok(Self {
            snapshot,
            token_version,
        })
    }
    pub fn snapshot(&self) -> &AuthorizationSnapshot {
        &self.snapshot
    }
    pub fn account_id(&self) -> AccountId {
        AccountId::from_uuid(self.snapshot.account_id)
    }
    pub fn token_version(&self) -> u64 {
        self.token_version
    }
    pub fn matches_current(
        &self,
        epoch: Uuid,
        account: AccountId,
        version: u64,
        session: Option<Uuid>,
        user: &str,
        credential_digest: &str,
    ) -> Result<(), AuthorizationError> {
        let s = &self.snapshot;
        if s.epoch != epoch
            || s.account_id != account.as_uuid()
            || self.token_version != version
            || session != Some(s.auth_session_id)
            || s.user_id != user
            || s.credential_digest != credential_digest
        {
            return Err(AuthorizationError::Changed);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    fn snapshot() -> AuthorizationSnapshot {
        AuthorizationSnapshot {
            version: 1,
            epoch: Uuid::now_v7(),
            account_id: Uuid::now_v7(),
            auth_session_id: Uuid::now_v7(),
            token_version: "9007199254740993".into(),
            user_id: "90071992547409931234".into(),
            credential_digest: "a".repeat(64),
        }
    }
    #[test]
    fn authorization_restoration_preserves_large_string_identities_and_rejects_invalid_evidence() {
        let s = snapshot();
        let a = Authorization::restore(s.clone()).unwrap();
        assert_eq!(a.snapshot(), &s);
        assert_eq!(a.token_version(), 9007199254740993);
        for field in [
            "version", "epoch", "account", "session", "zero", "leading", "max", "user", "digest",
        ] {
            let mut bad = s.clone();
            match field {
                "version" => bad.version = 2,
                "epoch" => bad.epoch = Uuid::nil(),
                "account" => bad.account_id = Uuid::nil(),
                "session" => bad.auth_session_id = Uuid::nil(),
                "zero" => bad.token_version = "0".into(),
                "leading" => bad.token_version = "01".into(),
                "max" => bad.token_version = "9223372036854775808".into(),
                "user" => bad.user_id = "1e10".into(),
                "digest" => bad.credential_digest = "A".repeat(64),
                _ => unreachable!(),
            }
            assert_eq!(
                Authorization::restore(bad).unwrap_err(),
                AuthorizationError::Invalid,
                "{field}"
            );
        }
        let mut extra = serde_json::to_value(s).unwrap();
        extra["token"] = serde_json::json!("must not be accepted");
        assert!(serde_json::from_value::<AuthorizationSnapshot>(extra).is_err());
    }
    #[test]
    fn current_eligibility_requires_the_exact_epoch_session_version_identity_and_ciphertext() {
        let s = snapshot();
        let a = Authorization::restore(s.clone()).unwrap();
        let check = |s: &AuthorizationSnapshot, session| {
            a.matches_current(
                s.epoch,
                AccountId::from_uuid(s.account_id),
                s.token_version.parse().unwrap(),
                session,
                &s.user_id,
                &s.credential_digest,
            )
        };
        assert_eq!(check(&s, Some(s.auth_session_id)), Ok(()));
        assert_eq!(check(&s, None), Err(AuthorizationError::Changed));
        for field in ["epoch", "account", "session", "version", "user", "digest"] {
            let mut bad = s.clone();
            match field {
                "epoch" => bad.epoch = Uuid::now_v7(),
                "account" => bad.account_id = Uuid::now_v7(),
                "session" => bad.auth_session_id = Uuid::now_v7(),
                "version" => bad.token_version = "9007199254740994".into(),
                "user" => bad.user_id = "90071992547409931235".into(),
                "digest" => bad.credential_digest = "b".repeat(64),
                _ => unreachable!(),
            }
            assert_eq!(
                check(&bad, Some(bad.auth_session_id)),
                Err(AuthorizationError::Changed),
                "{field}"
            );
        }
    }
}
