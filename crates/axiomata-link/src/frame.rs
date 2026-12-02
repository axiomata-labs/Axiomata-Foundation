//! Frames: every message is its length (four bytes, big-endian) and then its CBOR bytes.
//!
//! CBOR, not a format without field names (Lohe `docs/plans/lohe.md` §3b, owner 2026-12-02): the apps' types carry
//! internally tagged enums, flattened fields and fields left out when empty — shapes only a self-describing format
//! reads back.
//!
//! Reading is **not cancellation-safe**: a frame is read in two steps, and a read dropped between them (a `select!`
//! that took another branch) loses the bytes already taken — the next read would take payload for a length. Read a
//! connection from one task that only ever awaits the read to its end.

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::LinkError;

/// The longest frame read or written: a whole state (a board with its cards) fits many times over, and a peer that
/// announces more is cut off before anything is allocated.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Encodes `message` as one frame.
///
/// # Errors
///
/// When it cannot be encoded or is longer than [`MAX_FRAME`].
pub fn encode<T: Serialize>(message: &T) -> Result<Vec<u8>, LinkError> {
    let mut frame = vec![0_u8; 4];
    ciborium::into_writer(message, &mut frame)
        .map_err(|error| LinkError::Message(error.to_string()))?;
    let length = frame.len() - 4;
    if length > MAX_FRAME {
        return Err(LinkError::FrameTooLarge(length));
    }
    let head = u32::try_from(length).map_err(|_| LinkError::FrameTooLarge(length))?;
    frame[..4].copy_from_slice(&head.to_be_bytes());
    Ok(frame)
}

/// Writes `message` as one frame.
///
/// # Errors
///
/// When it cannot be encoded or written.
pub async fn write<W, T>(writer: &mut W, message: &T) -> Result<(), LinkError>
where
    W: tokio::io::AsyncWrite + Unpin,
    T: Serialize,
{
    writer.write_all(&encode(message)?).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads one frame of at most [`MAX_FRAME`] bytes and decodes it; `None` when the other end closed the connection
/// between two frames.
///
/// # Errors
///
/// When the connection breaks inside a frame, the frame is too long or its bytes are no `T`.
pub async fn read<R, T>(reader: &mut R) -> Result<Option<T>, LinkError>
where
    R: tokio::io::AsyncRead + Unpin,
    T: DeserializeOwned,
{
    read_at_most(reader, MAX_FRAME).await
}

/// Reads one frame of at most `max` bytes, as [`read`]: a handshake has no reason to announce more than a few bytes.
///
/// # Errors
///
/// As [`read`], with `max` as the limit.
pub async fn read_at_most<R, T>(reader: &mut R, max: usize) -> Result<Option<T>, LinkError>
where
    R: tokio::io::AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut head = [0_u8; 4];
    // The first byte tells a close between frames (nothing came) from one inside a frame (part of a length came).
    if reader.read(&mut head[..1]).await? == 0 {
        return Ok(None);
    }
    reader
        .read_exact(&mut head[1..])
        .await
        .map_err(closed_inside)?;
    let length = u32::from_be_bytes(head) as usize;
    if length > max.min(MAX_FRAME) {
        return Err(LinkError::FrameTooLarge(length));
    }
    let mut body = vec![0_u8; length];
    reader.read_exact(&mut body).await.map_err(closed_inside)?;
    ciborium::from_reader(body.as_slice())
        .map(Some)
        .map_err(|error| LinkError::Message(error.to_string()))
}

fn closed_inside(error: std::io::Error) -> LinkError {
    if error.kind() == std::io::ErrorKind::UnexpectedEof {
        LinkError::Closed
    } else {
        error.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_message_comes_back_as_it_went() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write(&mut a, &("board", 7_u64)).await.unwrap();
        let back: (String, u64) = read(&mut b).await.unwrap().unwrap();
        assert_eq!(back, ("board".to_owned(), 7));
    }

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    #[serde(tag = "outcome", rename_all = "snake_case")]
    enum Outcome {
        Done,
        Conflict { files: Vec<String> },
    }

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Inner {
        id: i64,
    }

    #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    struct Outer {
        #[serde(flatten)]
        inner: Inner,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        note: Option<String>,
        outcome: Outcome,
    }

    #[tokio::test]
    async fn the_shapes_the_apps_use_come_back_tagged_flattened_and_skipped() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        let sent = Outer {
            inner: Inner { id: 3 },
            note: None,
            outcome: Outcome::Conflict {
                files: vec!["a".into()],
            },
        };
        write(&mut a, &sent).await.unwrap();
        let back: Outer = read(&mut b).await.unwrap().unwrap();
        assert_eq!(back, sent);
    }

    #[tokio::test]
    async fn a_closed_connection_between_frames_is_none_and_inside_one_an_error() {
        let (a, mut b) = tokio::io::duplex(1024);
        drop(a);
        assert!(read::<_, u8>(&mut b).await.unwrap().is_none());

        // Inside the length…
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&[0, 0]).await.unwrap();
        drop(a);
        assert!(matches!(
            read::<_, u8>(&mut b).await,
            Err(LinkError::Closed)
        ));

        // …and inside the body.
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&10_u32.to_be_bytes()).await.unwrap();
        a.write_all(&[1, 2]).await.unwrap();
        drop(a);
        assert!(matches!(
            read::<_, u8>(&mut b).await,
            Err(LinkError::Closed)
        ));
    }

    #[tokio::test]
    async fn an_announced_length_over_the_limit_is_refused_before_reading() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(matches!(
            read::<_, u8>(&mut b).await,
            Err(LinkError::FrameTooLarge(_))
        ));

        let (mut a, mut b) = tokio::io::duplex(1024);
        a.write_all(&2000_u32.to_be_bytes()).await.unwrap();
        assert!(matches!(
            read_at_most::<_, u8>(&mut b, 1024).await,
            Err(LinkError::FrameTooLarge(2000))
        ));
    }

    #[test]
    fn a_message_over_the_limit_is_not_encoded() {
        let big = vec![0_u8; MAX_FRAME + 1];
        assert!(matches!(
            encode(&serde_bytes_like(&big)),
            Err(LinkError::FrameTooLarge(_))
        ));
    }

    /// Bytes as one CBOR byte string, so the test does not build a 16 MiB array of numbers.
    fn serde_bytes_like(bytes: &[u8]) -> ciborium::Value {
        ciborium::Value::Bytes(bytes.to_vec())
    }

    #[tokio::test]
    async fn bytes_of_another_type_are_an_error_not_a_guess() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write(&mut a, &"text").await.unwrap();
        assert!(matches!(
            read::<_, u64>(&mut b).await,
            Err(LinkError::Message(_))
        ));
    }
}
