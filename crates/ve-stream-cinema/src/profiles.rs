//! The account owns device grants. Each local viewer owns a library.
use ring::digest::{SHA256, digest};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

use crate::{Client, Error, Result};

/// A local viewer, independent of the current Kra session.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Profile {
    pub(super) owner: [u8; 32],
    name: String,
    color: u8,
}

impl Profile {
    /// Display name chosen on the TV.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Stable index into the TV's eight avatar colors.
    pub fn color(&self) -> usize {
        usize::from(self.color % 8)
    }
}

impl Client {
    // Password changes, filters and session renewal must not reset history.
    pub(crate) fn owner(&self) -> Result<Vec<u8>> {
        if !self.signed_in() {
            return Err(Error::Login);
        }
        let id = format!("{}:{}", self.state.uid, self.settings.username);
        Ok(digest(&SHA256, id.as_bytes()).as_ref().to_vec())
    }

    fn profiles_key(&self) -> Result<String> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
        Ok(format!("profiles/{}", URL_SAFE_NO_PAD.encode(self.owner()?)))
    }

    /// Profiles for the current account, in creation order.
    pub fn profiles(&self) -> Result<Vec<Profile>> {
        Ok(self.db.load(&self.profiles_key()?)?.unwrap_or_default())
    }

    /// Create a viewer without storing any additional credentials.
    pub fn add_profile(&mut self, name: &str) -> Result<()> {
        let mut profiles = self.profiles()?;
        let name = name.trim();
        let invalid = |c: char| {
            c.is_control()
                || matches!(c, '\u{2028}'..='\u{202e}')
                || matches!(c, '\u{2066}'..='\u{2069}')
        };
        let lower = name.to_lowercase();
        if name.is_empty()
            || name.chars().count() > 24
            || name.chars().any(invalid)
            || profiles.iter().any(|p| p.name.to_lowercase() == lower)
        {
            return Err(Error::ProfileName);
        }
        let mut random = [0; 33];
        SystemRandom::new().fill(&mut random).map_err(|_| Error::Profile)?;
        // Names can change without changing ownership of a library.
        let mut owner = [0; 32];
        owner.copy_from_slice(&random[1..]);
        let start = random[0] % 8;
        let color = (0..8)
            .map(|i| (start + i) % 8)
            .find(|color| !profiles.iter().any(|p| p.color == *color))
            .unwrap_or(start);
        profiles.push(Profile { owner, name: name.into(), color });
        self.db.save(&self.profiles_key()?, &profiles)
    }

    /// Select only from the current account's own profiles.
    pub fn select_profile(&mut self, index: usize) -> Result<()> {
        let viewer = self
            .profiles()?
            .into_iter()
            .nth(index)
            .ok_or(Error::Unsupported)?;
        self.viewer = Some(viewer);
        Ok(())
    }

    /// The active viewer. Returning to the picker suspends library access.
    pub fn profile(&self) -> Option<&Profile> {
        self.viewer.as_ref().filter(|_| self.signed_in())
    }

    /// Return to the picker without ending the shared account session.
    pub fn leave_profile(&mut self) {
        self.viewer = None;
    }

    pub(super) fn library_owner(&self) -> Result<Vec<u8>> {
        if let Some(viewer) = self.profile() {
            Ok(viewer.owner.to_vec())
        } else if self.state.tv_user.is_none() {
            self.owner()
        } else {
            Err(Error::Login)
        }
    }
}
