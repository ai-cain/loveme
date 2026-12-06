use loveme_audio::{AudioSession, Error, State, MAX_SAMPLES};

#[test]
fn voice_message_requires_explicit_capture_and_transcription() {
    let mut session = AudioSession::default();
    assert_eq!(session.push_samples(&[1]), Err(Error::InvalidState));
    session.start().unwrap();
    assert_eq!(session.state(), State::Recording);
    session.push_samples(&[1, 2]).unwrap();
    session.stop().unwrap();
    assert_eq!(session.state(), State::Recorded);
    let (generation, samples) = session.transcribe().unwrap();
    assert_eq!(samples, vec![1, 2]);
    assert_eq!(session.state(), State::Transcribing);
    session.set_preview(generation, "hello".into()).unwrap();
    assert_eq!(session.preview(), Some("hello"));
    assert_eq!(session.accept().unwrap(), "hello");
    assert_eq!(session.state(), State::Idle);
}

#[test]
fn cancel_discards_recording_and_preview_and_limits_samples() {
    let mut session = AudioSession::default();
    session.start().unwrap();
    assert_eq!(
        session.push_samples(&vec![0; MAX_SAMPLES + 1]),
        Err(Error::TooLong)
    );
    session.push_samples(&[4]).unwrap();
    session.cancel();
    assert_eq!(session.state(), State::Idle);
    session.start().unwrap();
    assert_eq!(session.stop(), Err(Error::EmptyRecording));
    session.push_samples(&[3]).unwrap();
    session.stop().unwrap();
    let (generation, samples) = session.transcribe().unwrap();
    assert_eq!(samples, vec![3]);
    session.set_preview(generation, "discard".into()).unwrap();
    session.cancel();
    assert_eq!(session.preview(), None);
    assert_eq!(session.accept(), Err(Error::InvalidState));
}

#[test]
fn cancelled_transcription_cannot_replace_new_preview() {
    let mut session = AudioSession::default();
    session.start().unwrap();
    session.push_samples(&[1]).unwrap();
    session.stop().unwrap();
    let (old, _) = session.transcribe().unwrap();
    session.cancel();
    session.start().unwrap();
    session.push_samples(&[2]).unwrap();
    session.stop().unwrap();
    let (current, _) = session.transcribe().unwrap();
    assert_eq!(
        session.set_preview(old, "stale".into()),
        Err(Error::StaleTranscription)
    );
    session.set_preview(current, "current".into()).unwrap();
    assert_eq!(session.preview(), Some("current"));
}
