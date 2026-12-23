//! Live quota priority in the core which owns the cloud governor. Independent
//! of persistent task claims: paused/crashed executions must not block polling.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Clone, Default)]
pub(crate) struct ActiveAccounts(Arc<Mutex<BTreeMap<Uuid, usize>>>);

pub(super) struct Priority {
    active: ActiveAccounts,
    account: Uuid,
}

impl ActiveAccounts {
    pub(super) fn enter(&self, account: Uuid) -> Priority {
        *self
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(account)
            .or_default() += 1;
        Priority {
            active: self.clone(),
            account,
        }
    }
    pub(crate) fn contains(&self, account: Uuid) -> bool {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&account)
    }
    pub(crate) fn snapshot(&self) -> Vec<Uuid> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .copied()
            .collect()
    }
}

impl Drop for Priority {
    fn drop(&mut self) {
        let mut accounts = self.active.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = accounts.get_mut(&self.account) {
            *count -= 1;
            if *count == 0 {
                accounts.remove(&self.account);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_releases_only_its_own_account_priority() {
        let active = ActiveAccounts::default();
        let a = Uuid::now_v7();
        let b = Uuid::now_v7();
        let first = active.enter(a);
        let second = active.enter(a);
        let task = tokio::spawn(async move {
            let _guard = second;
            std::future::pending::<()>().await;
        });
        drop(first);
        assert!(active.contains(a));
        assert!(!active.contains(b));
        let other = active.enter(b);
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_eq!(active.snapshot(), vec![b]);
        drop(other);
        assert!(active.snapshot().is_empty());
    }
}
