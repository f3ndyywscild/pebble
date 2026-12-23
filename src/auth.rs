//! Spotify sign-in: Authorization Code with PKCE through the user's browser.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const REDIRECT_PORT: u16 = 8990;
const SCOPES: &str = "playlist-read-private%20playlist-read-collaborative%20user-library-read%20user-read-playback-state%20user-modify-playback-state";
const SIGN_IN_LIMIT: Duration = Duration::from_secs(300);

pub struct Tokens {
    pub access: String,
    pub refresh: String,
    pub expires_at: Instant,
}

#[derive(Debug, PartialEq)]
pub enum AuthError {
    /// Spotify no longer accepts the stored sign-in.
    Rejected(String),
    Other(String),
}

/// Client IDs are 32 hexadecimal characters.
pub fn valid_client_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Opens the browser and waits for the user to approve. `cancelled` lets a
/// newer attempt replace this one.
pub fn sign_in(
    agent: &ureq::Agent,
    client_id: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Tokens, AuthError> {
    let verifier = random_text()?;
    let state = random_text()?;
    // Spotify accepts any port on 127.0.0.1 for PKCE, so a busy port is fine.
    let listener = TcpListener::bind(("127.0.0.1", REDIRECT_PORT))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .map_err(|e| AuthError::Other(format!("Could not wait for the browser: {e}")))?;
    let port = listener.local_addr().map_err(|e| AuthError::Other(e.to_string()))?.port();
    let url = format!(
        "https://accounts.spotify.com/authorize?client_id={client_id}&response_type=code\
         &redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Flogin&state={state}&scope={SCOPES}\
         &code_challenge_method=S256&code_challenge={}",
        challenge(&verifier)
    );
    open::that_detached(url).map_err(|e| AuthError::Other(format!("Could not open the browser: {e}")))?;

    let code = wait_for_code(&listener, &state, cancelled)?;
    let redirect = format!("http://127.0.0.1:{port}/login");
    request_tokens(
        agent,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("client_id", client_id),
            ("code_verifier", &verifier),
        ],
        "",
    )
}

pub fn refresh(agent: &ureq::Agent, client_id: &str, refresh: &str) -> Result<Tokens, AuthError> {
    request_tokens(
        agent,
        &[("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", client_id)],
        refresh,
    )
}

fn request_tokens(
    agent: &ureq::Agent,
    form: &[(&str, &str)],
    old_refresh: &str,
) -> Result<Tokens, AuthError> {
    let mut response = agent
        .post(TOKEN_URL)
        .send_form(form.iter().copied())
        .map_err(|e| AuthError::Other(format!("Could not reach Spotify: {e}")))?;
    let status = response.status().as_u16();
    let body: Value = response
        .body_mut()
        .read_to_string()
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    if status != 200 {
        let reason = body["error_description"].as_str().unwrap_or("unknown reason");
        let message = format!("Spotify refused the sign-in ({status}): {reason}");
        return Err(if status == 400 || status == 401 {
            AuthError::Rejected(message)
        } else {
            AuthError::Other(message)
        });
    }
    let access = body["access_token"].as_str().unwrap_or_default();
    // Spotify may keep the old refresh token instead of sending a new one.
    let refresh = body["refresh_token"].as_str().unwrap_or(old_refresh);
    if access.is_empty() || refresh.is_empty() {
        return Err(AuthError::Other("Spotify sent an incomplete sign-in".into()));
    }
    Ok(Tokens {
        access: access.into(),
        refresh: refresh.into(),
        expires_at: Instant::now() + Duration::from_secs(body["expires_in"].as_u64().unwrap_or(3600)),
    })
}

fn wait_for_code(
    listener: &TcpListener,
    state: &str,
    cancelled: impl Fn() -> bool,
) -> Result<String, AuthError> {
    listener.set_nonblocking(true).map_err(|e| AuthError::Other(e.to_string()))?;
    let deadline = Instant::now() + SIGN_IN_LIMIT;
    while Instant::now() < deadline {
        if cancelled() {
            return Err(AuthError::Other("Sign-in was restarted".into()));
        }
        let Ok((stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        // Anything that is not the expected redirect is ignored.
        if let Some(answer) = read_redirect(stream, state) {
            return answer.map_err(AuthError::Other);
        }
    }
    Err(AuthError::Other("Sign-in took too long. Try again.".into()))
}

fn read_redirect(mut stream: TcpStream, state: &str) -> Option<Result<String, String>> {
    stream.set_nonblocking(false).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let mut request = Vec::new();
    let mut chunk = [0; 2048];
    while !request.windows(2).any(|w| w == b"\r\n") && request.len() < 16 * 1024 {
        match stream.read(&mut chunk) {
            Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
            _ => break,
        }
    }
    let line = String::from_utf8_lossy(&request);
    let answer = parse_redirect(line.lines().next().unwrap_or_default(), state);
    let (status, text) = match &answer {
        Some(Ok(_)) => ("200 OK", "Signed in. You can close this tab and go back to Pebble."),
        Some(Err(_)) => ("200 OK", "Sign-in did not finish. Go back to Pebble and try again."),
        None => ("404 Not Found", "Nothing here."),
    };
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
    answer
}

/// `None` means the request is not the answer to this sign-in.
fn parse_redirect(line: &str, state: &str) -> Option<Result<String, String>> {
    let query = line.strip_prefix("GET /login?")?.split(' ').next()?;
    let value = |name: &str| {
        query.split('&').filter_map(|pair| pair.split_once('=')).find(|(key, _)| *key == name).map(|(_, v)| v)
    };
    if value("state") != Some(state) {
        return None;
    }
    match (value("code"), value("error")) {
        (Some(code), _) => Some(Ok(percent_decode(code))),
        (None, Some("access_denied")) => Some(Err("You declined the sign-in.".into())),
        (None, error) => Some(Err(format!("Spotify reported: {}", error.unwrap_or("unknown error")))),
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn random_text() -> Result<String, AuthError> {
    let mut bytes = [0u8; 48];
    getrandom::fill(&mut bytes).map_err(|e| AuthError::Other(e.to_string()))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_matches_the_rfc_7636_example() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn verifier_has_an_allowed_length() {
        let verifier = random_text().unwrap();
        assert!((43..=128).contains(&verifier.len()));
        assert_ne!(verifier, random_text().unwrap());
    }

    #[test]
    fn redirect_needs_the_right_state() {
        assert_eq!(parse_redirect("GET /login?code=a%2Db&state=s HTTP/1.1", "s"), Some(Ok("a-b".into())));
        assert_eq!(parse_redirect("GET /login?code=a&state=other HTTP/1.1", "s"), None);
        assert_eq!(parse_redirect("GET /favicon.ico HTTP/1.1", "s"), None);
        assert!(matches!(parse_redirect("GET /login?error=access_denied&state=s HTTP/1.1", "s"), Some(Err(_))));
    }

    #[test]
    fn checks_client_ids() {
        assert!(valid_client_id("0123456789abcdef0123456789abcdef"));
        assert!(!valid_client_id("0123456789abcdef&scope=x89abcdef"));
        assert!(!valid_client_id(""));
    }
}
