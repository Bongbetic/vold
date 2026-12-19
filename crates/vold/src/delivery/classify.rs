//! Wayland data-control protocol selection and MIME classification (`REQ-INJ-01`, `OQ-04`).
use super::{ClipboardClass, ClipboardOffer, DeliveryError};
use glob::Pattern;
use vold_contract::DataControlProtocol;

pub const SECRET_CLIPBOARD_MIME: &str = "x-kde-passwordManagerHint";
pub const SECRET_CLIPBOARD_VALUE: &[u8] = b"secret";

/// Prefer `ext_data_control_v1` over `zwlr_data_control_v1`; fail closed if neither is advertised.
pub fn select_data_control_protocol(
    advertised: &[&str],
) -> Result<DataControlProtocol, DeliveryError> {
    if advertised
        .iter()
        .any(|g| *g == "ext_data_control_manager_v1" || *g == "ext_data_control_v1")
    {
        return Ok(DataControlProtocol::ExtDataControlV1);
    }
    if advertised
        .iter()
        .any(|g| *g == "zwlr_data_control_manager_v1" || *g == "zwlr_data_control_v1")
    {
        return Ok(DataControlProtocol::ZwlrDataControlV1);
    }
    Err(DeliveryError::ProtocolUnavailable)
}

/// Classify a clipboard offer as `Restorable` iff every MIME is either in `restorable_mimes`
/// (exact) or matches a glob in `ignorable_mimes`. Empty offers are `Restorable`.
pub fn classify_offer(
    offer: &ClipboardOffer,
    restorable_mimes: &[String],
    ignorable_mimes: &[String],
) -> ClipboardClass {
    if offer.mimes.is_empty() {
        return ClipboardClass::Restorable;
    }
    let patterns: Vec<Pattern> = ignorable_mimes
        .iter()
        .filter_map(|p| Pattern::new(p).ok())
        .collect();
    for mime in &offer.mimes {
        let is_restorable = restorable_mimes.iter().any(|r| r == mime);
        let is_ignorable = patterns.iter().any(|pat| pat.matches(mime));
        if !is_restorable && !is_ignorable {
            return ClipboardClass::Protected;
        }
    }
    ClipboardClass::Restorable
}

pub fn is_secret_offer(offer: &ClipboardOffer, secret_mimes: &[String]) -> bool {
    offer.mimes.iter().any(|m| {
        m == SECRET_CLIPBOARD_MIME || secret_mimes.iter().any(|configured| configured == m)
    })
}

pub fn has_text_mime(offer: &ClipboardOffer) -> bool {
    offer.mimes.iter().any(|m| {
        matches!(
            m.as_str(),
            "text/plain;charset=utf-8" | "text/plain" | "UTF8_STRING"
        )
    })
}
