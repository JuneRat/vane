//! Compose optional services with the registered storage driver. A storage override
//! replaces reads for that kind, never the independently configured write transport.
use crate::App;
use serde::Serialize;
use std::sync::Arc;
use vane_core::enums::DriverKind;
use vane_drivers::{
    DriverCapabilities, DriverRegistry, Open115Driver, StorageDriver, downloads::CloudDownloads,
};

pub mod drive115 {
    pub mod auth_sessions;
    pub mod combined_auth;
    pub mod events;
    pub(super) mod organizer;
}
use drive115::organizer::OrganizerAdapter;

#[derive(Default)]
pub(crate) struct Provider<'a> {
    storage: Option<DriverCapabilities>,
    pub(crate) downloads: Option<&'a dyn CloudDownloads>,
    pub(crate) organizer: Option<OrganizerAdapter<'a>>,
    pub(crate) device: Option<&'a Arc<Open115Driver>>,
    pub(crate) events: Option<&'a vane_drivers::drive115::web::WebClient>,
}

/// Supported operations, independent of login status, quotas and write authorization.
#[derive(Default, Serialize, Debug, PartialEq, Eq)]
pub(crate) struct Capabilities {
    pub sync: bool,
    pub incremental: bool,
    pub profile: bool,
    pub device_login: bool,
    pub combined_login: bool,
    pub events: bool,
    pub offline_download: bool,
    pub organizer: bool,
    pub create_directory: bool,
}

impl Provider<'_> {
    pub fn capabilities(&self) -> Capabilities {
        let Some(storage) = self.storage else {
            return Capabilities::default();
        };
        Capabilities {
            sync: storage.paginated_listing,
            incremental: storage.paginated_listing && storage.supports_incremental(),
            profile: true,
            device_login: self.device.is_some(),
            combined_login: self.device.is_some() && self.events.is_some(),
            events: self.events.is_some(),
            offline_download: self.downloads.is_some(),
            organizer: self.organizer.is_some(),
            create_directory: self.organizer.is_some(),
        }
    }
}

fn registered(drivers: &DriverRegistry, name: &str) -> Option<(DriverKind, DriverCapabilities)> {
    let kind = name.parse().ok()?;
    Some((kind, drivers.get(kind)?.capabilities()))
}

impl App {
    pub(crate) fn provider(&self, name: &str) -> Provider<'_> {
        let Some((kind, storage)) = registered(&self.drivers, name) else {
            return Provider::default();
        };
        let mut provider = Provider {
            storage: Some(storage),
            ..Default::default()
        };
        if kind == self.open115.kind() {
            provider.device = Some(&self.open115);
            provider.downloads = Some(self.open115.as_ref());
            if storage.ancestor_chain && storage.paginated_listing {
                provider.events = Some(&self.web115);
                provider.organizer = Some(OrganizerAdapter(&self.open115));
            }
        }
        provider
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_or_unregistered_storage_grants_nothing() {
        let mut registry = DriverRegistry::empty();
        assert!(registered(&registry, "115").is_none());
        registry.register(Arc::new(Open115Driver::new().unwrap()));
        assert!(registered(&registry, "115").is_some());
        assert!(registered(&registry, "other").is_none());
        assert_eq!(Provider::default().capabilities(), Capabilities::default());
    }

    #[test]
    fn basic_login_does_not_require_a_web_session() {
        let driver = Arc::new(Open115Driver::new().unwrap());
        let provider = Provider {
            storage: Some(driver.capabilities()),
            device: Some(&driver),
            downloads: Some(driver.as_ref()),
            organizer: Some(OrganizerAdapter(&driver)),
            ..Default::default()
        };
        let caps = provider.capabilities();
        assert!(caps.device_login && caps.sync && caps.incremental && caps.profile);
        assert!(caps.organizer && caps.offline_download);
        assert!(!caps.events && !caps.combined_login);
    }

    #[test]
    fn directory_access_does_not_grant_optional_services() {
        let storage = DriverCapabilities {
            paginated_listing: true,
            download_url_ua_bound: false,
            search_by_sha1: false,
            flat_recent_listing: true,
            ancestor_chain: false,
        };
        let provider = Provider {
            storage: Some(storage),
            ..Default::default()
        };
        assert_eq!(
            provider.capabilities(),
            Capabilities {
                sync: true,
                profile: true,
                ..Default::default()
            }
        );
    }
}
