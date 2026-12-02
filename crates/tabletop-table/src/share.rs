//! What a host tells the other players so they can join: its addresses and port.

use std::net::IpAddr;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

use tabletop_net::address;

/// How long to wait for a "what is my IP" service.
const PUBLIC_IP_TIMEOUT: Duration = Duration::from_secs(4);

/// The internet address, which is looked up in the background.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicIp {
    /// Still asking.
    LookingUp,
    /// The address the internet sees.
    Found(IpAddr),
    /// The lookup failed (offline, blocked by a proxy, ...).
    Unavailable,
}

/// What a host tells the other player so they can join.
#[derive(Debug)]
pub struct ShareInfo {
    /// The port being listened on.
    pub port: u16,
    /// Address for players on the same network.
    pub local: Option<IpAddr>,
    public: PublicIp,
    lookup: Option<Receiver<Option<IpAddr>>>,
}

impl ShareInfo {
    /// Find the local address now and start looking up the internet address.
    #[must_use]
    pub fn start(port: u16) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            // Nobody listening any more is fine.
            let _ = tx.send(address::public_ip(PUBLIC_IP_TIMEOUT).ok());
        });
        Self {
            port,
            local: address::local_ip(),
            public: PublicIp::LookingUp,
            lookup: Some(rx),
        }
    }

    /// Pick up the internet address if it arrived. Returns `true` if anything changed.
    pub fn poll(&mut self) -> bool {
        let Some(lookup) = &self.lookup else {
            return false;
        };
        let found = match lookup.try_recv() {
            Ok(found) => found,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => None,
        };
        self.public = found.map_or(PublicIp::Unavailable, PublicIp::Found);
        self.lookup = None;
        true
    }

    /// The internet address, as far as known.
    #[must_use]
    pub const fn public(&self) -> &PublicIp {
        &self.public
    }

    /// Text for the local address.
    #[must_use]
    pub fn local_text(&self) -> String {
        self.local.map_or_else(
            || "unavailable (no network?)".to_owned(),
            |ip| ip.to_string(),
        )
    }

    /// Text for the internet address.
    #[must_use]
    pub fn public_text(&self) -> String {
        match self.public {
            PublicIp::LookingUp => "looking up...".to_owned(),
            PublicIp::Found(ip) => ip.to_string(),
            PublicIp::Unavailable => "unavailable".to_owned(),
        }
    }

    /// Caveats about joining over the internet.
    #[must_use]
    pub fn internet_note(&self) -> String {
        format!(
            "The internet address is assigned by your internet provider and can change at any \
             time, so check it before each game. To be reachable from outside your network, \
             your router must forward port {} to this computer and the firewall must allow \
             the game.",
            self.port
        )
    }
}
