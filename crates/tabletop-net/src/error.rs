//! Network errors.

/// Something went wrong with the connection or the protocol.
#[derive(Debug, thiserror::Error)]
pub enum NetError {
    /// Socket error (includes the peer disconnecting).
    #[error("connection error: {0}")]
    Io(#[from] std::io::Error),
    /// A message could not be encoded or decoded.
    #[error("invalid message: {0}")]
    Json(#[from] serde_json::Error),
    /// A frame announced a length above [`MAX_FRAME_LEN`](crate::MAX_FRAME_LEN).
    #[error("message too large ({0} bytes)")]
    FrameTooLarge(usize),
    /// The peer sent something unexpected.
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The host refused the connection.
    #[error("connection refused by host: {0}")]
    Refused(String),
}
