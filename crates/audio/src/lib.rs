//! State management for explicitly requested voice messages.

pub mod capture;

/// A 60-second limit for mono audio sampled at 16 kHz.
pub const MAX_SAMPLES: usize = 16_000 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum State {
    #[default]
    Idle,
    Recording,
    Recorded,
    Transcribing,
    Preview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    InvalidState,
    EmptyRecording,
    TooLong,
    EmptyPreview,
    StaleTranscription,
}

#[derive(Default)]
pub struct AudioSession {
    state: State,
    samples: Vec<i16>,
    preview: String,
    generation: u64,
}

impl AudioSession {
    pub fn state(&self) -> State {
        self.state
    }

    /// Begin capture only after an explicit user action.
    pub fn start(&mut self) -> Result<(), Error> {
        if self.state != State::Idle {
            return Err(Error::InvalidState);
        }
        self.state = State::Recording;
        Ok(())
    }

    /// Append mono PCM16 samples already normalized to 16 kHz.
    pub fn push_samples(&mut self, samples: &[i16]) -> Result<(), Error> {
        if self.state != State::Recording {
            return Err(Error::InvalidState);
        }
        if self.samples.len().saturating_add(samples.len()) > MAX_SAMPLES {
            return Err(Error::TooLong);
        }
        self.samples.extend_from_slice(samples);
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), Error> {
        if self.state != State::Recording {
            return Err(Error::InvalidState);
        }
        if self.samples.is_empty() {
            return Err(Error::EmptyRecording);
        }
        self.state = State::Recorded;
        Ok(())
    }

    /// Transfer the recording to the caller only upon explicit transcription.
    pub fn transcribe(&mut self) -> Result<(u64, Vec<i16>), Error> {
        if self.state != State::Recorded {
            return Err(Error::InvalidState);
        }
        self.state = State::Transcribing;
        self.generation = self.generation.wrapping_add(1);
        Ok((self.generation, std::mem::take(&mut self.samples)))
    }

    pub fn set_preview(&mut self, generation: u64, transcript: String) -> Result<(), Error> {
        if self.state != State::Transcribing {
            return Err(Error::InvalidState);
        }
        if generation != self.generation {
            return Err(Error::StaleTranscription);
        }
        if transcript.trim().is_empty() {
            return Err(Error::EmptyPreview);
        }
        self.preview = transcript;
        self.state = State::Preview;
        Ok(())
    }

    pub fn preview(&self) -> Option<&str> {
        (self.state == State::Preview).then_some(self.preview.as_str())
    }

    pub fn accept(&mut self) -> Result<String, Error> {
        if self.state != State::Preview {
            return Err(Error::InvalidState);
        }
        self.state = State::Idle;
        Ok(std::mem::take(&mut self.preview))
    }

    pub fn cancel(&mut self) {
        self.samples.clear();
        self.preview.clear();
        self.state = State::Idle;
    }
}
