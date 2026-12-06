//! OpenRouter text streaming with a fail-closed zero-price policy.
//!
//! The model catalog and routing limits are checked for every request.
//! Credentials are held in memory and never included in errors.

use futures_util::StreamExt;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::sync::mpsc;
pub use tokio_util::sync::CancellationToken;

const BASE: &str = "https://openrouter.ai/api/v1";
const MODEL: &str = "openrouter/free";
const MAX_CATALOG_BYTES: usize = 8 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 64 * 1024;
pub const MAX_CONTEXT_BYTES: usize = 64 * 1024;
pub const MAX_CONTEXT_MESSAGES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudMessage {
    pub role: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenRouterError {
    InvalidRequest,
    Cancelled,
    PricingUnavailable,
    Unauthorized,
    InsufficientCredits,
    RateLimited,
    Unavailable,
    InvalidResponse,
    TruncatedStream,
}

pub struct OpenRouter {
    client: reqwest::Client,
    base: String,
    key: String,
}

impl OpenRouter {
    pub fn new(key: String) -> Result<Self, OpenRouterError> {
        Self::with_base(key, BASE)
    }

    fn with_base(key: String, base: &str) -> Result<Self, OpenRouterError> {
        if key.trim().is_empty() || key.contains(['\r', '\n']) {
            return Err(OpenRouterError::InvalidRequest);
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| OpenRouterError::Unavailable)?;
        Ok(Self {
            client,
            base: base.into(),
            key,
        })
    }

    pub async fn chat(
        &self,
        text: &str,
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<String, OpenRouterError>>, OpenRouterError> {
        if text.trim().is_empty() || text.len() > 32 * 1024 {
            return Err(OpenRouterError::InvalidRequest);
        }
        self.chat_messages(
            &[CloudMessage {
                role: "user".into(),
                content: text.into(),
            }],
            cancel,
        )
        .await
    }

    pub async fn chat_messages(
        &self,
        messages: &[CloudMessage],
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<String, OpenRouterError>>, OpenRouterError> {
        if messages.is_empty()
            || messages.len() > MAX_CONTEXT_MESSAGES
            || messages.last().is_none_or(|message| message.role != "user")
            || messages.iter().enumerate().any(|(index, message)| {
                !matches!(message.role.as_str(), "user" | "assistant")
                    && !(index == 0 && message.role == "system")
                    || message.content.trim().is_empty()
            })
            || messages
                .iter()
                .map(|message| message.content.len())
                .sum::<usize>()
                > MAX_CONTEXT_BYTES
        {
            return Err(OpenRouterError::InvalidRequest);
        }
        let catalog = tokio::select! {
            _ = cancel.cancelled() => return Err(OpenRouterError::Cancelled),
            response = self.client.get(format!("{}/models", self.base)).send() => response.map_err(|_| OpenRouterError::PricingUnavailable)?,
        };
        if !catalog.status().is_success() {
            return Err(OpenRouterError::PricingUnavailable);
        }
        let mut bytes = Vec::new();
        let mut stream = catalog.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(OpenRouterError::Cancelled),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|_| OpenRouterError::PricingUnavailable)?;
            if bytes.len().saturating_add(chunk.len()) > MAX_CATALOG_BYTES {
                return Err(OpenRouterError::PricingUnavailable);
            }
            bytes.extend_from_slice(&chunk);
        }
        let catalog: Value =
            serde_json::from_slice(&bytes).map_err(|_| OpenRouterError::PricingUnavailable)?;
        if !catalog_is_free(&catalog) {
            return Err(OpenRouterError::PricingUnavailable);
        }
        let messages: Vec<_> = messages
            .iter()
            .map(|message| json!({"role": message.role, "content": message.content}))
            .collect();
        let payload = json!({"model": MODEL, "stream": true, "messages": messages, "provider": {"max_price":{"prompt":0,"completion":0,"request":0}, "allow_fallbacks":false}});
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(OpenRouterError::Cancelled),
            response = self.client.post(format!("{}/chat/completions", self.base)).bearer_auth(&self.key).json(&payload).send() => response.map_err(|_| OpenRouterError::Unavailable)?,
        };
        match response.status().as_u16() {
            200 => (),
            401 | 403 => return Err(OpenRouterError::Unauthorized),
            402 => return Err(OpenRouterError::InsufficientCredits),
            429 => return Err(OpenRouterError::RateLimited),
            _ => return Err(OpenRouterError::Unavailable),
        }
        let (sender, receiver) = mpsc::channel(16);
        tokio::spawn(async move { read_stream(response, sender, cancel).await });
        Ok(receiver)
    }
}

fn catalog_is_free(catalog: &Value) -> bool {
    let Some(models) = catalog.get("data").and_then(Value::as_array) else {
        return false;
    };
    let Some(pricing) = models
        .iter()
        .find(|model| model.get("id").and_then(Value::as_str) == Some(MODEL))
        .and_then(|model| model.get("pricing"))
        .and_then(Value::as_object)
    else {
        return false;
    };
    // The free router's catalog currently omits per-request pricing. OpenRouter
    // identifies this router as free and max_price constrains request pricing.
    ["prompt", "completion"]
        .iter()
        .all(|key| pricing.contains_key(*key))
        && pricing.values().all(|value| {
            value.as_str().is_some_and(|price| {
                !price.is_empty()
                    && price.bytes().any(|byte| byte == b'0')
                    && price.bytes().all(|byte| byte == b'0' || byte == b'.')
                    && price.bytes().filter(|byte| *byte == b'.').count() <= 1
            })
        })
}

pub(crate) async fn read_stream(
    response: reqwest::Response,
    sender: mpsc::Sender<Result<String, OpenRouterError>>,
    cancel: CancellationToken,
) {
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut data = Vec::<String>::new();
    let mut done = false;
    let mut has_content = false;
    let result = loop {
        let chunk = tokio::select! {
            _ = cancel.cancelled() => break Err(OpenRouterError::Cancelled),
            _ = sender.closed() => return,
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = chunk else {
            break if done {
                Ok(())
            } else {
                Err(OpenRouterError::TruncatedStream)
            };
        };
        let chunk = match chunk {
            Ok(chunk) => chunk,
            Err(_) => break Err(OpenRouterError::Unavailable),
        };
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if buffer.len().saturating_add(part.len()) > MAX_EVENT_BYTES {
                let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                return;
            }
            buffer.extend_from_slice(part);
            if !buffer.ends_with(b"\n") {
                continue;
            }
            let mut line = std::mem::take(&mut buffer);
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = match std::str::from_utf8(&line) {
                Ok(line) => line,
                Err(_) => {
                    let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                    return;
                }
            };
            if line.is_empty() {
                if data.is_empty() {
                    continue;
                }
                let event = data.join("\n");
                data.clear();
                if event == "[DONE]" {
                    if !has_content {
                        let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                        return;
                    }
                    done = true;
                    break;
                }
                let parsed: Value = match serde_json::from_str(&event) {
                    Ok(value) => value,
                    Err(_) => {
                        let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                        return;
                    }
                };
                if parsed.get("error").is_some()
                    || parsed.pointer("/choices/0/error").is_some()
                    || parsed
                        .pointer("/choices/0/finish_reason")
                        .and_then(Value::as_str)
                        == Some("error")
                {
                    let _ = sender.send(Err(OpenRouterError::Unavailable)).await;
                    return;
                }
                if matches!(
                    parsed
                        .pointer("/choices/0/finish_reason")
                        .and_then(Value::as_str),
                    Some("content_filter" | "tool_calls")
                ) {
                    let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                    return;
                }
                if let Some(content) = parsed
                    .pointer("/choices/0/delta/content")
                    .and_then(Value::as_str)
                {
                    has_content |= !content.trim().is_empty();
                    tokio::select! {
                        _ = cancel.cancelled() => { let _ = sender.try_send(Err(OpenRouterError::Cancelled)); return; },
                        sent = sender.send(Ok(content.to_owned())) => if sent.is_err() { return; },
                    }
                }
                if parsed
                    .pointer("/choices/0/finish_reason")
                    .and_then(Value::as_str)
                    == Some("length")
                {
                    let _ = sender.send(Err(OpenRouterError::TruncatedStream)).await;
                    return;
                }
            } else if let Some(value) = line.strip_prefix("data:") {
                data.push(value.strip_prefix(' ').unwrap_or(value).to_owned());
            }
            if buffer.len() + data.iter().map(String::len).sum::<usize>() > MAX_EVENT_BYTES {
                let _ = sender.send(Err(OpenRouterError::InvalidResponse)).await;
                return;
            }
        }
        if done {
            break Ok(());
        }
    };
    if let Err(error) = result {
        if error == OpenRouterError::Cancelled {
            let _ = sender.try_send(Err(error));
        } else {
            let _ = sender.send(Err(error)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    fn response(stream: &mut TcpStream, status: &str, body: &str) {
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    fn request(stream: &mut TcpStream) -> (String, String) {
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = Vec::new();
        let header_end = loop {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            bytes.push(byte[0]);
            if bytes.ends_with(b"\r\n\r\n") {
                break bytes.len();
            }
        };
        let headers = String::from_utf8(bytes[..header_end].to_vec()).unwrap();
        let length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap_or(0);
        let mut body = vec![0; length];
        stream.read_exact(&mut body).unwrap();
        (headers, String::from_utf8(body).unwrap())
    }

    fn server(
        pricing: &'static str,
        status: &'static str,
        body: &'static str,
        expect_post: bool,
    ) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let (headers, _) = request(&mut stream);
            assert!(headers.starts_with("GET /models "));
            response(&mut stream, "200 OK", pricing);
            if !expect_post {
                return;
            }
            let (mut stream, _) = listener.accept().unwrap();
            let (headers, body_request) = request(&mut stream);
            assert!(headers.starts_with("POST /chat/completions "));
            assert!(headers
                .to_lowercase()
                .contains("authorization: bearer test-key"));
            let payload: Value = serde_json::from_str(&body_request).unwrap();
            assert_eq!(payload["model"], MODEL);
            assert_eq!(
                payload["provider"]["max_price"],
                json!({"prompt":0,"completion":0,"request":0})
            );
            assert_eq!(payload["provider"]["allow_fallbacks"], false);
            response(&mut stream, status, body);
        });
        (format!("http://{address}"), worker)
    }

    const FREE: &str =
        r#"{"data":[{"id":"openrouter/free","pricing":{"prompt":"0","completion":"0"}}]}"#;

    #[tokio::test]
    async fn sends_ordered_conversation_messages() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            response(&mut stream, "200 OK", FREE);
            let (mut stream, _) = listener.accept().unwrap();
            let (_, body) = request(&mut stream);
            let payload: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                payload["messages"],
                json!([{"role":"system","content":"profile context"},{"role":"user","content":"first"},{"role":"assistant","content":"answer"},{"role":"user","content":"next"}])
            );
            response(
                &mut stream,
                "200 OK",
                "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
            );
        });
        let provider =
            OpenRouter::with_base("test-key".into(), &format!("http://{address}")).unwrap();
        let messages = vec![
            CloudMessage {
                role: "system".into(),
                content: "profile context".into(),
            },
            CloudMessage {
                role: "user".into(),
                content: "first".into(),
            },
            CloudMessage {
                role: "assistant".into(),
                content: "answer".into(),
            },
            CloudMessage {
                role: "user".into(),
                content: "next".into(),
            },
        ];
        let mut stream = provider
            .chat_messages(&messages, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(stream.recv().await, Some(Ok("ok".into())));
        assert_eq!(stream.recv().await, None);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn streams_events_and_checks_price() {
        let (base, server) = server(FREE, "200 OK", ": comment\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"!\"}}]}\n\ndata: [DONE]\n\n", true);
        let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
        let mut stream = provider.chat("hi", CancellationToken::new()).await.unwrap();
        assert_eq!(stream.recv().await, Some(Ok("hello".into())));
        assert_eq!(stream.recv().await, Some(Ok("!".into())));
        assert_eq!(stream.recv().await, None);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn refuses_unverified_pricing() {
        let (base, server) = server(
            r#"{"data":[{"id":"openrouter/free","pricing":{"prompt":"0","completion":"1","request":"0"}}]}"#,
            "200 OK",
            "",
            false,
        );
        let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
        assert!(matches!(
            provider.chat("hi", CancellationToken::new()).await,
            Err(OpenRouterError::PricingUnavailable)
        ));
        server.join().unwrap();
        assert!(catalog_is_free(
            &json!({"data":[{"id":MODEL,"pricing":{"prompt":"0","completion":"0"}}]})
        ));
        assert!(!catalog_is_free(
            &json!({"data":[{"id":MODEL,"pricing":{"prompt":"0","completion":"0","request":"0.01"}}]})
        ));
        assert!(!catalog_is_free(
            &json!({"data":[{"id":MODEL,"pricing":{"prompt":"0"}}]})
        ));
    }

    #[tokio::test]
    async fn reports_http_and_truncated_stream_errors() {
        for (status, expected) in [
            ("401 Unauthorized", OpenRouterError::Unauthorized),
            ("402 Payment Required", OpenRouterError::InsufficientCredits),
            ("429 Too Many Requests", OpenRouterError::RateLimited),
            ("503 Service Unavailable", OpenRouterError::Unavailable),
        ] {
            let (base, server) = server(FREE, status, "", true);
            let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
            assert!(
                matches!(provider.chat("hi", CancellationToken::new()).await, Err(error) if error == expected)
            );
            server.join().unwrap();
        }
        let (base, server) = server(
            FREE,
            "200 OK",
            "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n",
            true,
        );
        let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
        let mut stream = provider.chat("hi", CancellationToken::new()).await.unwrap();
        assert_eq!(stream.recv().await, Some(Ok("partial".into())));
        assert_eq!(
            stream.recv().await,
            Some(Err(OpenRouterError::TruncatedStream))
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn cancellation_before_request_avoids_network() {
        let provider = OpenRouter::new("test-key".into()).unwrap();
        let token = CancellationToken::new();
        token.cancel();
        assert!(matches!(
            provider.chat("hi", token).await,
            Err(OpenRouterError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn accepts_large_transport_chunks_with_small_events() {
        let body = format!(
            "{}data: {{\"choices\":[{{\"delta\":{{\"content\":\"ok\"}}}}]}}\n\ndata: [DONE]\n\n",
            ": keepalive\n\n".repeat(7000)
        );
        let body: &'static str = Box::leak(body.into_boxed_str());
        let (base, server) = server(FREE, "200 OK", body, true);
        let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
        let mut stream = provider.chat("hi", CancellationToken::new()).await.unwrap();
        assert_eq!(stream.recv().await, Some(Ok("ok".into())));
        assert_eq!(stream.recv().await, None);
        server.join().unwrap();
    }

    #[tokio::test]
    async fn length_finish_reason_is_not_success() {
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n";
        let (base, server) = server(FREE, "200 OK", body, true);
        let provider = OpenRouter::with_base("test-key".into(), &base).unwrap();
        let mut stream = provider.chat("hi", CancellationToken::new()).await.unwrap();
        assert_eq!(stream.recv().await, Some(Ok("partial".into())));
        assert_eq!(
            stream.recv().await,
            Some(Err(OpenRouterError::TruncatedStream))
        );
        server.join().unwrap();
    }

    #[tokio::test]
    async fn dropping_receiver_closes_idle_http_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            response(&mut stream, "200 OK", FREE);
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            stream.flush().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0];
            assert_eq!(stream.read(&mut byte).unwrap(), 0);
        });
        let provider =
            OpenRouter::with_base("test-key".into(), &format!("http://{address}")).unwrap();
        let receiver = provider.chat("hi", CancellationToken::new()).await.unwrap();
        drop(receiver);
        tokio::time::sleep(Duration::from_millis(50)).await;
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn cancellation_interrupts_an_incomplete_stream() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            response(&mut stream, "200 OK", FREE);
            let (mut stream, _) = listener.accept().unwrap();
            request(&mut stream);
            let event = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{event}", event.len() + 14).unwrap();
            stream.flush().unwrap();
            thread::sleep(Duration::from_millis(200));
        });
        let provider =
            OpenRouter::with_base("test-key".into(), &format!("http://{address}")).unwrap();
        let cancel = CancellationToken::new();
        let mut stream = provider.chat("hi", cancel.clone()).await.unwrap();
        assert_eq!(stream.recv().await, Some(Ok("partial".into())));
        cancel.cancel();
        assert_eq!(stream.recv().await, Some(Err(OpenRouterError::Cancelled)));
        worker.join().unwrap();
    }
}
