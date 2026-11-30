//! JSON-RPC 2.0, as whole JSON texts (Axiomata-OS `editor/lsp/rpc.ts`; ED6, L1). Framing is the host's
//! (`axiomata-files`); here a message is read, and the client's messages and answers are written.
//!
//! Three kinds of incoming message: a **response** settles the request with its id, a **notification** goes to the
//! client, and a **request from the server** is answered — by the client where it knows the method, else with what
//! the protocol allows ([`default_answer`]), so a server asking for something nobody gives never waits forever.

use serde_json::{Value, json};

/// The protocol's "request cancelled": the answer is stale, not wrong.
pub const REQUEST_CANCELLED: i64 = -32800;
/// The protocol's "content modified": the text changed under the request — stale, not wrong.
pub const CONTENT_MODIFIED: i64 = -32801;
/// The protocol's "method not found".
const METHOD_NOT_FOUND: i64 = -32601;

/// A failed request: the server's error object.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the language server answered {code}: {message}")]
pub struct RpcError {
    /// The protocol's error code.
    pub code: i64,
    /// What the server says.
    pub message: String,
}

impl RpcError {
    /// Whether the request only came too late — the text changed, or it was cancelled — rather than failed.
    #[must_use]
    pub fn is_stale(&self) -> bool {
        self.code == REQUEST_CANCELLED || self.code == CONTENT_MODIFIED
    }
}

/// One message from the server, read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Incoming {
    /// The answer to request `id`.
    Response {
        id: u64,
        result: Result<Value, RpcError>,
    },
    /// A notification.
    Notification { method: String, params: Value },
    /// A request of the server's, to be answered under `id`.
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// Not a message of ours: not JSON, an answer with an id we never use, or no method at all.
    Junk,
}

/// Reads one message.
pub(crate) fn parse(text: &str) -> Incoming {
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Incoming::Junk;
    };
    let id = message.get("id").filter(|id| !id.is_null());
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match (message.get("method").and_then(Value::as_str), id) {
        (None, Some(id)) => {
            let Some(id) = id.as_u64() else {
                return Incoming::Junk;
            };
            let result = match message.get("error").filter(|e| !e.is_null()) {
                Some(error) => Err(RpcError {
                    code: error.get("code").and_then(Value::as_i64).unwrap_or(0),
                    message: error
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned(),
                }),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            Incoming::Response { id, result }
        }
        (Some(method), Some(id)) => Incoming::Request {
            id: id.clone(),
            method: method.to_owned(),
            params,
        },
        (Some(method), None) => Incoming::Notification {
            method: method.to_owned(),
            params,
        },
        (None, None) => Incoming::Junk,
    }
}

/// A request of ours.
pub(crate) fn request(id: u64, method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

/// A notification of ours.
pub(crate) fn notification(method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

/// Our answer to the server's request `id`.
pub(crate) fn answer(id: &Value, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// Our refusal of the server's request `id`.
pub(crate) fn refusal(id: &Value, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// Server requests a client may answer with nothing.
const EMPTY_ANSWER: [&str; 8] = [
    "window/workDoneProgress/create",
    "client/registerCapability",
    "client/unregisterCapability",
    "window/showMessageRequest",
    "workspace/diagnostic/refresh",
    "workspace/semanticTokens/refresh",
    "workspace/inlayHint/refresh",
    "workspace/codeLens/refresh",
];

/// The answer to a server's request the client has no handler for: `null` where the protocol allows an empty answer,
/// one `null` per item for `workspace/configuration`, and "method not found" for anything else.
pub(crate) fn default_answer(id: &Value, method: &str, params: &Value) -> String {
    if method == "workspace/configuration" {
        let items = params
            .get("items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        return answer(id, &Value::Array(vec![Value::Null; items]));
    }
    if EMPTY_ANSWER.contains(&method) {
        return answer(id, &Value::Null);
    }
    // The name is the server's; a long one is not echoed whole.
    let name: String = method.chars().take(100).collect();
    refusal(id, METHOD_NOT_FOUND, &format!("{name} is not supported"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Value {
        serde_json::from_str(text).expect("JSON")
    }

    #[test]
    fn reads_answers_errors_notifications_requests_and_junk() {
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":1,"result":42}"#),
            Incoming::Response {
                id: 1,
                result: Ok(json!(42))
            }
        );
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":2}"#),
            Incoming::Response {
                id: 2,
                result: Ok(Value::Null)
            }
        );
        let Incoming::Response {
            result: Err(error), ..
        } = parse(r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32801,"message":"modified"}}"#)
        else {
            panic!("an error answer");
        };
        assert!(error.is_stale());
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{}}"#),
            Incoming::Notification { .. }
        ));
        assert!(matches!(
            parse(r#"{"jsonrpc":"2.0","id":"s1","method":"workspace/applyEdit","params":{}}"#),
            Incoming::Request { .. }
        ));
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":4,"result":7,"error":null}"#),
            Incoming::Response {
                id: 4,
                result: Ok(json!(7))
            }
        );
        assert_eq!(parse("not json"), Incoming::Junk);
        assert_eq!(
            parse(r#"{"jsonrpc":"2.0","id":"x","result":1}"#),
            Incoming::Junk
        );
        assert_eq!(parse(r#"{"jsonrpc":"2.0"}"#), Incoming::Junk);
    }

    #[test]
    fn answers_empty_answers_configuration_and_unknown_requests() {
        let id = json!(11);
        assert_eq!(
            read(&default_answer(
                &id,
                "window/workDoneProgress/create",
                &json!({})
            ))["result"],
            Value::Null
        );
        assert_eq!(
            read(&default_answer(
                &json!(12),
                "workspace/configuration",
                &json!({ "items": [{}, {}] })
            ))["result"],
            json!([null, null])
        );
        assert_eq!(
            read(&default_answer(&json!(13), "made/up", &Value::Null))["error"]["code"],
            json!(-32601)
        );
    }
}
