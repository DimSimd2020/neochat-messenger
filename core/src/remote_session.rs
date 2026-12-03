//! Host-side NeoRemote consent. This module does not authenticate a peer,
//! receive network packets, capture a screen, or inject native input. The
//! eventual adapter must verify the signed device roster and bind the actual
//! authenticated transport before calling it.

use std::time::{Duration, Instant};

use uuid::Uuid;

const REQUEST_TTL: Duration = Duration::from_secs(30);
const SESSION_TTL: Duration = Duration::from_secs(15 * 60);

/// Identity and transport association, verified by the caller, never parsed as
/// trusted directly from a remote message. A new connection gets a fresh ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VerifiedPeer {
    pub account: Uuid,
    pub device: Uuid,
    pub connection: Uuid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    Disabled,
    NotAnOwnDevice,
    Busy,
    NoConsent,
    WrongSession,
    Expired,
    Replayed,
}

#[derive(Clone, Copy)]
struct Request {
    id: Uuid,
    peer: VerifiedPeer,
    deadline: Instant,
}

struct Session {
    grant: Request,
    last_sequence: Option<u64>,
}

/// In-memory and bound to the current host account and device. Create a fresh
/// value on account/host identity changes. All input is fail-closed.
pub struct HostConsent {
    account: Uuid,
    device: Uuid,
    enabled: bool,
    pending: Option<Request>,
    active: Option<Session>,
}

impl HostConsent {
    pub fn new(account: Uuid, device: Uuid) -> Self {
        Self {
            account,
            device,
            enabled: false,
            pending: None,
            active: None,
        }
    }

    /// Call only from the host UI. Turning off returns the revoked session, if
    /// any, so the caller can stop capture and release held mouse/keyboard input.
    pub fn set_enabled_locally(&mut self, enabled: bool) -> Option<Uuid> {
        self.enabled = enabled;
        if enabled {
            None
        } else {
            self.pending = None;
            self.active.take().map(|s| s.grant.id)
        }
    }

    pub fn request(&mut self, peer: VerifiedPeer, now: Instant) -> Result<Uuid, Refusal> {
        if !self.enabled {
            return Err(Refusal::Disabled);
        }
        if peer.account != self.account || peer.device == self.device {
            return Err(Refusal::NotAnOwnDevice);
        }
        // Expired active grants must be explicitly released by the host;
        // never silently discard the handle used to release held inputs.
        if self.pending.is_some_and(|r| r.deadline <= now) {
            self.pending = None;
        }
        if self.pending.is_some() || self.active.is_some() {
            return Err(Refusal::Busy);
        }
        let id = Uuid::new_v4();
        self.pending = Some(Request {
            id,
            peer,
            deadline: now + REQUEST_TTL,
        });
        Ok(id)
    }

    /// Approve exactly the pending request displayed by the local host UI.
    /// No network handler may call this.
    pub fn accept_locally(&mut self, id: Uuid, now: Instant) -> Result<(), Refusal> {
        let request = self
            .pending
            .filter(|r| r.id == id)
            .ok_or(Refusal::NoConsent)?;
        self.pending = None;
        if request.deadline <= now {
            return Err(Refusal::Expired);
        }
        self.active = Some(Session {
            grant: Request {
                deadline: now + SESSION_TTL,
                ..request
            },
            last_sequence: None,
        });
        Ok(())
    }

    /// The caller must revalidate roster revocations and can dispatch an input
    /// only after this succeeds on the same connection. Never retransmit input.
    pub fn authorize_input(
        &mut self,
        peer: VerifiedPeer,
        id: Uuid,
        sequence: u64,
        now: Instant,
    ) -> Result<(), Refusal> {
        let session = self.active.as_mut().ok_or(Refusal::NoConsent)?;
        if session.grant.id != id || session.grant.peer != peer {
            return Err(Refusal::WrongSession);
        }
        if session.grant.deadline <= now {
            return Err(Refusal::Expired);
        }
        if session.last_sequence.is_some_and(|last| sequence <= last) {
            return Err(Refusal::Replayed);
        }
        session.last_sequence = Some(sequence);
        Ok(())
    }

    /// Call on the local emergency-stop button, host lock/logout, or expiry.
    pub fn revoke_locally(&mut self) -> Option<Uuid> {
        self.pending = None;
        self.active.take().map(|s| s.grant.id)
    }

    /// Closing a different transport cannot affect the current controller.
    /// The matching transport cannot resume without a fresh host approval.
    pub fn connection_closed(&mut self, connection: Uuid) -> Option<Uuid> {
        if self
            .pending
            .is_some_and(|r| r.peer.connection == connection)
        {
            self.pending = None;
        }
        if self
            .active
            .as_ref()
            .is_some_and(|s| s.grant.peer.connection == connection)
        {
            self.active.take().map(|s| s.grant.id)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (HostConsent, VerifiedPeer, Instant) {
        let account = Uuid::new_v4();
        let host = HostConsent::new(account, Uuid::new_v4());
        let peer = VerifiedPeer {
            account,
            device: Uuid::new_v4(),
            connection: Uuid::new_v4(),
        };
        (host, peer, Instant::now())
    }

    #[test]
    fn disabled_by_default_and_no_cross_account_or_self_control() {
        let (mut host, peer, now) = setup();
        assert_eq!(host.request(peer, now), Err(Refusal::Disabled));
        host.set_enabled_locally(true);
        assert_eq!(
            host.request(
                VerifiedPeer {
                    account: Uuid::new_v4(),
                    ..peer
                },
                now
            ),
            Err(Refusal::NotAnOwnDevice)
        );
        assert_eq!(
            host.request(
                VerifiedPeer {
                    device: host.device,
                    ..peer
                },
                now
            ),
            Err(Refusal::NotAnOwnDevice)
        );
    }

    #[test]
    fn exact_unexpired_local_consent_required() {
        let (mut host, peer, now) = setup();
        host.set_enabled_locally(true);
        let id = host.request(peer, now).unwrap();
        assert_eq!(
            host.authorize_input(peer, id, 0, now),
            Err(Refusal::NoConsent)
        );
        assert_eq!(
            host.accept_locally(Uuid::new_v4(), now),
            Err(Refusal::NoConsent)
        );
        assert_eq!(host.request(peer, now), Err(Refusal::Busy));
        assert_eq!(
            host.accept_locally(id, now + REQUEST_TTL),
            Err(Refusal::Expired)
        );
        let id = host.request(peer, now + REQUEST_TTL).unwrap();
        assert_eq!(host.accept_locally(id, now + REQUEST_TTL), Ok(()));
        assert_eq!(host.authorize_input(peer, id, 0, now + REQUEST_TTL), Ok(()));
    }

    #[test]
    fn controller_and_transport_are_bound_and_replays_rejected() {
        let (mut host, peer, now) = setup();
        host.set_enabled_locally(true);
        let id = host.request(peer, now).unwrap();
        host.accept_locally(id, now).unwrap();
        let other = VerifiedPeer {
            connection: Uuid::new_v4(),
            ..peer
        };
        assert_eq!(
            host.authorize_input(other, id, 7, now),
            Err(Refusal::WrongSession)
        );
        assert_eq!(host.authorize_input(peer, id, 0, now), Ok(()));
        assert_eq!(host.authorize_input(peer, id, 2, now), Ok(()));
        assert_eq!(
            host.authorize_input(peer, id, 2, now),
            Err(Refusal::Replayed)
        );
        assert_eq!(
            host.authorize_input(peer, id, 1, now),
            Err(Refusal::Replayed)
        );
        assert_eq!(host.connection_closed(other.connection), None);
        assert_eq!(host.connection_closed(peer.connection), Some(id));
        assert_eq!(
            host.authorize_input(peer, id, 3, now),
            Err(Refusal::NoConsent)
        );
        assert_ne!(host.request(other, now).unwrap(), id);
    }

    #[test]
    fn expiry_and_local_disable_are_fail_closed() {
        let (mut host, peer, now) = setup();
        host.set_enabled_locally(true);
        let id = host.request(peer, now).unwrap();
        host.accept_locally(id, now).unwrap();
        assert_eq!(
            host.authorize_input(peer, id, 0, now + SESSION_TTL),
            Err(Refusal::Expired)
        );
        assert_eq!(host.set_enabled_locally(false), Some(id));
        assert_eq!(host.accept_locally(id, now), Err(Refusal::NoConsent));
        assert_eq!(host.request(peer, now), Err(Refusal::Disabled));
    }
}
