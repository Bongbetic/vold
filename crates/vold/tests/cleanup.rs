use std::time::{Duration, Instant};

#[test]
fn protected_words_and_literal_before_non_snippet_remain_intact() {
    let mut cleaner = RuleCleaner::new(
        Profile::Prompt,
        vec![
            Entry::replacement("not", "yes"),
            Entry::replacement("one", "two"),
            Entry::replacement("hello", "hi"),
        ],
    );
    assert_eq!(
        cleaner
            .clean_dictation(
                1,
                "not one literally hello",
                Deadline(Instant::now() + Duration::from_secs(1))
            )
            .unwrap()
            .text(),
        "not one literally hi"
    );
}
use vold::cleanup::validation::{validate_completion, CompletionError};
use vold::cleanup::{Cleanup, Entry, Profile, RuleCleaner};
use vold::supervision::Deadline;

#[test]
fn rule_cleaner_removes_only_allowed_fillers_and_repetitions() {
    let mut cleaner = RuleCleaner::new(Profile::Default, vec![]);
    let result = cleaner
        .clean_dictation(
            1,
            "Um, the the like you know not 42 --flag foo_bar uh, done",
            Deadline(Instant::now() + Duration::from_secs(1)),
        )
        .unwrap();
    assert_eq!(
        result.text(),
        "the like you know not 42 --flag foo_bar done "
    );
    assert_eq!(result.fallback_chunks(), 0);
}

#[test]
fn dictionary_nfkc_longest_and_literal_snippets() {
    let entries = vec![
        Entry::replacement("café", "coffee"),
        Entry::replacement("café noir", "espresso"),
        Entry::snippet("insert bug template", "“Bug”\nSteps:"),
    ];
    let mut cleaner = RuleCleaner::new(Profile::Prompt, entries);
    let result = cleaner
        .clean_dictation(
            1,
            "ＣＡＦＥ\u{301} noir, literally insert bug template then insert bug template",
            Deadline(Instant::now() + Duration::from_secs(1)),
        )
        .unwrap();
    assert_eq!(
        result.text(),
        "espresso, insert bug template then “Bug” Steps:"
    );
}

#[test]
fn profile_preserves_literal_snippet_bytes_and_converts_spoken_newlines() {
    for (profile, expected) in [
        (Profile::Default, "“Bug” new line Steps: "),
        (Profile::Code, "“Bug”\nnew line Steps:"),
        (Profile::Prompt, "“Bug” new line Steps:"),
        (Profile::Document, "“Bug”\nnew line Steps: "),
    ] {
        let mut cleaner = RuleCleaner::new(
            profile,
            vec![Entry::snippet("insert bug", "“Bug”\nnew line Steps:")],
        );
        let output = cleaner
            .clean_dictation(
                1,
                "insert bug",
                Deadline(Instant::now() + Duration::from_secs(1)),
            )
            .unwrap();
        assert_eq!(output.text(), expected);
    }
    let mut cleaner = RuleCleaner::new(Profile::Document, vec![]);
    assert_eq!(
        cleaner
            .clean_dictation(
                1,
                "first new paragraph second",
                Deadline(Instant::now() + Duration::from_secs(1))
            )
            .unwrap()
            .text(),
        "first\n\nsecond "
    );
}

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
