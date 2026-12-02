//! Length-prefixed JSON framing over any byte stream.
//!
//! Each frame is a big-endian `u32` length followed by that many bytes of JSON. The reader and
//! writer are generic over [`Read`]/[`Write`], so any stream (TCP, pipes, in-memory buffers) can
//! carry the protocol.

use std::io::{Read, Write};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::NetError;

/// Largest accepted frame, to protect against garbage or hostile length prefixes.
pub const MAX_FRAME_LEN: usize = 1 << 20;

/// Reads framed messages.
#[derive(Debug)]
pub struct FrameReader<R> {
    inner: R,
}

impl<R: Read> FrameReader<R> {
    /// Wrap a byte stream.
    pub const fn new(inner: R) -> Self {
        Self { inner }
    }

    /// The wrapped stream (for example to change a socket's read timeout).
    pub const fn get_ref(&self) -> &R {
        &self.inner
    }

    /// Read and decode the next message.
    ///
    /// # Errors
    ///
    /// Returns an error if the stream fails or ends, or the message is malformed.
    pub fn read<T: DeserializeOwned>(&mut self) -> Result<T, NetError> {
        let mut len = [0; 4];
        self.inner.read_exact(&mut len)?;
        let len = usize::try_from(u32::from_be_bytes(len))
            .map_err(|_| NetError::FrameTooLarge(usize::MAX))?;
        if len > MAX_FRAME_LEN {
            return Err(NetError::FrameTooLarge(len));
        }
        let mut buf = vec![0; len];
        self.inner.read_exact(&mut buf)?;
        Ok(serde_json::from_slice(&buf)?)
    }
}

/// Writes framed messages.
#[derive(Debug)]
pub struct FrameWriter<W> {
    inner: W,
}

impl<W: Write> FrameWriter<W> {
    /// Wrap a byte stream.
    pub const fn new(inner: W) -> Self {
        Self { inner }
    }

    /// The wrapped stream (for example to change a socket's write timeout).
    pub const fn get_ref(&self) -> &W {
        &self.inner
    }

    /// Encode and send a message.
    ///
    /// # Errors
    ///
    /// Returns an error if encoding or writing fails.
    pub fn write<T: Serialize>(&mut self, msg: &T) -> Result<(), NetError> {
        let body = serde_json::to_vec(msg)?;
        if body.len() > MAX_FRAME_LEN {
            return Err(NetError::FrameTooLarge(body.len()));
        }
        let len = u32::try_from(body.len()).map_err(|_| NetError::FrameTooLarge(body.len()))?;
        self.inner.write_all(&len.to_be_bytes())?;
        self.inner.write_all(&body)?;
        self.inner.flush()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_messages() -> Result<(), NetError> {
        let mut writer = FrameWriter::new(Vec::new());
        writer.write(&("hello", 42))?;
        writer.write(&vec![1, 2, 3])?;
        let mut reader = FrameReader::new(writer.inner.as_slice());
        assert_eq!(reader.read::<(String, i32)>()?, ("hello".to_owned(), 42));
        assert_eq!(reader.read::<Vec<i32>>()?, vec![1, 2, 3]);
        assert!(reader.read::<i32>().is_err(), "end of stream is an error");
        Ok(())
    }

    #[test]
    fn rejects_oversized_frames() {
        let mut bytes = u32::MAX.to_be_bytes().to_vec();
        bytes.extend_from_slice(b"{}");
        let mut reader = FrameReader::new(bytes.as_slice());
        assert!(matches!(
            reader.read::<i32>(),
            Err(NetError::FrameTooLarge(_))
        ));
    }
}
