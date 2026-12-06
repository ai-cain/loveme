//! Explicit microphone capture through the Linux ALSA utility.

use crate::MAX_SAMPLES;
use std::io::{self, Read};
use std::process::{Child, Command, Stdio};
use std::thread::{self, JoinHandle};

const MAX_BYTES: usize = MAX_SAMPLES * 2;

/// A capture owned by the caller. Dropping it stops capture and discards the audio.
pub struct Capture {
    child: Child,
    reader: Option<JoinHandle<io::Result<Vec<u8>>>>,
}

impl Capture {
    /// Start recording from the default ALSA input device.
    pub fn start() -> io::Result<Self> {
        Self::spawn(Command::new("arecord").args([
            "--quiet",
            "--file-type=raw",
            "--format=S16_LE",
            "--channels=1",
            "--rate=16000",
            "--duration=60",
        ]))
    }

    fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdout = child.stdout.take().expect("child stdout is piped");
        let reader = thread::Builder::new().spawn(move || {
            let mut bytes = Vec::new();
            stdout.take(MAX_BYTES as u64).read_to_end(&mut bytes)?;
            Ok(bytes)
        });
        match reader {
            Ok(reader) => Ok(Self {
                child,
                reader: Some(reader),
            }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    /// Stop the process and return the captured mono PCM samples.
    pub fn stop(mut self) -> io::Result<Vec<i16>> {
        let failed = match self.child.try_wait()? {
            Some(status) => !status.success(),
            None => {
                self.child.kill()?;
                self.child.wait()?;
                false
            }
        };
        let bytes = self.join_reader()?;
        if failed || bytes.len() < 2 {
            return Err(io::Error::other(
                "microphone capture produced no usable audio",
            ));
        }
        Ok(bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes)
            .collect())
    }

    fn join_reader(&mut self) -> io::Result<Vec<u8>> {
        self.reader
            .take()
            .expect("reader is joined once")
            .join()
            .map_err(|_| io::Error::other("microphone reader failed"))?
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.reader.is_some() {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = self.join_reader();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_signed_little_endian_pcm_from_a_fake_capture_process() {
        let mut capture =
            Capture::spawn(Command::new("printf").arg("\\001\\000\\377\\377")).unwrap();
        assert!(capture.child.wait().unwrap().success());
        assert_eq!(capture.stop().unwrap(), [1, -1]);
    }

    #[test]
    fn reports_when_capture_exits_without_audio() {
        let mut capture = Capture::spawn(&mut Command::new("false")).unwrap();
        assert!(!capture.child.wait().unwrap().success());
        assert!(capture.stop().is_err());
    }

    #[test]
    fn dropping_capture_reaps_a_running_recorder() {
        let capture = Capture::spawn(Command::new("sleep").arg("60")).unwrap();
        let process = format!("/proc/{}", capture.child.id());
        drop(capture);
        assert!(!std::path::Path::new(&process).exists());
    }
}
