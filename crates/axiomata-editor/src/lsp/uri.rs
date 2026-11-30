//! `file://` URIs, the way a server names a document (Axiomata-OS `editor/lsp/client.ts` `fileUri`, `uriPath`,
//! `documentUri`): every path segment percent-encoded as JavaScript's `encodeURIComponent` does, so the URIs the
//! editor sends are the ones the TS client sent and a server's answers come back in the same spelling.

use std::fmt::Write;

/// Characters `encodeURIComponent` leaves as they are.
fn unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte)
}

fn encode_segment(segment: &str, out: &mut String) {
    for &byte in segment.as_bytes() {
        if unreserved(byte) {
            out.push(char::from(byte));
        } else {
            // Writing into a String cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
}

/// A `file://` URI for an absolute path, each segment percent-encoded.
#[must_use]
pub fn file_uri(path: &str) -> String {
    let mut out = String::from("file://");
    for (i, segment) in path.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        encode_segment(segment, &mut out);
    }
    out
}

/// A path under a root as a `file://` URI.
#[must_use]
pub fn document_uri(root_path: &str, rel: &str) -> String {
    file_uri(&format!("{}/{rel}", root_path.trim_end_matches('/')))
}

/// The one spelling of a document's URI the client keys it by: servers spell the same file differently (rust-analyzer
/// writes `+` or `@` as they are, the editor escapes them as `encodeURIComponent` does), so a `file://` URI is
/// decoded and encoded again; anything else stays as it is.
pub(crate) fn document_key(uri: &str) -> String {
    uri_path(uri).map_or_else(|| uri.to_owned(), |path| file_uri(&path))
}

/// The path of a `file://` URI, or `None` for anything else — another scheme, a relative path, a broken escape,
/// bytes that are no UTF-8, a control character (a NUL above all), or an empty, `.` or `..` segment. The path is
/// still only a name: a caller opens it through the file guard (`axiomata-files`), never as it is.
#[must_use]
pub fn uri_path(uri: &str) -> Option<String> {
    let encoded = uri.strip_prefix("file://")?;
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded.as_bytes();
    while let Some((&byte, tail)) = rest.split_first() {
        if byte == b'%' {
            let hex = tail
                .get(..2)
                .filter(|h| h.iter().all(u8::is_ascii_hexdigit))?;
            let value = u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?;
            // An escaped slash would put a separator where the URI has none.
            if value == b'/' {
                return None;
            }
            bytes.push(value);
            rest = &tail[2..];
        } else {
            bytes.push(byte);
            rest = tail;
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    let segments_ok = path
        .strip_prefix('/')?
        .split('/')
        .all(|segment| !matches!(segment, "" | "." | ".."));
    let clean = !path.chars().any(char::is_control);
    (segments_ok && clean).then_some(path)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn encodes_every_path_segment() {
        assert_eq!(file_uri("/a b/ü#?.rs"), "file:///a%20b/%C3%BC%23%3F.rs");
        assert_eq!(document_uri("/root/", "src/x.rs"), "file:///root/src/x.rs");
        assert_eq!(
            document_uri("/Users/me/My Project", "src/main.rs"),
            "file:///Users/me/My%20Project/src/main.rs"
        );
    }

    #[test]
    fn decodes_file_uris_back_to_paths() {
        assert_eq!(
            uri_path("file:///Users/me/a%20b/%C3%BC.rs").as_deref(),
            Some("/Users/me/a b/ü.rs")
        );
        assert_eq!(uri_path("https://x"), None);
        assert_eq!(uri_path("file:///bad%zz"), None);
        assert_eq!(uri_path("file:///bad%2"), None);
        assert_eq!(uri_path("file:///%FF"), None);
        assert_eq!(uri_path("file://relative"), None);
        assert_eq!(uri_path("file:///a/%2B1"), Some("/a/+1".to_owned()));
        assert_eq!(uri_path("file:///a%+1"), None);
        assert_eq!(uri_path("file:///a%00b"), None);
        assert_eq!(uri_path("file:///a/../b"), None);
        assert_eq!(uri_path("file:///a/./b"), None);
        assert_eq!(uri_path("file:////x"), None);
        assert_eq!(uri_path("file:///a/"), None);
        assert_eq!(uri_path("file:///a%2Fb"), None);
        assert_eq!(
            document_key("file:///x/c++/a@b.rs"),
            "file:///x/c%2B%2B/a%40b.rs"
        );
        assert_eq!(document_key("untitled:1"), "untitled:1");
    }

    proptest! {
        #[test]
        fn a_path_there_and_back_is_the_same_path(segments in prop::collection::vec("[^/\\p{Cc}]{1,8}", 1..4)) {
            prop_assume!(segments.iter().all(|s| s != "." && s != ".."));
            let path = format!("/{}", segments.join("/"));
            prop_assert_eq!(uri_path(&file_uri(&path)), Some(path));
        }
    }
}
