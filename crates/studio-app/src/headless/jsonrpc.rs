//! The JSON-RPC 2.0 envelope around the Command/Event API: reading request
//! objects and writing responses and notifications.

use serde_json::{Map, Value, json};
use studio_core::Error;

/// JSON-RPC's own codes, for messages that never reach the API.
const PARSE_ERROR: i32 = -32700;
const INVALID_REQUEST: i32 = -32600;

/// One request object, with `jsonrpc` and `id` taken off: what is left is
/// the API's own request, `method`, `params` and any `expect_revision`.
pub(super) struct Call {
    pub id: Option<Value>,
    pub method: String,
    pub body: Map<String, Value>,
}

impl Call {
    /// Reads one text message. A message that isn't a single JSON-RPC 2.0
    /// request object comes back as the error response to send instead.
    pub fn parse(text: &str) -> Result<Call, String> {
        let message: Value = serde_json::from_str(text)
            .map_err(|error| protocol_error(&Value::Null, PARSE_ERROR, &error.to_string()))?;
        let Value::Object(mut body) = message else {
            let reason = if message.is_array() {
                "batch requests are not supported"
            } else {
                "a request must be a JSON object"
            };
            return Err(protocol_error(&Value::Null, INVALID_REQUEST, reason));
        };
        let id = body.remove("id");
        let reply_id = id.clone().unwrap_or(Value::Null);
        if !matches!(
            id,
            None | Some(Value::Null | Value::Number(_) | Value::String(_))
        ) {
            return Err(protocol_error(
                &Value::Null,
                INVALID_REQUEST,
                "an id must be a number or a string",
            ));
        }
        if body.remove("jsonrpc") != Some(json!("2.0")) {
            return Err(protocol_error(
                &reply_id,
                INVALID_REQUEST,
                r#"a request needs "jsonrpc": "2.0""#,
            ));
        }
        let Some(Value::String(method)) = body.get("method") else {
            return Err(protocol_error(
                &reply_id,
                INVALID_REQUEST,
                "a request needs a method name",
            ));
        };
        Ok(Call {
            method: method.clone(),
            id,
            body,
        })
    }

    /// The response to send, or nothing if the call was a notification.
    pub fn respond(self, outcome: Result<Value, Error>) -> Option<String> {
        let id = self.id?;
        let response = match outcome {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": error.code(),
                    "message": error.to_string(),
                    "data": error,
                },
            }),
        };
        Some(response.to_string())
    }
}

/// A notification: a method and params, with no id and no response.
pub(super) fn notification(method: &str, params: &impl serde::Serialize) -> String {
    json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

fn protocol_error(id: &Value, code: i32, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message },
    })
    .to_string()
}
