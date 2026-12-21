//! The Language Server Protocol's base framing: each message is a header block
//! (`Content-Length: <bytes>`, optionally `Content-Type`), an empty line, and
//! exactly that many bytes of UTF-8 JSON.

use std::io::{self, BufRead, Read};

/// Largest message accepted from a server. A workspace-wide symbol list or a
/// large file's semantic tokens stay far below this; the cap only keeps a
/// misbehaving server from growing a buffer without end.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Largest header block, blank lines before it included. A real one is two
/// short lines; the cap keeps a server that never ends a line, or never ends
/// the block, from growing a buffer without end.
pub const MAX_HEADER_BYTES: usize = 8 * 1024;

/// Frames one JSON message for a server's stdin.
pub fn encode(message: &str) -> Vec<u8> {
    let mut out = format!("Content-Length: {}\r\n\r\n", message.len()).into_bytes();
    out.extend_from_slice(message.as_bytes());
    out
}

/// Reads the next message from a server's stdout; `Ok(None)` at the end of the
/// stream.
///
/// # Errors
///
/// `InvalidData` for a header block without a usable `Content-Length`, one
/// over [`MAX_HEADER_BYTES`], a length over [`MAX_MESSAGE_BYTES`], or a body
/// that is not UTF-8.
pub fn read_message(input: &mut impl BufRead) -> io::Result<Option<String>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    let mut any_header = false;
    let mut budget = MAX_HEADER_BYTES as u64;
    loop {
        line.clear();
        // Read through a limit: a line is buffered whole, and a server's line need not end.
        let read = input.by_ref().take(budget).read_line(&mut line)? as u64;
        budget -= read;
        if !line.ends_with('\n') && budget == 0 {
            return Err(invalid("a header block larger than the limit"));
        }
        if read == 0 {
            return if any_header {
                Err(invalid("the stream ended inside a header block"))
            } else {
                Ok(None)
            };
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if any_header {
                break;
            }
            // Stray blank lines between messages are tolerated.
            continue;
        }
        any_header = true;
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            let parsed = value
                .trim()
                .parse::<usize>()
                .map_err(|_| invalid("a bad Content-Length"))?;
            length = Some(parsed);
        }
    }
    let length = length.ok_or_else(|| invalid("a header block without Content-Length"))?;
    if length > MAX_MESSAGE_BYTES {
        return Err(invalid("a message larger than the limit"));
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body)?;
    String::from_utf8(body)
        .map(Some)
        .map_err(|_| invalid("a message that is not UTF-8"))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("language server sent {what}"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Header lines without end, each a whole one.
    struct EndlessPadding;

    impl Read for EndlessPadding {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            const LINE: &[u8] = b"X-Pad: 1\r\n";
            let n = buf.len() / LINE.len() * LINE.len();
            for chunk in buf[..n].chunks_mut(LINE.len()) {
                chunk.copy_from_slice(LINE);
            }
            Ok(n)
        }
    }

    #[test]
    fn a_message_round_trips_and_counts_bytes_not_characters() {
        let message = r#"{"jsonrpc":"2.0","method":"x","params":{"text":"Grüße"}}"#;
        let framed = encode(message);
        assert!(
            framed.starts_with(format!("Content-Length: {}\r\n\r\n", message.len()).as_bytes())
        );
        let mut input = Cursor::new(framed);
        assert_eq!(read_message(&mut input).unwrap().as_deref(), Some(message));
        assert_eq!(read_message(&mut input).unwrap(), None);
    }

    #[test]
    fn messages_follow_each_other_with_extra_headers() {
        let mut stream = encode("{\"a\":1}");
        stream.extend_from_slice(b"Content-Type: application/vscode-jsonrpc; charset=utf-8\r\n");
        stream.extend_from_slice(b"content-length: 7\r\n\r\n{\"b\":2}");
        let mut input = Cursor::new(stream);
        assert_eq!(
            read_message(&mut input).unwrap().as_deref(),
            Some("{\"a\":1}")
        );
        assert_eq!(
            read_message(&mut input).unwrap().as_deref(),
            Some("{\"b\":2}")
        );
    }

    #[test]
    fn broken_headers_and_oversized_messages_are_refused() {
        for bad in [
            b"Content-Type: x\r\n\r\n{}".to_vec(),
            b"Content-Length: nope\r\n\r\n{}".to_vec(),
            format!("Content-Length: {}\r\n\r\n", MAX_MESSAGE_BYTES + 1).into_bytes(),
            b"Content-Length: 5\r\n".to_vec(),
        ] {
            let err = read_message(&mut Cursor::new(bad)).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
        let err =
            read_message(&mut Cursor::new(b"Content-Length: 9\r\n\r\n{}".to_vec())).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof, "a body cut short");
    }

    #[test]
    fn a_header_block_is_read_only_up_to_its_limit() {
        // A block past the limit, though it ends.
        let mut long_block = b"Content-Length: 2\r\n".to_vec();
        while long_block.len() <= MAX_HEADER_BYTES {
            long_block.extend_from_slice(b"X-Pad: 1\r\n");
        }
        long_block.extend_from_slice(b"\r\n{}");
        let err = read_message(&mut Cursor::new(long_block)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);

        // A line that never ends, a block that never ends, blank lines that never end: each stops at the limit.
        for mut input in [
            Box::new(io::BufReader::new(io::repeat(b'a'))) as Box<dyn BufRead>,
            Box::new(io::BufReader::new(io::repeat(b'\n'))),
            Box::new(io::BufReader::new(
                b"Content-Length: 2\r\n".chain(EndlessPadding),
            )),
        ] {
            let err = read_message(&mut input).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        }
        // Up to the limit a block passes, and the next message gets the whole limit again.
        let mut fits = Vec::new();
        for _ in 0..2 {
            let mut block = b"Content-Length: 2\r\n".to_vec();
            while block.len() + 10 + 2 <= MAX_HEADER_BYTES {
                block.extend_from_slice(b"X-Pad: 1\r\n");
            }
            block.extend_from_slice(b"\r\n{}");
            fits.extend_from_slice(&block);
        }
        let mut input = Cursor::new(fits);
        assert_eq!(read_message(&mut input).unwrap().as_deref(), Some("{}"));
        assert_eq!(read_message(&mut input).unwrap().as_deref(), Some("{}"));
    }
}
