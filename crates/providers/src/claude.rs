//! Local Claude CLI chat adapter.
//!
//! Runs the user's own, already signed-in `claude` binary in text-only mode.
//! Loveme never reads, stores or forwards credentials: authentication stays
//! with the CLI. All built-in tools are disabled, so a chat turn cannot read
//! or modify files.

use crate::openrouter::{CloudMessage, OpenRouterError, MAX_CONTEXT_BYTES, MAX_CONTEXT_MESSAGES};
use serde_json::Value;
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

const PROGRAM: &str = "claude";
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
const TIMEOUT: Duration = Duration::from_secs(180);

pub struct ClaudeCli {
    program: String,
    observed_model: Arc<Mutex<Option<String>>>,
    chosen_model: Arc<Mutex<Option<String>>>,
}

impl Default for ClaudeCli {
    fn default() -> Self {
        Self::new()
    }
}

impl ClaudeCli {
    pub fn new() -> Self {
        Self::with_program(PROGRAM)
    }

    fn with_program(program: &str) -> Self {
        Self {
            program: program.into(),
            observed_model: Arc::new(Mutex::new(None)),
            chosen_model: Arc::new(Mutex::new(None)),
        }
    }

    /// Choose any well-formed model id (or alias), or `None` for the CLI's own
    /// default. The value is passed to `--model`, so it must not look like a flag.
    pub fn set_model(&self, model: Option<&str>) -> bool {
        if model.is_some_and(|model| !valid_model(model)) {
            return false;
        }
        if let Ok(mut chosen) = self.chosen_model.lock() {
            *chosen = model.map(str::to_owned);
            if let Ok(mut observed) = self.observed_model.lock() {
                *observed = None;
            }
            return true;
        }
        false
    }

    pub fn chosen_model(&self) -> Option<String> {
        self.chosen_model.lock().ok()?.clone()
    }

    /// The model the CLI reported on its latest reply, once there has been one.
    pub fn last_model(&self) -> Option<String> {
        self.observed_model.lock().ok()?.clone()
    }

    pub async fn chat_messages(
        &self,
        messages: &[CloudMessage],
        cancel: CancellationToken,
    ) -> Result<mpsc::Receiver<Result<String, OpenRouterError>>, OpenRouterError> {
        let (system, prompt) = build_prompt(messages)?;
        let mut command = Command::new(&self.program);
        command
            .args([
                "-p",
                "--tools",
                "",
                "--no-session-persistence",
                "--setting-sources",
                "",
                "--disable-slash-commands",
                "--strict-mcp-config",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ])
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        if let Some(system) = system {
            command.args(["--system-prompt", system]);
        }
        if let Some(model) = self.chosen_model() {
            command.args(["--model", &model]);
        }
        let mut child = command.spawn().map_err(|_| OpenRouterError::Unavailable)?;
        let mut stdin = child.stdin.take().ok_or(OpenRouterError::Unavailable)?;
        stdin
            .write_all(prompt.as_bytes())
            .await
            .map_err(|_| OpenRouterError::Unavailable)?;
        drop(stdin);
        let (sender, receiver) = mpsc::channel(16);
        let observed = self.observed_model.clone();
        tokio::spawn(async move {
            let outcome = read_output(&mut child, &sender, &cancel, &observed).await;
            if let Err(error) = outcome {
                let _ = child.kill().await;
                let _ = sender.send(Err(error)).await;
            }
        });
        Ok(receiver)
    }
}

fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 100
        && !model.starts_with('-')
        && model.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-' | '[' | ']')
        })
}

fn build_prompt(messages: &[CloudMessage]) -> Result<(Option<&str>, String), OpenRouterError> {
    let valid = !messages.is_empty()
        && messages.len() <= MAX_CONTEXT_MESSAGES
        && messages
            .last()
            .is_some_and(|message| message.role == "user")
        && messages.iter().enumerate().all(|(index, message)| {
            (matches!(message.role.as_str(), "user" | "assistant")
                || (index == 0 && message.role == "system"))
                && !message.content.trim().is_empty()
        })
        && messages
            .iter()
            .map(|message| message.content.len())
            .sum::<usize>()
            <= MAX_CONTEXT_BYTES;
    if !valid {
        return Err(OpenRouterError::InvalidRequest);
    }
    let (system, rest) = match messages.split_first() {
        Some((first, rest)) if first.role == "system" => (Some(first.content.as_str()), rest),
        _ => (None, messages),
    };
    let (last, history) = rest.split_last().ok_or(OpenRouterError::InvalidRequest)?;
    if history.is_empty() {
        return Ok((system, last.content.clone()));
    }
    let mut prompt = String::from("Conversation so far:\n");
    for message in history {
        let speaker = if message.role == "user" {
            "User"
        } else {
            "Assistant"
        };
        prompt.push_str(&format!("{speaker}: {}\n", message.content));
    }
    prompt.push_str(&format!("\nReply to this message:\n{}", last.content));
    Ok((system, prompt))
}

fn classify(text: &str) -> OpenRouterError {
    let text = text.to_ascii_lowercase();
    if [
        "rate limit",
        "usage limit",
        "limit reached",
        "limit will reset",
    ]
    .iter()
    .any(|needle| text.contains(needle))
    {
        OpenRouterError::RateLimited
    } else if ["not logged in", "/login", "authenticat", "api key"]
        .iter()
        .any(|needle| text.contains(needle))
    {
        OpenRouterError::Unauthorized
    } else {
        OpenRouterError::Unavailable
    }
}

async fn read_output(
    child: &mut Child,
    sender: &mpsc::Sender<Result<String, OpenRouterError>>,
    cancel: &CancellationToken,
    observed: &Mutex<Option<String>>,
) -> Result<(), OpenRouterError> {
    let stdout = child.stdout.take().ok_or(OpenRouterError::Unavailable)?;
    let mut lines = BufReader::new(stdout);
    let deadline = tokio::time::sleep(TIMEOUT);
    tokio::pin!(deadline);
    let (mut total, mut streamed, mut finished) = (0usize, false, false);
    loop {
        let mut line = String::new();
        let read = tokio::select! {
            _ = cancel.cancelled() => return Err(OpenRouterError::Cancelled),
            _ = &mut deadline => return Err(OpenRouterError::Unavailable),
            read = lines.read_line(&mut line) => read.map_err(|_| OpenRouterError::InvalidResponse)?,
        };
        if read == 0 {
            break;
        }
        total += read;
        if total > MAX_OUTPUT_BYTES {
            return Err(OpenRouterError::InvalidResponse);
        }
        let Ok(event) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        match event["type"].as_str() {
            Some("stream_event")
                if event["event"]["type"] == "content_block_delta"
                    && event["event"]["delta"]["type"] == "text_delta" =>
            {
                if let Some(text) = event["event"]["delta"]["text"].as_str() {
                    streamed = true;
                    if sender.send(Ok(text.to_owned())).await.is_err() {
                        return Ok(());
                    }
                }
            }
            Some("stream_event") if event["event"]["type"] == "message_start" => {
                if let (Some(model), Ok(mut slot)) =
                    (event["event"]["message"]["model"].as_str(), observed.lock())
                {
                    if !model.is_empty() && model.len() <= 128 {
                        *slot = Some(model.to_owned());
                    }
                }
            }
            Some("result") => {
                let result = event["result"].as_str().unwrap_or_default();
                if event["is_error"] == true {
                    return Err(classify(result));
                }
                if !streamed && !result.is_empty() {
                    let _ = sender.send(Ok(result.to_owned())).await;
                }
                finished = true;
                break;
            }
            _ => (),
        }
    }
    if finished {
        Ok(())
    } else if total == 0 {
        Err(OpenRouterError::Unavailable)
    } else {
        Err(OpenRouterError::TruncatedStream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fake(script: &str) -> (Scratch, ClaudeCli) {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let directory = std::env::temp_dir().join(format!(
            "loveme-claude-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\ncat >/dev/null\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let provider = ClaudeCli::with_program(path.to_str().unwrap());
        (Scratch(directory), provider)
    }

    fn user(text: &str) -> Vec<CloudMessage> {
        vec![CloudMessage {
            role: "user".into(),
            content: text.into(),
        }]
    }

    /// Starts a chat, retrying while the freshly written fake script is still
    /// "text file busy" because a parallel test forked while it was open.
    async fn start(
        provider: &ClaudeCli,
        cancel: CancellationToken,
    ) -> mpsc::Receiver<Result<String, OpenRouterError>> {
        for _ in 0..50 {
            match provider.chat_messages(&user("hi"), cancel.clone()).await {
                Ok(receiver) => return receiver,
                Err(OpenRouterError::Unavailable) => {
                    tokio::time::sleep(Duration::from_millis(20)).await
                }
                Err(error) => panic!("unexpected error: {error:?}"),
            }
        }
        panic!("fake provider never started");
    }

    async fn collect(
        mut receiver: mpsc::Receiver<Result<String, OpenRouterError>>,
    ) -> Vec<Result<String, OpenRouterError>> {
        let mut items = Vec::new();
        while let Some(item) = receiver.recv().await {
            items.push(item);
        }
        items
    }

    #[tokio::test]
    async fn streams_text_deltas_until_result() {
        let (_dir, provider) = fake(
            r#"echo '{"type":"system","subtype":"init"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"hola"}}}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":" mundo"}}}'
echo '{"type":"result","is_error":false,"result":"hola mundo"}'"#,
        );
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(
            collect(receiver).await,
            vec![Ok("hola".to_owned()), Ok(" mundo".to_owned())]
        );
    }

    #[tokio::test]
    async fn remembers_the_model_the_cli_reports() {
        let (_dir, provider) = fake(
            r#"echo '{"type":"stream_event","event":{"type":"message_start","message":{"model":"claude-test-1"}}}'
echo '{"type":"result","is_error":false,"result":"ok"}'"#,
        );
        assert_eq!(provider.last_model(), None);
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(collect(receiver).await, vec![Ok("ok".to_owned())]);
        assert_eq!(provider.last_model().as_deref(), Some("claude-test-1"));
    }

    #[test]
    fn any_well_formed_model_can_be_chosen_but_flags_are_rejected() {
        let provider = ClaudeCli::with_program("claude");
        assert_eq!(provider.chosen_model(), None);
        assert!(provider.set_model(Some("claude-some-future-model-9")));
        assert_eq!(
            provider.chosen_model().as_deref(),
            Some("claude-some-future-model-9")
        );
        assert!(provider.set_model(Some("opus[1m]")));
        assert!(!provider.set_model(Some("--dangerously-skip-permissions")));
        assert!(!provider.set_model(Some("two words")));
        assert_eq!(provider.chosen_model().as_deref(), Some("opus[1m]"));
        assert!(provider.set_model(None));
        assert_eq!(provider.chosen_model(), None);
    }

    #[tokio::test]
    async fn passes_the_chosen_model_to_the_cli() {
        let (_dir, provider) = fake(
            r#"for arg in "$@"; do last="$prev"; prev="$arg"; if [ "$last" = "--model" ]; then model="$arg"; fi; done
printf '{"type":"result","is_error":false,"result":"%s"}\n' "$model""#,
        );
        assert!(provider.set_model(Some("sonnet")));
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(collect(receiver).await, vec![Ok("sonnet".to_owned())]);
    }

    #[tokio::test]
    async fn maps_cli_errors_without_leaking_their_text() {
        let (_dir, provider) = fake(
            r#"echo '{"type":"result","is_error":true,"result":"Claude usage limit reached"}'"#,
        );
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(
            collect(receiver).await,
            vec![Err(OpenRouterError::RateLimited)]
        );
        let (_dir, provider) = fake(
            r#"echo '{"type":"result","is_error":true,"result":"Not logged in · Please run /login"}'"#,
        );
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(
            collect(receiver).await,
            vec![Err(OpenRouterError::Unauthorized)]
        );
    }

    #[tokio::test]
    async fn missing_binary_and_truncated_output_fail_closed() {
        let provider = ClaudeCli::with_program("/nonexistent/claude");
        assert_eq!(
            provider
                .chat_messages(&user("hi"), CancellationToken::new())
                .await
                .err(),
            Some(OpenRouterError::Unavailable)
        );
        let (_dir, provider) = fake(r#"echo '{"type":"system","subtype":"init"}'"#);
        let receiver = start(&provider, CancellationToken::new()).await;
        assert_eq!(
            collect(receiver).await,
            vec![Err(OpenRouterError::TruncatedStream)]
        );
    }

    #[tokio::test]
    async fn cancellation_stops_the_process() {
        let (_dir, provider) = fake("sleep 30");
        let cancel = CancellationToken::new();
        let receiver = start(&provider, cancel.clone()).await;
        cancel.cancel();
        let items = tokio::time::timeout(Duration::from_secs(5), collect(receiver))
            .await
            .unwrap();
        assert_eq!(items, vec![Err(OpenRouterError::Cancelled)]);
    }

    #[test]
    fn prompt_keeps_system_separate_and_rejects_invalid_context() {
        let messages = [
            CloudMessage {
                role: "system".into(),
                content: "profile".into(),
            },
            CloudMessage {
                role: "user".into(),
                content: "one".into(),
            },
            CloudMessage {
                role: "assistant".into(),
                content: "two".into(),
            },
            CloudMessage {
                role: "user".into(),
                content: "three".into(),
            },
        ];
        let (system, prompt) = build_prompt(&messages).unwrap();
        assert_eq!(system, Some("profile"));
        assert_eq!(
            prompt,
            "Conversation so far:\nUser: one\nAssistant: two\n\nReply to this message:\nthree"
        );
        assert_eq!(
            build_prompt(&messages[..3]).err(),
            Some(OpenRouterError::InvalidRequest)
        );
        assert_eq!(
            build_prompt(&[]).err(),
            Some(OpenRouterError::InvalidRequest)
        );
    }
}
