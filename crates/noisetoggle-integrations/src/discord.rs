//! Client for the local NoiseToggle Discord bridge.
//!
//! The bridge is always reached through IPv4 loopback. Every request carries
//! the configured bearer token, and the three-mode suppression API remains the
//! authoritative source of state.

use std::{fmt, time::Duration};

use noisetoggle_core::DiscordSuppressionMode;
use reqwest::{Client, Method, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};

const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
const VERIFICATION_ATTEMPTS: usize = 10;
const VERIFICATION_DELAY: Duration = Duration::from_millis(100);
const STATE_PATH: &str = "/state";
const SUPPRESSION_PATH: &str = "/suppression";
const STREAM_AUDIO_PATH: &str = "/stream-audio";
const ERROR_DETAIL_LIMIT: usize = 180;

const BRIDGE_UNAVAILABLE_TEXT: &str = "Discord bridge is not running. Restart Discord once so Vencord loads the NoiseToggle bridge, then try the toggle again.";
const MISSING_MODE_TEXT: &str = "Discord did not report its noise suppression mode. Restart Discord to load the latest NoiseToggle bridge.";

/// Errors returned by [`DiscordClient`].
#[derive(Debug)]
pub enum DiscordClientError {
    /// The loopback request could not be completed, including its HTTP timeout.
    BridgeUnavailable { source: reqwest::Error },
    /// The bridge answered with a non-success status.
    HttpStatus { status: StatusCode, detail: String },
    /// The bridge returned a valid response without a recognized mode.
    MissingMode,
    /// The POST succeeded, but ten live-state checks did not observe the request.
    LiveModeMismatch { requested: DiscordSuppressionMode },
    /// The response body was not valid JSON of the expected shape.
    InvalidResponse { source: serde_json::Error },
}

impl fmt::Display for DiscordClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BridgeUnavailable { .. } => formatter.write_str(BRIDGE_UNAVAILABLE_TEXT),
            Self::HttpStatus { status, detail } => write!(
                formatter,
                "Discord bridge returned {}: {}. Restart Discord once so it loads the updated NoiseToggle bridge.",
                status.as_u16(),
                detail
            ),
            Self::MissingMode => formatter.write_str(MISSING_MODE_TEXT),
            Self::LiveModeMismatch { requested } => write!(
                formatter,
                "Discord bridge accepted the request, but live noise suppression did not change to {requested:?}."
            ),
            Self::InvalidResponse { source } => source.fmt(formatter),
        }
    }
}

impl std::error::Error for DiscordClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::BridgeUnavailable { source } => Some(source),
            Self::InvalidResponse { source } => Some(source),
            Self::HttpStatus { .. } | Self::MissingMode | Self::LiveModeMismatch { .. } => None,
        }
    }
}

/// An authenticated client for the bridge listening on `127.0.0.1:<port>`.
pub struct DiscordClient {
    http: Client,
    base_url: String,
    token: String,
}

impl DiscordClient {
    /// Creates a client for the configured bridge port and bearer token.
    pub fn new(port: i32, token: String) -> Self {
        let http = Client::builder()
            .no_proxy()
            .timeout(HTTP_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("the loopback HTTP client configuration is valid");

        Self {
            http,
            base_url: format!("http://127.0.0.1:{port}"),
            token,
        }
    }

    /// Reads Discord's current suppression mode from `GET /state`.
    pub async fn get_suppression_mode(&self) -> Result<DiscordSuppressionMode, DiscordClientError> {
        let body = self.send(Method::GET, STATE_PATH, None).await?;
        let state: BridgeState = serde_json::from_str(&body)
            .map_err(|source| DiscordClientError::InvalidResponse { source })?;

        match state.mode.as_deref() {
            Some("none") => Ok(DiscordSuppressionMode::None),
            Some("standard") => Ok(DiscordSuppressionMode::Standard),
            Some("krisp") => Ok(DiscordSuppressionMode::Krisp),
            _ => Err(DiscordClientError::MissingMode),
        }
    }

    /// Requests a mode from `POST /suppression` and verifies the live state.
    pub async fn set_suppression_mode(
        &self,
        mode: DiscordSuppressionMode,
    ) -> Result<(), DiscordClientError> {
        let requested = mode_name(mode);
        let body = json!({ "mode": requested }).to_string();
        self.send(Method::POST, SUPPRESSION_PATH, Some(body))
            .await?;

        for _ in 0..VERIFICATION_ATTEMPTS {
            let actual = self.get_suppression_mode().await?;
            if actual == mode {
                return Ok(());
            }

            // The pinned client waits after every mismatch, including the tenth.
            tokio::time::sleep(VERIFICATION_DELAY).await;
        }

        Err(DiscordClientError::LiveModeMismatch { requested: mode })
    }

    /// Returns whether Discord currently reports Krisp mode.
    pub async fn get_krisp(&self) -> Result<bool, DiscordClientError> {
        Ok(self.get_suppression_mode().await? == DiscordSuppressionMode::Krisp)
    }

    /// Selects Krisp or No suppression through the three-mode bridge API.
    pub async fn set_krisp(&self, enabled: bool) -> Result<(), DiscordClientError> {
        let mode = if enabled {
            DiscordSuppressionMode::Krisp
        } else {
            DiscordSuppressionMode::None
        };

        self.set_suppression_mode(mode).await
    }

    /// Registers (or with `None` clears) the stream audio router's process id
    /// through `POST /stream-audio` and returns whether Discord is currently
    /// sharing a screen whose audio is redirected to it. A bridge older than
    /// v4 answers 404, reported as an error.
    pub async fn set_stream_audio_target(
        &self,
        pid: Option<u32>,
    ) -> Result<bool, DiscordClientError> {
        let body = json!({ "pid": pid }).to_string();
        let response = self
            .send(Method::POST, STREAM_AUDIO_PATH, Some(body))
            .await?;
        let state: StreamAudioState = serde_json::from_str(&response)
            .map_err(|source| DiscordClientError::InvalidResponse { source })?;
        Ok(state.active.unwrap_or(false))
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<String>,
    ) -> Result<String, DiscordClientError> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.base_url))
            .bearer_auth(&self.token);

        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json; charset=utf-8")
                .body(body);
        }

        let response = request
            .send()
            .await
            .map_err(|source| DiscordClientError::BridgeUnavailable { source })?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|source| DiscordClientError::BridgeUnavailable { source })?;

        ensure_success(status, &body)?;
        Ok(body)
    }
}

#[derive(Deserialize)]
struct BridgeState {
    mode: Option<String>,
}

#[derive(Deserialize)]
struct StreamAudioState {
    active: Option<bool>,
}

fn mode_name(mode: DiscordSuppressionMode) -> &'static str {
    match mode {
        DiscordSuppressionMode::None => "none",
        DiscordSuppressionMode::Standard => "standard",
        DiscordSuppressionMode::Krisp => "krisp",
    }
}

fn ensure_success(status: StatusCode, body: &str) -> Result<(), DiscordClientError> {
    if status.is_success() {
        return Ok(());
    }

    Err(DiscordClientError::HttpStatus {
        status,
        detail: error_detail(body),
    })
}

fn error_detail(body: &str) -> String {
    if body.trim().is_empty() {
        return "no error details".to_owned();
    }

    if let Ok(payload) = serde_json::from_str::<Value>(body)
        && let Some(error) = payload.get("error").and_then(Value::as_str)
    {
        return error.to_owned();
    }

    let utf16: Vec<u16> = body.encode_utf16().collect();
    if utf16.len() > ERROR_DETAIL_LIMIT {
        let mut detail = String::from_utf16_lossy(&utf16[..ERROR_DETAIL_LIMIT]);
        detail.push_str("...");
        detail
    } else {
        body.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Clone, Debug)]
    struct PlannedResponse {
        status: u16,
        body: String,
        delay: Duration,
    }

    impl PlannedResponse {
        fn json(body: impl Into<String>) -> Self {
            Self {
                status: 200,
                body: body.into(),
                delay: Duration::ZERO,
            }
        }

        fn with_status(status: u16, body: impl Into<String>) -> Self {
            Self {
                status,
                body: body.into(),
                delay: Duration::ZERO,
            }
        }
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CapturedRequest {
        method: String,
        path: String,
        authorization: Option<String>,
        content_type: Option<String>,
        body: String,
    }

    struct Fixture {
        port: i32,
        requests: Arc<Mutex<Vec<CapturedRequest>>>,
        server: Option<JoinHandle<()>>,
    }

    impl Fixture {
        fn start(responses: Vec<PlannedResponse>) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fixture listener");
            let port = listener.local_addr().expect("fixture address").port() as i32;
            let requests = Arc::new(Mutex::new(Vec::new()));
            let captured = Arc::clone(&requests);

            let server = thread::spawn(move || {
                for response in responses {
                    let (mut stream, _) = listener.accept().expect("accept fixture request");
                    let request = read_request(&mut stream);
                    captured.lock().expect("fixture request lock").push(request);

                    if !response.delay.is_zero() {
                        thread::sleep(response.delay);
                    }

                    write_response(&mut stream, response);
                }
            });

            Self {
                port,
                requests,
                server: Some(server),
            }
        }

        fn requests(mut self) -> Vec<CapturedRequest> {
            if let Some(server) = self.server.take() {
                server.join().expect("fixture server thread");
            }
            self.requests.lock().expect("fixture request lock").clone()
        }

        fn finish(mut self) {
            if let Some(server) = self.server.take() {
                server.join().expect("fixture server thread");
            }
        }
    }

    fn read_request(stream: &mut TcpStream) -> CapturedRequest {
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("set fixture read timeout");

        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            let count = stream.read(&mut buffer).expect("read fixture request");
            assert!(count > 0, "client closed before sending request headers");
            bytes.extend_from_slice(&buffer[..count]);

            if let Some(offset) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break offset + 4;
            }
        };

        let headers = String::from_utf8(bytes[..header_end].to_vec()).expect("UTF-8 headers");
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("valid content length"))
            })
            .unwrap_or(0);

        while bytes.len() < header_end + content_length {
            let count = stream.read(&mut buffer).expect("read fixture request body");
            assert!(count > 0, "client closed before sending request body");
            bytes.extend_from_slice(&buffer[..count]);
        }

        let mut lines = headers.lines();
        let mut request_line = lines.next().expect("request line").split_whitespace();
        let method = request_line.next().expect("method").to_owned();
        let path = request_line.next().expect("path").to_owned();
        let authorization = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("authorization")
                .then(|| value.trim().to_owned())
        });
        let content_type = headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-type")
                .then(|| value.trim().to_owned())
        });
        let body = String::from_utf8(bytes[header_end..header_end + content_length].to_vec())
            .expect("UTF-8 request body");

        CapturedRequest {
            method,
            path,
            authorization,
            content_type,
            body,
        }
    }

    fn write_response(stream: &mut TcpStream, response: PlannedResponse) {
        let reason = match response.status {
            200 => "OK",
            204 => "No Content",
            401 => "Unauthorized",
            418 => "I'm a teapot",
            500 => "Internal Server Error",
            _ => "Response",
        };
        let encoded = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response.status,
            reason,
            response.body.len(),
            response.body
        );

        // A timed-out client may close the socket before the delayed reply.
        let _ = stream.write_all(encoded.as_bytes());
    }

    fn run<F: Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build test runtime")
            .block_on(future)
    }

    fn client(port: i32) -> DiscordClient {
        DiscordClient::new(port, TOKEN.to_owned())
    }

    #[test]
    fn state_uses_loopback_bearer_request_and_strict_mapping() {
        for (body, expected) in [
            (r#"{"mode":"none"}"#, DiscordSuppressionMode::None),
            (r#"{"mode":"standard"}"#, DiscordSuppressionMode::Standard),
            (r#"{"mode":"krisp"}"#, DiscordSuppressionMode::Krisp),
            (
                r#"{"mode":"standard","ok":true,"krispEnabled":false}"#,
                DiscordSuppressionMode::Standard,
            ),
        ] {
            let fixture = Fixture::start(vec![PlannedResponse::json(body)]);
            let actual = run(client(fixture.port).get_suppression_mode()).expect("read state");
            assert_eq!(actual, expected);

            let requests = fixture.requests();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].method, "GET");
            assert_eq!(requests[0].path, "/state");
            assert_eq!(
                requests[0].authorization.as_deref(),
                Some("Bearer 0123456789abcdef0123456789abcdef")
            );
            assert!(requests[0].body.is_empty());
        }
    }

    #[test]
    fn missing_unknown_and_case_changed_modes_use_the_curated_error() {
        for body in [
            r#"{}"#,
            r#"{"mode":null}"#,
            r#"{"mode":"unknown"}"#,
            r#"{"mode":"Krisp"}"#,
            r#"{"mode":" standard"}"#,
        ] {
            let fixture = Fixture::start(vec![PlannedResponse::json(body)]);
            let error = run(client(fixture.port).get_suppression_mode()).expect_err("missing mode");
            assert!(matches!(error, DiscordClientError::MissingMode));
            assert_eq!(error.to_string(), MISSING_MODE_TEXT);
            fixture.finish();
        }
    }

    #[test]
    fn malformed_and_non_string_state_bodies_are_typed_response_errors() {
        for body in ["not-json", r#"{"mode":1}"#, ""] {
            let fixture = Fixture::start(vec![PlannedResponse::with_status(200, body)]);
            let error = run(client(fixture.port).get_suppression_mode()).expect_err("invalid body");
            assert!(matches!(error, DiscordClientError::InvalidResponse { .. }));
            fixture.finish();
        }
    }

    #[test]
    fn set_posts_three_mode_json_then_checks_ten_times() {
        let mut responses = vec![PlannedResponse::json("{}")];
        responses.extend((0..9).map(|_| PlannedResponse::json(r#"{"mode":"none"}"#)));
        responses.push(PlannedResponse::json(r#"{"mode":"krisp"}"#));

        let fixture = Fixture::start(responses);
        let started = Instant::now();
        run(client(fixture.port).set_suppression_mode(DiscordSuppressionMode::Krisp))
            .expect("set mode");
        let elapsed = started.elapsed();

        let requests = fixture.requests();
        assert_eq!(requests.len(), 11);
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/suppression");
        assert_eq!(requests[0].body, r#"{"mode":"krisp"}"#);
        assert_eq!(
            requests[0].content_type.as_deref(),
            Some("application/json; charset=utf-8")
        );
        assert!(requests[1..].iter().all(|request| request.method == "GET"));
        assert!(requests[1..].iter().all(|request| request.path == "/state"));
        assert!(
            elapsed >= Duration::from_millis(900),
            "nine mismatches should wait about 900 ms, got {elapsed:?}"
        );
    }

    #[test]
    fn set_serializes_all_three_modes_as_lower_case() {
        for (mode, expected_body) in [
            (DiscordSuppressionMode::None, r#"{"mode":"none"}"#),
            (DiscordSuppressionMode::Standard, r#"{"mode":"standard"}"#),
            (DiscordSuppressionMode::Krisp, r#"{"mode":"krisp"}"#),
        ] {
            let state = format!(r#"{{"mode":"{}"}}"#, mode_name(mode));
            let fixture = Fixture::start(vec![
                PlannedResponse::json("{}"),
                PlannedResponse::json(state),
            ]);
            run(client(fixture.port).set_suppression_mode(mode)).expect("set mode");

            let requests = fixture.requests();
            assert_eq!(requests[0].method, "POST");
            assert_eq!(requests[0].path, "/suppression");
            assert_eq!(requests[0].body, expected_body);
            assert_eq!(
                requests[0].content_type.as_deref(),
                Some("application/json; charset=utf-8")
            );
        }
    }

    #[test]
    fn set_failure_reports_exact_text_after_ten_reads_and_ten_delays() {
        let mut responses = vec![PlannedResponse::json("{}")];
        responses.extend(
            (0..VERIFICATION_ATTEMPTS).map(|_| PlannedResponse::json(r#"{"mode":"none"}"#)),
        );

        let fixture = Fixture::start(responses);
        let started = Instant::now();
        let error =
            run(client(fixture.port).set_suppression_mode(DiscordSuppressionMode::Standard))
                .expect_err("mode did not change");
        let elapsed = started.elapsed();

        assert!(matches!(
            error,
            DiscordClientError::LiveModeMismatch {
                requested: DiscordSuppressionMode::Standard
            }
        ));
        assert_eq!(
            error.to_string(),
            "Discord bridge accepted the request, but live noise suppression did not change to Standard."
        );
        let requests = fixture.requests();
        assert_eq!(requests.len(), 1 + VERIFICATION_ATTEMPTS);
        assert!(
            elapsed >= Duration::from_millis(1_000),
            "ten mismatches should wait about one second, got {elapsed:?}"
        );
    }

    #[test]
    fn krisp_helpers_use_the_three_mode_contract() {
        let fixture = Fixture::start(vec![
            PlannedResponse::json(r#"{"mode":"krisp"}"#),
            PlannedResponse::json(r#"{"mode":"none"}"#),
        ]);
        let discord = client(fixture.port);
        assert!(run(discord.get_krisp()).expect("read krisp"));
        assert!(!run(discord.get_krisp()).expect("read non-krisp"));
        fixture.finish();

        let fixture = Fixture::start(vec![
            PlannedResponse::json("{}"),
            PlannedResponse::json(r#"{"mode":"krisp"}"#),
            PlannedResponse::json("{}"),
            PlannedResponse::json(r#"{"mode":"none"}"#),
        ]);
        let discord = client(fixture.port);
        run(discord.set_krisp(true)).expect("enable krisp");
        run(discord.set_krisp(false)).expect("disable krisp");
        let requests = fixture.requests();
        assert_eq!(requests[0].path, "/suppression");
        assert_eq!(requests[0].body, r#"{"mode":"krisp"}"#);
        assert_eq!(requests[2].path, "/suppression");
        assert_eq!(requests[2].body, r#"{"mode":"none"}"#);
    }

    #[test]
    fn status_and_transport_errors_use_the_pinned_application_text() {
        let fixture = Fixture::start(vec![PlannedResponse::with_status(
            401,
            r#"{"error":"Unauthorized"}"#,
        )]);
        let error = run(client(fixture.port).get_suppression_mode()).expect_err("HTTP error");
        assert!(matches!(
            error,
            DiscordClientError::HttpStatus {
                status: StatusCode::UNAUTHORIZED,
                ..
            }
        ));
        assert_eq!(
            error.to_string(),
            "Discord bridge returned 401: Unauthorized. Restart Discord once so it loads the updated NoiseToggle bridge."
        );
        fixture.finish();

        let raw = "x".repeat(200);
        let fixture = Fixture::start(vec![PlannedResponse::with_status(500, raw)]);
        let error = run(client(fixture.port).get_suppression_mode()).expect_err("raw HTTP error");
        let expected = format!(
            "Discord bridge returned 500: {}.... Restart Discord once so it loads the updated NoiseToggle bridge.",
            "x".repeat(180)
        );
        assert_eq!(error.to_string(), expected);
        fixture.finish();

        let unavailable_port = {
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("temporary listener");
            listener.local_addr().expect("temporary address").port() as i32
        };
        let error =
            run(client(unavailable_port).get_suppression_mode()).expect_err("unavailable bridge");
        assert!(matches!(
            error,
            DiscordClientError::BridgeUnavailable { .. }
        ));
        assert_eq!(error.to_string(), BRIDGE_UNAVAILABLE_TEXT);
    }

    #[test]
    fn every_http_request_has_the_three_second_timeout() {
        let fixture = Fixture::start(vec![PlannedResponse {
            status: 200,
            body: r#"{"mode":"none"}"#.to_owned(),
            delay: Duration::from_millis(3_300),
        }]);
        let started = Instant::now();
        let error = run(client(fixture.port).get_suppression_mode()).expect_err("slow bridge");
        let elapsed = started.elapsed();

        assert!(matches!(
            error,
            DiscordClientError::BridgeUnavailable { .. }
        ));
        assert!(
            elapsed >= HTTP_TIMEOUT && elapsed < Duration::from_millis(3_250),
            "request should time out at three seconds, got {elapsed:?}"
        );
        fixture.finish();
    }
}
