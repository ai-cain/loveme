use loveme_providers::{Cancellation, ChatError, ChatProvider, ChatRequest, MockProvider};

#[test]
fn streams_scripted_chunks_in_order() {
    let provider = MockProvider::new(["Hello", ", friend", "!"]);
    let mut stream = provider
        .chat(ChatRequest { text: "Hi".into() }, Cancellation::default())
        .unwrap();
    assert_eq!(stream.next(), Some(Ok("Hello".into())));
    assert_eq!(stream.next(), Some(Ok(", friend".into())));
    assert_eq!(stream.next(), Some(Ok("!".into())));
    assert_eq!(stream.next(), None);
    assert_eq!(stream.next(), None);
}

#[test]
fn cancellation_stops_stream_and_is_reported_once() {
    let cancel = Cancellation::default();
    let provider = MockProvider::new(["one", "two"]);
    let mut stream = provider
        .chat(ChatRequest { text: "Hi".into() }, cancel.clone())
        .unwrap();
    assert_eq!(stream.next(), Some(Ok("one".into())));
    cancel.cancel();
    assert_eq!(stream.next(), Some(Err(ChatError::Cancelled)));
    assert_eq!(stream.next(), None);
}

#[test]
fn empty_request_is_rejected() {
    let provider = MockProvider::new(["unused"]);
    assert!(matches!(
        provider.chat(ChatRequest { text: "  ".into() }, Cancellation::default()),
        Err(ChatError::InvalidRequest)
    ));
}
