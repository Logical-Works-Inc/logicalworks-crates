//! Registration and revocation of widgets, ML peers and the command bar.
//!
//! Split from the broker root, which keeps the registry state, the audit
//! plumbing and the rate-limit machinery. Every admission here is recorded
//! before its handle leaves the broker: a record the sink refuses retires the
//! registration and answers [`BrokerError::Unaudited`]. Every revocation
//! stands whether or not its record lands (see `Broker::record_revocation`).

use lgwks_std::id::Uuid;

use super::super::capability::{is_ml_only, is_privileged};
use super::super::ensure;
use super::limits::{tenant_count, within};
use super::{
    AuditAction, Broker, BrokerError, Caller, CommandBarRegistration, GrantVerificationResult,
    IntentHandle, Limit, MlHandle, MlRegistration, Permission, Reach, RegisteredHandle,
    SignedMlGrant, Subject, WidgetRegistration, canonical_handle, widget_key,
};
use crate::canvas_protocol::{Capability, SessionInvariant};
use crate::native_host::protocol::WidgetDescriptor;

impl Broker {
    /// Register a widget. Rejects ML-only and privileged capabilities,
    /// duplicate widget ids within the tenant, and a full registry.
    ///
    /// # Errors
    ///
    /// [`BrokerError::CapabilityElevation`], [`BrokerError::DuplicateSourceId`]
    /// or [`BrokerError::LimitExceeded`]; every outcome is audited, and
    /// [`BrokerError::Unaudited`] when the record was refused.
    /// # Examples
    /// ```
    /// use drishti::canvas_protocol::Capability;
    /// use drishti::cli::drive::{frozen_broker, session};
    /// use drishti::native_host::broker::BrokerError;
    /// use drishti::native_host::protocol::{WidgetDescriptor, WidgetSurface};
    /// let (broker, _events, _open) = frozen_broker();
    /// let session = session(&mut String::new(), "tenant-a")?;
    /// let widget = |caps| WidgetDescriptor::new("k".into(), "widget.a".into(), "1".into(), WidgetSurface::Native, vec![], vec![], caps);
    /// broker.register(widget(vec![Capability::SignalEmit]), session.clone())?;
    /// assert_eq!(
    ///     broker.register(widget(vec![Capability::SignalEmit]), session.clone()).err(),
    ///     Some(BrokerError::DuplicateSourceId("widget.a".into()))
    /// );
    /// // ML-only capabilities never register as a widget.
    /// let ml = WidgetDescriptor::new("k".into(), "widget.b".into(), "1".into(), WidgetSurface::Native, vec![], vec![], vec![Capability::TapeRead]);
    /// assert_eq!(broker.register(ml, session).err(), Some(BrokerError::CapabilityElevation(Capability::TapeRead)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn register(
        &self,
        descriptor: WidgetDescriptor,
        session: SessionInvariant,
    ) -> Result<RegisteredHandle, BrokerError> {
        let caller = Caller::of(&session);
        let subject = Subject::Widget(descriptor.widget_id().to_owned());
        let outcome = self.admit_widget(descriptor, session);
        self.admit(
            caller,
            AuditAction::Register(subject),
            Reach::Own,
            outcome,
            |handle| {
                self.retire_widget(handle.nonce());
            },
        )
    }

    /// Admission for [`Broker::register`].
    fn admit_widget(
        &self,
        descriptor: WidgetDescriptor,
        session: SessionInvariant,
    ) -> Result<RegisteredHandle, BrokerError> {
        let elevated = descriptor
            .capabilities()
            .iter()
            .find(|capability| is_ml_only(capability) || is_privileged(capability));
        if let Some(capability) = elevated {
            let refusal = Err(BrokerError::CapabilityElevation(capability.clone()));
            lgwks_std::trace::debug!(error = ?refusal.as_ref().err(), "admit_widget: returning an error to the caller");
            return refusal;
        }
        let nonce = (self.new_id)();
        let registration = WidgetRegistration {
            descriptor,
            session,
        };
        let key = widget_key(&registration);
        let mut state = self.lock();
        ensure(!state.source_ids.contains_key(&key), || {
            BrokerError::DuplicateSourceId(key.1.clone())
        })?;
        within(state.widgets.len(), Limit::Widgets)?;
        let owners = state.widgets.values().map(|held| held.session.tenant_id());
        within(tenant_count(owners, &key.0), Limit::WidgetsPerTenant)?;
        let handle = canonical_handle(nonce, &registration);
        state.source_ids.insert(key, nonce);
        state.widgets.insert(nonce, registration);
        Ok(handle)
    }

    /// Retire the widget `nonce` names with everything it holds: its
    /// subscriptions, taps, source-id reservation and rate-limit state.
    fn retire_widget(&self, nonce: Uuid) -> Option<WidgetRegistration> {
        let mut state = self.lock();
        let registration = state.widgets.remove(&nonce)?;
        let key = widget_key(&registration);
        state
            .subscriptions
            .retain(|_, sub| sub.handle.nonce() != nonce);
        state.taps.retain(|_, tap| tap.owner != nonce);
        state.source_ids.remove(&key);
        state.rate_limiters.remove(&key);
        state.rate_limited_counts.remove(&key);
        Some(registration)
    }

    /// Unregister a widget: drop its subscriptions, taps, registration,
    /// source-id reservation, and rate-limit state. Only a live registration
    /// is acted on, and it is cleaned up by its own key, never by the fields
    /// of the handle presented; a retired or forged handle is audited as a
    /// denial and changes nothing.
    /// # Examples
    /// ```
    /// use drishti::cli::drive::{captured, frozen_broker, session, widget_owner};
    /// use drishti::native_host::broker::{BrokerError, Decision};
    /// let (broker, events, _open) = frozen_broker();
    /// let mut digest = String::new();
    /// let session = session(&mut digest, "tenant-a")?;
    /// let owner = widget_owner(&mut digest, &broker, &session)?;
    /// broker.unregister(&owner);
    /// broker.unregister(&owner); // the retired handle is a denial
    /// let last = captured(&events).pop().map(|event| event.decision().clone());
    /// assert_eq!(last, Some(Decision::Denied(BrokerError::InvalidHandle)));
    /// # Ok::<(), drishti::cli::Failure>(())
    /// ```
    pub fn unregister(&self, handle: &RegisteredHandle) {
        let (caller, outcome) = match self.retire_widget(handle.nonce()) {
            None => (Caller::from_widget(handle), Err(BrokerError::InvalidHandle)),
            Some(registration) => (Caller::of(&registration.session), Ok(())),
        };
        let subject = Subject::Widget(handle.descriptor_id().to_owned());
        self.record_revocation(caller, AuditAction::Revoke(subject), outcome);
    }

    /// Register an ML peer: the grant must verify, must carry at least one
    /// ML-only capability, and must fit the registry.
    ///
    /// # Errors
    ///
    /// [`BrokerError::MlGrantInvalid`] or [`BrokerError::LimitExceeded`] (the
    /// registry or the session's tenant is full); every outcome is audited,
    /// and [`BrokerError::Unaudited`] when the record was refused.
    /// # Examples
    /// ```
    /// use drishti::canvas_protocol::Capability;
    /// use drishti::cli::drive::{frozen_broker, session};
    /// use drishti::native_host::broker::{BrokerError, GrantVerificationResult, SignedMlGrant};
    /// let (broker, _events, _open) = frozen_broker();
    /// let session = session(&mut String::new(), "tenant-a")?;
    /// let id = lgwks_std::id::Uuid::from([1_u8; 16]);
    /// let grant = |caps| SignedMlGrant::new(id, "tenant-a".into(), caps, 9_999, 1_000, vec![]);
    /// let peer = broker.register_ml_peer(grant(vec![Capability::TapeRead]), session.clone())?;
    /// assert_eq!(peer.tenant_id(), "tenant-a");
    /// // A grant with no ML-only capability is structurally invalid.
    /// let plain = broker.register_ml_peer(grant(vec![Capability::SignalEmit]), session);
    /// assert_eq!(plain.err(), Some(BrokerError::MlGrantInvalid(GrantVerificationResult::InvalidGrant)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn register_ml_peer(
        &self,
        grant: SignedMlGrant,
        session: SessionInvariant,
    ) -> Result<MlHandle, BrokerError> {
        let caller = Caller::of(&session);
        let outcome = self.admit_ml_peer(grant, session);
        let action = AuditAction::Register(Subject::MlPeer);
        self.admit(caller, action, Reach::Own, outcome, |peer| {
            self.retire_ml_peer(peer.nonce());
        })
    }

    /// Admission for [`Broker::register_ml_peer`].
    fn admit_ml_peer(
        &self,
        grant: SignedMlGrant,
        session: SessionInvariant,
    ) -> Result<MlHandle, BrokerError> {
        let verdict = (self.verify_grant)(&grant);
        ensure(verdict == GrantVerificationResult::Valid, || {
            BrokerError::MlGrantInvalid(verdict.clone())
        })?;
        ensure(grant.capabilities().iter().any(is_ml_only), || {
            BrokerError::MlGrantInvalid(GrantVerificationResult::InvalidGrant)
        })?;
        let nonce = (self.new_id)();
        let mut state = self.lock();
        within(state.ml_peers.len(), Limit::MlPeers)?;
        let holders = state.ml_sessions.values().map(|held| held.tenant_id());
        within(
            tenant_count(holders, session.tenant_id()),
            Limit::MlPeersPerTenant,
        )?;
        let handle = MlHandle::new(nonce, grant.tenant_id().to_owned());
        state.ml_peers.insert(nonce, MlRegistration { grant });
        state.ml_sessions.insert(nonce, session);
        Ok(handle)
    }

    /// Retire the ML peer `nonce` names, handing back the session it was
    /// registered under; `None` when no live peer held the nonce.
    fn retire_ml_peer(&self, nonce: Uuid) -> Option<SessionInvariant> {
        let mut state = self.lock();
        let session = state.ml_sessions.remove(&nonce);
        state.ml_peers.remove(&nonce).and(session)
    }

    /// Unregister an ML peer. An unknown handle is audited as a denial.
    /// # Examples
    /// ```
    /// use drishti::canvas_protocol::Capability;
    /// use drishti::cli::drive::{captured, frozen_broker, session};
    /// use drishti::native_host::broker::{BrokerError, Decision, SignedMlGrant};
    /// let (broker, events, _open) = frozen_broker();
    /// let session = session(&mut String::new(), "tenant-a")?;
    /// let id = lgwks_std::id::Uuid::from([1_u8; 16]);
    /// let grant = SignedMlGrant::new(id, "tenant-a".into(), vec![Capability::TapeRead], 9_999, 1_000, vec![]);
    /// let peer = broker.register_ml_peer(grant, session)?;
    /// broker.unregister_ml_peer(&peer);
    /// broker.unregister_ml_peer(&peer);
    /// let last = captured(&events).pop().map(|event| event.decision().clone());
    /// assert_eq!(last, Some(Decision::Denied(BrokerError::InvalidHandle)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn unregister_ml_peer(&self, handle: &MlHandle) {
        // A live peer's revocation is the session it was registered under; only
        // a retired or forged handle is known by the tenant it claims.
        let (caller, outcome) = match self.retire_ml_peer(handle.nonce()) {
            Some(session) => (Caller::of(&session), Ok(())),
            None => (
                Caller::from_tenant(handle.tenant_id()),
                Err(BrokerError::InvalidHandle),
            ),
        };
        self.record_revocation(caller, AuditAction::Revoke(Subject::MlPeer), outcome);
    }

    /// Register the singleton command bar. The injected grant store must
    /// hold `intent.emit` for the session (checked before the slot, so a
    /// caller without the grant learns nothing about the slot), and the
    /// session must name a tenant and a user.
    ///
    /// # Errors
    ///
    /// [`BrokerError::CapabilityDenied`],
    /// [`BrokerError::CommandBarAlreadyRegistered`] or
    /// [`BrokerError::InvalidSession`]; every outcome is audited, and
    /// [`BrokerError::Unaudited`] when the record was refused.
    /// # Examples
    /// ```
    /// use std::sync::atomic::Ordering;
    /// use drishti::cli::drive::{frozen_broker, session};
    /// use drishti::native_host::broker::BrokerError;
    /// let (broker, _events, open) = frozen_broker();
    /// let session = session(&mut String::new(), "tenant-a")?;
    /// // The grant store starts closed, then opens.
    /// assert!(matches!(broker.register_command_bar(session.clone()), Err(BrokerError::CapabilityDenied(_))));
    /// open.store(true, Ordering::SeqCst);
    /// broker.register_command_bar(session.clone())?;
    /// assert_eq!(broker.register_command_bar(session).err(), Some(BrokerError::CommandBarAlreadyRegistered));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn register_command_bar(
        &self,
        session: SessionInvariant,
    ) -> Result<IntentHandle, BrokerError> {
        let caller = Caller::of(&session);
        let outcome = self.admit_command_bar(session);
        let action = AuditAction::Register(Subject::CommandBar);
        self.admit(caller, action, Reach::Own, outcome, |bar| {
            self.retire_command_bar(bar.nonce());
        })
    }

    /// Admission for [`Broker::register_command_bar`].
    fn admit_command_bar(&self, session: SessionInvariant) -> Result<IntentHandle, BrokerError> {
        self.require(&session, Permission::Capability(Capability::IntentEmit))?;
        let nonce = (self.new_id)();
        let mut state = self.lock();
        ensure(state.command_bar.is_none(), || {
            BrokerError::CommandBarAlreadyRegistered
        })?;
        ensure(
            !session.tenant_id().is_empty() && !session.user_sub().is_empty(),
            || BrokerError::InvalidSession,
        )?;
        let handle = IntentHandle::new(
            nonce,
            session.session_id().to_owned(),
            session.tenant_id().to_owned(),
            session.user_sub().to_owned(),
        );
        state.command_bar = Some(CommandBarRegistration {
            handle: handle.clone(),
            session,
        });
        Ok(handle)
    }

    /// Retire the command bar when `nonce` is the live bar's, with its
    /// rate-limit state.
    fn retire_command_bar(&self, nonce: Uuid) -> Option<CommandBarRegistration> {
        let mut state = self.lock();
        let held = state.command_bar.take_if(|bar| bar.handle.nonce() == nonce);
        state.intent_limiters.remove(&nonce);
        state.intent_limited_counts.remove(&nonce);
        held
    }

    /// Unregister the command bar, dropping its rate-limit state. Only the
    /// live bar's own handle acts; any other is audited as a denial.
    /// # Examples
    /// ```
    /// use std::sync::atomic::Ordering;
    /// use drishti::cli::drive::{captured, frozen_broker, session};
    /// use drishti::native_host::broker::{BrokerError, Decision};
    /// let (broker, events, open) = frozen_broker();
    /// open.store(true, Ordering::SeqCst);
    /// let bar = broker.register_command_bar(session(&mut String::new(), "tenant-a")?)?;
    /// broker.unregister_command_bar(&bar);
    /// broker.unregister_command_bar(&bar);
    /// let last = captured(&events).pop().map(|event| event.decision().clone());
    /// assert_eq!(last, Some(Decision::Denied(BrokerError::InvalidHandle)));
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    pub fn unregister_command_bar(&self, handle: &IntentHandle) {
        let (caller, outcome) = match self.retire_command_bar(handle.nonce()) {
            Some(bar) => (Caller::of(&bar.session), Ok(())),
            None => (Caller::from_bar(handle), Err(BrokerError::InvalidHandle)),
        };
        let action = AuditAction::Revoke(Subject::CommandBar);
        self.record_revocation(caller, action, outcome);
    }
}
