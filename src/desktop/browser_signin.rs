//! "Sign in with Google": open Microsoft Edge (or Chrome) with a profile that
//! belongs to this app, let the user sign in to YouTube Music there normally,
//! then read the YouTube cookies from that browser over its local DevTools
//! port and close it. No pasting, and since only this app uses the profile,
//! nothing else rotates the cookie out from under us.

use std::io::ErrorKind;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};
use tungstenite::{Message, WebSocket, stream::MaybeTlsStream};

/// Google sign-in that lands on YouTube Music (skips straight there if the
/// profile is already signed in).
const LOGIN_URL: &str = "https://accounts.google.com/ServiceLogin?service=youtube&continue=https%3A%2F%2Fmusic.youtube.com%2F";
/// How long to wait for the user to finish signing in.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Edge ships with Windows; Chrome is a fallback.
fn find_browser() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let base = PathBuf::from(base);
            candidates.push(base.join(r"Microsoft\Edge\Application\msedge.exe"));
            candidates.push(base.join(r"Google\Chrome\Application\chrome.exe"));
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// Run the whole flow (blocking; call from a worker thread). Returns a
/// `Cookie:` header for music.youtube.com.
pub fn sign_in(profile_dir: &Path, cancel: Arc<AtomicBool>) -> Result<String> {
    let exe = find_browser().ok_or_else(|| anyhow!("Microsoft Edge or Google Chrome is needed for this"))?;
    std::fs::create_dir_all(profile_dir)?;
    let port_file = profile_dir.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);

    let mut child = Command::new(&exe)
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .args([
            "--remote-debugging-port=0",
            "--remote-allow-origins=http://127.0.0.1",
            "--no-first-run",
            "--no-default-browser-check",
            "--new-window",
            LOGIN_URL,
        ])
        .spawn()
        .with_context(|| format!("could not start {}", exe.display()))?;

    let result = watch_for_sign_in(&port_file, &mut child, &cancel);
    if result.is_err() {
        // Leave nothing running behind a failed attempt.
        let _ = child.kill();
    }
    result
}

fn watch_for_sign_in(port_file: &Path, _child: &mut Child, cancel: &AtomicBool) -> Result<String> {
    // The browser writes its DevTools port here once it's up.
    let started = Instant::now();
    let port: u16 = loop {
        if let Some(p) = std::fs::read_to_string(port_file)
            .ok()
            .and_then(|s| s.lines().next().and_then(|l| l.trim().parse().ok()))
        {
            break p;
        }
        if started.elapsed() > Duration::from_secs(30) {
            bail!("the browser didn't start");
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("sign-in cancelled");
        }
        std::thread::sleep(Duration::from_millis(200));
    };

    let ws_url = browser_ws_url(port)?;
    let (mut ws, _) = tungstenite::connect(ws_url.as_str()).context("could not connect to the browser")?;
    let mut id = 0u64;
    let deadline = Instant::now() + SIGN_IN_TIMEOUT;
    loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = cdp(&mut ws, &mut id, "Browser.close", json!({}));
            bail!("sign-in cancelled");
        }
        if Instant::now() > deadline {
            let _ = cdp(&mut ws, &mut id, "Browser.close", json!({}));
            bail!("timed out waiting for sign-in");
        }
        let cookies = match cdp(&mut ws, &mut id, "Storage.getCookies", json!({})) {
            Ok(v) => v,
            // The user closed the window.
            Err(_) => bail!("the sign-in window was closed before signing in"),
        };
        if let Some(header) = youtube_cookie_header(cookies.get("cookies").and_then(Value::as_array)) {
            let _ = cdp(&mut ws, &mut id, "Browser.close", json!({}));
            return Ok(header);
        }
        std::thread::sleep(Duration::from_millis(1500));
    }
}

/// The browser-level DevTools WebSocket URL, from `/json/version`.
fn browser_ws_url(port: u16) -> Result<String> {
    use std::io::{Read, Write};
    let mut s = TcpStream::connect(("127.0.0.1", port)).context("browser DevTools port not reachable")?;
    s.set_read_timeout(Some(Duration::from_secs(5)))?;
    write!(s, "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n")?;
    let mut raw = String::new();
    if let Err(e) = s.read_to_string(&mut raw) {
        if e.kind() != ErrorKind::WouldBlock && e.kind() != ErrorKind::TimedOut {
            return Err(e.into());
        }
    }
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b).unwrap_or("");
    let v: Value = serde_json::from_str(body.trim()).context("unexpected DevTools response")?;
    v.get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| anyhow!("no DevTools WebSocket URL"))
}

/// Send one DevTools command and wait for its reply.
fn cdp(ws: &mut WebSocket<MaybeTlsStream<TcpStream>>, id: &mut u64, method: &str, params: Value) -> Result<Value> {
    *id += 1;
    let my_id = *id;
    ws.send(Message::text(json!({ "id": my_id, "method": method, "params": params }).to_string()))?;
    loop {
        let msg = ws.read()?;
        let Message::Text(text) = msg else { continue };
        let v: Value = serde_json::from_str(text.as_str())?;
        if v.get("id").and_then(Value::as_u64) == Some(my_id) {
            if let Some(err) = v.get("error") {
                bail!("{method} failed: {err}");
            }
            return Ok(v.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

/// Once YouTube has set its signed-in cookies, the `Cookie:` header a
/// music.youtube.com request would carry; `None` while still signing in.
fn youtube_cookie_header(cookies: Option<&Vec<Value>>) -> Option<String> {
    let cookies = cookies?;
    let for_ytm: Vec<(&str, &str)> = cookies
        .iter()
        .filter_map(|c| {
            let domain = c.get("domain")?.as_str()?;
            let applies = domain == ".youtube.com" || domain == "youtube.com" || domain == "music.youtube.com"
                || domain == ".music.youtube.com";
            applies.then(|| Some((c.get("name")?.as_str()?, c.get("value")?.as_str()?)))?
        })
        .collect();
    let has = |n: &str| for_ytm.iter().any(|(name, v)| *name == n && !v.is_empty());
    let signed_in = (has("SAPISID") || has("__Secure-3PAPISID")) && has("LOGIN_INFO");
    signed_in.then(|| for_ytm.iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_only_once_signed_in_and_only_youtube_cookies() {
        let partial = vec![json!({"name": "SAPISID", "value": "a", "domain": ".youtube.com"})];
        assert_eq!(youtube_cookie_header(Some(&partial)), None);
        let full = vec![
            json!({"name": "SAPISID", "value": "a", "domain": ".youtube.com"}),
            json!({"name": "LOGIN_INFO", "value": "b", "domain": ".youtube.com"}),
            json!({"name": "SID", "value": "g", "domain": ".google.com"}),
        ];
        assert_eq!(youtube_cookie_header(Some(&full)).as_deref(), Some("SAPISID=a; LOGIN_INFO=b"));
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Opens a real Edge window with a throwaway profile, checks the DevTools
    /// connection works (cookies are read while waiting), then cancels.
    #[test]
    #[ignore = "opens a browser window for a few seconds"]
    fn live_browser_handoff_and_cancel() {
        let dir = std::env::temp_dir().join(format!("ytm-signin-test-{}", std::process::id()));
        let cancel = Arc::new(AtomicBool::new(false));
        let c2 = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(8));
            c2.store(true, Ordering::Relaxed);
        });
        let t = Instant::now();
        let err = sign_in(&dir, cancel).expect_err("nobody signs in during the test");
        println!("ended after {:.1}s with: {err}", t.elapsed().as_secs_f32());
        assert!(err.to_string().contains("cancelled"), "{err}");
        std::thread::sleep(Duration::from_secs(2));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
