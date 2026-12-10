//! Completion validation, independent of transport and delivery.

#[derive(Debug, PartialEq, Eq)]
pub enum CompletionError {
    Truncated,
    Invalid,
    Sentinel,
}

/// Reject incomplete output before it can be treated as deliverable text.
pub fn validate_completion(
    input: &str,
    output: &str,
    finish_reason: &str,
) -> Result<(), CompletionError> {
    if finish_reason == "length" {
        return Err(CompletionError::Truncated);
    }
    if finish_reason != "stop" || output.trim().is_empty() {
        return Err(CompletionError::Invalid);
    }
    let mut expected = sentinels(input)?;
    let mut actual = sentinels(output)?;
    expected.sort_unstable();
    actual.sort_unstable();
    if expected != actual {
        return Err(CompletionError::Sentinel);
    }
    Ok(())
}

fn sentinels(mut text: &str) -> Result<Vec<&str>, CompletionError> {
    const PREFIX: &str = "__VOLD_SNIPPET_";
    let mut found = Vec::new();
    while let Some(start) = text.find(PREFIX) {
        text = &text[start..];
        let digits = &text[PREFIX.len()..];
        let len = digits.bytes().take_while(u8::is_ascii_digit).count();
        if len == 0 || !digits[len..].starts_with("__") {
            return Err(CompletionError::Sentinel);
        }
        let end = PREFIX.len() + len + 2;
        found.push(&text[..end]);
        text = &text[end..];
    }
    Ok(found)
}
