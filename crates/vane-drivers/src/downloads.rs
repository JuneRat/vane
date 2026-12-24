//! Optional cloud downloads. Storage-only drivers need not implement this port.
//! Keep the current validated input and response shapes until another protocol needs them.
use crate::DriverError;
pub use crate::drive115::openapi::{
    offline::OfflineQuota,
    offline_tasks::{OfflineAddResult, OfflineLinks, OfflineTaskPage},
};
use vane_cloud::{credentials::Credentials, enums::OfflineClearScope};
use vane_core::ids::OfflineTaskHash;

#[async_trait::async_trait]
pub trait CloudDownloads: Send + Sync {
    async fn offline_quota(&self, creds: &Credentials) -> Result<OfflineQuota, DriverError>;
    async fn offline_tasks(
        &self,
        creds: &Credentials,
        page: u32,
    ) -> Result<OfflineTaskPage, DriverError>;
    async fn offline_add(
        &self,
        creds: &Credentials,
        links: &OfflineLinks,
    ) -> Result<Vec<OfflineAddResult>, DriverError>;
    async fn offline_delete(
        &self,
        creds: &Credentials,
        hash: &OfflineTaskHash,
    ) -> Result<(), DriverError>;
    async fn offline_clear(
        &self,
        creds: &Credentials,
        scope: OfflineClearScope,
    ) -> Result<(), DriverError>;
    /// Only explicitly classified business codes are safe to display as refusals.
    fn rejection(&self, code: u64) -> Option<&'static str>;
}
