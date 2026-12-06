//! Anonymous OVHcloud AI Endpoints chat adapter.
//!
//! Anonymous requests do not send credentials. OVHcloud documents a limit of
//! two requests per minute per IP and model, shared with other applications.

use crate::openrouter::{CloudMessage, OpenRouterError, MAX_CONTEXT_BYTES, MAX_CONTEXT_MESSAGES};
use serde_json::json;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const ENDPOINT: &str = "https://oai.endpoints.kepler.ai.cloud.ovh.net/v1/chat/completions";
/// Used when the user has not chosen another model.
const MODEL: &str = "Qwen3.5-397B-A17B";

pub struct Ovh {
    client: reqwest::Client,
    endpoint: String,
    model: String,
}

impl Ovh {
    pub fn new() -> Result<Self, OpenRouterError> {
        Self::with_endpoint(ENDPOINT)
    }

    /// Use any model the endpoint serves instead of the built-in default.
    pub fn with_model(mut self, model: &str) -> Self {
        self.model = model.into();
        self
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    fn with_endpoint(endpoint: &str) -> Result<Self, OpenRouterError> {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| OpenRouterError::Unavailable)?;
        Ok(Self {
            client,
            endpoint: endpoint.into(),
            model: MODEL.into(),
        })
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
        let messages: Vec<_> = messages
            .iter()
            .map(|message| json!({"role": message.role, "content": message.content}))
            .collect();
        let payload = json!({"model": self.model, "stream": true, "messages": messages});
        let response = tokio::select! {
            _ = cancel.cancelled() => return Err(OpenRouterError::Cancelled),
            result = self.client.post(&self.endpoint).json(&payload).send() => {
                result.map_err(|_| OpenRouterError::Unavailable)?
            }
        };
        match response.status().as_u16() {
            200 => (),
            413 => return Err(OpenRouterError::InvalidRequest),
            429 => return Err(OpenRouterError::RateLimited),
            _ => return Err(OpenRouterError::Unavailable),
        }
        let (sender, receiver) = mpsc::channel(16);
        tokio::spawn(async move { crate::openrouter::read_stream(response, sender, cancel).await });
        Ok(receiver)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    fn server(status: &str, body: &str) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        );
        let status = status.to_owned();
        let body = body.to_owned();
        let handle = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                headers.push(byte[0]);
            }
            let headers = String::from_utf8(headers).unwrap();
            assert!(!headers.to_ascii_lowercase().contains("authorization:"));
            let length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            let mut request = vec![0; length];
            socket.read_exact(&mut request).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["model"], MODEL);
            assert_eq!(request["stream"], true);
            write!(
                socket,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        (endpoint, handle)
    }

    #[test]
    fn the_model_can_be_replaced_by_any_id() {
        let provider = Ovh::new().unwrap();
        assert_eq!(provider.model(), MODEL);
        assert_eq!(
            provider.with_model("Some-Other-Model-1").model(),
            "Some-Other-Model-1"
        );
    }

    #[tokio::test]
    async fn anonymous_stream_and_rate_limit() {
        let (endpoint, handle) = server(
            "200 OK",
            "data: {\"choices\":[{\"delta\":{\"content\":\"hello\"}}]}\n\ndata: [DONE]\n\n",
        );
        let provider = Ovh::with_endpoint(&endpoint).unwrap();
        let messages = [
            CloudMessage {
                role: "system".into(),
                content: "profile context".into(),
            },
            CloudMessage {
                role: "user".into(),
                content: "hi".into(),
            },
        ];
        let mut stream = provider
            .chat_messages(&messages, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(stream.recv().await, Some(Ok("hello".into())));
        assert_eq!(stream.recv().await, None);
        handle.join().unwrap();

        let (endpoint, handle) = server("429 Too Many Requests", "");
        let provider = Ovh::with_endpoint(&endpoint).unwrap();
        assert!(matches!(
            provider
                .chat_messages(&messages, CancellationToken::new())
                .await,
            Err(OpenRouterError::RateLimited)
        ));
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn rejects_large_context_and_cancelled_request() {
        let provider = Ovh::new().unwrap();
        let messages = [CloudMessage {
            role: "user".into(),
            content: "x".repeat(MAX_CONTEXT_BYTES + 1),
        }];
        assert!(matches!(
            provider
                .chat_messages(&messages, CancellationToken::new())
                .await,
            Err(OpenRouterError::InvalidRequest)
        ));
        let cancel = CancellationToken::new();
        cancel.cancel();
        let messages = [CloudMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        assert!(matches!(
            provider.chat_messages(&messages, cancel).await,
            Err(OpenRouterError::Cancelled)
        ));
    }

    #[tokio::test]
    async fn rejects_empty_filtered_and_tool_streams_and_payload_too_large() {
        let messages = [CloudMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        for body in [
            "data: [DONE]\n\n",
            "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"content_filter\"}]}\n\ndata: [DONE]\n\n",
            "data: {\"choices\":[{\"delta\":{\"tool_calls\":[]},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n",
        ] {
            let (endpoint, handle) = server("200 OK", body);
            let provider = Ovh::with_endpoint(&endpoint).unwrap();
            let mut stream = provider.chat_messages(&messages, CancellationToken::new()).await.unwrap();
            assert_eq!(stream.recv().await, Some(Err(OpenRouterError::InvalidResponse)));
            handle.join().unwrap();
        }
        let (endpoint, handle) = server("413 Payload Too Large", "");
        let provider = Ovh::with_endpoint(&endpoint).unwrap();
        assert!(matches!(
            provider
                .chat_messages(&messages, CancellationToken::new())
                .await,
            Err(OpenRouterError::InvalidRequest)
        ));
        handle.join().unwrap();
    }

    #[tokio::test]
    async fn rejects_whitespace_only_completion() {
        let (endpoint, handle) = server(
            "200 OK",
            "data: {\"choices\":[{\"delta\":{\"content\":\"  \"}}]}\n\ndata: [DONE]\n\n",
        );
        let provider = Ovh::with_endpoint(&endpoint).unwrap();
        let messages = [CloudMessage {
            role: "user".into(),
            content: "hi".into(),
        }];
        let mut stream = provider
            .chat_messages(&messages, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(stream.recv().await, Some(Ok("  ".into())));
        assert_eq!(
            stream.recv().await,
            Some(Err(OpenRouterError::InvalidResponse))
        );
        handle.join().unwrap();
    }
}
