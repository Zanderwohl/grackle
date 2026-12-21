pub mod google;
pub mod steam;

use crate::store::Provider;

/// A public profile URL built from a provider's stable subject, when supported.
pub trait ProviderProfile {
    fn profile_url(self, subject: &str) -> Option<String>;
}

impl ProviderProfile for Provider {
    fn profile_url(self, subject: &str) -> Option<String> {
        match self {
            Self::Steam => steam::profile_url(subject),
            Self::Google | Self::Playtest => None,
        }
    }
}
