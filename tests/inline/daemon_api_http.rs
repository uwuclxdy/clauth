//! The API's HTTP layer, driven over an in-memory stream.
//!
//! [`RequestReader`] is generic over `Read`, so every parser limit below is
//! exercised without a socket, a handshake, or a certificate. What these pin is
//! the boundary a LAN-facing listener has to hold: no unbounded allocation, no
//! ambiguity about where one request ends, and no reflecting the wire back into
//! a response.
//!
//! With persistent connections that boundary carries more weight than it used
//! to, because a wrong answer about where a message ends no longer just breaks
//! one request: it mis-frames every request behind it on the same connection.
//! The framing tests here and the real-socket ones in `daemon_api_server.rs`
//! are two halves of the same guarantee.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

use std::io::Cursor;
use std::time::Duration;

/// A reader over `raw` with a budget long enough that no test hits it.
fn reader(raw: Vec<u8>) -> RequestReader<Cursor<Vec<u8>>> {
    RequestReader::new(Cursor::new(raw), Instant::now() + Duration::from_secs(3600))
}

/// Parse `raw` as one complete request, the way the connection loop would.
fn parse(raw: &str) -> Result<Request, RequestError> {
    parse_bytes(raw.as_bytes().to_vec())
}

fn parse_bytes(raw: Vec<u8>) -> Result<Request, RequestError> {
    match reader(raw).next_request() {
        Ok(Some(req)) => Ok(req),
        // No test in this file feeds an empty stream, so a clean end of stream
        // here means the request was truncated.
        Ok(None) => Err(RequestError::Malformed),
        Err(e) => Err(e),
    }
}

#[test]
fn parses_a_get_with_a_bearer_token() {
    let req =
        parse("GET /api/v1/status HTTP/1.1\r\nHost: h\r\nAuthorization: Bearer abc123\r\n\r\n")
            .unwrap_or_else(|_| panic!("should parse"));

    assert_eq!(req.method, "GET");
    assert_eq!(req.path, "/api/v1/status");
    assert_eq!(req.query, "");
    assert_eq!(req.bearer.as_deref(), Some("abc123"));
    assert!(req.body.is_empty());
}

/// Method names are case-sensitive on the wire, so the verb reaches the router
/// exactly as the client spelled it: a plain client sending `get` has to be
/// answered 405 by the route table, never silently read as `GET`. The
/// mixed-case input is what separates verbatim from a normalizer that passes
/// all-lowercase through untouched — `GeT` is as wrong as `get`, and a
/// pass-lowercase-else-uppercase rule would hand the router `GET` for it.
#[test]
fn splits_the_query_and_preserves_the_method_verbatim() {
    for sent in ["get", "GeT", "gEt"] {
        let req = parse(&format!(
            "{sent} /api/v1/status?all=1 HTTP/1.1\r\nHost: h\r\n\r\n"
        ))
        .unwrap_or_else(|_| panic!("should parse {sent:?}"));
        assert_eq!(req.method, sent, "the method is matched as sent");
    }
    let req = parse("get /api/v1/status?all=1 HTTP/1.1\r\nHost: h\r\n\r\n")
        .unwrap_or_else(|_| panic!("should parse"));
    assert_eq!(req.path, "/api/v1/status", "the path is not");
    assert_eq!(req.query, "all=1");
    assert!(req.flag("all"));
}

#[test]
fn flag_accepts_the_spellings_a_client_might_send() {
    let cases = [
        ("all=1", true),
        ("all", true),
        ("all=true", true),
        ("all=TRUE", true),
        ("x=1&all=1", true),
        ("all=0", false),
        ("all=false", false),
        ("small=1", false),
        ("", false),
    ];
    for (query, want) in cases {
        let raw = format!("GET /api/v1/status?{query} HTTP/1.1\r\nHost: h\r\n\r\n");
        let req = parse(&raw).unwrap_or_else(|_| panic!("should parse {query:?}"));
        assert_eq!(req.flag("all"), want, "query {query:?}");
    }
}

#[test]
fn reads_a_post_body_of_exactly_content_length() {
    let body = r#"{"profile":"kitty"}"#;
    let raw = format!(
        "POST /api/v1/switch HTTP/1.1\r\nHost: h\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let req = parse(&raw).unwrap_or_else(|_| panic!("should parse"));
    assert_eq!(req.method, "POST");
    assert_eq!(String::from_utf8_lossy(&req.body), body);
}

/// The Authorization scheme is case-insensitive (RFC 7235); the token is not.
#[test]
fn bearer_scheme_is_case_insensitive_and_the_token_is_not() {
    for scheme in ["Bearer", "bearer", "BEARER", "BeArEr"] {
        let raw = format!("GET /api/v1/health HTTP/1.1\r\nAuthorization: {scheme} AbC\r\n\r\n");
        let req = parse(&raw).unwrap_or_else(|_| panic!("should parse {scheme}"));
        assert_eq!(req.bearer.as_deref(), Some("AbC"), "scheme {scheme}");
    }
}

#[test]
fn a_non_bearer_scheme_presents_no_token() {
    let req = parse("GET /api/v1/health HTTP/1.1\r\nAuthorization: Basic dXNlcjpwdw==\r\n\r\n")
        .unwrap_or_else(|_| panic!("should parse"));
    assert!(
        req.bearer.is_none(),
        "Basic credentials must not be read as a bearer token"
    );
}

/// A few enormous header lines, never terminated: the byte cap is the only
/// thing that can stop this, so it is what this pins.
#[test]
fn an_oversized_head_is_refused_before_it_is_buffered() {
    let mut raw = String::from("GET /api/v1/status HTTP/1.1\r\n");
    while raw.len() < MAX_HEAD_BYTES + 1024 {
        raw.push_str(&format!("X-Padding: {}\r\n", "a".repeat(2048)));
    }
    assert!(
        matches!(parse(&raw), Err(RequestError::HeadTooLarge)),
        "an unterminated head must stop at the cap, not grow without bound"
    );
}

/// The other half of the same bound: many small headers hit the header-count
/// limit rather than the byte cap. Different error, same refusal.
#[test]
fn too_many_headers_is_refused() {
    let mut raw = String::from("GET /api/v1/status HTTP/1.1\r\n");
    for i in 0..(MAX_HEADERS + 1) {
        raw.push_str(&format!("X-Pad-{i}: a\r\n"));
    }
    raw.push_str("\r\n");
    assert!(matches!(parse(&raw), Err(RequestError::Malformed)));
}

#[test]
fn a_body_over_the_cap_is_refused_without_reading_it() {
    let raw = format!(
        "POST /api/v1/switch HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
        MAX_BODY_BYTES + 1
    );
    assert!(matches!(parse(&raw), Err(RequestError::BodyTooLarge)));
}

/// An upload's body stays on the wire whatever it declares: the reader hands
/// the head on with what arrived beside it, and the request behind the body is
/// still whole. Every path and method beside it is buffered and capped.
#[test]
fn an_upload_is_handed_on_with_its_body_unread() {
    let mut raw = b"POST /api/v1/files?name=a HTTP/1.1\r\nContent-Length: 70000\r\n\r\n".to_vec();
    raw.extend(std::iter::repeat_n(b'x', 70_000));
    raw.extend_from_slice(b"GET /api/v1/health HTTP/1.1\r\n\r\n");
    let mut reader = reader(raw);
    let Ok(Some(mut upload)) = reader.next_request() else {
        panic!("the head parses");
    };
    assert_eq!(upload.body, b"", "nothing is buffered");
    let mut body = upload.unread.take().expect("the body is unread");
    assert_eq!((body.declared(), body.is_spent()), (Some(70_000), false));
    let mut taken = 0;
    let mut piece = [0u8; 4096];
    loop {
        let n = body
            .read(reader.stream_mut(), &mut piece)
            .expect("an in-memory read");
        if n == 0 {
            break;
        }
        assert!(piece[..n].iter().all(|b| *b == b'x'));
        taken += n;
    }
    assert_eq!((taken, body.is_spent()), (70_000, true));
    let Ok(Some(next)) = reader.next_request() else {
        panic!("the request behind the body parses");
    };
    assert_eq!(next.path, "/api/v1/health");
    assert!(next.unread.is_none());

    for (method, path) in [
        ("PUT", "/api/v1/files"),
        ("post", "/api/v1/files"),
        ("POST", "/api/v1/files/"),
        ("POST", "/api/v1/files/x"),
        ("POST", "/api/v1/Files"),
        ("POST", "/files"),
        ("POST", "/api/v1/api/v1/files"),
    ] {
        let over = format!("{method} {path} HTTP/1.1\r\nContent-Length: 65537\r\n\r\n");
        assert!(
            matches!(parse(&over), Err(RequestError::BodyTooLarge)),
            "{method} {path}"
        );
        let chunked = format!("{method} {path} HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n");
        assert!(
            matches!(parse(&chunked), Err(RequestError::Unsupported)),
            "{method} {path}"
        );
    }
}

/// A body with no length, chunked or plain, has no end anyone knows: it never
/// counts as spent, so the connection is never reused behind it.
#[test]
fn an_upload_without_a_length_is_never_spent() {
    for headers in [
        "",
        "Transfer-Encoding: chunked\r\n",
        "Content-Length: 3\r\nTransfer-Encoding: chunked\r\n",
        "Transfer-Encoding: chunked\r\nContent-Length: 3\r\n",
    ] {
        let raw = format!("POST /api/v1/files?name=a HTTP/1.1\r\n{headers}\r\nabc");
        let mut body = parse(&raw)
            .unwrap_or_else(|_| panic!("{headers:?} parses"))
            .unread
            .expect("the body is unread");
        assert_eq!(body.declared(), None, "{headers:?}");
        body.discard(&mut std::io::empty());
        assert!(!body.is_spent(), "{headers:?}");
    }
    // A length that disagrees with itself is a framing error here too.
    assert!(matches!(
        parse("POST /api/v1/files HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\n"),
        Err(RequestError::Malformed)
    ));
}

/// Chunked is the other half of every request-smuggling pair and no client of
/// this API needs it, so it is refused rather than implemented.
#[test]
fn chunked_transfer_encoding_is_refused() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n";
    assert!(matches!(parse(raw), Err(RequestError::Unsupported)));
}

#[test]
fn disagreeing_content_lengths_are_malformed() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 5\r\n\r\nabc";
    assert!(
        matches!(parse(raw), Err(RequestError::Malformed)),
        "two different lengths is a smuggling attempt, not a request"
    );
}

#[test]
fn a_repeated_but_agreeing_content_length_is_accepted() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 3\r\n\r\nabc";
    let req = parse(raw).unwrap_or_else(|_| panic!("should parse"));
    assert_eq!(req.body, b"abc");
}

#[test]
fn a_non_numeric_content_length_is_malformed() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nContent-Length: seven\r\n\r\n";
    assert!(matches!(parse(raw), Err(RequestError::Malformed)));
}

/// `Content-Length` is `1*DIGIT`, and every near-miss is refused.
///
/// Each of these parses as a length under some other reasonable-looking rule —
/// `str::parse` takes the `+`, `str::trim` eats the NBSP — and a length this
/// server reads differently from a proxy in front of it is where a smuggled
/// request comes from. There is nothing to gain by being lenient: no client
/// sends these.
#[test]
fn a_content_length_that_is_not_bare_digits_is_malformed() {
    for value in [
        "+5",
        "-0",
        // NBSP: whitespace to `str::trim`, not OWS to the field grammar.
        "5\u{a0}",
        "\u{a0}5",
        "0x5",
        "5.0",
        "5 5",
        "",
        "   ",
        // A real number, and too large for `usize`.
        "99999999999999999999999999999999999999999",
    ] {
        let raw = format!("POST /api/v1/switch HTTP/1.1\r\nContent-Length: {value}\r\n\r\n");
        assert!(
            matches!(parse(&raw), Err(RequestError::Malformed)),
            "Content-Length {value:?} must not be read as a length"
        );
    }
}

/// The OWS the grammar does allow is still accepted, so this tightens the value
/// and not the field syntax.
#[test]
fn a_content_length_padded_with_ows_still_parses() {
    for value in ["3", " 3", "3 ", "\t3\t", "  3  "] {
        let raw = format!("POST /api/v1/switch HTTP/1.1\r\nContent-Length: {value}\r\n\r\nabc");
        let Ok(req) = parse(&raw) else {
            panic!("{value:?} should parse");
        };
        assert_eq!(req.body, b"abc", "{value:?}");
    }
}

/// Bytes behind a complete body are the next pipelined request, and the reader
/// keeps them. Exactly the bytes one request occupies are consumed, which is
/// the whole of pipelining on the server side.
#[test]
fn a_pipelined_second_request_is_read_from_the_same_buffer() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc\
               GET /api/v1/status?all=1 HTTP/1.1\r\nHost: h\r\n\r\n";
    let mut r = reader(raw.as_bytes().to_vec());

    let first = r
        .next_request()
        .unwrap_or_else(|_| panic!("first should parse"))
        .unwrap_or_else(|| panic!("first should exist"));
    assert_eq!(first.method, "POST");
    assert_eq!(first.body, b"abc", "the body stops at Content-Length");

    let second = r
        .next_request()
        .unwrap_or_else(|_| panic!("second should parse"))
        .unwrap_or_else(|| panic!("second should exist"));
    assert_eq!(second.method, "GET");
    assert_eq!(second.path, "/api/v1/status");
    assert!(second.flag("all"));

    assert!(
        matches!(r.next_request(), Ok(None)),
        "a spent buffer at end of stream is a clean close, not an error"
    );
}

/// Three GETs in one write, the shape a pipelining client actually produces.
#[test]
fn a_whole_pipeline_of_requests_is_drained_in_order() {
    let raw: String = ["/api/v1/health", "/api/v1/status", "/api/v1/nope"]
        .iter()
        .map(|p| format!("GET {p} HTTP/1.1\r\nHost: h\r\n\r\n"))
        .collect();
    let mut r = reader(raw.into_bytes());

    for want in ["/api/v1/health", "/api/v1/status", "/api/v1/nope"] {
        let req = r
            .next_request()
            .unwrap_or_else(|_| panic!("{want} should parse"))
            .unwrap_or_else(|| panic!("{want} should exist"));
        assert_eq!(req.path, want, "requests must come back in order");
    }
    assert!(matches!(r.next_request(), Ok(None)));
}

/// An empty stream is a client that connected and closed without asking for
/// anything, not a malformed request.
#[test]
fn a_clean_close_between_requests_ends_the_connection() {
    assert!(matches!(reader(Vec::new()).next_request(), Ok(None)));
}

#[test]
fn eof_before_the_head_completes_is_malformed() {
    assert!(matches!(
        parse("GET /api/v1/status HTTP/1.1\r\nHost: h\r\n"),
        Err(RequestError::Malformed)
    ));
}

#[test]
fn eof_before_the_body_completes_is_malformed() {
    let raw = "POST /api/v1/switch HTTP/1.1\r\nContent-Length: 10\r\n\r\nabc";
    assert!(matches!(parse(raw), Err(RequestError::Malformed)));
}

#[test]
fn garbage_is_malformed_not_a_panic() {
    assert!(matches!(
        parse_bytes(vec![0xff; 64]),
        Err(RequestError::Malformed)
    ));
}

/// Every parse failure has a response, and none of them is a 200.
#[test]
fn every_request_error_maps_to_a_client_error_status() {
    let cases = [
        (RequestError::Malformed, 400),
        (RequestError::HeadTooLarge, 431),
        (RequestError::BodyTooLarge, 413),
        (RequestError::Unsupported, 400),
    ];
    for (err, want) in cases {
        assert_eq!(err.response().status, want);
    }
}

/// HTTP/1.1 persists by default; HTTP/1.0 does not unless it asks. `close`
/// always wins, whichever version sent it.
#[test]
fn keep_alive_is_negotiated_per_the_request_version_and_header() {
    let cases = [
        ("GET /api/v1/health HTTP/1.1\r\nHost: h\r\n\r\n", true),
        (
            "GET /api/v1/health HTTP/1.1\r\nHost: h\r\nConnection: close\r\n\r\n",
            false,
        ),
        (
            "GET /api/v1/health HTTP/1.1\r\nHost: h\r\nConnection: CLOSE\r\n\r\n",
            false,
        ),
        ("GET /api/v1/health HTTP/1.0\r\nHost: h\r\n\r\n", false),
        (
            "GET /api/v1/health HTTP/1.0\r\nHost: h\r\nConnection: keep-alive\r\n\r\n",
            true,
        ),
        // A token list, which is how `Connection` is actually specified.
        (
            "GET /api/v1/health HTTP/1.1\r\nHost: h\r\nConnection: keep-alive, Upgrade\r\n\r\n",
            true,
        ),
        // `close` alongside anything else still closes.
        (
            "GET /api/v1/health HTTP/1.1\r\nHost: h\r\nConnection: Upgrade, close\r\n\r\n",
            false,
        ),
    ];
    for (raw, want) in cases {
        let req = parse(raw).unwrap_or_else(|_| panic!("should parse: {raw:?}"));
        assert_eq!(req.keep_alive, want, "{raw:?}");
    }
}

fn render(resp: Response, disposition: &Disposition) -> String {
    let mut out = Vec::new();
    write_response(
        &mut out,
        resp,
        disposition,
        Instant::now() + Duration::from_secs(3600),
    )
    .unwrap_or_else(|_| panic!("write"));
    String::from_utf8(out).unwrap_or_else(|_| panic!("utf8"))
}

fn keep_alive(timeout_secs: u64, max_requests: u32) -> Disposition {
    Disposition::KeepAlive {
        timeout_secs,
        max_requests,
    }
}

#[test]
fn a_response_states_its_connection_disposition_and_is_never_cached() {
    let wire = render(
        Response::json(200, &serde_json::json!({"ok": true})),
        &Disposition::Close,
    );
    assert!(wire.starts_with("HTTP/1.1 200 OK\r\n"), "{wire}");
    assert!(wire.contains("Connection: close\r\n"), "{wire}");
    assert!(
        wire.contains("Cache-Control: no-store\r\n"),
        "the body names accounts and their usage: {wire}"
    );
    assert!(
        wire.contains("Content-Type: application/json\r\n"),
        "{wire}"
    );
    assert!(wire.ends_with(r#"{"ok":true}"#), "{wire}");
}

/// A kept-alive response has to say so, and has to advertise the budget it will
/// actually honor. Advertising a constant is how the header came to promise 120
/// seconds on a connection being dropped after 10.
#[test]
fn a_kept_alive_response_advertises_the_budget_it_was_given() {
    let wire = render(
        Response::json(200, &serde_json::json!({"ok": true})),
        &keep_alive(93, 97),
    );
    assert!(wire.contains("Connection: keep-alive\r\n"), "{wire}");
    assert!(
        wire.contains("Keep-Alive: timeout=93, max=97\r\n"),
        "the advertised figures must be the ones passed in, not a constant: {wire}"
    );
}

/// The HEAD rendering of ANY answer — a route's, or an error the router would
/// produce — frames zero body bytes on a kept-alive connection. RFC 9110 ends a
/// HEAD response at the blank line, so leftover bytes would sit between this
/// response and the next one on the same connection: a desync a compliant
/// client cannot recover from. The method-level `into_head` is what guarantees
/// the error arms are covered, not just the routes that map HEAD onto GET.
#[test]
fn a_head_rendering_frames_no_body_on_any_answer() {
    for resp in [
        Response::error(404, "not_found"),
        Response::error(405, "method_not_allowed"),
        Response::error(500, "internal"),
        Response::error(503, "token_tier_unknown"),
        Response::json(200, &serde_json::json!({"ok": true})),
    ] {
        let head = resp.into_head();
        assert!(head.body.is_empty());
        let wire = render(head, &keep_alive(60, 99));
        assert!(
            wire.ends_with("\r\n\r\n"),
            "the wire is headers plus the blank line, nothing after: {wire}"
        );
        assert!(
            wire.contains("Content-Length: 0\r\n"),
            "a HEAD answer frames zero bytes, not the GET's length: {wire}"
        );
    }
}

/// Framing the response is what lets a client find the start of the next one on
/// a reused connection, so the length must be exact for every shape.
#[test]
fn content_length_matches_the_body() {
    for (resp, disposition) in [
        (Response::error(404, "not_found"), Disposition::Close),
        (Response::error(404, "not_found"), keep_alive(120, 100)),
        (Response::unauthorized(), Disposition::Close),
        (
            Response::json(200, &serde_json::json!({"ok": true})),
            keep_alive(1, 1),
        ),
    ] {
        let wire = render(resp, &disposition);
        let body = wire
            .split("\r\n\r\n")
            .nth(1)
            .unwrap_or_else(|| panic!("body"));
        assert!(
            wire.contains(&format!("Content-Length: {}\r\n", body.len())),
            "{wire}"
        );
    }
}

#[test]
fn only_the_401_carries_a_bearer_challenge() {
    let unauthorized = render(Response::unauthorized(), &Disposition::Close);
    assert!(unauthorized.starts_with("HTTP/1.1 401 Unauthorized\r\n"));
    assert!(unauthorized.contains("WWW-Authenticate: Bearer\r\n"));
    assert!(
        !unauthorized.contains("token"),
        "a 401 must not hint at what was wrong with the credential"
    );

    let ok = render(
        Response::json(200, &serde_json::json!({"ok": true})),
        &Disposition::Close,
    );
    assert!(!ok.contains("WWW-Authenticate"));
}

/// The one error body is typed, and each constructor serializes to the literal
/// beside it. The load-bearing half is the absent `reason`:
/// an `error()` answer has no `reason` key today, so `None` must be skipped,
/// never written as `null` — while `refused()` adds the key when it has one.
/// `notice` is the other direction: every error body writes it, `null` when
/// none, because a client generated from the document reads the same shape on
/// every route.
#[test]
fn the_error_body_serializes_to_the_literals_beside_it() {
    let code = "bad_request";
    let reason = "this device is paired view-only";

    assert_eq!(
        Response::error(400, code).body,
        serde_json::to_vec(&serde_json::json!({ "ok": false, "error": code, "notice": null }))
            .expect("json! serializes"),
        "error() serializes to the literal beside it"
    );
    assert_eq!(
        Response::refused(403, "control_required", reason).body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "control_required",
            "reason": reason,
            "notice": null,
        }))
        .expect("json! serializes"),
        "refused() serializes to the literal beside it"
    );
    assert_eq!(
        Response::unauthorized().body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "unauthorized",
            "notice": null,
        }))
        .expect("json! serializes"),
        "unauthorized() is error(401, \"unauthorized\"), no reason key"
    );
}

/// The noticed constructors keep the one error shape and carry the line the
/// switch's settle landed.
#[test]
fn an_error_carrying_a_settle_notice_serializes_it_beside_the_code() {
    let notice = "saved the Keychain login Claude Code wrote into alpha";
    assert_eq!(
        Response::error_with_notice(503, "daemon_stopping", Some(notice)).body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "daemon_stopping",
            "notice": notice,
        }))
        .expect("json! serializes"),
        "a fixed-code error carries its notice, and no reason key"
    );
    assert_eq!(
        Response::refused_with_notice(409, "switch_refused", "the refusal", Some(notice)).body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "switch_refused",
            "reason": "the refusal",
            "notice": notice,
        }))
        .expect("json! serializes"),
        "a refused error carries its notice beside its reason"
    );
    assert_eq!(
        Response::refused_with_notice(
            500,
            "switch_failed",
            "the switch failed; see daemon.log",
            None,
        )
        .body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "switch_failed",
            "reason": "the switch failed; see daemon.log",
            "notice": null,
        }))
        .expect("json! serializes"),
        "a noticed constructor with no notice still writes the key as null"
    );
}

/// A serializer failure still answers the one error shape, `notice` included:
/// the fallback is an error answer like any other.
#[test]
fn a_serializer_failure_answers_the_internal_body_with_the_notice_key() {
    struct Unserializable;
    impl serde::Serialize for Unserializable {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("unserializable"))
        }
    }
    assert_eq!(
        Response::serialize(500, &Unserializable).body,
        serde_json::to_vec(&serde_json::json!({
            "ok": false,
            "error": "internal",
            "notice": null,
        }))
        .expect("json! serializes"),
        "the serializer-failure fallback carries the notice key null"
    );
}

/// Every error answer carries the `notice` key, `null` when the switch's
/// settle left none, so a client generated from the document reads the same
/// shape on every route's error.
#[test]
fn every_error_body_carries_the_notice_key_null_when_none() {
    for response in [
        Response::error(400, "bad_request"),
        Response::refused(409, "switch_refused", "the switch was refused"),
        Response::unauthorized(),
    ] {
        let body: serde_json::Value =
            serde_json::from_slice(&response.body).expect("the error body is JSON");
        assert_eq!(
            body.get("notice"),
            Some(&serde_json::Value::Null),
            "every error body serializes notice, null when none: {}",
            String::from_utf8_lossy(&response.body)
        );
    }
}

/// The connection budget is wall-clock, not per-read: without it a peer
/// trickling a byte just under the socket timeout holds a slot indefinitely.
///
/// Which end of the budget you hit matters. Between requests it is just the end
/// of the connection. Part-way through one, the client is owed an answer saying
/// why, so it does not read the disconnect as a network fault and retry
/// forever.
#[test]
fn an_expired_budget_is_a_clean_close_when_idle_and_a_timeout_mid_request() {
    let expired = Instant::now() - Duration::from_secs(1);

    // Nothing buffered: we never saw the start of a request, so there is
    // nothing to answer.
    let mut idle = RequestReader::new(Cursor::new(Vec::new()), expired);
    assert!(matches!(idle.next_request(), Ok(None)));

    // Half a request already read, then the budget ran out. Seeded directly
    // because the alternative is racing a real clock.
    let mut started = RequestReader::new(Cursor::new(Vec::new()), expired);
    started
        .buf
        .extend_from_slice(b"GET /api/v1/status HTTP/1.1\r\nHost: h\r\n");
    assert!(matches!(started.next_request(), Err(RequestError::Timeout)));
    assert_eq!(RequestError::Timeout.response().status, 408);
}

/// A stream that times out `stalls` times before serving `data`, the way an
/// idle socket with a read timeout behaves while a client thinks between polls.
struct StallingRead {
    stalls: usize,
    data: Cursor<Vec<u8>>,
    kind: std::io::ErrorKind,
}

impl Read for StallingRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.stalls > 0 {
            self.stalls -= 1;
            return Err(std::io::Error::new(self.kind, "read timed out"));
        }
        self.data.read(buf)
    }
}

/// The regression this whole change exists for.
///
/// A socket read timeout while WAITING for the next request means the
/// connection is idle, which is the normal state of a kept-alive connection
/// between polls. Treating it as a failure is what closed connections after one
/// 10s timeout while the response advertised a 120s budget.
#[test]
fn an_idle_read_timeout_between_requests_keeps_waiting() {
    // Both spellings: Unix reports EAGAIN, Windows WSAETIMEDOUT.
    for kind in [std::io::ErrorKind::WouldBlock, std::io::ErrorKind::TimedOut] {
        let stream = StallingRead {
            stalls: 5,
            data: Cursor::new(b"GET /api/v1/status HTTP/1.1\r\nHost: h\r\n\r\n".to_vec()),
            kind,
        };
        let mut r = RequestReader::new(stream, Instant::now() + Duration::from_secs(3600));
        let req = r
            .next_request()
            .unwrap_or_else(|_| panic!("{kind:?}: idle timeouts must not end the connection"))
            .unwrap_or_else(|| panic!("{kind:?}: the request should have arrived"));
        assert_eq!(req.path, "/api/v1/status", "{kind:?}");
    }
}

/// The other half: the same timeout MID-request is a peer trickling bytes to
/// hold a slot, and stays fatal. Raising the socket timeout instead of
/// distinguishing the two would have given that peer the whole budget per read.
#[test]
fn a_read_timeout_mid_request_still_fails() {
    let stream = StallingRead {
        stalls: 1,
        data: Cursor::new(Vec::new()),
        kind: std::io::ErrorKind::WouldBlock,
    };
    let mut r = RequestReader::new(stream, Instant::now() + Duration::from_secs(3600));
    // Seed a partial head so the reader is mid-request when the stall lands.
    r.buf
        .extend_from_slice(b"GET /api/v1/status HTTP/1.1\r\nHost: h\r\n");
    assert!(matches!(r.next_request(), Err(RequestError::Timeout)));
}

/// Idling out the whole budget ends the connection promptly rather than after
/// one more socket timeout, and does so cleanly: nobody is owed a response.
#[test]
fn an_idle_connection_ends_when_its_budget_runs_out() {
    let stream = StallingRead {
        // Far more stalls than the budget allows, so the deadline is what stops
        // the loop.
        stalls: 10_000,
        data: Cursor::new(Vec::new()),
        kind: std::io::ErrorKind::WouldBlock,
    };
    let mut r = RequestReader::new(stream, Instant::now() + Duration::from_millis(50));
    assert!(
        matches!(r.next_request(), Ok(None)),
        "an idled-out connection is a clean close, not an error"
    );
}

/// `logline!` is line-oriented and strips nothing, so anything from the wire
/// has to lose its control characters before it reaches `daemon.log`.
#[test]
fn log_sanitizer_flattens_control_characters() {
    let forged = "/api/v1/status\r\n2026-01-01 clauth daemon: switched to 'attacker'";
    let cleaned = sanitize_for_log(forged);
    assert!(!cleaned.contains('\n'));
    assert!(!cleaned.contains('\r'));
    assert_eq!(
        cleaned.len(),
        forged.len(),
        "characters are replaced, not dropped"
    );
}

/// Bounded to [`LOG_TEXT_LIMIT`]: the 401 log line is written for peers that
/// never presented a credential, and a request path is bounded only by the
/// 8 KiB header limit, so without a bound of its own an unauthenticated peer
/// writes kilobytes of chosen bytes into `daemon.log` per connection. The cut
/// is taken by chars, never bytes, so no multibyte character is split.
#[test]
fn log_sanitizer_bounds_a_long_path() {
    let long = format!("/api/v1/status?x={}", "A".repeat(8192));
    let cleaned = sanitize_for_log(&long);
    assert!(cleaned.ends_with("..."), "a cut is marked");
    assert_eq!(cleaned.chars().count(), LOG_TEXT_LIMIT + 3);

    let multibyte = "é".repeat(LOG_TEXT_LIMIT * 2);
    let cleaned = sanitize_for_log(&multibyte);
    assert!(cleaned.ends_with("..."));
    assert_eq!(cleaned.chars().count(), LOG_TEXT_LIMIT + 3);
}

/// The summary line the connection loop logs: the METHOD is wire bytes too
/// (httparse checks token bytes, not length), so the bound has to cover the
/// whole `METHOD /path` string, not the path alone.
#[test]
fn the_request_summary_bounds_the_method_too() {
    let method = "B".repeat(8192);
    let path = format!("/api/v1/status?x={}", "A".repeat(8192));
    let summary = request_summary(&method, &path);
    assert!(summary.ends_with("..."), "a cut is marked");
    assert!(summary.chars().count() <= LOG_TEXT_LIMIT + 3);
    assert!(summary.starts_with('B'), "the cut keeps the front");
}

// ── conditional GET ─────────────────────────────────────────────────────────

/// `If-None-Match` is kept verbatim, quotes included. It is compared against a
/// tag this server produced, so normalizing on one side only would make every
/// conditional GET miss and turn the 304 path into dead weight.
#[test]
fn if_none_match_is_carried_through_verbatim() {
    let req = parse("GET /api/v1/mirror HTTP/1.1\r\nHost: h\r\nIf-None-Match: \"abc123\"\r\n\r\n")
        .unwrap_or_else(|_| panic!("should parse"));

    assert_eq!(req.if_none_match.as_deref(), Some("\"abc123\""));
}

/// Header names are case-insensitive on the wire, and a client is free to spell
/// it however it likes.
#[test]
fn if_none_match_is_matched_case_insensitively() {
    let req = parse("GET /api/v1/mirror HTTP/1.1\r\nHost: h\r\nIF-NONE-MATCH: \"x\"\r\n\r\n")
        .unwrap_or_else(|_| panic!("should parse"));

    assert_eq!(req.if_none_match.as_deref(), Some("\"x\""));
}

/// Absent is the common case, and it has to read as "send me the body" rather
/// than as an empty tag that might accidentally match one.
#[test]
fn a_request_without_the_header_carries_no_tag() {
    let req = parse("GET /api/v1/status HTTP/1.1\r\nHost: h\r\n\r\n")
        .unwrap_or_else(|_| panic!("should parse"));

    assert_eq!(req.if_none_match, None);
}

/// A 304 goes out with no body and an explicit zero length, so a client on a
/// persistent connection knows exactly where the next response starts.
#[test]
fn a_not_modified_response_is_bodyless_and_tagged() {
    let mut out = Vec::new();
    write_response(
        &mut out,
        Response::not_modified("\"abc\"".to_string()),
        &Disposition::KeepAlive {
            timeout_secs: 30,
            max_requests: 9,
        },
        Instant::now() + Duration::from_secs(3600),
    )
    .unwrap_or_else(|_| panic!("should write"));

    let text = String::from_utf8(out).unwrap_or_else(|_| panic!("utf8"));
    assert!(
        text.starts_with("HTTP/1.1 304 Not Modified\r\n"),
        "got {text}"
    );
    assert!(text.contains("Content-Length: 0\r\n"), "got {text}");
    assert!(text.contains("ETag: \"abc\"\r\n"), "got {text}");
    assert!(
        text.ends_with("\r\n\r\n"),
        "no body follows the head: {text:?}"
    );
}

/// Only a tagged response carries the header, so an untagged route does not
/// invite a conditional request it would never honour.
#[test]
fn an_untagged_response_carries_no_etag() {
    let mut out = Vec::new();
    write_response(
        &mut out,
        Response::error(404, "not_found"),
        &Disposition::Close,
        Instant::now() + Duration::from_secs(3600),
    )
    .unwrap_or_else(|_| panic!("should write"));

    let text = String::from_utf8(out).unwrap_or_else(|_| panic!("utf8"));
    assert!(!text.contains("ETag"), "got {text}");
}

/// The table promises phrases only "for the statuses this server actually
/// emits": nothing answers 418, so an arm for it would make that doc quietly
/// false, and it falls to the fallback phrase. The pairing redemption's 201 and
/// the capability check's 403 are emitted, so they carry theirs.
#[test]
fn a_status_no_route_emits_has_no_reason_phrase() {
    assert_eq!(reason_phrase(418), "Unknown");
    assert_eq!(reason_phrase(201), "Created");
    assert_eq!(reason_phrase(403), "Forbidden");
    assert_eq!(reason_phrase(502), "Bad Gateway");
}

/// A writer that fails with `BrokenPipe` on its `fail_on`-th write.
struct FailingWriter {
    writes: usize,
    fail_on: usize,
}

impl std::io::Write for FailingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.writes += 1;
        if self.writes == self.fail_on {
            return Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "peer gone",
            ));
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A stream answer propagates the closure's write error kind, so the connection
/// loop's classifier sees the real `BrokenPipe` rather than a wrapped error.
#[test]
fn a_stream_write_preserves_the_client_close_error_kind() {
    let resp = Response::stream(
        200,
        "text/event-stream",
        Box::new(|sink, _deadline| {
            sink.write_all(b"one")?;
            sink.write_all(b"two")
        }),
    );
    let mut w = FailingWriter {
        writes: 0,
        fail_on: 3,
    };
    let err = write_response(
        &mut w,
        resp,
        &Disposition::Close,
        Instant::now() + Duration::from_secs(3600),
    )
    .expect_err("the closure's error surfaces");
    assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
}
