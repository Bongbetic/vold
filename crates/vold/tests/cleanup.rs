use std::time::{Duration, Instant};

#[test]
fn uds_health_parses_ready_response() {
    use std::io::{Read, Write};
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    use vold::cleanup::LlmTransport;
    let dir = std::env::temp_dir().join(format!("vold-health-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let path = dir.join("llm.sock");
    let listener = UnixListener::bind(&path).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 2048];
        let n = stream.read(&mut request).unwrap();
        assert!(std::str::from_utf8(&request[..n])
            .unwrap()
            .starts_with("GET /health HTTP/1.1\r\n"));
        let body = "{\"status\":\"ok\"}";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    let client = LlmTransport::new(path.clone());
    assert_eq!(
        client.health(Deadline(Instant::now() + Duration::from_secs(2))),
        Ok(true)
    );
    server.join().unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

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

#[test]
fn pipeline_unavailable_uses_whole_transcript_without_socket_requests_at_34c() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    fixture.listener.set_nonblocking(true).unwrap();
    let transcript = vec!["word"; 450].join(" ");
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Unavailable,
        Duration::from_secs(70),
    );
    let result = pipeline
        .clean_dictation(
            1,
            &transcript,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), transcript);
    assert_eq!(result.total_chunks(), 1);
    assert_eq!(result.fallback_chunks(), 1);
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    assert!(fixture.listener.accept().is_err());
}

#[test]
fn pipeline_disabled_does_not_count_as_fallback_or_connect() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    fixture.listener.set_nonblocking(true).unwrap();
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Disabled,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "um, safe text",
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert_eq!(result.text(), "safe text");
    assert_eq!(result.fallback_chunks(), 0);
    assert!(fixture.listener.accept().is_err());
}

#[test]
fn prepared_snippets_validate_before_expansion_and_fallback() {
    use vold::cleanup::PreparedText;
    let entries = vec![Entry::snippet("insert bug", "“Bug”\nSteps:")];
    let prepared = PreparedText::new("um, insert bug", Profile::Prompt, &entries).unwrap();
    assert_eq!(prepared.input(), "um, __VOLD_SNIPPET_0__");
    assert_eq!(
        prepared.finish("OK __VOLD_SNIPPET_0__", "stop").unwrap(),
        "OK “Bug” Steps:"
    );
    for bad in [
        "OK",
        "OK __VOLD_SNIPPET_1__",
        "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_0__",
        "__VOLD_SNIPPET_x__",
    ] {
        assert_eq!(prepared.finish(bad, "stop"), Err(CompletionError::Sentinel));
    }
    assert_eq!(
        prepared.finish("partial __VOLD_SNIPPET_0__", "length"),
        Err(CompletionError::Truncated)
    );
    assert_eq!(prepared.fallback().unwrap(), "“Bug” Steps:");
}

#[test]
fn rules_keep_punctuation_and_match_decomposed_accents_by_original_spans() {
    let mut cleaner = RuleCleaner::new(Profile::Prompt, vec![Entry::replacement("café", "coffee")]);
    let deadline = || Deadline(Instant::now() + Duration::from_secs(1));
    assert_eq!(
        cleaner
            .clean_dictation(1, "start um. next uh, done", deadline())
            .unwrap()
            .text(),
        "start. next done"
    );
    assert_eq!(
        cleaner
            .clean_dictation(1, "(cafe\u{301})!", deadline())
            .unwrap()
            .text(),
        "(coffee)!"
    );
    assert_eq!(
        cleaner
            .clean_dictation(1, "the the. next", deadline())
            .unwrap()
            .text(),
        "the. next"
    );
}

#[test]
fn document_newline_phrases_at_edges_and_adjacent() {
    let mut cleaner = RuleCleaner::new(Profile::Document, vec![]);
    let deadline = || Deadline(Instant::now() + Duration::from_secs(1));
    assert_eq!(
        cleaner
            .clean_dictation(1, "new line café new paragraph", deadline())
            .unwrap()
            .text(),
        "\ncafé\n\n "
    );
    assert_eq!(
        cleaner
            .clean_dictation(1, "a new line new line b", deadline())
            .unwrap()
            .text(),
        "a\n\nb "
    );
}

#[test]
fn preparation_preserves_literal_sentinels_and_protects_contractions() {
    use vold::cleanup::PreparedText;
    let literal = PreparedText::new("__VOLD_SNIPPET_0__", Profile::Code, &[]).unwrap();
    assert_eq!(
        literal.finish("__VOLD_SNIPPET_0__", "stop").unwrap(),
        "__VOLD_SNIPPET_0__"
    );
    let entries = vec![
        Entry::replacement("can't", "can"),
        Entry::replacement("first", "second"),
        Entry::replacement("--safe", "unsafe"),
    ];
    let mut cleaner = RuleCleaner::new(Profile::Code, entries);
    assert_eq!(
        cleaner
            .clean_dictation(
                1,
                "can't first --safe",
                Deadline(Instant::now() + Duration::from_secs(1))
            )
            .unwrap()
            .text(),
        "can't first --safe"
    );
}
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

/// T7.5 synthetic profile fixtures: invented example sentences (not
/// real dictation) pinning per-profile spoken-formatting guardrails.
#[test]
fn synthetic_profile_fixtures_t7_5() {
    let clean = |profile: Profile, input: &str| {
        RuleCleaner::new(profile, vec![])
            .clean_dictation(1, input, Deadline(Instant::now() + Duration::from_secs(1)))
            .unwrap()
            .text()
            .to_string()
    };
    // Document converts spoken breaks; Code/Prompt keep the words.
    assert_eq!(
        clean(Profile::Document, "alpha summary new line beta detail"),
        "alpha summary\nbeta detail "
    );
    assert_eq!(
        clean(Profile::Document, "alpha summary new paragraph beta detail"),
        "alpha summary\n\nbeta detail "
    );
    for profile in [Profile::Code, Profile::Prompt, Profile::Default] {
        let out = clean(profile, "alpha summary new line beta detail");
        assert!(
            out.contains("new line"),
            "{profile:?} must not convert spoken breaks: {out:?}"
        );
    }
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

struct SocketFixture {
    dir: std::path::PathBuf,
    path: std::path::PathBuf,
    listener: std::os::unix::net::UnixListener,
}
impl SocketFixture {
    fn new() -> Self {
        use std::os::unix::{fs::PermissionsExt, net::UnixListener};
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "vold-fixture-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.join("llm.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        Self {
            dir,
            path,
            listener,
        }
    }
}
impl Drop for SocketFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_dir(&self.dir);
    }
}
fn read_http_request(stream: &mut std::os::unix::net::UnixStream) -> (String, serde_json::Value) {
    use std::io::Read;
    let mut data = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        let n = stream.read(&mut buffer).unwrap();
        assert!(n > 0);
        data.extend_from_slice(&buffer[..n]);
        if let Some(split) = data.windows(4).position(|x| x == b"\r\n\r\n") {
            let head = std::str::from_utf8(&data[..split]).unwrap();
            let length: usize = head
                .lines()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .map(|s| s.parse().unwrap())
                })
                .unwrap_or(0);
            if data.len() >= split + 4 + length {
                let body = serde_json::from_slice(&data[split + 4..split + 4 + length]).unwrap();
                return (head.lines().next().unwrap().to_owned(), body);
            }
        }
    }
}
fn respond(stream: &mut std::os::unix::net::UnixStream, body: &str) {
    use std::io::Write;
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
    .unwrap();
}

#[test]
fn uds_template_and_tokenizer_count_explicit_special_tokens() {
    use vold::cleanup::LlmTransport;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        assert_eq!(path, "POST /apply-template HTTP/1.1");
        assert_eq!(body["messages"][0]["content"], "system");
        assert_eq!(body["messages"][1]["content"], "input");
        respond(&mut stream, r#"{"prompt":"<s>rendered</s>"}"#);
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        assert_eq!(path, "POST /tokenize HTTP/1.1");
        assert_eq!(body["content"], "<s>rendered</s>");
        assert_eq!(body["add_special"], true);
        assert_eq!(body["parse_special"], true);
        respond(&mut stream, r#"{"tokens":[1,2,3]}"#);
    });
    let client = LlmTransport::new(&fixture.path);
    let deadline = Deadline(Instant::now() + Duration::from_secs(2));
    let prompt = client.apply_template("system", "input", deadline).unwrap();
    assert_eq!(client.tokenize_with_special(&prompt, true, deadline), Ok(3));
    server.join().unwrap();
}

#[test]
fn budget_planner_rejects_301_token_dictation_without_chat() {
    use vold::cleanup::{BudgetError, BudgetMode, BudgetPlanner, LlmTransport};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        assert_eq!(path, "POST /tokenize HTTP/1.1");
        assert_eq!(body["add_special"], false);
        assert_eq!(body["parse_special"], true);
        respond(
            &mut stream,
            &format!("{{\"tokens\":[{}]}}", vec!["1"; 301].join(",")),
        );
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err());
    });
    let transport = LlmTransport::new(&fixture.path);
    let planner = BudgetPlanner::new(&transport);
    let result = planner.plan(
        "base",
        "synthetic",
        &[],
        BudgetMode::Dictation(Duration::from_secs(2)),
        Deadline(Instant::now() + Duration::from_secs(2)),
    );
    assert!(matches!(result, Err(BudgetError::NeedsChunking)));
    server.join().unwrap();
}

#[test]
fn uds_tokenizer_and_chat_exchange_json_and_finish_reason() {
    use vold::cleanup::LlmTransport;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (request, body) = read_http_request(&mut stream);
        assert_eq!(request, "POST /tokenize HTTP/1.1");
        assert_eq!(body["content"], "synthetic input");
        respond(&mut stream, r#"{"tokens":[10,11,12]}"#);
        let (mut stream, _) = listener.accept().unwrap();
        let (request, body) = read_http_request(&mut stream);
        assert_eq!(request, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(body["messages"][0]["content"], "synthetic system");
        assert_eq!(body["messages"][1]["content"], "synthetic input");
        assert_eq!(body["max_tokens"], 120);
        assert_eq!(body["temperature"], serde_json::json!(0.05));
        assert_eq!(body["stream"], false);
        respond(
            &mut stream,
            r#"{"choices":[{"message":{"content":"partial"},"finish_reason":"length"}]}"#,
        );
    });
    let client = LlmTransport::new(&fixture.path);
    assert_eq!(
        client.tokenize(
            "synthetic input",
            Deadline(Instant::now() + Duration::from_secs(2))
        ),
        Ok(3)
    );
    let completion = client
        .chat(
            "synthetic system",
            "synthetic input",
            120,
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert_eq!(completion.text, "partial");
    assert_eq!(completion.finish_reason, "length");
    server.join().unwrap();
}

#[test]
fn uds_timeout_and_malformed_responses_fail_closed() {
    use vold::cleanup::{LlmTransport, TransportError};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond(&mut stream, "not json");
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond(&mut stream, r#"{"choices":[{"message":{"content":"x"}}]}"#);
        let (_stream, _) = listener.accept().unwrap();
        std::thread::sleep(Duration::from_millis(200));
    });
    let client = LlmTransport::new(&fixture.path);
    assert_eq!(
        client.tokenize("input", Deadline(Instant::now() + Duration::from_secs(2))),
        Err(TransportError::InvalidResponse)
    );
    assert!(matches!(
        client.chat(
            "system",
            "input",
            120,
            Deadline(Instant::now() + Duration::from_secs(2))
        ),
        Err(TransportError::InvalidResponse)
    ));
    assert_eq!(
        client.health(Deadline(Instant::now() + Duration::from_millis(40))),
        Err(TransportError::Timeout)
    );
    server.join().unwrap();
}

#[test]
fn uds_rejects_redirect_unsafe_permissions_and_oversized_response() {
    use std::io::{Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use vold::cleanup::{LlmTransport, TransportError};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 2048];
        assert!(stream.read(&mut request).unwrap() > 0);
        stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        assert!(stream.read(&mut request).unwrap() > 0);
        let payload = vec![b'x'; 1024 * 1024 + 1];
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            payload.len()
        )
        .unwrap();
        let _ = stream.write_all(&payload);
    });
    let client = LlmTransport::new(&fixture.path);
    let deadline = || Deadline(Instant::now() + Duration::from_secs(2));
    assert_eq!(
        client.health(deadline()),
        Err(TransportError::HttpStatus(302))
    );
    assert_eq!(client.health(deadline()), Err(TransportError::TooLarge));
    server.join().unwrap();
    std::fs::set_permissions(&fixture.path, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert_eq!(client.health(deadline()), Err(TransportError::Unavailable));
    assert_eq!(
        client.health(Deadline(Instant::now())),
        Err(TransportError::Timeout)
    );
}

#[test]
fn budget_numeric_boundaries_use_exact_template_counts() {
    use vold::cleanup::{BudgetError, BudgetMode, BudgetPlanner, LlmTransport};
    let cases = [
        (300, 220, 400, false, 0),
        (301, 0, 0, false, 1),
        (300, 221, 400, false, 2),
        (400, 220, 620, true, 0),
        (400, 220, 621, true, 2),
        (401, 0, 0, true, 3),
    ];
    for (input_count, system_count, full_count, command, expected) in cases {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let token_counts = if expected == 1 || expected == 3 {
                vec![input_count]
            } else {
                vec![input_count, system_count, full_count]
            };
            for (i, count) in token_counts.into_iter().enumerate() {
                if i > 0 {
                    let (mut stream, _) = listener.accept().unwrap();
                    let (path, body) = read_http_request(&mut stream);
                    assert_eq!(path, "POST /apply-template HTTP/1.1");
                    let user = body["messages"][1]["content"].as_str().unwrap();
                    assert_eq!(user.is_empty(), i == 1);
                    respond(
                        &mut stream,
                        if i == 1 {
                            r#"{"prompt":"empty-render"}"#
                        } else {
                            r#"{"prompt":"full-render"}"#
                        },
                    );
                }
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                assert_eq!(path, "POST /tokenize HTTP/1.1");
                assert_eq!(body["add_special"], i > 0);
                assert_eq!(body["parse_special"], true);
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            }
            listener.set_nonblocking(true).unwrap();
            assert!(
                listener.accept().is_err(),
                "rejected admission must not issue chat"
            );
        });
        let client = LlmTransport::new(&fixture.path);
        let mode = if command {
            BudgetMode::Command
        } else {
            BudgetMode::Dictation(Duration::from_secs(4))
        };
        let plan = BudgetPlanner::new(&client).plan(
            "base",
            "user",
            &[],
            mode,
            Deadline(Instant::now() + Duration::from_secs(5)),
        );
        match expected {
            0 => {
                let plan = plan.unwrap();
                assert_eq!(
                    (plan.input_tokens, plan.system_tokens, plan.full_tokens),
                    (input_count, system_count, full_count)
                );
            }
            1 => assert!(matches!(plan, Err(BudgetError::NeedsChunking))),
            2 => assert!(matches!(plan, Err(BudgetError::PromptTooLarge))),
            _ => assert!(matches!(plan, Err(BudgetError::SelectionTooLarge))),
        }
        server.join().unwrap();
    }
}

#[test]
fn budget_prunes_shortest_match_and_sends_the_measured_messages() {
    use vold::cleanup::{BudgetEntry, BudgetMode, BudgetPlanner, LlmTransport};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond(
            &mut stream,
            &format!("{{\"tokens\":[{}]}}", vec!["1"; 300].join(",")),
        );
        for pass in 0..2 {
            for empty in [true, false] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                assert_eq!(path, "POST /apply-template HTTP/1.1");
                let system = body["messages"][0]["content"].as_str().unwrap();
                assert!(system.contains("long entry"));
                assert_eq!(system.contains("short entry"), pass == 0);
                assert_eq!(
                    body["messages"][1]["content"].as_str().unwrap().is_empty(),
                    empty
                );
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
                let (mut stream, _) = listener.accept().unwrap();
                let (path, _) = read_http_request(&mut stream);
                assert_eq!(path, "POST /tokenize HTTP/1.1");
                let count = if !empty {
                    400
                } else if pass == 0 {
                    221
                } else {
                    220
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            }
        }
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        assert_eq!(path, "POST /v1/chat/completions HTTP/1.1");
        assert_eq!(body["messages"][0]["content"], "base\nlong entry");
        assert_eq!(body["messages"][1]["content"], "alpha beta");
        assert_eq!(body["max_tokens"], 120);
        respond(
            &mut stream,
            r#"{"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}]}"#,
        );
    });
    let client = LlmTransport::new(&fixture.path);
    let entries = vec![
        BudgetEntry::new("alpha", "short entry"),
        BudgetEntry::new("alpha beta", "long entry"),
        BudgetEntry::new("absent", "unmatched"),
    ];
    let deadline = Deadline(Instant::now() + Duration::from_secs(5));
    let plan = BudgetPlanner::new(&client)
        .plan(
            "base",
            "alpha beta",
            &entries,
            BudgetMode::Dictation(Duration::from_secs(2)),
            deadline,
        )
        .unwrap();
    assert_eq!(plan.retained_entries, 1);
    assert_eq!(plan.system(), "base\nlong entry");
    assert_eq!(plan.execute(&client, deadline).unwrap().text, "ok");
    server.join().unwrap();
}

#[test]
#[ignore = "requires staged Qwen worker under isolated network namespace"]
fn real_qwen_rendered_prompt_count_matches_fixture() {
    use vold::cleanup::{BudgetMode, BudgetPlanner, LlmTransport};
    let socket = std::env::var_os("VOLD_TEST_LLM_SOCKET").unwrap();
    let client = LlmTransport::new(socket);
    let deadline = Deadline(Instant::now() + Duration::from_secs(20));
    assert_eq!(client.health(deadline), Ok(true));
    let plan = BudgetPlanner::new(&client)
        .plan(
            "Reply briefly.",
            "Fixture hello",
            &[],
            BudgetMode::Dictation(Duration::from_secs(2)),
            deadline,
        )
        .unwrap();
    assert_eq!(plan.full_tokens, 18);
}

#[test]
fn flag_prompt_reaches_chat_with_explicit_inner_dash_unchanged() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/v1/chat/completions",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, body) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            let response = match expected {
                "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                "/apply-template" => r#"{"prompt":"rendered"}"#,
                _ => {
                    let msgs = body["messages"].as_array().unwrap();
                    assert!(msgs[0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("Convert unquoted CLI flags"));
                    assert_eq!(
                        msgs.last().unwrap()["content"],
                        "<speech>invoke cli with dash dash cache dash control</speech>"
                    );
                    r#"{"choices":[{"message":{"content":"invoke server with --cache-control"},"finish_reason":"stop"}]}"#
                }
            };
            respond(&mut stream, response);
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Code,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "invoke cli with dash dash cache dash control",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "invoke server with --cache-control");
    assert_eq!(result.fallback_chunks(), 0);
    server.join().unwrap();
}

#[test]
fn pipeline_discards_length_completion_at_43a() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/v1/chat/completions",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            let body = match expected {
                "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                "/apply-template" => r#"{"prompt":"rendered"}"#,
                _ => {
                    r#"{"choices":[{"message":{"content":"DO NOT DELIVER"},"finish_reason":"length"}]}"#
                }
            };
            respond(&mut stream, body);
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "um, safe text",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "safe text");
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::Truncated)
    );
    assert_eq!(result.fallback_chunks(), 1);
    server.join().unwrap();
}

#[test]
fn chunked_prompt_keeps_quote_state_across_raw_parts() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let captured = prompts.clone();
    let server = std::thread::spawn(move || {
        while !done.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(value) => value,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                captured
                    .lock()
                    .unwrap()
                    .push(body["messages"][0]["content"].as_str().unwrap().to_owned());
                let content = body["messages"][1]["content"].as_str().unwrap();
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string());
            }
        }
    });
    let transcript = format!(
        "\"{}. run tool with dash dash quiet.\" run command\nwith dash dash verbose",
        vec!["word"; 299].join(" ")
    );
    let mut pipeline = CleanupPipeline::new(
        Profile::Code,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            &transcript,
            Deadline(Instant::now() + Duration::from_secs(15)),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(result.total_chunks(), 2);
    let prompts = prompts.lock().unwrap();
    assert_eq!(prompts.len(), 2);
    assert!(prompts
        .iter()
        .all(|prompt| !prompt.contains("In a CLI flag")));
}

#[test]
fn pipeline_chunks_301_exact_tokens_and_reports_progress() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                let content = body["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap();
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string());
            } else {
                panic!("unexpected endpoint");
            }
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let exactly_300 = vec!["word"; 300].join(" ");
    let single = pipeline
        .clean_dictation(
            8,
            &exactly_300,
            Deadline(Instant::now() + Duration::from_secs(15)),
        )
        .unwrap();
    assert_eq!(single.total_chunks(), 1);
    assert_eq!(single.text(), exactly_300);
    let input = vec!["word"; 301].join(" ");
    let result = pipeline
        .clean_dictation(
            9,
            &input,
            Deadline(Instant::now() + Duration::from_secs(15)),
        )
        .unwrap();
    assert_eq!(result.text(), input);
    assert_eq!(result.total_chunks(), 2);
    assert_eq!(result.fallback_chunks(), 0);
    assert_eq!(pipeline.progress(), &[(1, 2), (2, 2)]);
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
}

#[test]
fn pipeline_keeps_successful_chunks_and_falls_back_in_order() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                chats += 1;
                let (text, finish) = match chats {
                    1 => ("FIRST", "stop"),
                    2 => ("TRUNCATED SECRET", "length"),
                    3 => ("MUTATED", "stop"),
                    4 => ("LAST", "stop"),
                    _ => panic!("extra chat"),
                };
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":text},"finish_reason":finish}]}).to_string());
            } else {
                panic!("unexpected endpoint");
            }
        }
        chats
    });
    let sentence = format!("{}.", vec!["word"; 200].join(" "));
    let third = format!("{} insert bug.", vec!["word"; 198].join(" "));
    let input = format!("{sentence} {sentence} {third} {sentence}");
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![Entry::snippet("insert bug", "BODY")],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            9,
            &input,
            Deadline(Instant::now() + Duration::from_secs(20)),
        )
        .unwrap();
    assert_eq!(
        result.text(),
        format!(
            "FIRST {sentence} {} BODY. LAST",
            vec!["word"; 198].join(" ")
        )
    );
    assert_eq!(result.total_chunks(), 4);
    assert_eq!(result.fallback_chunks(), 2);
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::Truncated)
    );
    assert_eq!(pipeline.progress(), &[(1, 4), (2, 4), (3, 4), (4, 4)]);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), 4);
}

#[test]
fn pipeline_skips_later_chunks_only_when_worker_unavailable() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        let mut after_failure = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if chats >= 2 {
                after_failure += 1;
            }
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                chats += 1;
                if chats == 1 {
                    respond(
                        &mut stream,
                        r#"{"choices":[{"message":{"content":"FIRST"},"finish_reason":"stop"}]}"#,
                    );
                }
            } else {
                panic!("unexpected endpoint");
            }
        }
        (chats, after_failure)
    });
    let sentence = format!("{}.", vec!["word"; 200].join(" "));
    let input = format!("{sentence} {sentence} {sentence}");
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            9,
            &input,
            Deadline(Instant::now() + Duration::from_secs(20)),
        )
        .unwrap();
    assert_eq!(result.text(), format!("FIRST {sentence} {sentence}"));
    assert_eq!(result.total_chunks(), 3);
    assert_eq!(result.fallback_chunks(), 2);
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), (2, 0));
}

#[test]
fn command_pipeline_formats_draft_through_uds() {
    use vold::cleanup::{CleanupPipeline, CommandRequest, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/v1/chat/completions",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, body) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            if expected == "/v1/chat/completions" {
                assert_eq!(body["messages"][1]["content"], "draft a note");
                assert_eq!(body["max_tokens"], 340);
            }
            respond(
                &mut stream,
                match expected {
                    "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                    "/apply-template" => r#"{"prompt":"rendered"}"#,
                    _ => {
                        r#"{"choices":[{"message":{"content":"A drafted note."},"finish_reason":"stop"}]}"#
                    }
                },
            );
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .run_command(
            CommandRequest::Draft {
                utterance_id: 1,
                instruction: "draft a note",
            },
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert_eq!(result, Ok("A drafted note.".into()));
    server.join().unwrap();
}

#[test]
fn command_transform_preserves_source_and_enforces_400_token_boundary() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    for count in [400, 401] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let source = "source  keeps\nwhitespace";
        let server = std::thread::spawn(move || {
            let calls = if count == 400 { 6 } else { 1 };
            for index in 0..calls {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                if index == 0 {
                    assert_eq!(body["content"], "source  keeps\nwhitespace\nfix");
                }
                if path.starts_with("POST /v1/chat/completions ") {
                    assert_eq!(
                        body["messages"][1]["content"],
                        "source  keeps\nwhitespace\nfix"
                    );
                    assert_eq!(body["max_tokens"], 340);
                    respond(
                        &mut stream,
                        r#"{"choices":[{"message":{"content":"transformed"},"finish_reason":"stop"}]}"#,
                    );
                } else if path.starts_with("POST /apply-template ") {
                    respond(&mut stream, r#"{"prompt":"rendered"}"#);
                } else {
                    let n = if index == 0 { count } else { 3 };
                    respond(
                        &mut stream,
                        &format!("{{\"tokens\":[{}]}}", vec!["1"; n].join(",")),
                    );
                }
            }
            listener.set_nonblocking(true).unwrap();
            assert!(listener.accept().is_err());
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let result = pipeline
            .run_command(
                CommandRequest::FromClipboard {
                    utterance_id: 1,
                    instruction: "fix",
                    source,
                },
                Deadline(Instant::now() + Duration::from_secs(3)),
            )
            .unwrap();
        if count == 400 {
            assert_eq!(result, Ok("transformed ".into()));
        } else {
            assert_eq!(result, Err(CommandFailure::SelectionTooLarge));
        }
        server.join().unwrap();
    }
}

#[test]
fn command_failures_never_return_deliverable_text() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    let cases = [
        r#"{"choices":[{"message":{"content":"partial __VOLD_SNIPPET_0__"},"finish_reason":"length"}]}"#,
        r#"{"choices":[{"message":{"content":"mutated"},"finish_reason":"stop"}]}"#,
        r#"{"choices":[{"message":{"content":""},"finish_reason":"stop"}]}"#,
        r#"{"choices":[{"message":{"content":"__VOLD_SNIPPET_0__"}}]}"#,
        "not-json",
    ];
    for response in cases {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            for expected in [
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/v1/chat/completions",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, _) = read_http_request(&mut stream);
                assert!(path.starts_with(&format!("POST {expected} ")));
                respond(
                    &mut stream,
                    match expected {
                        "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                        "/apply-template" => r#"{"prompt":"rendered"}"#,
                        _ => response,
                    },
                );
            }
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![Entry::snippet("insert bug", "literal")],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let result = pipeline
            .run_command(
                CommandRequest::Draft {
                    utterance_id: 1,
                    instruction: "insert bug",
                },
                Deadline(Instant::now() + Duration::from_secs(2)),
            )
            .unwrap();
        assert_eq!(result, Err(CommandFailure::InvalidOutput));
        server.join().unwrap();
    }
    let fixture = SocketFixture::new();
    fixture.listener.set_nonblocking(true).unwrap();
    for state in [LlmAvailability::Disabled, LlmAvailability::Unavailable] {
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            state,
            Duration::from_secs(2),
        );
        assert_eq!(
            pipeline
                .run_command(
                    CommandRequest::Draft {
                        utterance_id: 1,
                        instruction: "draft"
                    },
                    Deadline(Instant::now() + Duration::from_secs(2))
                )
                .unwrap(),
            Err(CommandFailure::Unavailable)
        );
    }
    assert!(fixture.listener.accept().is_err());
}

#[test]
fn command_timeout_returns_error_without_text() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        std::thread::sleep(Duration::from_millis(150));
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    assert_eq!(
        pipeline
            .run_command(
                CommandRequest::Draft {
                    utterance_id: 1,
                    instruction: "draft"
                },
                Deadline(Instant::now() + Duration::from_millis(40))
            )
            .unwrap(),
        Err(CommandFailure::Timeout)
    );
    server.join().unwrap();
}

#[test]
fn command_missing_worker_fails_closed() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    let fixture = SocketFixture::new();
    let mut missing = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        fixture.dir.join("missing.sock"),
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    assert_eq!(
        missing
            .run_command(
                CommandRequest::Draft {
                    utterance_id: 1,
                    instruction: "draft"
                },
                Deadline(Instant::now() + Duration::from_secs(2))
            )
            .unwrap(),
        Err(CommandFailure::Unavailable)
    );
}

#[test]
fn command_success_validates_and_expands_snippet() {
    use vold::cleanup::{CleanupPipeline, CommandRequest, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/v1/chat/completions",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, body) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            if expected == "/v1/chat/completions" {
                assert_eq!(body["messages"][1]["content"], "insert __VOLD_SNIPPET_0__");
            }
            respond(
                &mut stream,
                match expected {
                    "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                    "/apply-template" => r#"{"prompt":"rendered"}"#,
                    _ => {
                        r#"{"choices":[{"message":{"content":"__VOLD_SNIPPET_0__"},"finish_reason":"stop"}]}"#
                    }
                },
            );
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![Entry::snippet("bug", "“literal”\nbody")],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .run_command(
            CommandRequest::Draft {
                utterance_id: 1,
                instruction: "insert bug",
            },
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert_eq!(result, Ok("“literal” body".into()));
    server.join().unwrap();
}

#[test]
fn cancellation_closes_silent_uds_and_allows_fresh_request() {
    use std::io::{Read, Write};
    use std::sync::mpsc;
    use vold::cleanup::{CancellationHandle, LlmTransport, TransportError};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let (ready_tx, ready_rx) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 2048];
        assert!(stream.read(&mut request).unwrap() > 0);
        ready_tx.send(()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(stream.read(&mut request).unwrap(), 0);
        let (mut second, _) = listener.accept().unwrap();
        assert!(second.read(&mut request).unwrap() > 0);
        let body = r#"{"status":"ok"}"#;
        write!(
            second,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .unwrap();
    });
    let cancel = CancellationHandle::new();
    let client = LlmTransport::with_cancellation(&fixture.path, cancel.clone());
    let thread = std::thread::spawn(move || {
        client.health(Deadline(Instant::now() + Duration::from_secs(10)))
    });
    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    let started = Instant::now();
    cancel.cancel();
    assert_eq!(thread.join().unwrap(), Err(TransportError::Cancelled));
    assert!(started.elapsed() < Duration::from_secs(2));
    let fresh = LlmTransport::new(&fixture.path);
    assert_eq!(
        fresh.health(Deadline(Instant::now() + Duration::from_secs(2))),
        Ok(true)
    );
    server.join().unwrap();
}

#[test]
fn cancellation_between_budget_and_chat_sends_no_chat() {
    use vold::cleanup::{
        BudgetError, BudgetMode, BudgetPlanner, CancellationHandle, LlmTransport, TransportError,
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            respond(
                &mut stream,
                if expected == "/tokenize" {
                    r#"{"tokens":[1,2,3]}"#
                } else {
                    r#"{"prompt":"rendered"}"#
                },
            );
        }
        listener.set_nonblocking(true).unwrap();
        std::thread::sleep(Duration::from_millis(100));
        assert!(listener.accept().is_err());
    });
    let cancel = CancellationHandle::new();
    let transport = LlmTransport::with_cancellation(&fixture.path, cancel.clone());
    let deadline = Deadline(Instant::now() + Duration::from_secs(2));
    let plan = BudgetPlanner::new(&transport)
        .plan("base", "input", &[], BudgetMode::Command, deadline)
        .unwrap();
    cancel.cancel();
    assert!(matches!(
        plan.execute(&transport, deadline),
        Err(BudgetError::Transport(TransportError::Cancelled))
    ));
    server.join().unwrap();
}

#[test]
fn cancelled_pipeline_returns_no_dictation_or_command_text() {
    use std::io::Read;
    use std::sync::mpsc;
    use vold::cleanup::{
        CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability, PreparationError,
    };
    for command in [false, true] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut bytes = [0; 2048];
            assert!(stream.read(&mut bytes).unwrap() > 0);
            ready_tx.send(()).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            while stream.read(&mut bytes).unwrap() != 0 {}
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(20),
        );
        let cancel = pipeline.cancellation_handle();
        let worker = std::thread::spawn(move || {
            if command {
                assert_eq!(
                    pipeline
                        .run_command(
                            CommandRequest::Draft {
                                utterance_id: 1,
                                instruction: "draft"
                            },
                            Deadline(Instant::now() + Duration::from_secs(10))
                        )
                        .unwrap(),
                    Err(CommandFailure::Cancelled)
                );
            } else {
                assert!(matches!(
                    pipeline.clean_dictation(
                        1,
                        "dictation",
                        Deadline(Instant::now() + Duration::from_secs(10))
                    ),
                    Err(PreparationError::Cancelled)
                ));
            }
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancel.cancel();
        worker.join().unwrap();
        server.join().unwrap();
    }
}

#[test]
fn command_cancel_interrupts_template_and_chat_requests() {
    use std::io::Read;
    use std::sync::mpsc;
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    for target in ["/apply-template", "/v1/chat/completions"] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let server = std::thread::spawn(move || loop {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            if path.starts_with(&format!("POST {target} ")) {
                ready_tx.send(()).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut bytes = [0; 16];
                assert_eq!(stream.read(&mut bytes).unwrap(), 0);
                break;
            }
            if path.starts_with("POST /tokenize ") {
                respond(&mut stream, r#"{"tokens":[1,2,3]}"#);
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else {
                panic!("unexpected request");
            }
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(20),
        );
        let cancel = pipeline.cancellation_handle();
        let worker = std::thread::spawn(move || {
            pipeline
                .run_command(
                    CommandRequest::Draft {
                        utterance_id: 1,
                        instruction: "draft",
                    },
                    Deadline(Instant::now() + Duration::from_secs(10)),
                )
                .unwrap()
        });
        ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        cancel.cancel();
        assert_eq!(worker.join().unwrap(), Err(CommandFailure::Cancelled));
        server.join().unwrap();
    }
}

#[test]
fn audit_protected_tokens_survive_disabled_pipeline() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    fixture.listener.set_nonblocking(true).unwrap();
    let entries = vec![
        Entry::snippet("insert bug", "BODY"),
        Entry::replacement("trillion", "other"),
    ];
    for _ in 0..2 {
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            entries.clone(),
            &fixture.path,
            LlmAvailability::Disabled,
            Duration::from_secs(2),
        );
        for (input, expected) in [
            ("--literally insert bug", "--literally BODY"),
            ("--the the", "--the the"),
            (
                "don’t foo_bar’s 1–3 trillion",
                "don’t foo_bar’s 1–3 trillion",
            ),
            ("um, like you know “ordinary”", "like you know \"ordinary\""),
        ] {
            assert_eq!(
                pipeline
                    .clean_dictation(1, input, Deadline(Instant::now() + Duration::from_secs(2)))
                    .unwrap()
                    .text(),
                expected
            );
        }
    }
    assert!(fixture.listener.accept().is_err());
}

#[test]
fn audit_literal_markers_coexist_with_generated_snippets_without_socket() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    fixture.listener.set_nonblocking(true).unwrap();
    for (state, why) in [
        (LlmAvailability::Disabled, None),
        (
            LlmAvailability::Unavailable,
            Some(FallbackReason::LlmUnavailable),
        ),
    ] {
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![
                Entry::snippet("insert bug", "BODY"),
                Entry::replacement("unused", "__VOLD_SNIPPET_"),
            ],
            &fixture.path,
            state,
            Duration::from_secs(2),
        );
        let result = pipeline
            .clean_dictation(
                1,
                "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ insert bug",
                Deadline(Instant::now() + Duration::from_secs(2)),
            )
            .unwrap();
        assert_eq!(result.text(), "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ BODY");
        assert_eq!(result.first_fallback_reason(), why);
        assert_eq!(result.total_chunks(), 1);
    }
    assert!(fixture.listener.accept().is_err());
}

#[test]
fn audit_ready_marker_origins_and_fallbacks() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    for (output, finish, fallback) in [
        (
            "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ __VOLD_SNIPPET_1__",
            "stop",
            None,
        ),
        (
            "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_",
            "stop",
            Some(FallbackReason::SentinelError),
        ),
        (
            "__VOLD_SNIPPET_1__ __VOLD_SNIPPET_1__",
            "stop",
            Some(FallbackReason::SentinelError),
        ),
        (
            "__VOLD_SNIPPET_1__ __VOLD_SNIPPET_2__",
            "stop",
            Some(FallbackReason::SentinelError),
        ),
        ("truncated", "length", Some(FallbackReason::Truncated)),
    ] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            for expected in [
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/v1/chat/completions",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                assert!(path.starts_with(&format!("POST {expected} ")));
                if expected == "/v1/chat/completions" {
                    assert_eq!(
                        body["messages"].as_array().unwrap().last().unwrap()["content"],
                        "<speech>__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ __VOLD_SNIPPET_1__</speech>"
                    );
                }
                let response = if expected == "/tokenize" {
                    r#"{"tokens":[1,2,3]}"#.to_owned()
                } else if expected == "/apply-template" {
                    r#"{"prompt":"rendered"}"#.to_owned()
                } else {
                    serde_json::json!({"choices":[{"message":{"content":output},"finish_reason":finish}]}).to_string()
                };
                respond(&mut stream, &response);
            }
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![
                Entry::snippet("insert bug", "BODY"),
                Entry::replacement("unused", "__VOLD_SNIPPET_2__"),
            ],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let result = pipeline
            .clean_dictation(
                1,
                "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ insert bug",
                Deadline(Instant::now() + Duration::from_secs(2)),
            )
            .unwrap();
        assert_eq!(result.text(), "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_ BODY");
        assert_eq!(result.first_fallback_reason(), fallback);
        server.join().unwrap();
    }
}

#[test]
fn audit_literal_escape_is_not_a_document_newline() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let mut pipeline = CleanupPipeline::new(
        Profile::Document,
        vec![Entry::snippet("new paragraph", "BODY")],
        &fixture.path,
        LlmAvailability::Disabled,
        Duration::from_secs(2),
    );
    assert_eq!(
        pipeline
            .clean_dictation(
                1,
                "literally new paragraph",
                Deadline(Instant::now() + Duration::from_secs(2))
            )
            .unwrap()
            .text(),
        "new paragraph "
    );
}

#[test]
fn audit_command_literal_selection_can_be_quoted_or_omitted() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    for (output, expected) in [
        (
            "__VOLD_SNIPPET_0__ __VOLD_SNIPPET_1__",
            Some("__VOLD_SNIPPET_0__ BODY "),
        ),
        ("__VOLD_SNIPPET_1__", Some("BODY ")),
        ("__VOLD_SNIPPET_0__", None),
        ("__VOLD_SNIPPET_1__ __VOLD_SNIPPET_1__", None),
        ("__VOLD_SNIPPET_1__ __VOLD_SNIPPET_2__", None),
    ] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            for expected in [
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/v1/chat/completions",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                assert!(path.starts_with(&format!("POST {expected} ")));
                if expected == "/v1/chat/completions" {
                    assert_eq!(
                        body["messages"][1]["content"],
                        "__VOLD_SNIPPET_0__\n__VOLD_SNIPPET_1__"
                    );
                }
                let response = if expected == "/tokenize" {
                    r#"{"tokens":[1,2,3]}"#.to_owned()
                } else if expected == "/apply-template" {
                    r#"{"prompt":"rendered"}"#.to_owned()
                } else {
                    serde_json::json!({"choices":[{"message":{"content":output},"finish_reason":"stop"}]}).to_string()
                };
                respond(&mut stream, &response);
            }
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![Entry::snippet("insert bug", "BODY")],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let result = pipeline
            .run_command(
                CommandRequest::FromClipboard {
                    utterance_id: 1,
                    instruction: "insert bug",
                    source: "__VOLD_SNIPPET_0__",
                },
                Deadline(Instant::now() + Duration::from_secs(2)),
            )
            .unwrap();
        match expected {
            Some(s) => assert_eq!(result, Ok(s.to_owned())),
            None => assert_eq!(result, Err(CommandFailure::InvalidOutput)),
        }
        server.join().unwrap();
    }
}

#[test]
fn audit_protected_tokens_survive_model_fallback() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/v1/chat/completions",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            respond(
                &mut stream,
                match expected {
                    "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                    "/apply-template" => r#"{"prompt":"rendered"}"#,
                    _ => {
                        r#"{"choices":[{"message":{"content":"unsafe partial"},"finish_reason":"length"}]}"#
                    }
                },
            );
        }
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![Entry::replacement("trillion", "other")],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "um, don’t foo_bar’s 1–3 trillion --flag um. 42 um. no um! echo , um now then um , wait and , um , continue",
            Deadline(Instant::now() + Duration::from_secs(2)),
        )
        .unwrap();
    assert_eq!(
        result.text(),
        "don’t foo_bar’s 1–3 trillion --flag . 42 . no ! echo now then wait and , continue"
    );
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::Truncated)
    );
    server.join().unwrap();
}

#[test]
fn audit_chunk_probe_failure_preserves_later_work() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut beta_count = 0;
        let mut chats = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let input = body["content"].as_str().unwrap();
                let special = body["add_special"] == true;
                if !special && input == "beta." {
                    beta_count += 1;
                }
                if !special && (input == "beta. gamma." || (input == "beta." && beta_count > 1)) {
                    respond(&mut stream, r#"{"tokens":"bad"}"#);
                } else {
                    let count = if special {
                        3
                    } else {
                        input.split_whitespace().count() * 200
                    };
                    respond(
                        &mut stream,
                        &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                    );
                }
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                chats += 1;
                let text = if chats == 1 { "FIRST" } else { "LAST" };
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":text},"finish_reason":"stop"}]}).to_string());
            } else {
                panic!("unexpected endpoint");
            }
        }
        chats
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(10)),
        )
        .unwrap();
    assert_eq!(result.text(), "FIRST beta. LAST");
    assert_eq!(result.total_chunks(), 3);
    assert_eq!(result.fallback_chunks(), 1);
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::InvalidOutput)
    );
    assert_eq!(pipeline.progress(), &[(1, 3), (2, 3), (3, 3)]);
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), 2);
}

#[test]
fn audit_command_uses_effective_profile_in_prompt_and_output() {
    use vold::cleanup::{CleanupPipeline, CommandRequest, LlmAvailability};
    for (profile, transform) in [
        (Profile::Code, false),
        (Profile::Default, false),
        (Profile::Code, true),
    ] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let mut measured = None;
            for expected in [
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/apply-template",
                "/tokenize",
                "/v1/chat/completions",
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut stream);
                assert!(path.starts_with(&format!("POST {expected} ")));
                if expected == "/apply-template" || expected == "/v1/chat/completions" {
                    let system = body["messages"][0]["content"].as_str().unwrap();
                    if let Some(ref previous) = measured {
                        assert_eq!(previous, system);
                    } else {
                        measured = Some(system.to_owned());
                    }
                    if profile == Profile::Code && !transform {
                        assert!(system.contains("Keep original casing and final punctuation"));
                    } else {
                        assert!(system.contains("Capitalize sentences and add final punctuation"));
                    }
                    if expected == "/v1/chat/completions" && transform {
                        assert_eq!(body["messages"][1]["content"], "“source”\nsecond\nfix");
                    }
                }
                respond(
                    &mut stream,
                    match expected {
                        "/tokenize" => r#"{"tokens":[1,2,3]}"#,
                        "/apply-template" => r#"{"prompt":"rendered"}"#,
                        _ => {
                            r#"{"choices":[{"message":{"content":"“Fixed”"},"finish_reason":"stop"}]}"#
                        }
                    },
                );
            }
        });
        let mut pipeline = CleanupPipeline::new(
            profile,
            vec![],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let request = if transform {
            CommandRequest::FromClipboard {
                utterance_id: 1,
                instruction: "fix",
                source: "“source”\nsecond",
            }
        } else {
            CommandRequest::Draft {
                utterance_id: 1,
                instruction: "draft",
            }
        };
        let result = pipeline
            .run_command(request, Deadline(Instant::now() + Duration::from_secs(3)))
            .unwrap()
            .unwrap();
        assert_eq!(
            result,
            if profile == Profile::Code && !transform {
                "\"Fixed\""
            } else {
                "“Fixed” "
            }
        );
        server.join().unwrap();
    }
}

#[test]
fn audit_missing_template_is_unavailable_in_both_modes() {
    use std::io::Write;
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    use vold_contract::FallbackReason;
    for (status, command) in [(404, false), (405, true)] {
        let fixture = SocketFixture::new();
        let listener = fixture.listener.try_clone().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with("POST /tokenize "));
            respond(&mut stream, r#"{"tokens":[1,2,3]}"#);
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with("POST /apply-template "));
            write!(
                stream,
                "HTTP/1.1 {status} Missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_millis(30));
            assert!(listener.accept().is_err());
        });
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            LlmAvailability::Ready,
            Duration::from_secs(2),
        );
        let deadline = Deadline(Instant::now() + Duration::from_secs(2));
        if command {
            assert_eq!(
                pipeline
                    .run_command(
                        CommandRequest::Draft {
                            utterance_id: 1,
                            instruction: "draft"
                        },
                        deadline
                    )
                    .unwrap(),
                Err(CommandFailure::Unavailable)
            );
        } else {
            let result = pipeline.clean_dictation(1, "safe text", deadline).unwrap();
            assert_eq!(
                result.first_fallback_reason(),
                Some(FallbackReason::LlmUnavailable)
            );
            assert_eq!(result.text(), "safe text");
        }
        server.join().unwrap();
    }
}

#[test]
fn audit_replaced_socket_invalidates_budget_plan_without_chat() {
    use std::os::unix::{fs::PermissionsExt, net::UnixListener};
    use vold::cleanup::{BudgetError, BudgetMode, BudgetPlanner, LlmTransport};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            "/tokenize",
            "/apply-template",
            "/tokenize",
            "/apply-template",
            "/tokenize",
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, _) = read_http_request(&mut stream);
            assert!(path.starts_with(&format!("POST {expected} ")));
            respond(
                &mut stream,
                if expected == "/tokenize" {
                    r#"{"tokens":[1,2,3]}"#
                } else {
                    r#"{"prompt":"rendered"}"#
                },
            );
        }
    });
    let transport = LlmTransport::new(&fixture.path);
    let deadline = Deadline(Instant::now() + Duration::from_secs(2));
    let plan = BudgetPlanner::new(&transport)
        .plan("base", "input", &[], BudgetMode::Command, deadline)
        .unwrap();
    server.join().unwrap();
    std::fs::remove_file(&fixture.path).unwrap();
    let replacement = UnixListener::bind(&fixture.path).unwrap();
    std::fs::set_permissions(&fixture.path, std::fs::Permissions::from_mode(0o600)).unwrap();
    replacement.set_nonblocking(true).unwrap();
    assert!(matches!(
        plan.execute(&transport, deadline),
        Err(BudgetError::WorkerChanged)
    ));
    assert!(replacement.accept().is_err());
}

#[test]
fn audit_missing_template_skips_remaining_chunks() {
    use std::io::Write;
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || loop {
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        if path.starts_with("POST /apply-template ") {
            stream
                .write_all(
                    b"HTTP/1.1 404 Missing\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_millis(50));
            assert!(listener.accept().is_err());
            break;
        }
        assert!(path.starts_with("POST /tokenize "));
        let count = body["content"].as_str().unwrap().split_whitespace().count() * 200;
        respond(
            &mut stream,
            &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
        );
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "alpha. beta. gamma.");
    assert_eq!((result.total_chunks(), result.fallback_chunks()), (3, 3));
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    server.join().unwrap();
}

#[test]
fn audit_malformed_supported_template_is_invalid_output() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = read_http_request(&mut stream);
        respond(&mut stream, r#"{"tokens":[1,2,3]}"#);
        let (mut stream, _) = listener.accept().unwrap();
        let (path, _) = read_http_request(&mut stream);
        assert!(path.starts_with("POST /apply-template "));
        respond(&mut stream, r#"{"bad":true}"#);
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(1, "safe", Deadline(Instant::now() + Duration::from_secs(2)))
        .unwrap();
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::InvalidOutput)
    );
    server.join().unwrap();
}

#[test]
fn audit_transient_chunk_probe_error_retries_without_fallback() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let server = std::thread::spawn(move || {
        let mut failed = false;
        let mut chats = 0;
        while !done.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let input = body["content"].as_str().unwrap();
                if body["add_special"] == false && input == "beta. gamma." && !failed {
                    failed = true;
                    respond(&mut stream, r#"{"tokens":"bad"}"#);
                } else {
                    let n = if body["add_special"] == true {
                        3
                    } else {
                        input.split_whitespace().count() * 200
                    };
                    respond(
                        &mut stream,
                        &format!("{{\"tokens\":[{}]}}", vec!["1"; n].join(",")),
                    );
                }
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else {
                chats += 1;
                let content = body["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap();
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string());
            }
        }
        (failed, chats)
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "alpha. beta. gamma.");
    assert_eq!((result.total_chunks(), result.fallback_chunks()), (3, 0));
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), (true, 3));
}

#[test]
fn audit_worker_loss_during_probe_keeps_chunk_accounting() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let socket = fixture.path.clone();
    let server = std::thread::spawn(move || loop {
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut stream);
        assert!(path.starts_with("POST /tokenize "));
        let input = body["content"].as_str().unwrap();
        if input == "beta. gamma." {
            std::fs::remove_file(&socket).unwrap();
            break;
        }
        let count = input.split_whitespace().count() * 200;
        respond(
            &mut stream,
            &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
        );
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "alpha. beta. gamma.");
    assert_eq!((result.total_chunks(), result.fallback_chunks()), (3, 3));
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::LlmUnavailable)
    );
    assert_eq!(pipeline.progress(), &[(1, 3), (2, 3), (3, 3)]);
    server.join().unwrap();
}

#[test]
fn audit_at50_records_one_final_result_after_middle_truncation() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    use vold::pipeline::{FinalDestination, MemoryDestination};
    use vold_contract::FallbackReason;
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        while !done.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(v) => v,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::yield_now();
                    continue;
                }
                Err(e) => panic!("{e}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count() * 200
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else {
                chats += 1;
                let (text, finish) = match chats {
                    1 => ("FIRST", "stop"),
                    2 => ("TRUNCATED", "length"),
                    _ => ("LAST", "stop"),
                };
                respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":text},"finish_reason":finish}]}).to_string());
            }
        }
        chats
    });
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(60),
    );
    let result = pipeline
        .clean_dictation(
            1,
            "alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!((result.total_chunks(), result.fallback_chunks()), (3, 1));
    assert_eq!(
        result.first_fallback_reason(),
        Some(FallbackReason::Truncated)
    );
    let mut destination = MemoryDestination::default();
    destination.deliver(1, result.text()).unwrap();
    assert_eq!(
        destination.completions,
        vec![(1, "FIRST beta. LAST".to_owned())]
    );
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), 3);
}

#[test]
#[ignore = "requires staged Qwen worker under isolated network namespace"]
fn real_qwen_effective_command_prompts_fit_budget() {
    use vold::cleanup::{BudgetMode, BudgetPlanner, LlmTransport};
    let transport = LlmTransport::new(std::env::var_os("VOLD_TEST_LLM_SOCKET").unwrap());
    let deadline = Deadline(Instant::now() + Duration::from_secs(20));
    for (system, input) in [
        ("Execute the drafting instruction. Return only the requested text. Preserve snippet sentinels exactly. Keep original casing and final punctuation.", "draft"),
        ("Execute the drafting instruction. Return only the requested text. Preserve snippet sentinels exactly. Capitalize sentences and add final punctuation.", "draft"),
        ("Transform the supplied source text according to the final instruction. Return only the transformed text. Preserve snippet sentinels exactly. Capitalize sentences and add final punctuation.", "“source”\nsecond\nfix"),
    ] {
        let plan = BudgetPlanner::new(&transport).plan(system, input, &[], BudgetMode::Command, deadline).unwrap();
        assert!(plan.system_tokens <= 220);
        assert!(plan.full_tokens + 340 + 64 <= 1024);
    }
}

#[test]
fn audit_at39_pipeline_retains_longest_entries_in_measured_chat() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let mut measured = String::new();
        loop {
            let (mut stream, _) = listener.accept().unwrap();
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == false {
                    60
                } else {
                    body["content"].as_str().unwrap().parse::<usize>().unwrap()
                };
                respond(
                    &mut stream,
                    &format!("{{\"tokens\":[{}]}}", vec!["1"; count].join(",")),
                );
            } else if path.starts_with("POST /apply-template ") {
                let msgs = body["messages"].as_array().unwrap();
                let system = msgs[0]["content"].as_str().unwrap();
                let n = 200 + system.matches("Dictionary:").count();
                let user = msgs.last().unwrap()["content"].as_str().unwrap();
                let full = user != "<speech></speech>" && !user.is_empty();
                if full {
                    measured = system.to_owned();
                }
                respond(
                    &mut stream,
                    &serde_json::json!({"prompt":(n + if full {60} else {0}).to_string()})
                        .to_string(),
                );
            } else {
                assert!(path.starts_with("POST /v1/chat/completions "));
                let system = body["messages"][0]["content"].as_str().unwrap();
                assert_eq!(system, measured);
                assert_eq!(system.matches("Dictionary:").count(), 20);
                for n in 1..=60 {
                    let line = format!("Dictionary: term{} → value", "a".repeat(n));
                    assert_eq!(system.lines().any(|s| s == line), n >= 41);
                }
                respond(
                    &mut stream,
                    r#"{"choices":[{"message":{"content":"done"},"finish_reason":"stop"}]}"#,
                );
                break;
            }
        }
    });
    let entries = (1..=60)
        .map(|n| Entry::replacement(&format!("term{}", "a".repeat(n)), "value"))
        .collect();
    let transcript = (1..=60)
        .map(|n| format!("term{}", "a".repeat(n)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut pipeline = CleanupPipeline::new(
        Profile::Prompt,
        entries,
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let result = pipeline
        .clean_dictation(
            1,
            &transcript,
            Deadline(Instant::now() + Duration::from_secs(5)),
        )
        .unwrap();
    assert_eq!(result.text(), "done");
    assert_eq!(result.fallback_chunks(), 0);
    server.join().unwrap();
}

#[test]
fn review_filler_punctuation_disabled_and_fallback() {
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    for state in [LlmAvailability::Disabled, LlmAvailability::Unavailable] {
        let fixture = SocketFixture::new();
        let mut pipeline = CleanupPipeline::new(
            Profile::Prompt,
            vec![],
            &fixture.path,
            state,
            Duration::from_secs(2),
        );
        for (input, expected) in [
            ("--flag um.", "--flag ."),
            ("42 um.", "42 ."),
            ("no um!", "no !"),
            ("echo , um now", "echo now"),
            ("echo um , now", "echo now"),
            ("um , now", "now"),
            ("echo , um , now", "echo , now"),
            ("--flag um , 42", "--flag 42"),
        ] {
            assert_eq!(
                pipeline
                    .clean_dictation(1, input, Deadline(Instant::now() + Duration::from_secs(2)))
                    .unwrap()
                    .text(),
                expected
            );
        }
    }
}

#[test]
fn review_atomic_markers_and_document_phrases() {
    use vold::cleanup::PreparedText;
    let entries = vec![Entry::snippet("insert bug", "BODY")];
    let prepared = PreparedText::new("insert bug", Profile::Prompt, &entries).unwrap();
    for bad in [
        "__VOLD_SNIPPET_0___",
        "__VOLD_SNIPPET_0__foo",
        "x__VOLD_SNIPPET_0__",
    ] {
        assert_eq!(prepared.finish(bad, "stop"), Err(CompletionError::Sentinel));
    }
    assert_eq!(
        prepared.finish("(__VOLD_SNIPPET_0__)!", "stop").unwrap(),
        "(BODY)!"
    );
    let literal = PreparedText::new(
        "literally new paragraph insert bug",
        Profile::Document,
        &[
            Entry::snippet("new paragraph", "ignored"),
            Entry::snippet("insert bug", "New Line"),
        ],
    )
    .unwrap();
    assert_eq!(
        literal.finish(literal.input(), "stop").unwrap(),
        "new paragraph New Line "
    );
    let mut cleaner = RuleCleaner::new(
        Profile::Document,
        vec![Entry::snippet("insert bug", "new line")],
    );
    assert_eq!(
        cleaner
            .clean_dictation(
                1,
                "first New Line second new line, third insert bug",
                Deadline(Instant::now() + Duration::from_secs(2))
            )
            .unwrap()
            .text(),
        "first\nsecond\n, third new line "
    );
}

#[test]
fn review_ready_and_command_reject_attached_markers_and_convert_newlines() {
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    use vold_contract::FallbackReason;
    for output in [
        "__VOLD_SNIPPET_0___",
        "__VOLD_SNIPPET_0__foo",
        "x__VOLD_SNIPPET_0__",
        "first New Line second new line, third __VOLD_SNIPPET_0__",
    ] {
        for command in [false, true] {
            let fixture = SocketFixture::new();
            let listener = fixture.listener.try_clone().unwrap();
            let server = std::thread::spawn(move || {
                for expected in [
                    "/tokenize",
                    "/apply-template",
                    "/tokenize",
                    "/apply-template",
                    "/tokenize",
                    "/v1/chat/completions",
                ] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let (path, _) = read_http_request(&mut stream);
                    assert!(path.starts_with(&format!("POST {expected} ")));
                    let response = if expected == "/tokenize" {
                        r#"{"tokens":[1,2,3]}"#.to_owned()
                    } else if expected == "/apply-template" {
                        r#"{"prompt":"rendered"}"#.to_owned()
                    } else {
                        serde_json::json!({"choices":[{"message":{"content":output},"finish_reason":"stop"}]}).to_string()
                    };
                    respond(&mut stream, &response);
                }
            });
            let mut pipeline = CleanupPipeline::new(
                Profile::Document,
                vec![Entry::snippet("insert bug", "new line")],
                &fixture.path,
                LlmAvailability::Ready,
                Duration::from_secs(2),
            );
            let deadline = Deadline(Instant::now() + Duration::from_secs(3));
            if command {
                let result = pipeline
                    .run_command(
                        CommandRequest::Draft {
                            utterance_id: 1,
                            instruction: "insert bug",
                        },
                        deadline,
                    )
                    .unwrap();
                if output.starts_with("first") {
                    assert_eq!(result, Ok("first\nsecond\n, third new line ".into()));
                } else {
                    assert_eq!(result, Err(CommandFailure::InvalidOutput));
                }
            } else {
                let result = pipeline.clean_dictation(1, "insert bug", deadline).unwrap();
                if output.starts_with("first") {
                    assert_eq!(result.text(), "first\nsecond\n, third new line ");
                    assert_eq!(result.fallback_chunks(), 0);
                } else {
                    assert_eq!(result.text(), "new line ");
                    assert_eq!(
                        result.first_fallback_reason(),
                        Some(FallbackReason::SentinelError)
                    );
                    assert_eq!((result.total_chunks(), result.fallback_chunks()), (1, 1));
                }
            }
            server.join().unwrap();
        }
    }
}

struct StageBudgetAsr(String);
impl vold::pipeline::StageAsr for StageBudgetAsr {
    fn exited(&mut self) -> std::io::Result<bool> {
        Ok(false)
    }
    fn warmup(&mut self, _: Deadline, _: u64) -> std::io::Result<vold::supervision::AsrControl> {
        Ok(vold::supervision::AsrControl::Ready)
    }
    fn unload(&mut self, _: Deadline) -> std::io::Result<vold::supervision::AsrControl> {
        Ok(vold::supervision::AsrControl::Ready)
    }
    fn transcribe(
        &mut self,
        mut lease: vold::capture::PcmLease,
        _: Deadline,
        _: &std::sync::atomic::AtomicBool,
    ) -> std::io::Result<vold::supervision::AsrOutcome> {
        let utterance_id = lease.utterance_id();
        lease.cleanup()?;
        Ok(vold::supervision::AsrOutcome::Text {
            utterance_id,
            text: self.0.clone(),
        })
    }
    fn terminate(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn stage_budget_fixture(
    delay: Duration,
) -> (
    SocketFixture,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    stage_budget_fixture_delays(vec![delay])
}

fn stage_budget_fixture_delays(
    delays: Vec<Duration>,
) -> (
    SocketFixture,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    std::thread::JoinHandle<()>,
) {
    use std::{
        io::Write,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        },
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chat_count = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("fixture accept: {error}"),
            };
            let (path, body) = read_http_request(&mut stream);
            let response = if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                serde_json::json!({"tokens": vec![1; count]}).to_string()
            } else if path.starts_with("POST /apply-template ") {
                serde_json::json!({"prompt":"rendered"}).to_string()
            } else if path.starts_with("POST /v1/chat/completions ") {
                let content = body["messages"][1]["content"].as_str().unwrap();
                let delay = delays[chat_count.min(delays.len() - 1)];
                chat_count += 1;
                std::thread::sleep(delay);
                serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string()
            } else {
                panic!("unexpected fixture endpoint");
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            );
        }
    });
    (fixture, stop, server)
}

#[test]
fn stage_budget_command_accepts_response_between_six_and_eight_seconds() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(6800));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(301, &[1], Duration::from_secs(2)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("draft a report".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let started = Instant::now();
    let outcome = stage
        .command(
            lease,
            None,
            LlmAvailability::Ready,
            Deadline(started + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 301,
            ..
        }
    ));
    assert!(started.elapsed() >= Duration::from_secs(6));
    assert_eq!(stage.destination().completions.len(), 1);
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn stage_budget_long_two_chunks_can_exceed_six_seconds_in_total() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(3300));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(302, &[1], Duration::from_secs(20)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(vec!["word"; 301].join(" ")),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let started = Instant::now();
    let outcome = stage
        .dictate(
            lease,
            LlmAvailability::Ready,
            Deadline(started + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 302,
            fallback_reason: None
        }
    ));
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (2, 0)
    );
    assert!(started.elapsed() >= Duration::from_secs(6));
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn stage_budget_command_rejects_response_after_eight_seconds() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::{CommandFailure, LlmAvailability},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(8200));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(303, &[1], Duration::from_secs(2)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("draft a report".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let started = Instant::now();
    let outcome = stage
        .command(
            lease,
            None,
            LlmAvailability::Ready,
            Deadline(started + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::CommandFailed(CommandFailure::Timeout)
    ));
    assert!(elapsed >= Duration::from_millis(7900) && elapsed < Duration::from_millis(8200));
    assert!(stage.destination().completions.is_empty());
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn explicit_shorter_cleanup_caller_deadline_is_preserved() {
    use std::sync::atomic::Ordering;
    use vold::cleanup::{CleanupPipeline, CommandFailure, CommandRequest, LlmAvailability};
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(400));
    let mut cleanup = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(2),
    );
    let started = Instant::now();
    let result = cleanup
        .run_command(
            CommandRequest::Draft {
                utterance_id: 304,
                instruction: "draft a report",
            },
            Deadline(started + Duration::from_millis(150)),
        )
        .unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(result, Err(CommandFailure::Timeout));
    assert!(elapsed < Duration::from_millis(350));
}

#[test]
fn explicit_shorter_caller_deadline_caps_long_chunked_cleanup() {
    use std::sync::atomic::Ordering;
    use vold::cleanup::{CleanupPipeline, LlmAvailability};
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(400));
    let mut cleanup = CleanupPipeline::new(
        Profile::Prompt,
        vec![],
        &fixture.path,
        LlmAvailability::Ready,
        Duration::from_secs(20),
    );
    let started = Instant::now();
    let input = vec!["word"; 301].join(" ");
    // Margins widened (600->750ms cap, 780->950ms bound) so full-suite
    // load cannot starve chunk 1 before the cap; still far under the
    // 20s default this test contrasts against.
    let result = cleanup
        .clean_dictation(305, &input, Deadline(started + Duration::from_millis(750)))
        .unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert_eq!(result.total_chunks(), 2);
    assert!(result.fallback_chunks() >= 1);
    assert_eq!(
        result.first_fallback_reason(),
        Some(vold_contract::FallbackReason::Timeout)
    );
    assert_eq!(result.text(), input);
    assert!(elapsed < Duration::from_millis(950));
}

#[test]
fn stage_budget_single_long_chunk_still_expires_at_six_seconds() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(6200));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(306, &[1], Duration::from_secs(20)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(vec!["word"; 300].join(" ")),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let started = Instant::now();
    let outcome = stage
        .dictate(
            lease,
            LlmAvailability::Ready,
            Deadline(started + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 306,
            fallback_reason: Some(vold_contract::FallbackReason::Timeout)
        }
    ));
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (1, 1)
    );
    assert!(elapsed >= Duration::from_millis(5900) && elapsed < Duration::from_millis(6200));
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn stage_planning_tokenizer_timeout_falls_back_once_without_completion_requests() {
    use std::{
        io::Write,
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        },
    };
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let done = stop.clone();
    let completions = Arc::new(AtomicUsize::new(0));
    let observed = completions.clone();
    let server = std::thread::spawn(move || {
        let mut token_calls = 0;
        loop {
            let (mut stream, _) = match listener.accept() {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if done.load(Ordering::SeqCst) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("fixture accept: {error}"),
            };
            let (path, _) = read_http_request(&mut stream);
            let body = if path.starts_with("POST /tokenize ") {
                token_calls += 1;
                if token_calls == 2 {
                    std::thread::sleep(Duration::from_millis(6200));
                }
                if token_calls == 1 {
                    serde_json::json!({"tokens": vec![1; 301]}).to_string()
                } else {
                    serde_json::json!({"tokens": [1]}).to_string()
                }
            } else if path.starts_with("POST /apply-template ") {
                serde_json::json!({"prompt":"rendered"}).to_string()
            } else if path.starts_with("POST /v1/chat/completions ") {
                observed.fetch_add(1, Ordering::SeqCst);
                serde_json::json!({"choices":[{"message":{"content":"UNSAFE OUTPUT"},"finish_reason":"stop"}]}).to_string()
            } else {
                panic!("unexpected fixture endpoint");
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        }
    });
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(307, &[1], Duration::from_secs(20)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("um, alpha. beta. gamma.".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let outcome = stage
        .dictate(
            lease,
            LlmAvailability::Ready,
            Deadline(Instant::now() + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 307,
            fallback_reason: Some(vold_contract::FallbackReason::Timeout)
        }
    ));
    let mut cleaner = RuleCleaner::new(Profile::Prompt, vec![]);
    let expected = cleaner
        .clean_dictation(
            307,
            "um, alpha. beta. gamma.",
            Deadline(Instant::now() + Duration::from_secs(1)),
        )
        .unwrap()
        .text();
    assert_eq!(expected, "alpha. beta. gamma.");
    assert_eq!(stage.destination().completions, [(307, expected)]);
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (1, 1)
    );
    assert_eq!(completions.load(Ordering::SeqCst), 0);
    assert!(stage.timing().stage2_done.is_some());
    assert!(stage.chunk_durations().is_none());
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_stage2_ready_precedes_slow_delivery_and_clears_after_cancel() {
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{FinalDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    struct SlowDestination(Option<Instant>);
    impl FinalDestination for SlowDestination {
        type Error = std::convert::Infallible;
        fn deliver(&mut self, _: u64, _: String) -> Result<(), Self::Error> {
            self.0 = Some(Instant::now());
            std::thread::sleep(Duration::from_millis(120));
            Ok(())
        }
    }
    let fixture = SocketFixture::new();
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("safe text".into()),
        SlowDestination(None),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(401, &[1], Duration::from_secs(2)).unwrap();
    let start = Instant::now();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Unavailable,
                Deadline(start + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    let done = stage.timing().stage2_done.unwrap();
    assert!(done >= start && done <= stage.destination().0.unwrap());
    assert!(Instant::now().duration_since(done) >= Duration::from_millis(120));
    assert!(stage.chunk_durations().is_none());
    let cancel = StageCancellation::default();
    cancel.cancel().unwrap();
    let lease = store.create(402, &[1], Duration::from_secs(2)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Unavailable,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &cancel
            )
            .unwrap(),
        StageOutcome::Cancelled
    ));
    assert!(stage.timing().stage2_done.is_none());
    assert!(stage.chunk_durations().is_none());
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_long_chunk_durations_follow_actual_completed_chunks() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) =
        stage_budget_fixture_delays(vec![Duration::from_millis(10), Duration::from_millis(200)]);
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(vec!["word"; 301].join(" ")),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(403, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Ready,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: None,
            ..
        }
    ));
    let chunks = stage.chunk_durations().unwrap();
    assert_eq!(chunks.len(), 2);
    assert!(chunks[0] >= Duration::from_millis(10));
    assert!(chunks[1] >= Duration::from_millis(200));
    assert!(chunks[1] > chunks[0]);
    assert!(stage.timing().stage2_done.is_some());
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_single_long_chunk_and_bypass_have_distinct_observations() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(25));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("one sentence".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(404, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Ready,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: None,
            ..
        }
    ));
    assert!(stage.timing().stage2_done.is_some());
    assert_eq!(stage.chunk_durations().unwrap().len(), 1);
    assert!(stage.chunk_durations().unwrap()[0] >= Duration::from_millis(25));
    let lease = store.create(405, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Unavailable,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: Some(vold_contract::FallbackReason::LlmUnavailable),
            ..
        }
    ));
    assert!(stage.timing().stage2_done.is_some());
    assert!(stage.chunk_durations().is_none());
    let lease = store.create(406, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Disabled,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: None,
            ..
        }
    ));
    assert!(stage.timing().stage2_done.is_some());
    assert!(stage.chunk_durations().is_none());
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_command_ready_instant_is_absent_after_command_failure() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::{CommandFailure, LlmAvailability},
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) = stage_budget_fixture(Duration::from_millis(25));
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("draft a report".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(407, &[1], Duration::from_secs(2)).unwrap();
    assert!(matches!(
        stage
            .command(
                lease,
                None,
                LlmAvailability::Ready,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered { .. }
    ));
    assert!(stage.timing().stage2_done.is_some());
    assert!(stage.chunk_durations().is_none());
    let lease = store.create(408, &[1], Duration::from_secs(2)).unwrap();
    assert!(matches!(
        stage
            .command(
                lease,
                None,
                LlmAvailability::Unavailable,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::CommandFailed(CommandFailure::Unavailable)
    ));
    assert!(stage.timing().stage2_done.is_none());
    assert!(stage.chunk_durations().is_none());
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_initial_tokenizer_timeout_does_not_invent_a_chunk() {
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let (path, _) = read_http_request(&mut stream);
        assert!(path.starts_with("POST /tokenize "));
        std::thread::sleep(Duration::from_millis(6200));
    });
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("safe words".into()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(409, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Ready,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: Some(vold_contract::FallbackReason::Timeout),
            ..
        }
    ));
    assert!(stage.timing().stage2_done.is_some());
    assert!(stage.chunk_durations().is_none());
    server.join().unwrap();
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_records_attempted_chunk_fallback_duration() {
    use std::sync::atomic::Ordering;
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let (fixture, stop, server) =
        stage_budget_fixture_delays(vec![Duration::from_millis(10), Duration::from_millis(6200)]);
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(vec!["word"; 301].join(" ")),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(410, &[1], Duration::from_secs(20)).unwrap();
    assert!(matches!(
        stage
            .dictate(
                lease,
                LlmAvailability::Ready,
                Deadline(Instant::now() + Duration::from_secs(2)),
                &StageCancellation::default()
            )
            .unwrap(),
        StageOutcome::Delivered {
            fallback_reason: Some(vold_contract::FallbackReason::Timeout),
            ..
        }
    ));
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (2, 1)
    );
    let durations = stage.chunk_durations().unwrap();
    assert_eq!(durations.len(), 2);
    assert!(durations[0] >= Duration::from_millis(10));
    assert!(durations[1] >= Duration::from_millis(5900));
    assert!(stage.timing().stage2_done.is_some());
    stop.store(true, Ordering::SeqCst);
    server.join().unwrap();
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_stage2_ready_is_retained_when_destination_fails_later() {
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{FinalDestination, StageCancellation, StagePipeline},
    };
    struct FailedDestination;
    impl FinalDestination for FailedDestination {
        type Error = ();
        fn deliver(&mut self, _: u64, _: String) -> Result<(), Self::Error> {
            Err(())
        }
    }
    let fixture = SocketFixture::new();
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr("safe text".into()),
        FailedDestination,
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let lease = store.create(411, &[1], Duration::from_secs(2)).unwrap();
    assert!(stage
        .dictate(
            lease,
            LlmAvailability::Unavailable,
            Deadline(Instant::now() + Duration::from_secs(2)),
            &StageCancellation::default()
        )
        .is_err());
    assert!(stage.timing().stage2_done.is_some());
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_omits_incomplete_chunk_timing_after_worker_becomes_unavailable() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        let mut after_failure = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("fixture accept: {error}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if chats > 0 {
                after_failure += 1;
            }
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &serde_json::json!({"tokens": vec![1; count]}).to_string(),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                chats += 1;
                // Close the first completion without a response to simulate an unavailable worker.
            } else {
                panic!("unexpected endpoint");
            }
        }
        (chats, after_failure)
    });
    let sentence = format!("{}.", vec!["word"; 200].join(" "));
    let input = format!("{sentence} {sentence} {sentence}");
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(412, &[1], Duration::from_secs(60)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(input.clone()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let outcome = stage
        .dictate(
            lease,
            LlmAvailability::Ready,
            Deadline(Instant::now() + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    let (chats, after_failure) = server.join().unwrap();
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 412,
            fallback_reason: Some(vold_contract::FallbackReason::LlmUnavailable)
        }
    ));
    assert_eq!(stage.destination().completions, [(412, input)]);
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (3, 3)
    );
    assert_eq!((chats, after_failure), (1, 0));
    assert!(stage.chunk_durations().is_none());
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn scorer_retains_timing_for_last_attempted_unavailable_chunk() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    use vold::{
        capture::PcmStore,
        cleanup::LlmAvailability,
        pipeline::{MemoryDestination, StageCancellation, StageOutcome, StagePipeline},
    };
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let finished = stop.clone();
    let server = std::thread::spawn(move || {
        let mut chats = 0;
        while !finished.load(Ordering::SeqCst) {
            let (mut stream, _) = match listener.accept() {
                Ok(value) => value,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(error) => panic!("fixture accept: {error}"),
            };
            let (path, body) = read_http_request(&mut stream);
            if path.starts_with("POST /tokenize ") {
                let count = if body["add_special"] == true {
                    3
                } else {
                    body["content"].as_str().unwrap().split_whitespace().count()
                };
                respond(
                    &mut stream,
                    &serde_json::json!({"tokens": vec![1; count]}).to_string(),
                );
            } else if path.starts_with("POST /apply-template ") {
                respond(&mut stream, r#"{"prompt":"rendered"}"#);
            } else if path.starts_with("POST /v1/chat/completions ") {
                chats += 1;
                if chats == 1 {
                    let content = body["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_str()
                        .unwrap();
                    respond(&mut stream, &serde_json::json!({"choices":[{"message":{"content":content},"finish_reason":"stop"}]}).to_string());
                }
            } else {
                panic!("unexpected endpoint");
            }
        }
        chats
    });
    let sentence = format!("{}.", vec!["word"; 200].join(" "));
    let input = format!("{sentence} {sentence}");
    let store = PcmStore::open(&fixture.dir).unwrap();
    store.sweep().unwrap();
    let lease = store.create(413, &[1], Duration::from_secs(60)).unwrap();
    let mut stage = StagePipeline::new(
        StageBudgetAsr(input.clone()),
        MemoryDestination::default(),
        Profile::Prompt,
        vec![],
        fixture.path.clone(),
    );
    let outcome = stage
        .dictate(
            lease,
            LlmAvailability::Ready,
            Deadline(Instant::now() + Duration::from_secs(3)),
            &StageCancellation::default(),
        )
        .unwrap();
    stop.store(true, Ordering::SeqCst);
    assert_eq!(server.join().unwrap(), 2);
    assert!(matches!(
        outcome,
        StageOutcome::Delivered {
            utterance_id: 413,
            fallback_reason: Some(vold_contract::FallbackReason::LlmUnavailable)
        }
    ));
    assert_eq!(stage.destination().completions, [(413, input)]);
    assert_eq!(
        (stage.timing().total_chunks, stage.timing().fallback_chunks),
        (2, 1)
    );
    assert_eq!(stage.chunk_durations().unwrap().len(), 2);
    drop(store);
    std::fs::remove_dir_all(&fixture.dir).unwrap();
}

#[test]
fn multi_message_transport_and_budget_prune_dict_then_examples() {
    use vold::cleanup::{BudgetEntry, BudgetMode, BudgetPlanner, ChatMessage, LlmTransport};
    let fixture = SocketFixture::new();
    let listener = fixture.listener.try_clone().unwrap();
    let server = std::thread::spawn(move || {
        // Expect 1 input tokenize + 3 passes:
        // pass 0: dict + 2 example pairs -> system=230 (over 220), drop dict
        // pass 1: no dict + 2 example pairs -> system=225 (over 220), drop last example pair
        // pass 2: no dict + 1 example pair -> system=180 (fits), chat_messages called
        let (mut s, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut s);
        assert!(path.starts_with("POST /tokenize "));
        assert_eq!(body["content"], "alpha beta");
        respond(&mut s, r#"{"tokens":[1,2]}"#);

        let system_counts = [230usize, 225, 180];
        for (pass, sys_count) in system_counts.into_iter().enumerate() {
            for (empty, tok_count) in [(true, sys_count), (false, sys_count + 2)] {
                let (mut s, _) = listener.accept().unwrap();
                let (path, body) = read_http_request(&mut s);
                assert!(path.starts_with("POST /apply-template "));
                let msgs = body["messages"].as_array().unwrap();
                let expected_len = match pass {
                    0 => 6,
                    1 => 6,
                    _ => 4,
                };
                assert_eq!(msgs.len(), expected_len, "pass={pass} empty={empty}");
                assert_eq!(
                    msgs[0]["content"].as_str().unwrap().contains("Dictionary:"),
                    pass == 0
                );
                let user = msgs.last().unwrap()["content"].as_str().unwrap();
                assert_eq!(
                    user,
                    if empty {
                        "<speech></speech>"
                    } else {
                        "<speech>alpha beta</speech>"
                    }
                );
                respond(&mut s, r#"{"prompt":"rendered"}"#);

                let (mut s, _) = listener.accept().unwrap();
                let (path, _) = read_http_request(&mut s);
                assert!(path.starts_with("POST /tokenize "));
                respond(
                    &mut s,
                    &serde_json::json!({"tokens": vec![1; tok_count]}).to_string(),
                );
            }
        }
        let (mut s, _) = listener.accept().unwrap();
        let (path, body) = read_http_request(&mut s);
        assert!(path.starts_with("POST /v1/chat/completions "));
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(msgs[3]["content"], "<speech>alpha beta</speech>");
        assert_eq!(body["temperature"], serde_json::json!(0.05));
        assert_eq!(body["stream"], false);
        respond(
            &mut s,
            r#"{"choices":[{"message":{"content":"Alpha beta."},"finish_reason":"stop"}]}"#,
        );
    });
    let transport = LlmTransport::new(&fixture.path);
    let planner = BudgetPlanner::new(&transport);
    let examples = vec![
        ChatMessage::user("<speech>ex1</speech>"),
        ChatMessage::assistant("Ex1."),
        ChatMessage::user("<speech>ex2</speech>"),
        ChatMessage::assistant("Ex2."),
    ];
    let entries = vec![BudgetEntry::new("alpha", "Dictionary: alpha → ALPHA")];
    let deadline = Deadline(Instant::now() + Duration::from_secs(5));
    let plan = planner
        .plan_messages(
            "base",
            &examples,
            "<speech></speech>",
            "<speech>alpha beta</speech>",
            "alpha beta",
            "alpha beta",
            &entries,
            BudgetMode::Dictation(Duration::from_secs(2)),
            deadline,
        )
        .unwrap();
    assert_eq!(plan.retained_entries, 0);
    assert_eq!(plan.system_tokens, 180);
    let completion = plan.execute(&transport, deadline).unwrap();
    assert_eq!(completion.text, "Alpha beta.");
    assert_eq!(completion.finish_reason, "stop");
    server.join().unwrap();
}
