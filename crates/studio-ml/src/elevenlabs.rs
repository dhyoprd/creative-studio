//! ElevenLabs, a cloud Provider (ADR-0004).

use serde::Deserialize;
use studio_core::KeyCheck;

use crate::ELEVENLABS;
use crate::http::{KeyHeader, Refusal};
use crate::key_check::KeyQuestion;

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
}

/// The documentation gives 401 to a bad key and 403 to a key without the
/// permission, or from an address it isn't allowed from. In practice a good
/// key gets 401 too, with the status `missing_permissions` or
/// `detected_unusual_activity` (<https://github.com/n8n-io/n8n/issues/17252>
/// quotes one). So a 401 that names another reason than the key doesn't
/// reject it.
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    #[derive(Deserialize)]
    struct Body {
        detail: Detail,
    }
    let detail = serde_json::from_str::<Body>(&refusal.body)
        .map(|body| body.detail)
        .unwrap_or_default();
    let reason = detail.code.or(detail.status);
    let about_the_key = match reason.as_deref() {
        Some(
            "invalid_api_key"
            | "missing_api_key"
            | "invalid_authorization_header"
            | "unauthorized"
            | "sign_in_required",
        )
        | None => true,
        Some("missing_permissions" | "insufficient_permissions") => false,
        Some(_) => detail.r#type.as_deref() == Some("authentication_error"),
    };
    match refusal.status {
        401 if about_the_key => Some(KeyCheck::Rejected),
        401 | 403 => Some(KeyCheck::Restricted {
            reason: "ElevenLabs knows this key but didn't allow it to be checked. It may \
                     still generate; to check it, give it the User (read) permission at \
                     elevenlabs.io/app/developers/api-keys"
                .to_owned(),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(status: u16, body: &str) -> Option<KeyCheck> {
        read_refusal(&Refusal {
            host: "api.elevenlabs.io".to_owned(),
            status,
            retry_after: None,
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
        for good_key in [
            r#"{"detail":{"status":"missing_permissions","message":"user_read"}}"#,
            r#"{"detail":{"type":"authorization_error","code":"insufficient_permissions"}}"#,
            r#"{"detail":{"status":"detected_unusual_activity","message":""}}"#,
        ] {
            assert!(
                matches!(read(401, good_key), Some(KeyCheck::Restricted { .. })),
                "{good_key}"
            );
        }
    }
}
