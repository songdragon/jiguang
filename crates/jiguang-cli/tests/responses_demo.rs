//! Exercise the real HTTP adapter and CLI with local Responses fixtures.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use jiguang_platform::storage::artifacts::sha256;
use serde_json::{Value, json};

#[test]
fn both_responses_providers_drive_the_demo_and_receive_tool_history() {
    for (provider, model) in [("openai", "openai-fixture"), ("deepseek", "deepseek-flash")] {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = format!("http://{}/responses", listener.local_addr().unwrap());
        let server = thread::spawn(move || serve_demo(listener, provider, model));
        let output = Command::new(env!("CARGO_BIN_EXE_jiguang"))
            .args([
                "demo",
                "--provider",
                provider,
                "--model",
                model,
                "--endpoint",
                &endpoint,
                "--api-key-env",
                "JIGUANG_TEST_API_KEY",
                "--max-steps",
                "4",
                "--request-timeout",
                "4",
            ])
            .env("JIGUANG_TEST_API_KEY", "test-only-token")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .unwrap();
        server.join().expect("Responses fixture");
        assert!(
            output.status.success(),
            "{provider}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains("Run outcome: Completed"));
        assert!(text.contains("Model requests: 4 | Tools: 3 | Known tokens: 20"));
    }
}

fn serve_demo(listener: TcpListener, provider: &str, model: &str) {
    let original = b"pub fn is_adult(age: u8) -> bool { age > 18 }\n";
    let outputs = [
        function_call(
            "read_file",
            json!({
                "path": "src/lib.rs", "start_line": null, "end_line": null
            }),
        ),
        function_call(
            "write_file",
            json!({
                "path": "src/lib.rs",
                "contents": "pub fn is_adult(age: u8) -> bool { age >= 18 }\n",
                "expected_sha256": sha256(original)
            }),
        ),
        function_call("verify", json!({"criterion_id": "verify-boundary"})),
        json!({"type": "message", "content": [{"type": "output_text", "text": "Done."}]}),
    ];
    let deadline = Instant::now() + Duration::from_secs(15);
    for (turn, output) in outputs.into_iter().enumerate() {
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(
                        Instant::now() < deadline,
                        "{provider} request {turn} timed out"
                    );
                    thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("accept {provider}: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(4)))
            .unwrap();
        let request = read_request(&stream);
        assert_eq!(request["model"], model);
        assert_eq!(request["stream"], true);
        assert!(
            request["instructions"]
                .as_str()
                .unwrap()
                .contains("at most one tool")
        );
        if provider == "deepseek" {
            assert_eq!(request["reasoning"]["effort"], "none");
            assert!(request.get("parallel_tool_calls").is_none());
        } else {
            assert_eq!(request["parallel_tool_calls"], false);
            assert_eq!(request["store"], false);
            assert!(request.get("reasoning").is_none());
        }

        let context: Value =
            serde_json::from_str(request["input"][0]["content"].as_str().unwrap()).unwrap();
        let history = context["history"].as_array().unwrap();
        assert_eq!(history.len(), turn);
        for (exchange, tool) in history.iter().zip(["read_file", "write_file", "verify"]) {
            assert_eq!(exchange["call"]["tool"], tool);
            assert_eq!(exchange["result"]["status"], "ok");
        }
        if turn > 0 {
            assert!(
                history[0]["result"]["output"]
                    .as_str()
                    .unwrap()
                    .contains(&sha256(original))
            );
        }
        if turn == 3 {
            assert_eq!(history[2]["result"]["verification"], context["workspace"]);
        }

        let event = json!({
            "type": "response.completed",
            "response": {"status": "completed", "output": [output],
                         "usage": {"input_tokens": 3, "output_tokens": 2}}
        });
        let body = format!("event: response.completed\ndata: {event}\n\n");
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }
}

fn read_request(stream: &TcpStream) -> Value {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert_eq!(line.trim_end(), "POST /responses HTTP/1.1");
    let mut length = None;
    let mut auth = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.trim_end().split_once(':').unwrap();
        if name.eq_ignore_ascii_case("content-length") {
            length = Some(value.trim().parse().unwrap());
        } else if name.eq_ignore_ascii_case("authorization") {
            auth = Some(value.trim().to_owned());
        }
    }
    assert_eq!(auth.as_deref(), Some("Bearer test-only-token"));
    let mut body = vec![0; length.expect("request body length")];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn function_call(name: &str, arguments: Value) -> Value {
    json!({"type": "function_call", "status": "completed", "call_id": format!("call_{name}"),
           "name": name, "arguments": arguments.to_string()})
}
