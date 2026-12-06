use loveme_protocol::{Request, Response, MAX_MESSAGE_BYTES, VERSION};
use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

mod memories;
mod reminder;
mod stream;
mod tasks;
mod tui;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.is_empty()
        || args == ["tui"]
        || args == ["chat"]
        || args == ["tui", "--no-avatar"]
        || args == ["chat", "--no-avatar"]
    {
        if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
            return Err(
                "The interface requires an interactive terminal. Use 'loveme status' for scripts."
                    .into(),
            );
        }
        return tui::run(!args.iter().any(|arg| arg == "--no-avatar"));
    }
    if args != ["status"] && args != ["status", "--json"] && args != ["doctor"] {
        eprintln!("Usage: loveme [tui|chat] [--no-avatar] | status [--json] | doctor");
        std::process::exit(2);
    }
    let result = daemon_status()?;
    if args == ["doctor"] {
        println!("Daemon connection: ok");
    } else if args.len() == 2 {
        println!("{}", result);
    } else {
        println!(
            "Daemon status: {}",
            result["status"].as_str().unwrap_or("unknown")
        );
    }
    Ok(())
}

fn daemon_status() -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    request("status.get", serde_json::Value::Null)
}

fn request(
    method: &str,
    params: serde_json::Value,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let id = request_id()?;
    request_with_id(method, params, &id)
}

fn request_id() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn request_with_id(
    method: &str,
    params: serde_json::Value,
    id: &str,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let socket = loveme_protocol::runtime_directory()?.join("daemon.sock");
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let request = Request {
        v: VERSION,
        id: id.into(),
        method: method.into(),
        params,
    };
    serde_json::to_writer(&mut stream, &request)?;
    stream.write_all(b"\n")?;
    let mut response = String::new();
    BufReader::new(stream)
        .take((MAX_MESSAGE_BYTES + 1) as u64)
        .read_line(&mut response)?;
    if response.len() > MAX_MESSAGE_BYTES || !response.ends_with('\n') {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid response size").into());
    }
    let response: Response = serde_json::from_str(&response)?;
    if response.v != VERSION || response.id != request.id {
        return Err("invalid response identity".into());
    }
    if let Some(error) = response.error {
        return Err(format!("{}: {}", error.code, error.message).into());
    }
    response.result.ok_or_else(|| "missing result".into())
}
