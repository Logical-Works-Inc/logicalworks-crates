//! Who a checked credential names: the identity [`Trust::check`](crate::Trust::check) returns.

use crate::envelope::{SERIAL_BYTES, Serial, Window};
use crate::sign::VerifyingKey;

/// Who a checked credential names.
///
/// ```
/// # fn main() -> Result<(), lgwks_auth::AuthError> {
/// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
/// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
/// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
/// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
/// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
/// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
/// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
/// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
/// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
/// # trust.admit(&certified)?;
/// # let now = 1_800_000_100;
/// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
/// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
/// let who = trust.check(&credential, now)?;
/// assert_eq!(who.subject(), "alice");
/// # Ok(()) }
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The issuer's name.
    pub(super) issuer: String,
    /// The issuer credential's serial, which tells apart two issuers the
    /// root gave one name.
    pub(super) issuer_serial: Serial,
    /// The holder's name.
    pub(super) subject: String,
    /// The credential's serial.
    pub(super) serial: Serial,
    /// The credential's window.
    pub(super) window: Window,
    /// The holder's key.
    pub(super) key: VerifyingKey,
}

impl Identity {
    /// The issuer that vouched for the holder.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.issuer(), "billing");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The serial of the issuer credential that vouched; names can repeat,
    /// serials do not.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.issuer_serial(), certified.serial());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn issuer_serial(&self) -> [u8; SERIAL_BYTES] {
        self.issuer_serial
    }

    /// The holder's name.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.subject(), "alice");
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The credential's serial.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.serial(), credential.serial());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn serial(&self) -> [u8; SERIAL_BYTES] {
        self.serial
    }

    /// When the credential is valid.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.window(), year);
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn window(&self) -> Window {
        self.window
    }

    /// The holder's public key.
    ///
    /// ```
    /// # fn main() -> Result<(), lgwks_auth::AuthError> {
    /// # let mut entropy = lgwks_auth::Entropy::insecure_from_seed([5; 32]);
    /// # let root = lgwks_auth::RootSigningKey::generate(&mut entropy)?;
    /// # let key = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let year = lgwks_auth::Window::new(1_800_000_000, 1_831_536_000)?;
    /// # let week = lgwks_auth::Window::new(1_800_000_000, 1_800_604_800)?;
    /// # let certified = root.certify("billing", &key.verifying_key(), year, &mut entropy)?;
    /// # let issuer = lgwks_auth::Issuer::new(key, &certified)?;
    /// # let alice = lgwks_auth::SigningKey::generate(&mut entropy)?;
    /// # let credential = issuer.issue("alice", &alice.verifying_key(), year, &mut entropy)?;
    /// # let mut trust = lgwks_auth::Trust::new(root.verifying_key());
    /// # trust.admit(&certified)?;
    /// # let now = 1_800_000_100;
    /// # trust.update(&root.revoke(&[], week, &mut entropy)?, now)?;
    /// # trust.update(&issuer.revoke(&[], week, &mut entropy)?, now)?;
    /// # let who = trust.check(&credential, now)?;
    /// assert_eq!(who.key(), &alice.verifying_key());
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn key(&self) -> &VerifyingKey {
        &self.key
    }
}
