//! Organizer wire states; each value has one business-owned definition.

vane_core::str_enum! {
    /// Organizer audit mode; cloud execution is protocol-gated.
    pub enum OrganizerRunMode { DryRun => "DRY_RUN", Execute => "EXECUTE" }
}
vane_core::str_enum! {
    /// Organizer run lifecycle.
    pub enum OrganizerRunStatus {
        Planned => "PLANNED", Running => "RUNNING", Completed => "COMPLETED",
        Partial => "PARTIAL", PausedRateLimit => "PAUSED_RATE_LIMIT", Failed => "FAILED",
    }
}

vane_core::str_enum! {
    /// The provider environment is fixed when a preview is consumed.
    pub enum OrganizerExecutionEnvironment { Offline => "OFFLINE", Open115 => "OPEN115" }
}
vane_core::str_enum! {
    /// Organizer journal lifecycle; independent of immutable dry-run records.
    pub enum OrganizerExecutionStatus {
        Pending => "PENDING", Running => "RUNNING", Completed => "COMPLETED",
        Cancelled => "CANCELLED", PausedRateLimit => "PAUSED_RATE_LIMIT",
        NeedsReview => "NEEDS_REVIEW", Failed => "FAILED",
    }
}
vane_core::str_enum! {
    /// A dispatch is durable before HTTP; uncertain writes are never reset blindly.
    pub enum OrganizerStepStatus {
        Pending => "PENDING", InFlight => "IN_FLIGHT", Received => "RECEIVED", Verified => "VERIFIED",
        Refused => "REFUSED",
    }
}
vane_core::str_enum! {
    /// Closing the remaining plan preserves verified effects and releases claims.
    pub enum OrganizerDispositionKind { AbandonRemaining => "abandon_remaining" }
}
vane_core::str_enum! {
    /// Delivery of a verified archive to an existing targeted sync task.
    pub enum OrganizerSyncStatus {
        Pending => "PENDING", Accepted => "ACCEPTED", Skipped => "SKIPPED",
        NoMatch => "NO_MATCH", NeedsReview => "NEEDS_REVIEW",
    }
}
