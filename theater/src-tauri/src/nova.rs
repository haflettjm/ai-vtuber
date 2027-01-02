//! Where Nova runs, and whether she is up.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

use tauri::Url;

/// Her stage with a clear background. `ui=chat` gives older builds of the stage their own chat box.
const PAGE: &str =
    "/embed/?nova=1&heavy=motion&lang=en&cameraIntro=0&controls=1&model=/avatar/model.vrm&scene=transparent&ui=chat";

/// Only this computer: the page may move the window, so it must not come from anywhere else.
pub fn address(given: Option<String>) -> Result<Url, String> {
    let text = given.unwrap_or_else(|| "http://127.0.0.1:8766".into());
    let url = Url::parse(&text).map_err(|e| format!("NOVA_URL is not an address: {e}"))?;
    if url.scheme() != "http" || url.host_str() != Some("127.0.0.1") || url.port().is_none() {
        return Err("NOVA_URL must look like http://127.0.0.1:8766".into());
    }
    url.join(PAGE).map_err(|e| e.to_string())
}

/// Uses the companion's validated origin, including its gateway port.
pub fn studio_address(page: &Url) -> String {
    format!("{}/studio/", page.origin().ascii_serialization())
}

pub fn is_up(page: &Url) -> bool {
    let ask = || -> std::io::Result<bool> {
        let at = SocketAddr::from(([127, 0, 0, 1], page.port().unwrap_or(80)));
        let mut s = TcpStream::connect_timeout(&at, Duration::from_secs(1))?;
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        write!(s, "GET /embed/ HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\r\n")?;
        let mut head = [0; 12];
        s.read_exact(&mut head)?;
        Ok(head.ends_with(b" 200"))
    };
    ask().unwrap_or(false)
}

/// Blocks every request that does not go to Nova or to the app itself.
pub fn fence(page: &Url) -> String {
    let nova = format!("^http://127\\.0\\.0\\.1:{}/", page.port().unwrap_or(80));
    let mut rules = vec![serde_json::json!({ "trigger": { "url-filter": ".*" }, "action": { "type": "block" } })];
    for allowed in [&nova, "^blob:", "^data:", "^ipc:", "^tauri:"] {
        rules.push(serde_json::json!({ "trigger": { "url-filter": allowed }, "action": { "type": "ignore-previous-rules" } }));
    }
    serde_json::Value::Array(rules).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_computer_is_accepted() {
        assert!(address(None).unwrap().as_str().starts_with("http://127.0.0.1:8766/embed/?nova=1&"));
        assert_eq!(address(Some("http://127.0.0.1:18840".into())).unwrap().port(), Some(18840));
        for bad in ["http://example.com:8766", "https://127.0.0.1:8766", "http://127.0.0.1", "http://127.0.0.1.evil.com:8766", "x"] {
            assert!(address(Some(bad.into())).is_err(), "{bad}");
        }
    }

    #[test]
    fn studio_reuses_the_companions_origin() {
        let page = address(Some("http://127.0.0.1:18840".into())).unwrap();
        assert_eq!(studio_address(&page), "http://127.0.0.1:18840/studio/");
    }
}
