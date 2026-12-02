//! Connection settings.

use std::time::Duration;

/// How the host sends state updates to clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Encoding {
    /// Every update in full.
    #[default]
    Full,
    /// After the first update on a connection, only what changed (see [`crate::diff`]),
    /// unless the change is bigger than the update itself. Saves bandwidth for games with
    /// large views; front ends see full updates either way.
    Patch,
}

/// How connections are kept alive and recovered, and how updates are sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetConfig {
    /// Host only: how often to ping each client. A side that hears nothing for three
    /// intervals treats the connection as lost. `None` disables pings (a dead connection may
    /// then go unnoticed for a long time).
    pub heartbeat: Option<Duration>,
    /// Host: how long a lost player's seat is kept for them to reconnect before they are
    /// reported as having left (their clock keeps running meanwhile).
    /// Client: how long to keep trying to reconnect after losing the connection.
    /// `None` means a lost connection is final.
    pub reconnect: Option<Duration>,
    /// Host only: how state updates are sent (clients understand every encoding).
    pub encoding: Encoding,
}

impl NetConfig {
    /// Default ping interval.
    pub const DEFAULT_HEARTBEAT: Duration = Duration::from_secs(5);

    /// Pings on, no reconnection, full updates.
    pub const DEFAULT: Self = Self {
        heartbeat: Some(Self::DEFAULT_HEARTBEAT),
        reconnect: None,
        encoding: Encoding::Full,
    };

    /// The silence after which a connection counts as lost, for a peer pinging every
    /// `heartbeat`.
    #[must_use]
    pub fn silence_limit(heartbeat: Option<Duration>) -> Option<Duration> {
        // A zero read timeout is an error; a host could send a zero (or tiny) heartbeat.
        heartbeat.map(|interval| interval.max(Duration::from_millis(10)).saturating_mul(3))
    }
}

impl Default for NetConfig {
    fn default() -> Self {
        Self::DEFAULT
    }
}
