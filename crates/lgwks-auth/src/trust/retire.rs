//! Retiring expired issuers, so a verifier that rotates them is never wedged
//! at 1,024 (#1270).

use super::{MAX_RETIRED, Serial, Trust};
use crate::credential::Credential;
use crate::envelope::Check;
use crate::error::{AuthError, ensure};
use lgwks_deps::sha3::{Digest as _, Sha3_256};

impl Trust {
    /// Admits the issuer `credential` names as [`Trust::admit`] does, at
    /// `now`, so a verifier that rotates issuers is never wedged (#1270). An
    /// issuer already expired at `now` is retired, not admitted. When the
    /// 1,024 slots are full, each admitted issuer expired by `now` is retired
    /// first. Answers how many admitted issuers it retired.
    ///
    /// A retired issuer's credentials are refused, as they were, and its list
    /// is ignored. Its serial and key digest stay behind, at most 65,536 of
    /// them, so a root list naming that serial still revokes the key under
    /// every serial the root certified it, an issuer admitted later included.
    /// So the order issuers arrive in never changes the verifier.
    ///
    /// # Errors
    ///
    /// As [`Trust::admit`]; [`AuthError::TooLarge`] when no admitted issuer
    /// had expired by `now`, or 65,536 are already retired.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// assert_eq!(trust.admit_at(&certified, 1_800_000_100)?, 0);
    /// # Ok(()) }
    /// ```
    pub fn admit_at(&mut self, credential: &Credential, now: u64) -> Result<usize, AuthError> {
        if credential.window().expires() <= now {
            ensure(
                credential.root_signed(),
                AuthError::Mismatch("issuer credential"),
            )?;
            credential.verify(&Check::Root(&self.root))?;
            let serial = credential.serial();
            ensure(
                self.retired_serials.contains(&serial) || self.retired.len() < MAX_RETIRED,
                AuthError::TooLarge {
                    field: "retired issuers",
                    limit: MAX_RETIRED,
                },
            )?;
            self.retire(Sha3_256::digest(credential.key().to_bytes()).into(), serial);
            return Ok(0);
        }
        match self.admit(credential) {
            Err(AuthError::TooLarge { .. }) => {
                let pruned = self.prune(now);
                self.admit(credential)?;
                Ok(pruned)
            }
            admitted => admitted.map(|()| 0),
        }
    }

    /// Retires each admitted issuer whose credential expired by `now`, with
    /// its revocation list, while `retired` has room; answers how many.
    pub(super) fn prune(&mut self, now: u64) -> usize {
        let room = MAX_RETIRED.saturating_sub(self.retired.len());
        let expired: Vec<Serial> = self
            .issuers
            .iter()
            .filter(|entry| entry.1.window.expires() <= now)
            .map(|entry| *entry.0)
            .take(room)
            .collect();
        for serial in &expired {
            if let Some(issuer) = self.issuers.remove(serial) {
                self.retire(issuer.key_digest, *serial);
            }
            self.lists.remove(serial);
        }
        expired.len()
    }

    /// Records that `serial`, certifying the key whose digest is `key_digest`,
    /// is retired.
    fn retire(&mut self, key_digest: [u8; 32], serial: Serial) {
        self.retired.insert((key_digest, serial));
        self.retired_serials.insert(serial);
    }
}
