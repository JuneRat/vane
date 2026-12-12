//! Cloud account and task lifecycle wire values.

vane_core::str_enum! {
    /// `accounts.status` (database.md §2.1).
    pub enum AccountStatus {
        /// Credentials valid and usable.
        Active => "ACTIVE",
        /// User interaction is required to re-authorize the account.
        ReauthRequired => "REAUTH_REQUIRED",
        /// Administratively disabled; never contacted.
        Disabled => "DISABLED",
    }
}

vane_core::str_enum! {
    /// Cloud download task state; independent of Vane synchronization runs.
    pub enum OfflineTaskStatus {
        /// Waiting for upstream allocation.
        Pending => "PENDING",
        /// Download in progress at the netdisk.
        Downloading => "DOWNLOADING",
        /// The netdisk reports success.
        Completed => "COMPLETED",
        /// The netdisk reports failure.
        Failed => "FAILED",
        /// Missing or newly introduced upstream state.
        Unknown => "UNKNOWN",
    }
}

vane_core::str_enum! {
    /// Task records that can be cleared while retaining their source files.
    pub enum OfflineClearScope {
        /// Completed task records.
        Completed => "COMPLETED",
        /// Failed task records.
        Failed => "FAILED",
    }
}

vane_core::str_enum! {
    /// `accounts.ip_scope` — cache-key isolation granularity for CDN links.
    pub enum IpScope {
        /// One cache entry per `(account, play_key, ua)`.
        Global => "GLOBAL",
        /// Additionally isolated by IP family (IPv4 vs IPv6).
        IpFamily => "IP_FAMILY",
        /// Additionally isolated by exact client IP.
        ClientIp => "CLIENT_IP",
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::*;
    #[test]
    fn lifecycle_values_roundtrip_and_reject_unknown() {
        for v in AccountStatus::ALL {
            assert_eq!(v.as_str().parse::<AccountStatus>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<AccountStatus>().is_err());
        for v in OfflineTaskStatus::ALL {
            assert_eq!(v.as_str().parse::<OfflineTaskStatus>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<OfflineTaskStatus>().is_err());
        for v in OfflineClearScope::ALL {
            assert_eq!(v.as_str().parse::<OfflineClearScope>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<OfflineClearScope>().is_err());
        for v in IpScope::ALL {
            assert_eq!(v.as_str().parse::<IpScope>().unwrap(), *v);
            assert_eq!(v.to_string(), v.as_str());
        }
        assert!("unknown".parse::<IpScope>().is_err());
    }
}
