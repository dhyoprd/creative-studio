//! fal, a cloud Provider (ADR-0004).

use studio_core::KeyCheck;

use crate::FAL;
use crate::http::{KeyHeader, Refusal};
use crate::key_check::KeyQuestion;

/// How fal takes a key.
/// <https://fal.ai/docs/api-reference/platform-apis/authentication>
pub(crate) const KEY: KeyHeader = KeyHeader {
    name: "authorization",
    scheme: "Key ",
};

/// The price of one Model. fal says of this call that it takes "Required
/// permissions: none. Any authenticated caller can use this API", so a key
/// limited to some Models or uses passes too, and that it answers a request
/// without a valid key with 401. It only reads a price list; nothing is
/// generated, and generations are what fal bills.
/// <https://fal.ai/docs/platform-apis/v1/models/pricing>, read 2026-12-23.
pub(crate) const KEY_QUESTION: KeyQuestion = KeyQuestion {
    provider: FAL,
    name: "fal",
    url: "https://api.fal.ai/v1/models/pricing?endpoint_id=fal-ai/flux/dev",
    key: KEY,
    read: read_refusal,
};

/// fal documents 401 for a key that is wrong or revoked, and 403 for one that
/// "does not carry the permission the endpoint requires".
/// <https://fal.ai/docs/api-reference/platform-apis/authentication#troubleshooting>
fn read_refusal(refusal: &Refusal) -> Option<KeyCheck> {
    match refusal.status {
        401 => Some(KeyCheck::Rejected),
        403 => Some(KeyCheck::Restricted {
            reason: "fal knows this key but didn't allow it to be checked. It may still \
                     generate; see its permissions at fal.ai/dashboard/keys"
                .to_owned(),
        }),
        _ => None,
    }
}
