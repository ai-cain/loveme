use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Clone, Debug, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Debug)]
pub struct ChatRequest {
    pub text: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ChatError {
    InvalidRequest,
    Cancelled,
}

pub type ChatStream = Box<dyn Iterator<Item = Result<String, ChatError>> + Send>;

pub trait ChatProvider: Send + Sync {
    fn chat(
        &self,
        request: ChatRequest,
        cancellation: Cancellation,
    ) -> Result<ChatStream, ChatError>;
}

/// A deterministic provider for exercising chat consumers without a network.
pub struct MockProvider {
    chunks: Vec<String>,
}

impl MockProvider {
    pub fn new(chunks: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self {
            chunks: chunks.into_iter().map(Into::into).collect(),
        }
    }
}

impl ChatProvider for MockProvider {
    fn chat(
        &self,
        request: ChatRequest,
        cancellation: Cancellation,
    ) -> Result<ChatStream, ChatError> {
        if request.text.trim().is_empty() {
            return Err(ChatError::InvalidRequest);
        }
        Ok(Box::new(MockStream {
            chunks: self.chunks.clone().into_iter(),
            cancellation,
            finished: false,
        }))
    }
}

struct MockStream {
    chunks: std::vec::IntoIter<String>,
    cancellation: Cancellation,
    finished: bool,
}

impl Iterator for MockStream {
    type Item = Result<String, ChatError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.finished {
            return None;
        }
        if self.cancellation.is_cancelled() {
            self.finished = true;
            return Some(Err(ChatError::Cancelled));
        }
        match self.chunks.next() {
            Some(chunk) => Some(Ok(chunk)),
            None => {
                self.finished = true;
                None
            }
        }
    }
}

pub mod claude;
pub mod openrouter;
pub mod ovh;
