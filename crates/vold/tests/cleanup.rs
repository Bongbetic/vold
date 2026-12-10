#[path = "../src/cleanup/validation.rs"]
mod validation;

use validation::{validate_completion, CompletionError};

#[test]
fn completed_output_requires_stop_nonempty_and_exact_sentinels() {
    let input = "before __VOLD_SNIPPET_0__ after __VOLD_SNIPPET_1__";
    assert_eq!(
        validate_completion(
            input,
            "before __VOLD_SNIPPET_0__ after __VOLD_SNIPPET_1__",
            "stop"
        ),
        Ok(())
    );
    for output in [
        "before __VOLD_SNIPPET_0__",
        "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_0__ __VOLD_SNIPPET_1__",
        "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_2__",
        "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_1__ __VOLD_SNIPPET_2__",
        "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_x__",
    ] {
        assert_eq!(
            validate_completion(input, output, "stop"),
            Err(CompletionError::Sentinel)
        );
    }
    assert_eq!(
        validate_completion("hello", "   ", "stop"),
        Err(CompletionError::Invalid)
    );
    assert_eq!(
        validate_completion("hello", "partial output", "length"),
        Err(CompletionError::Truncated)
    );
    assert_eq!(
        validate_completion("hello", "output", "other"),
        Err(CompletionError::Invalid)
    );
    assert_eq!(
        validate_completion("hello", "__VOLD_SNIPPET_0__", "stop"),
        Err(CompletionError::Sentinel)
    );
}
