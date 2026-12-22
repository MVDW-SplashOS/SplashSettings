//! Wayfire's IPC, for the splash-displays plugin: a native-endian u32
//! length and a JSON body {"method", "data"} over $WAYFIRE_SOCKET.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::time::Duration;

/// Calls a method; None when there is no Wayfire to answer.
pub type Call = Rc<dyn Fn(&str, Value) -> Option<Value>>;

/// Changing the mode of a monitor takes a moment.
const TIMEOUT: Duration = Duration::from_secs(5);
const MAX_MESSAGE: usize = 16 << 20;

pub fn real() -> Call {
    Rc::new(|method, data| {
        let socket = std::env::var("WAYFIRE_SOCKET").ok()?;
        call(UnixStream::connect(socket).ok()?, method, data).map_err(|e| eprintln!("splash-settings: wayfire {method}: {e}")).ok()
    })
}

fn call(mut sock: UnixStream, method: &str, data: Value) -> std::io::Result<Value> {
    sock.set_read_timeout(Some(TIMEOUT))?;
    sock.set_write_timeout(Some(TIMEOUT))?;
    let body = serde_json::to_vec(&json!({ "method": method, "data": data }))?;
    sock.write_all(&(body.len() as u32).to_ne_bytes())?;
    sock.write_all(&body)?;
    let mut len = [0; 4];
    sock.read_exact(&mut len)?;
    let len = u32::from_ne_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err(std::io::Error::other(format!("a message of {len} bytes")));
    }
    let mut body = vec![0; len];
    sock.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn framing() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let peer = std::thread::spawn(move || {
            let mut len = [0; 4];
            theirs.read_exact(&mut len).unwrap();
            let mut body = vec![0; u32::from_ne_bytes(len) as usize];
            theirs.read_exact(&mut body).unwrap();
            theirs.write_all(&15u32.to_ne_bytes()).unwrap();
            theirs.write_all(br#"{"result":"ok"}"#).unwrap();
            serde_json::from_slice::<Value>(&body).unwrap()
        });
        assert_eq!(call(ours, "a/b", json!({"x": 1})).unwrap()["result"], "ok");
        assert_eq!(peer.join().unwrap(), json!({"method": "a/b", "data": {"x": 1}}));
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(&u32::MAX.to_ne_bytes()).unwrap();
        assert!(call(ours, "a/b", json!({})).is_err());
    }
}
