//! OpenSUI notification formatting, dispatch, and private calendar feeds.

pub mod alerts;
pub mod error;
pub mod ics_feed;
pub mod line;

pub use alerts::{
    diff_deep_link, format_redacted_alert, needs_you_deep_link, AlertEvent, AlertKind,
    RedactedAlert, WebhookDispatcher,
};
pub use error::{NotifyError, NotifyResult};
pub use ics_feed::{
    generate_private_ics_feed, generate_private_ics_feed_with_warnings, IcsEventStatus,
    IcsFeedOutput, IcsFeedWarning, IcsRoutineEvent,
};
