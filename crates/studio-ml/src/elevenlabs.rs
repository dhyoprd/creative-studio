//! ElevenLabs, a cloud Provider (ADR-0004).

mod sound_effects;

use serde::Deserialize;
use serde_json::Value;
use studio_core::KeyCheck;

use crate::ELEVENLABS;
use crate::http::{KeyHeader, Refusal};
use crate::key_check::KeyQuestion;

pub(crate) use sound_effects::ElevenLabs;

/// How ElevenLabs takes a key.
/// <https://elevenlabs.io/docs/api-reference/authentication>
pub(crate) const KEY: KeyHeader = KeyHeader {
    name: "xi-api-key",
    scheme: "",
};

/// The account the key belongs to, which only a valid key can ask for. It
/// only reads; ElevenLabs bills credits for what it generates.
///
/// A key limited to some uses needs `user_read` for it, so one that may only
/// make sound effects is refused here, and still good. No call is documented
/// that every key may make.
/// <https://elevenlabs.io/docs/api-reference/user/get>, read 2026-12-23.
pub(crate) const KEY_QUESTION: KeyQuestion = KeyQuestion {
    provider: ELEVENLABS,
    name: "ElevenLabs",
    url: "https://api.elevenlabs.io/v1/user",
    key: KEY,
    read: read_refusal,
};

/// ElevenLabs' error body, as far as it says what was wrong. `status` is what
/// older errors have in place of `code`.
/// <https://elevenlabs.io/docs/eleven-api/resources/errors>
#[derive(Default, Deserialize)]
#[serde(default)]
struct Detail {
    r#type: Option<String>,
    code: Option<String>,
    status: Option<String>,
    /// For people.
    message: Option<String>,
}

impl Detail {
    /// What the body of `refusal` says, in any of the forms ElevenLabs
    /// documents: `detail` is an object, or the list of what is wrong with a
    /// request.
    fn of(refusal: &Refusal) -> Detail {
        #[derive(Deserialize)]
        struct Body {
            detail: Value,
        }
        let detail = serde_json::from_str::<Body>(&refusal.body).map(|body| body.detail);
        match detail.unwrap_or_default() {
            Value::Array(errors) => {
                let wrong: Vec<_> = errors.iter().filter_map(|e| e["msg"].as_str()).collect();
                Detail {
                    message: (!wrong.is_empty()).then(|| wrong.join("; ")),
                    ..Detail::default()
                }
            }
            Value::String(message) => Detail {
                message: Some(message),
                ..Detail::default()
            },
            detail => serde_json::from_value(detail).unwrap_or_default(),
        }
    }

    /// The most specific error code: `status` when it says more than a
    /// generic `code` like `"unauthorized"`, otherwise `code` then `status`.
    /// ElevenLabs answers a restricted key with `code: "unauthorized"` and
    /// `status: "missing_permissions"`.
    fn code(&self) -> Option<&str> {
        match (self.code.as_deref(), self.status.as_deref()) {
            (Some("unauthorized"), Some(status)) if status != "unauthorized" => Some(status),
            (Some(code), _) => Some(code),
            (None, status) => status,
        }
    }

    /// Whether this refusal is about the key itself rather than permissions,
    /// credit or the request.
    fn is_about_the_key(&self) -> bool {
        match self.code() {
            Some(
                "invalid_api_key"
                | "missing_api_key"
                | "invalid_authorization_header"
                | "unauthorized"
                | "sign_in_required",
            ) => true,
            Some("missing_permissions" | "insufficient_permissions") => false,
            Some(_) => self.r#type.as_deref() == Some("authentication_error"),
            None => self.r#type.as_deref() != Some("authorization_error"),
        }
    }

    /// Whether this refusal explicitly says the error is about the key.
    /// ElevenLabs answers an invalid `sk_...` key with 400 in practice, both
    /// on `/v1/user` and on `/v1/sound-generation`.
    fn is_explicitly_about_the_key(&self) -> bool {
        self.is_about_the_key()
            && (self.code().is_some() || self.r#type.as_deref() == Some("authentication_error"))
    }
}

/// The documentation gives 401 to a bad key and 403 to a key without the
/// permission. In practice a good key gets 401 too, with the status
/// `missing_permissions` or `detected_unusual_activity`
/// (<https://github.com/n8n-io/n8n/issues/17252> quotes one), and a bad
/// `sk_...` key gets 400 with `invalid_api_key`. So a 401 that names another
/// reason than the key doesn't reject it, and a 400 rejects it only when it
/// names the key.
///
/// Only a refusal that names the permission is put down to it. A 403 alone
/// isn't enough: a key used from an address it isn't allowed from gets one
/// too
/// (<https://elevenlabs.io/docs/overview/administration/workspaces/api-keys#ip-allowlisting>).
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    let detail = Detail::of(refusal);
    let reason = match (refusal.status, detail.code()) {
        (400, _) if detail.is_explicitly_about_the_key() => return Some(KeyCheck::Rejected),
        (401, _) if detail.is_about_the_key() => return Some(KeyCheck::Rejected),
        (401 | 403, Some("missing_permissions" | "insufficient_permissions")) => {
            "ElevenLabs knows this key but didn't allow it to be checked. It may still \
             generate; to check it, give it the User (read) permission at \
             elevenlabs.io/app/developers/api-keys"
                .to_owned()
        }
        (401 | 403, Some(code)) if is_plain(code) => format!(
            "ElevenLabs refused the check for another reason than a bad key: {code}. The key \
             may still generate"
        ),
        (401 | 403, _) => "ElevenLabs refused the check without a reason this app knows. The \
                           key may still generate"
            .to_owned(),
        _ => return None,
    };
    Some(KeyCheck::Restricted { reason })
}

/// Whether `code` is a short identifier like the documented ones, and so fit
/// to show. Those have no digits, and a key has some.
fn is_plain(code: &str) -> bool {
    (1..=40).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(status: u16, body: &str) -> Option<KeyCheck> {
        read_refusal(&Refusal {
            host: "api.elevenlabs.io".to_owned(),
            status,
            retry_after: None,
            headers: reqwest::header::HeaderMap::new(),
            body: body.to_owned(),
        })
    }

    #[test]
    fn a_401_rejects_the_key_unless_it_names_another_reason() {
        for bad_key in [
            r#"{"detail":{"type":"authentication_error","code":"invalid_api_key"}}"#,
            r#"{"detail":{"status":"invalid_api_key","message":"Invalid API key"}}"#,
            r#"{"detail":{"type":"authentication_error","code":"api_key_expired"}}"#,
            r#"{"detail":"Unauthorized"}"#,
            "",
        ] {
            assert_eq!(read(401, bad_key), Some(KeyCheck::Rejected), "{bad_key}");
        }
    }

    /// ElevenLabs answers an invalid `sk_...` key with 400 in practice, both
    /// on `/v1/user` and on `/v1/sound-generation`.
    #[test]
    fn a_400_rejects_the_key_only_when_it_names_the_key() {
        for bad_key in [
            r#"{"detail":{"type":"authentication_error","code":"invalid_api_key","message":"API key is invalid.","status":"invalid_api_key","param":"api_key"}}"#,
            r#"{"detail":{"status":"invalid_api_key"}}"#,
            r#"{"detail":{"type":"authentication_error"}}"#,
        ] {
            assert_eq!(read(400, bad_key), Some(KeyCheck::Rejected), "{bad_key}");
        }
        for other in [
            "",
            r#"{"detail":"Bad request"}"#,
            r#"{"detail":{"code":"quota_exceeded"}}"#,
            r#"{"detail":{"type":"authorization_error","code":"missing_permissions"}}"#,
        ] {
            assert_eq!(read(400, other), None, "{other}");
        }
    }

    /// Why the check was refused, if that doesn't reject the key.
    fn restricted(status: u16, body: &str) -> String {
        match read(status, body) {
            Some(KeyCheck::Restricted { reason }) => reason,
            other => panic!("expected Restricted for {status} {body}, got {other:?}"),
        }
    }

    #[test]
    fn a_missing_permission_is_what_the_user_is_told_to_add() {
        for (status, body) in [
            (
                401,
                r#"{"detail":{"status":"missing_permissions","message":"user_read"}}"#,
            ),
            (
                401,
                r#"{"detail":{"type":"authentication_error","code":"unauthorized","message":"The API key you used is missing the permission user_read to execute this operation.","status":"missing_permissions","request_id":"scrubbed0001"}}"#,
            ),
            (
                403,
                r#"{"detail":{"type":"authorization_error","code":"insufficient_permissions"}}"#,
            ),
        ] {
            let reason = restricted(status, body);
            assert!(
                reason.contains("give it the User (read) permission"),
                "{reason}"
            );
        }
    }

    #[test]
    fn another_reason_is_named_by_its_code_and_blames_no_permission() {
        for (status, code, body) in [
            (
                401,
                "detected_unusual_activity",
                r#"{"detail":{"status":"detected_unusual_activity","message":"Free text."}}"#,
            ),
            (
                403,
                "forbidden",
                r#"{"detail":{"type":"authorization_error","code":"forbidden","message":"Free text."}}"#,
            ),
        ] {
            let reason = restricted(status, body);
            assert!(reason.contains(code), "{reason}");
            assert!(!reason.contains("permission"), "{reason}");
            assert!(!reason.contains("Free text"), "{reason}");
        }
    }

    /// An address the key isn't allowed from gets a 403 as well.
    #[test]
    fn a_403_that_names_no_reason_blames_no_permission() {
        for body in [
            "",
            r#"{"detail":"Free text."}"#,
            r#"{"detail":{"type":"authorization_error"}}"#,
        ] {
            let reason = restricted(403, body);
            assert!(reason.contains("without a reason"), "{reason}");
            assert!(!reason.contains("permission"), "{reason}");
            assert!(!reason.contains("Free text"), "{reason}");
        }
    }

    #[test]
    fn a_code_that_is_no_plain_identifier_is_not_passed_on() {
        for code in [
            "Your address is not allowed",
            "not-a-real-key-4f1c9b",
            "sk_0f1e2d3c",
            "a_code_that_goes_on_for_longer_than_any_does",
        ] {
            let body = format!(r#"{{"detail":{{"code":"{code}"}}}}"#);
            let reason = restricted(403, &body);
            assert!(!reason.contains(code), "{reason}");
        }
    }
}
