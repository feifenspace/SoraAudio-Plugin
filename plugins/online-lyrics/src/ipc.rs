use serde_json::{Value, json};
use std::io::{self, Read, Write};

const MAX_FRAME: usize = 16 * 1024 * 1024;

pub fn write_message<W: Write>(w: &mut W, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).map_err(io::Error::other)?;
    write!(w, "Content-Length: {}\r\n\r\n", body.len())?;
    w.write_all(&body)?;
    w.flush()
}

pub fn read_message<R: Read>(r: &mut R) -> io::Result<Option<Value>> {
    let mut h = Vec::new();
    let mut b = [0];
    while !h.ends_with(b"\r\n\r\n") {
        if r.read(&mut b)? == 0 {
            return if h.is_empty() {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        h.push(b[0]);
        if h.len() > 8192 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized header",
            ));
        }
    }
    let hs = std::str::from_utf8(&h).map_err(io::Error::other)?;
    let n: usize = hs
        .lines()
        .find_map(|l| {
            l.split_once(':')
                .filter(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse().ok())
        })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    if n > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversized frame",
        ));
    }
    let mut body = vec![0; n];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(io::Error::other)
}

pub fn hello(token: &str) -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"plugin.hello","params":{"id":"org.soraaudio.online-lyrics","version":env!("CARGO_PKG_VERSION"),"api_version":"1.0.0","token":token}})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip() {
        let v = json!({"jsonrpc":"2.0","id":4,"result":{"items":[]}});
        let mut b = Vec::new();
        write_message(&mut b, &v).unwrap();
        assert_eq!(read_message(&mut b.as_slice()).unwrap(), Some(v));
    }
}
