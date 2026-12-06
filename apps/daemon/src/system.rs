//! Handle explicit, session-scoped access to aggregate Linux resources.

use loveme_protocol::{Error, Request, Response, MAX_REQUEST_ID_BYTES, VERSION};
use loveme_system::{ResourceEvent, ResourceMonitor};
use serde_json::{json, Value};
use std::io;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const METHODS: [&str; 3] = ["system.status", "system.permissions.set", "system.sample"];

pub fn new_monitor() -> io::Result<ResourceMonitor> {
    ResourceMonitor::new(Duration::from_secs(30 * 60), 90.0, 85.0)
}

pub fn respond(request: Request, monitor: &Mutex<ResourceMonitor>) -> Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= MAX_REQUEST_ID_BYTES;
    let result = if request.v == VERSION && valid_id {
        execute(&request.method, &request.params, monitor)
    } else {
        Err(invalid())
    };
    let (result, error) = match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(error)),
    };
    Response {
        v: VERSION,
        id: if valid_id { request.id } else { String::new() },
        result,
        error,
    }
}

fn execute(method: &str, params: &Value, monitor: &Mutex<ResourceMonitor>) -> Result<Value, Error> {
    let no_params = params.is_null() || params.as_object().is_some_and(|value| value.is_empty());
    let mut monitor = monitor.lock().map_err(|_| internal())?;
    match method {
        "system.status" if no_params => Ok(json!({"enabled": monitor.is_enabled()})),
        "system.permissions.set" => {
            let params = params
                .as_object()
                .filter(|value| value.len() == 1)
                .ok_or_else(invalid)?;
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?;
            monitor.set_enabled(enabled);
            Ok(json!({"enabled": enabled}))
        }
        "system.sample" if no_params => {
            let sample = monitor
                .sample()
                .map_err(|_| internal())?
                .ok_or_else(|| Error {
                    code: "PERMISSION_DENIED".into(),
                    message: "System monitoring is disabled".into(),
                })?;
            let event = monitor
                .event(sample, Instant::now())
                .map(|event| match event {
                    ResourceEvent::CpuHigh(percent) => {
                        json!({"kind": "cpu.high", "percent": percent})
                    }
                    ResourceEvent::MemoryHigh(percent) => {
                        json!({"kind": "memory.high", "percent": percent})
                    }
                });
            Ok(json!({
                "cpu_percent": sample.cpu_percent,
                "memory_percent": sample.memory_percent,
                "event": event,
            }))
        }
        _ => Err(invalid()),
    }
}

fn invalid() -> Error {
    Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid system monitoring request".into(),
    }
}

fn internal() -> Error {
    Error {
        code: "INTERNAL".into(),
        message: "System monitoring is unavailable".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitoring_requires_explicit_permission_and_can_be_revoked() {
        let monitor = Mutex::new(new_monitor().unwrap());
        let request = |method: &str, params| {
            respond(
                Request {
                    v: VERSION,
                    id: "test".into(),
                    method: method.into(),
                    params,
                },
                &monitor,
            )
        };
        assert_eq!(
            request("system.status", Value::Null).result,
            Some(json!({"enabled": false}))
        );
        assert_eq!(
            request("system.sample", Value::Null).error.unwrap().code,
            "PERMISSION_DENIED"
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": "true"}))
                .error
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": true})).result,
            Some(json!({"enabled": true}))
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": false})).result,
            Some(json!({"enabled": false}))
        );
        assert_eq!(
            request("system.sample", Value::Null).error.unwrap().code,
            "PERMISSION_DENIED"
        );
    }
}
