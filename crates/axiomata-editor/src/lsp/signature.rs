//! Signature help (Axiomata-OS `editor/lsp/signature.ts`; ED6.6): while a call's arguments are typed, the called
//! function's signature with the current parameter marked — as blink.cmp shows it in the owner's Neovim.

use serde_json::Value;

use super::answers::doc_text;
use super::encoding::{PositionEncoding, byte_col};

/// What to show: the signature split around the active parameter, and what is said about it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SignatureView {
    /// The signature before the active parameter.
    pub before: String,
    /// The active parameter; empty when none is known.
    pub active: String,
    /// The signature after it.
    pub after: String,
    /// The active parameter's documentation, else the signature's, as Markdown.
    pub documentation: Option<String>,
    /// Which of several overloads this is, one-based, and how many there are; `None` for one.
    pub overloads: Option<(usize, usize)>,
}

/// Reads a `SignatureHelp` answer; `None` when there is nothing to show. A parameter's label given as offsets counts
/// in the agreed encoding, as positions do.
#[must_use]
pub fn parse_signature_help(raw: &Value, encoding: PositionEncoding) -> Option<SignatureView> {
    let signatures = raw.get("signatures")?.as_array()?;
    if signatures.is_empty() {
        return None;
    }
    let which = raw
        .get("activeSignature")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .filter(|&i| i < signatures.len())
        .unwrap_or(0);
    let sig = &signatures[which];
    let label = sig.get("label")?.as_str()?;
    // The signature's own active parameter wins over the answer's (LSP 3.16).
    let active = sig
        .get("activeParameter")
        .and_then(Value::as_u64)
        .or_else(|| raw.get("activeParameter").and_then(Value::as_u64));
    let param = active
        .and_then(|i| usize::try_from(i).ok())
        .and_then(|i| sig.get("parameters")?.as_array()?.get(i));
    let span = match param.and_then(|p| p.get("label")) {
        Some(Value::Array(offsets)) if offsets.len() == 2 => {
            let at = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
            match (at(&offsets[0]), at(&offsets[1])) {
                (Some(from), Some(to)) if from <= to => {
                    // Offsets past the label are no span at all, as in the TS.
                    let total = super::encoding::protocol_col(label, label.len(), encoding);
                    (to <= total).then(|| {
                        (
                            byte_col(label, from, encoding),
                            byte_col(label, to, encoding),
                        )
                    })
                }
                _ => None,
            }
        }
        Some(Value::String(text)) if !text.is_empty() => {
            // A string label is found in the signature, after its name (the `(`).
            let after_name = label.find('(').unwrap_or(0);
            label[after_name..]
                .find(text.as_str())
                .map(|start| (after_name + start, after_name + start + text.len()))
        }
        _ => None,
    };
    let (from, to) = span.unwrap_or((label.len(), label.len()));
    Some(SignatureView {
        before: label[..from].to_owned(),
        active: label[from..to].to_owned(),
        after: label[to..].to_owned(),
        documentation: doc_text(param.and_then(|p| p.get("documentation")))
            .or_else(|| doc_text(sig.get("documentation"))),
        overloads: (signatures.len() > 1).then_some((which + 1, signatures.len())),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn marks_the_active_parameter_by_offsets_or_by_its_text_and_prefers_the_signatures_own_index() {
        let by_offsets = parse_signature_help(
            &json!({
                "signatures": [{
                    "label": "fn push(&mut self, value: T)",
                    "parameters": [{ "label": [8, 17] }, { "label": [19, 27], "documentation": "The **value**." }],
                }],
                "activeParameter": 1,
            }),
            PositionEncoding::Utf16,
        );
        assert_eq!(
            by_offsets,
            Some(SignatureView {
                before: "fn push(&mut self, ".to_owned(),
                active: "value: T".to_owned(),
                after: ")".to_owned(),
                documentation: Some("The **value**.".to_owned()),
                overloads: None,
            })
        );
        let by_text = parse_signature_help(
            &json!({
                "signatures": [
                    { "label": "f(a, b)", "parameters": [{ "label": "a" }, { "label": "b" }], "activeParameter": 0 },
                    { "label": "f(a)", "parameters": [{ "label": "a" }] },
                ],
                "activeSignature": 0,
                "activeParameter": 1,
            }),
            PositionEncoding::Utf16,
        )
        .expect("a signature");
        assert_eq!(
            (
                by_text.before.as_str(),
                by_text.active.as_str(),
                by_text.after.as_str(),
                by_text.overloads
            ),
            ("f(", "a", ", b)", Some((1, 2)))
        );
    }

    #[test]
    fn shows_a_signature_without_a_known_parameter_unmarked_and_nothing_for_an_empty_answer() {
        assert_eq!(
            parse_signature_help(
                &json!({
                    "signatures": [{ "label": "g()", "documentation": { "kind": "plaintext", "value": "a*b" } }],
                }),
                PositionEncoding::Utf16
            ),
            Some(SignatureView {
                before: "g()".to_owned(),
                active: String::new(),
                after: String::new(),
                documentation: Some("a\\*b".to_owned()),
                overloads: None,
            })
        );
        assert_eq!(
            parse_signature_help(&json!({ "signatures": [] }), PositionEncoding::Utf16),
            None
        );
        assert_eq!(
            parse_signature_help(&Value::Null, PositionEncoding::Utf16),
            None
        );
    }

    #[test]
    fn counts_label_offsets_in_the_agreed_encoding() {
        // "ä" is one UTF-16 unit and two bytes.
        let help = json!({
            "signatures": [{ "label": "f(ä: u8)", "parameters": [{ "label": [2, 7] }] }],
            "activeParameter": 0,
        });
        let utf16 = parse_signature_help(&help, PositionEncoding::Utf16).expect("a signature");
        assert_eq!(utf16.active, "ä: u8");
        let help8 = json!({
            "signatures": [{ "label": "f(ä: u8)", "parameters": [{ "label": [2, 8] }] }],
            "activeParameter": 0,
        });
        assert_eq!(
            parse_signature_help(&help8, PositionEncoding::Utf8)
                .map(|s| s.active)
                .as_deref(),
            Some("ä: u8")
        );
        // Offsets past the label mark nothing.
        let past = json!({
            "signatures": [{ "label": "f()", "parameters": [{ "label": [2, 40] }] }],
            "activeParameter": 0,
        });
        assert_eq!(
            parse_signature_help(&past, PositionEncoding::Utf16)
                .map(|s| s.active)
                .as_deref(),
            Some("")
        );
    }
}
