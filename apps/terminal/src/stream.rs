use loveme_protocol::{Request, Response, MAX_MESSAGE_BYTES, VERSION};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::thread;
use std::time::Duration;

#[derive(Debug, PartialEq)]
pub enum Event {
    Started,
    Delta(String),
    Finished(Result<(), String>),
}

pub fn start(
    id: String,
    text: String,
    expected_provider: String,
    use_stream: bool,
) -> Receiver<Event> {
    let (sender, receiver) = mpsc::sync_channel(32);
    thread::spawn(move || {
        let supports_stream = if use_stream {
            match super::request("hello", Value::Null) {
                Ok(hello) => hello["capabilities"]
                    .as_array()
                    .is_some_and(|capabilities| {
                        capabilities
                            .iter()
                            .any(|value| value.as_str() == Some("chat.stream"))
                    }),
                Err(error) => {
                    let _ = sender.send(Event::Finished(Err(error.to_string())));
                    return;
                }
            }
        } else {
            false
        };
        let result = if supports_stream {
            read_stream(&id, &text, &expected_provider, &sender)
        } else {
            super::request_with_id("chat.send", chat_params(&text, &expected_provider), &id)
                .map(|_| ())
                .map_err(|error| error.to_string())
        };
        let _ = sender.send(Event::Finished(result));
    });
    receiver
}

pub fn cancel(id: String) -> Receiver<Result<(), String>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let result = super::request("chat.cancel", json!({"turn_id": id}))
            .map(|_| ())
            .map_err(|error| error.to_string());
        let _ = sender.send(result);
    });
    receiver
}

fn chat_params(text: &str, expected_provider: &str) -> Value {
    json!({"conversation_id":"default", "text":text, "expected_provider":expected_provider})
}

fn read_stream(
    id: &str,
    text: &str,
    expected_provider: &str,
    sender: &SyncSender<Event>,
) -> Result<(), String> {
    let path = loveme_protocol::runtime_directory()
        .map_err(|error| error.to_string())?
        .join("daemon.sock");
    let mut socket = UnixStream::connect(path).map_err(|error| error.to_string())?;
    socket
        .set_read_timeout(Some(Duration::from_secs(130)))
        .map_err(|error| error.to_string())?;
    socket
        .set_write_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| error.to_string())?;
    let request = Request {
        v: VERSION,
        id: id.to_owned(),
        method: "chat.stream".into(),
        params: chat_params(text, expected_provider),
    };
    serde_json::to_writer(&mut socket, &request).map_err(|error| error.to_string())?;
    socket.write_all(b"\n").map_err(|error| error.to_string())?;
    let mut reader = BufReader::new(socket);
    let mut sequence = 0;
    loop {
        let mut line = Vec::new();
        (&mut reader)
            .take((MAX_MESSAGE_BYTES + 1) as u64)
            .read_until(b'\n', &mut line)
            .map_err(|error| error.to_string())?;
        if line.len() > MAX_MESSAGE_BYTES || !line.ends_with(b"\n") {
            return Err("Stream ended without a valid response".into());
        }
        let value: Value = serde_json::from_slice(&line).map_err(|_| "Invalid stream response")?;
        match parse_frame(&value, id, &mut sequence)? {
            Frame::Started => {
                if sender.send(Event::Started).is_err() {
                    return Err("Client closed".into());
                }
            }
            Frame::Delta(text) => {
                if sender.send(Event::Delta(text)).is_err() {
                    return Err("Client closed".into());
                }
            }
            Frame::Done => return Ok(()),
        }
    }
}

#[derive(Debug, PartialEq)]
enum Frame {
    Started,
    Delta(String),
    Done,
}

fn parse_frame(value: &Value, id: &str, sequence: &mut u64) -> Result<Frame, String> {
    if value["v"].as_u64() != Some(VERSION as u64) || value["id"].as_str() != Some(id) {
        return Err("Invalid stream identity".into());
    }
    if let Some(event) = value.get("event").and_then(Value::as_str) {
        let next = value["seq"].as_u64().ok_or("Missing event sequence")?;
        if next != *sequence + 1 {
            return Err("Invalid event sequence".into());
        }
        *sequence = next;
        return match event {
            "chat.started" if value["data"]["turn_id"].as_str() == Some(id) => Ok(Frame::Started),
            "chat.delta" => Ok(Frame::Delta(
                value["data"]["text"]
                    .as_str()
                    .ok_or("Invalid delta")?
                    .to_owned(),
            )),
            _ => Err("Unexpected stream event".into()),
        };
    }
    let response: Response =
        serde_json::from_value(value.clone()).map_err(|_| "Invalid final response")?;
    if let Some(error) = response.error {
        return Err(format!("{}: {}", error.code, error.message));
    }
    if response.result.is_none() {
        return Err("Missing final response".into());
    }
    Ok(Frame::Done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binds_each_chat_request_to_the_displayed_provider() {
        for provider in ["mock", "openrouter", "ovh", "claude"] {
            assert_eq!(
                chat_params("hello", provider),
                json!({"conversation_id":"default", "text":"hello", "expected_provider":provider})
            );
        }
    }

    #[test]
    fn validates_stream_events_and_final_response() {
        let mut sequence = 0;
        assert_eq!(
            parse_frame(
                &json!({"v":1,"id":"x","seq":1,"event":"chat.started","data":{"turn_id":"x"}}),
                "x",
                &mut sequence
            ),
            Ok(Frame::Started)
        );
        assert_eq!(
            parse_frame(
                &json!({"v":1,"id":"x","seq":2,"event":"chat.delta","data":{"text":"hi"}}),
                "x",
                &mut sequence
            ),
            Ok(Frame::Delta("hi".into()))
        );
        assert_eq!(
            parse_frame(
                &json!({"v":1,"id":"x","result":{"text":"hi"}}),
                "x",
                &mut sequence
            ),
            Ok(Frame::Done)
        );
        assert!(parse_frame(
            &json!({"v":1,"id":"x","seq":4,"event":"chat.delta","data":{"text":"hi"}}),
            "x",
            &mut sequence
        )
        .is_err());
        assert!(parse_frame(&json!({"v":1,"id":"other","result":{}}), "x", &mut sequence).is_err());
        assert!(parse_frame(
            &json!({"v":1,"id":"x","error":{"code":"CANCELLED","message":"cancelled"}}),
            "x",
            &mut sequence
        )
        .is_err());
    }
}
