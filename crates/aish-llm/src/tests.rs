use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::mock::*;
use crate::*;

fn ep(kind: Kind, m: &Mock) -> Endpoint {
    Endpoint {
        kind,
        url: m.url(),
        via: None,
        gw: None,
        key: Some("sk-test".into()),
        model: "m1".into(),
        effort: Some("low".into()),
    }
}

fn run(e: &Endpoint, req: &Request) -> (Result<Usage, Error>, String) {
    let mut s = String::new();
    let r = stream(e, req, &AtomicBool::new(false), |e| {
        if let Event::Delta(d) = e {
            s.push_str(&d)
        }
    });
    (r, s)
}

fn req() -> Request {
    Request {
        max_tokens: 99,
        ..Request::chat("sys", vec![Message::user("hi")])
    }
}

#[test]
fn chat_streams_and_sends_expected_request() {
    let m = Mock::start(|_, c| chat_stream(c, &["Hel", "lo ", "wor", "ld"], Duration::ZERO));
    let (r, s) = run(&ep(Kind::Chat, &m), &req());
    assert_eq!(s, "Hello world");
    assert_eq!(
        r.unwrap(),
        Usage {
            input_tokens: 7,
            output_tokens: 3,
            truncated: false
        }
    );
    let q = &m.requests()[0];
    assert_eq!(q.path, "/v1/chat/completions");
    assert_eq!(q.header("authorization"), Some("Bearer sk-test"));
    let b: serde_json::Value = serde_json::from_str(&q.body).unwrap();
    assert_eq!(b["stream"], true);
    // effort set: reasoning style, with room for thinking, no temperature/stop
    assert_eq!(b["max_completion_tokens"], 8192);
    assert!(b.get("max_tokens").is_none() && b.get("temperature").is_none());
    assert_eq!(b["reasoning_effort"], "low");
    assert_eq!(b["messages"][0]["role"], "system");
    assert_eq!(b["messages"][1]["content"], "hi");
}

#[test]
fn responses_streams_and_ignores_reasoning() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(
            c,
            r#"{"type":"response.reasoning_summary_text.delta","delta":"thinking"}"#,
        );
        sse_data(c, &resp_delta("ans"));
        sse_data(c, &resp_delta("wer"));
        sse_data(
            c,
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":5,"output_tokens":2}}}"#,
        );
    });
    let (r, s) = run(&ep(Kind::Responses, &m), &req());
    assert_eq!(s, "answer");
    assert_eq!(r.unwrap().input_tokens, 5);
    let q = &m.requests()[0];
    assert_eq!(q.path, "/v1/responses");
    let b: serde_json::Value = serde_json::from_str(&q.body).unwrap();
    assert_eq!(b["max_output_tokens"], 8192);
    assert_eq!(b["reasoning"]["effort"], "low");
    assert_eq!(b["instructions"], "sys");
}

#[test]
fn error_json_and_stream_error() {
    let m = Mock::start(|_, c| json(c, 401, r#"{"error":{"message":"bad key"}}"#));
    let (r, _) = run(&ep(Kind::Chat, &m), &req());
    assert_eq!(
        r,
        Err(Error::Http {
            status: 401,
            message: "bad key".into()
        })
    );
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &resp_delta("x"));
        sse_data(c, r#"{"type":"error","message":"overloaded"}"#);
    });
    let (r, s) = run(&ep(Kind::Responses, &m), &req());
    assert_eq!(r, Err(Error::Api("overloaded".into())));
    assert_eq!(s, "x");
}

#[test]
fn cancel_mid_stream_is_prompt() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &chat_chunk("one"));
        std::thread::sleep(Duration::from_secs(3));
        sse_data(c, &chat_chunk("two"));
    });
    let cancel = AtomicBool::new(false);
    let t = Instant::now();
    let r = stream(&ep(Kind::Chat, &m), &req(), &cancel, |_| {
        cancel.store(true, Ordering::Relaxed)
    });
    assert_eq!(r, Err(Error::Cancelled));
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
}

#[test]
fn first_token_timeout() {
    let m = Mock::start(|_, _c| std::thread::sleep(Duration::from_secs(3)));
    let mut r = req();
    r.first_token_timeout = Duration::from_millis(300);
    let t = Instant::now();
    let (res, _) = run(&ep(Kind::Chat, &m), &r);
    assert_eq!(res, Err(Error::Timeout));
    assert!(t.elapsed() < Duration::from_secs(1));
}

#[test]
fn connection_refused_is_connect_error() {
    let m = Mock::start(|_, _| {});
    let e = Endpoint {
        url: "http://127.0.0.1:1/v1".into(),
        ..ep(Kind::Chat, &m)
    };
    assert!(matches!(run(&e, &req()).0, Err(Error::Connect(_))));
}

#[test]
fn list_models_parses_ids() {
    let m = Mock::start(|r, c| {
        assert_eq!(r.path, "/v1/models");
        json(c, 200, r#"{"data":[{"id":"a"},{"id":"b:7b"}]}"#)
    });
    let v = list_models(&m.url(), &None, Duration::from_secs(1)).unwrap();
    assert_eq!(v, ["a", "b:7b"]);
}

#[test]
fn classic_chat_params_without_effort() {
    let m = Mock::start(|_, c| chat_stream(c, &["x"], Duration::ZERO));
    let e = Endpoint {
        effort: None,
        ..ep(Kind::Chat, &m)
    };
    let mut r = req();
    r.temperature = Some(0.0);
    r.stop = vec!["\n".into()];
    run(&e, &r).0.unwrap();
    let b: serde_json::Value = serde_json::from_str(&m.requests()[0].body).unwrap();
    assert_eq!(b["max_tokens"], 99);
    assert_eq!(b["temperature"], 0.0);
    assert_eq!(b["stop"][0], "\n");
    assert!(b.get("max_completion_tokens").is_none() && b.get("reasoning_effort").is_none());
}

#[test]
fn eof_without_terminal_event_is_an_error() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &chat_chunk("```bash\nrm -rf /tm"));
    });
    let (r, s) = run(&ep(Kind::Chat, &m), &req());
    assert!(matches!(r, Err(Error::Api(_))), "{r:?}");
    assert!(s.contains("rm -rf"));
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &resp_delta("x"));
    });
    assert!(run(&ep(Kind::Responses, &m), &req()).0.is_err());
}

#[test]
fn finish_reason_ends_stream_and_length_is_truncated() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &chat_chunk("a"));
        sse_data(c, r#"{"choices":[{"delta":{},"finish_reason":"length"}]}"#);
    });
    let (r, s) = run(&ep(Kind::Chat, &m), &req());
    assert_eq!(s, "a");
    assert!(r.unwrap().truncated);
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &chat_chunk("a"));
        sse_data(c, r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);
    });
    assert!(!run(&ep(Kind::Chat, &m), &req()).0.unwrap().truncated);
}

#[test]
fn incomplete_responses_is_soft_end_and_refusal_is_text() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, r#"{"type":"response.refusal.delta","delta":"no"}"#);
        sse_data(
            c,
            r#"{"type":"response.incomplete","response":{"usage":{"output_tokens":9}}}"#,
        );
    });
    let (r, s) = run(&ep(Kind::Responses, &m), &req());
    assert_eq!(s, "no");
    assert!(r.unwrap().truncated);
}

#[test]
fn quiet_server_longer_than_read_timeout_does_not_break_the_stream() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(c, &chat_chunk("one "));
        std::thread::sleep(Duration::from_millis(700));
        sse_data(c, &chat_chunk("two"));
        sse_data(c, "[DONE]");
    });
    let mut r = req();
    r.first_token_timeout = Duration::from_millis(250); // socket read timeout
    let (res, s) = run(&ep(Kind::Chat, &m), &r);
    assert_eq!(s, "one two");
    res.unwrap();
}

fn tools_req(messages: Vec<Message>) -> Request {
    Request {
        tools: vec![Tool {
            name: "run".into(),
            description: "run a command".into(),
            parameters: serde_json::json!({"type":"object","properties":{"command":{"type":"string"}}}),
        }],
        ..Request::chat("sys", messages)
    }
}

fn run_tools(e: &Endpoint, req: &Request) -> (Usage, Vec<ToolCall>, String) {
    let mut s = String::new();
    let (u, c) = stream_tools(e, req, &AtomicBool::new(false), |e| {
        if let Event::Delta(d) = e {
            s.push_str(&d)
        }
    })
    .unwrap();
    (u, c, s)
}

#[test]
fn chat_tool_calls_are_assembled_and_serialized() {
    let m = Mock::start(|_, c| {
        chat_calls_stream(
            c,
            "checking ",
            &[
                ("c1", "run", r#"{"command":"git status"}"#),
                ("c2", "jobs", "{}"),
            ],
        )
    });
    let hist = vec![
        Message::user("q"),
        Message::assistant_calls(
            "t",
            &[ToolCall {
                id: "p1".into(),
                name: "run".into(),
                arguments: r#"{"command":"ls"}"#.into(),
            }],
        ),
        Message::tool_result("p1", "out"),
    ];
    let (_, calls, text) = run_tools(&ep(Kind::Chat, &m), &tools_req(hist));
    assert_eq!(text, "checking ");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].arguments, r#"{"command":"git status"}"#);
    assert_eq!(
        (calls[1].id.as_str(), calls[1].name.as_str()),
        ("c2", "jobs")
    );
    let b: serde_json::Value = serde_json::from_str(&m.requests()[0].body).unwrap();
    assert_eq!(b["tools"][0]["function"]["name"], "run");
    let ms = &b["messages"];
    assert_eq!(ms[2]["tool_calls"][0]["id"], "p1");
    assert_eq!(
        ms[2]["tool_calls"][0]["function"]["arguments"],
        r#"{"command":"ls"}"#
    );
    assert_eq!(ms[3]["role"], "tool");
    assert_eq!(ms[3]["tool_call_id"], "p1");
    assert_eq!(ms[3]["content"], "out");
}

#[test]
fn responses_tool_calls_are_assembled_and_serialized() {
    let m = Mock::start(|_, c| {
        resp_calls_stream(c, "", &[("c1", "run", r#"{"command":"git status"}"#)])
    });
    let hist = vec![
        Message::user("q"),
        Message::assistant_calls(
            "",
            &[ToolCall {
                id: "p1".into(),
                name: "run".into(),
                arguments: "{}".into(),
            }],
        ),
        Message::tool_result("p1", "out"),
    ];
    let (_, calls, _) = run_tools(&ep(Kind::Responses, &m), &tools_req(hist));
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].id, "c1");
    assert_eq!(calls[0].arguments, r#"{"command":"git status"}"#);
    let b: serde_json::Value = serde_json::from_str(&m.requests()[0].body).unwrap();
    assert_eq!(b["tools"][0]["name"], "run");
    assert_eq!(b["input"][1]["type"], "function_call");
    assert_eq!(b["input"][1]["call_id"], "p1");
    assert_eq!(b["input"][2]["type"], "function_call_output");
    assert_eq!(b["input"][2]["output"], "out");
}

#[test]
fn responses_native_search_tool_and_status_events() {
    let m = Mock::start(|_, c| {
        sse_head(c);
        sse_data(
            c,
            r#"{"type":"response.output_item.added","item":{"type":"web_search_call","id":"ws_1","status":"in_progress"}}"#,
        );
        sse_data(
            c,
            r#"{"type":"response.output_item.done","item":{"type":"web_search_call","id":"ws_1","status":"completed","action":{"type":"search","query":"rust news"}}}"#,
        );
        sse_data(c, &resp_delta("answer "));
        sse_data(
            c,
            r#"{"type":"response.output_text.annotation.added","annotation":{"type":"url_citation","url":"https://x.test"}}"#,
        );
        sse_data(
            c,
            r#"{"type":"response.completed","response":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
        );
    });
    let e = ep(Kind::Responses, &m);
    let mut r = tools_req(vec![Message::user("hi")]);
    r.native_search = true;
    let (mut text, mut searches) = (String::new(), Vec::new());
    stream_tools(&e, &r, &AtomicBool::new(false), |ev| match ev {
        Event::Delta(d) => text.push_str(&d),
        Event::Search(q) => searches.push(q),
        _ => {}
    })
    .unwrap();
    assert_eq!(text, "answer ");
    assert_eq!(searches, vec!["rust news"]);
    let b: serde_json::Value = serde_json::from_str(&m.requests()[0].body).unwrap();
    let tools = b["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 2);
    assert!(tools.contains(&serde_json::json!({"type": "web_search"})));
    // off: not sent; chat never gets it
    let m2 = Mock::start(|_, c| resp_stream(c, &["x"], Duration::ZERO));
    r.native_search = false;
    r.tools.clear();
    let _ = run(&ep(Kind::Responses, &m2), &r);
    assert!(!m2.requests()[0].body.contains("web_search"));
    let m3 = Mock::start(|_, c| chat_stream(c, &["x"], Duration::ZERO));
    r.native_search = true;
    let _ = run(&ep(Kind::Chat, &m3), &r);
    assert!(!m3.requests()[0].body.contains("web_search"));
}

#[test]
fn laptop_mode_without_a_live_gateway_sends_nothing() {
    let m = Mock::start(|_, c| chat_stream(c, &["x"], Duration::ZERO));
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("1"), "1 TOKEN").unwrap(); // port 1: no listener
    let e = Endpoint {
        via: Some(m.url()), // on 127.0.0.1
        gw: Some(d.path().to_owned()),
        ..ep(Kind::Chat, &m)
    };
    assert_eq!(run(&e, &req()).0, Err(Error::NotConnected));
    assert!(m.requests().is_empty(), "nothing was sent");
    assert_eq!(embed(&e, &["x".into()]), None);
}

#[test]
fn requests_go_to_via_while_url_stays_the_provider() {
    let m = Mock::start(|_, c| chat_stream(c, &["x"], Duration::ZERO));
    let e = Endpoint {
        url: "https://api.openai.com/v1".into(),
        via: Some(m.url()),
        ..ep(Kind::Chat, &m)
    };
    run(&e, &req()).0.unwrap();
    assert_eq!(m.requests().len(), 1);
    assert_eq!(e.url, "https://api.openai.com/v1");
}

fn models_ok(c: &mut std::net::TcpStream) {
    json(c, 200, r#"{"data":[{"id":"m1"}]}"#);
}

/// Process-wide env: the proxy tests must not overlap.
/// Start from a clean proxy environment (the host may set its own).
fn set_proxy(url: &str) {
    for k in [
        "https_proxy",
        "all_proxy",
        "no_proxy",
        "NO_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
    ] {
        std::env::remove_var(k);
    }
    std::env::remove_var("http_proxy");
    std::env::set_var("http_proxy", url);
}

static PROXY_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn model_request_goes_through_the_proxy() {
    let _g = PROXY_ENV.lock().unwrap_or_else(|e| e.into_inner());
    // a plain-http proxy gets the request in absolute form
    let proxy = Mock::start(|_, c| models_ok(c));
    set_proxy(&format!("http://127.0.0.1:{}", proxy.port));
    let ids = list_models("http://models.invalid/v1", &None, Duration::from_secs(3));
    std::env::remove_var("http_proxy");
    assert_eq!(ids.unwrap(), ["m1"]);
    let r = &proxy.requests()[0];
    assert_eq!(r.method, "GET");
    assert_eq!(r.path, "http://models.invalid/v1/models");
}

#[test]
fn loopback_ignores_the_proxy() {
    let _g = PROXY_ENV.lock().unwrap_or_else(|e| e.into_inner());
    let model = Mock::start(|_, c| models_ok(c));
    // a proxy that would fail every request
    set_proxy("http://127.0.0.1:1");
    let ids = list_models(&model.url(), &None, Duration::from_secs(3));
    std::env::remove_var("http_proxy");
    assert_eq!(ids.unwrap(), ["m1"]);
}

/// Serves keep-alive answers; `per_conn` requests on each connection, then it
/// closes without a word. The connections made are counted.
fn keep_alive_server(per_conn: usize) -> (u16, Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let made = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let n = made.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            n.fetch_add(1, Ordering::SeqCst);
            std::thread::spawn(move || {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut c = c;
                for _ in 0..per_conn {
                    let mut len = 0;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 {
                            return;
                        }
                        let low = h.to_ascii_lowercase();
                        if let Some(v) = low.strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap();
                        }
                        if h == "\r\n" {
                            break;
                        }
                    }
                    let mut body = vec![0; len];
                    r.read_exact(&mut body).unwrap();
                    let d = "data: {\"choices\":[{\"delta\":{\"content\":\"hi\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{d}\r\n0\r\n\r\n", d.len());
                }
            });
        }
    });
    (port, made)
}

#[test]
fn a_request_without_reasoning_asks_for_none() {
    let m = Mock::start(|_, c| chat_stream(c, &["hi"], Duration::ZERO));
    let e = ep(Kind::Chat, &m);
    // the endpoint thinks, the request does not want it
    let mut r = req();
    r.no_reasoning = true;
    let b = crate::chat::body(&e, &r);
    assert!(b.contains("\"reasoning_effort\":\"none\""));
    assert!(b.contains("\"max_tokens\":99") && !b.contains("max_completion_tokens"));
    // and the same for the responses API
    let b = crate::responses::body(&e, &r);
    assert!(b.contains("\"effort\":\"none\""));
}

#[test]
fn connections_are_kept_and_a_dead_one_is_replaced() {
    for (per_conn, want) in [(100, 1), (1, 4)] {
        let (port, made) = keep_alive_server(per_conn);
        let ep = Endpoint {
            kind: Kind::Chat,
            url: format!("http://127.0.0.1:{port}/v1"),
            via: None,
            gw: None,
            key: None,
            model: "m".into(),
            effort: Some("none".into()),
        };
        // told not to think: the classic parameters, and no room for thoughts
        let b = crate::chat::body(&ep, &req());
        assert!(b.contains("\"max_tokens\":99") && b.contains("\"reasoning_effort\":\"none\""));
        let req = Request::chat("s", vec![Message::user("u")]);
        for _ in 0..4 {
            assert_eq!(complete(&ep, &req, &AtomicBool::new(false)).unwrap(), "hi");
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(made.load(Ordering::SeqCst), want);
    }
}
