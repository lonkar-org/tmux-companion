//! The looking side: acting on an offer, and the gateway a player reads it
//! from.
//!
//! The gateway is an HTTP/1.1 server on 127.0.0.1 at a port the system
//! picks, up while anything is playing and gone once nothing has been read
//! for [`super::STREAM_IDLE`]. Each URL is `/m/<token>/<name>`, the token
//! 16 random bytes of this machine's own, separate from the host's handle.
//! It answers GET and HEAD only, one byte range per request, refuses a
//! `Host` header that isn't its own address (which stops a browser tab that
//! rebinds a name to loopback) and sends no CORS headers. Each range is read
//! from the host in [`super::CHUNK`] reads, [`super::IN_FLIGHT`] at a time.
//!
//! It runs on the daemon's main runtime, never a link's thread, so a host
//! going away takes its streams with it and nothing else.

use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use http_body_util::{BodyExt, Empty, StreamBody, combinators::BoxBody};
use hyper::{Request, Response, StatusCode, body::Frame, header};
use tokio::sync::Mutex;

use super::{Kind, Offer, Span, Stream};
use crate::server::state::ServerState;

type Body = BoxBody<Bytes, std::io::Error>;

/// The daemon's main runtime, remembered when the links start: an offer
/// arrives on a link's thread, and what it starts must outlive that thread.
static MAIN: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// Remember the runtime this is called on as the one media work runs on.
pub fn remember_runtime() {
    let _ = MAIN.set(tokio::runtime::Handle::current());
}

fn runtime() -> tokio::runtime::Handle {
    MAIN.get()
        .cloned()
        .unwrap_or_else(tokio::runtime::Handle::current)
}

/// How long the gateway waits with no connection before it looks at whether
/// any stream is left.
const LOOK: Duration = Duration::from_secs(60);

/// The gateway's port, starting it when it isn't up.
pub async fn ensure(state: &Arc<Mutex<ServerState>>) -> Result<u16, String> {
    if let Some(p) = state.lock().await.media.port {
        return Ok(p);
    }
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("cannot listen on 127.0.0.1: {e}"))?
        .port();
    {
        let mut st = state.lock().await;
        if let Some(p) = st.media.port {
            return Ok(p);
        }
        st.media.port = Some(port);
    }
    let state = Arc::clone(state);
    runtime().spawn(async move {
        match tokio::net::TcpListener::from_std(listener) {
            Ok(l) => serve(l, port, state).await,
            Err(e) => {
                eprintln!("tmux-companion: the media gateway cannot listen: {e}");
                state.lock().await.media.port = None;
            }
        }
    });
    Ok(port)
}

async fn serve(listener: tokio::net::TcpListener, port: u16, state: Arc<Mutex<ServerState>>) {
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let Ok((tcp, _)) = accepted else { continue };
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let io = hyper_util::rt::TokioIo::new(tcp);
                    let service = hyper::service::service_fn(move |req| {
                        let state = Arc::clone(&state);
                        async move { Ok::<_, Infallible>(answer(req, port, &state).await) }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(io, service)
                        .await;
                });
            }
            _ = tokio::time::sleep(LOOK) => {
                let mut st = state.lock().await;
                if !st.media.prune() {
                    st.media.port = None;
                    return;
                }
            }
        }
    }
}

fn empty() -> Body {
    Empty::<Bytes>::new()
        .map_err(|never: Infallible| match never {})
        .boxed()
}

fn status(code: StatusCode) -> Response<Body> {
    let mut r = Response::new(empty());
    *r.status_mut() = code;
    r
}

/// The token a path names: `/m/<32 hex>/<anything>`.
pub fn token_of(path: &str) -> Option<&str> {
    let rest = path.strip_prefix("/m/")?;
    let token = rest.split('/').next()?;
    (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())).then_some(token)
}

/// Whether a request's `Host` names this gateway and nothing else.
pub fn host_ok(host: Option<&str>, port: u16) -> bool {
    host == Some(&format!("127.0.0.1:{port}"))
}

async fn answer<B>(req: Request<B>, port: u16, state: &Arc<Mutex<ServerState>>) -> Response<Body> {
    let head = req.method() == hyper::Method::HEAD;
    if req.method() != hyper::Method::GET && !head {
        let mut r = status(StatusCode::METHOD_NOT_ALLOWED);
        r.headers_mut()
            .insert(header::ALLOW, header::HeaderValue::from_static("GET, HEAD"));
        return r;
    }
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok());
    if !host_ok(host, port) {
        return status(StatusCode::FORBIDDEN);
    }
    let Some(token) = token_of(req.uri().path()) else {
        return status(StatusCode::NOT_FOUND);
    };
    let Some(stream) = state.lock().await.media.touch(token) else {
        return status(StatusCode::NOT_FOUND);
    };
    let size = stream.size;
    let range = req
        .headers()
        .get(header::RANGE)
        .and_then(|h| h.to_str().ok());
    let (start, end, code) = match super::span(range, size) {
        Span::Unsatisfiable => {
            let mut r = status(StatusCode::RANGE_NOT_SATISFIABLE);
            if let Ok(v) = header::HeaderValue::from_str(&format!("bytes */{size}")) {
                r.headers_mut().insert(header::CONTENT_RANGE, v);
            }
            return r;
        }
        Span::Whole => (0, size.saturating_sub(1), StatusCode::OK),
        Span::Part(a, b) => (a, b, StatusCode::PARTIAL_CONTENT),
    };
    let length = if size == 0 { 0 } else { end - start + 1 };
    let body = if head || length == 0 {
        empty()
    } else {
        let (state, host, handle) = (
            Arc::clone(state),
            stream.host.clone(),
            stream.handle.clone(),
        );
        let reads = futures::stream::iter(super::chunks(start, end))
            .map(move |(offset, len)| {
                let (state, host, handle) = (Arc::clone(&state), host.clone(), handle.clone());
                async move {
                    crate::link::manager::media_read(&state, &host, &handle, offset, len).await
                }
            })
            .buffered(super::IN_FLIGHT)
            .map(|r| r.map(Frame::data).map_err(std::io::Error::other));
        BoxBody::new(StreamBody::new(reads))
    };
    let mut r = Response::new(body);
    *r.status_mut() = code;
    let h = r.headers_mut();
    let ext = super::ext(&stream.name);
    h.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static(super::mime(&ext)),
    );
    h.insert(
        header::ACCEPT_RANGES,
        header::HeaderValue::from_static("bytes"),
    );
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    h.insert(header::CONTENT_LENGTH, header::HeaderValue::from(length));
    if code == StatusCode::PARTIAL_CONTENT
        && let Ok(v) = header::HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
    {
        h.insert(header::CONTENT_RANGE, v);
    }
    r
}

/// Act on an offer from a host's watch, on the main runtime: the link's
/// thread goes straight back to the link.
pub fn offered_from_watch(state: Arc<Mutex<ServerState>>, host: String, offer: Offer) {
    runtime().spawn(async move {
        let _ = open_offer(&state, &host, offer, false).await;
    });
}

/// Open what `host` offered: check it may be acted on, pick the app, then
/// play it from the gateway or fetch it whole and show it. Says what it did,
/// or why not, on the message line of every client in a mirror session to
/// the host and in `media --print`.
///
/// `asked` is an offer this machine asked for with `media open`, which the
/// host already checked against a mirror session and which isn't held to
/// one a second.
pub async fn open_offer(
    state: &Arc<Mutex<ServerState>>,
    host: &str,
    offer: Offer,
    asked: bool,
) -> Result<String, String> {
    let name = super::clean_name(&offer.name);
    let result = open_checked(state, host, &name, &offer, asked).await;
    let line = match &result {
        Ok(line) => line.clone(),
        Err(why) => {
            let line = format!("not opened: {name} from {host}: {why}");
            state
                .lock()
                .await
                .media
                .note(crate::panes::now_secs(), line.clone());
            line
        }
    };
    announce(state, host, &line).await;
    result.map_err(|_| line)
}

async fn open_checked(
    state: &Arc<Mutex<ServerState>>,
    host: &str,
    name: &str,
    offer: &Offer,
    asked: bool,
) -> Result<String, String> {
    let kind = Kind::from_word(&offer.kind)
        .ok_or_else(|| format!("{host} offered a kind this doesn't open, {}", offer.kind))?;
    let handle = super::unhex(&offer.handle)
        .filter(|h| h.len() == 16)
        .ok_or_else(|| format!("{host} sent a handle that isn't 16 bytes"))?;
    if !asked {
        // The mirror list rides on the shared pane listing: one no older
        // than the loops read anyway. When that says nobody is looking, one
        // read now before refusing: the host can see a client attach to the
        // mirror before a listing here a few seconds old does, and an offer
        // refused is gone.
        let shown = |st: &ServerState| st.mirrors.iter().any(|m| m.host == host && m.attached > 0);
        crate::panes::shared(state, Duration::from_secs(3)).await;
        if !shown(&*state.lock().await) {
            crate::panes::shared(state, Duration::ZERO).await;
        }
        if !shown(&*state.lock().await) {
            return Err(format!("nobody is in a session on {host} here"));
        }
    }
    let config = {
        let mut st = state.lock().await;
        if !asked && !st.media.may_act(host) {
            return Err("another offer from it came less than a second before".to_string());
        }
        st.config.media.clone()
    };
    let opener = super::players::choose_here(kind, &super::ext(name), &config)?;
    let token = super::hex(&super::random16().map_err(|e| format!("no random bytes: {e}"))?);
    let dir = super::private_dir()?;
    super::sweep(&dir);
    if !kind.streams() {
        let limit = config.max_fetch_mb.saturating_mul(1_000_000);
        if offer.size > limit {
            return Err(format!(
                "it's {}, over the limit of {} MB for a whole fetch, [media] max_fetch_mb",
                super::size_words(offer.size),
                config.max_fetch_mb
            ));
        }
    }
    state.lock().await.media.streams.push(Stream {
        token: token.clone(),
        host: host.to_string(),
        handle: handle.clone(),
        name: name.to_string(),
        size: offer.size,
        kind,
        app: opener.app.clone(),
        last: std::time::Instant::now(),
    });
    let target = if kind.streams() {
        let port = ensure(state).await?;
        let url = format!(
            "http://127.0.0.1:{port}/m/{token}/{}",
            super::url_name(name)
        );
        if opener.playlist {
            let list = super::players::playlist(&url, name);
            super::write_private(&dir, &format!("{token}.m3u"), list.as_bytes())
                .map_err(|e| format!("cannot write the playlist: {e}"))?
                .display()
                .to_string()
        } else {
            url
        }
    } else {
        let bytes = fetch_whole(state, host, &handle, offer.size).await?;
        super::write_private(&dir, &format!("{}-{name}", &token[..8]), &bytes)
            .map_err(|e| format!("cannot keep the file: {e}"))?
            .display()
            .to_string()
    };
    super::players::launch(&opener, &target)?;
    Ok(format!(
        "{} {name} from {host} in {}",
        kind.verb(),
        opener.app
    ))
}

/// A whole file from `host`, read the way the gateway reads a range.
async fn fetch_whole(
    state: &Arc<Mutex<ServerState>>,
    host: &str,
    handle: &[u8],
    size: u64,
) -> Result<Vec<u8>, String> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let parts: Vec<Result<Bytes, String>> = futures::stream::iter(super::chunks(0, size - 1))
        .map(|(offset, len)| async move {
            crate::link::manager::media_read(state, host, handle, offset, len).await
        })
        .buffered(super::IN_FLIGHT)
        .collect()
        .await;
    let mut out = Vec::with_capacity(size as usize);
    for p in parts {
        out.extend_from_slice(&p?);
    }
    Ok(out)
}

/// Say `line` on the message line of every client in a mirror session to
/// `host`: focus is about to move to another app, or nothing opened.
async fn announce(state: &Arc<Mutex<ServerState>>, host: &str, line: &str) {
    let sessions: Vec<String> = state
        .lock()
        .await
        .mirrors
        .iter()
        .filter(|m| m.host == host)
        .map(|m| m.session.clone())
        .collect();
    if sessions.is_empty() {
        return;
    }
    let listing = crate::tmux::command()
        .args(["list-clients", "-F", "#{client_name}\t#{client_session}"])
        .output()
        .await
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let said = crate::link::mirror::literal(line);
    for client in crate::theme::clients_to_tell(&listing, &sessions) {
        let _ = crate::tmux::command()
            .args(["display-message", "-c", &client, &said])
            .status()
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_is_32_hex_after_m_and_nothing_else() {
        let t = "0123456789abcdef0123456789abcdef";
        assert_eq!(token_of(&format!("/m/{t}/rec.mkv")), Some(t));
        assert_eq!(token_of(&format!("/m/{t}")), Some(t));
        assert_eq!(token_of("/m/short/rec.mkv"), None);
        assert_eq!(token_of(&format!("/x/{t}/rec.mkv")), None);
        assert_eq!(token_of("/m/0123456789abcdef0123456789abcdeg/x"), None);
    }

    #[test]
    fn only_the_gateways_own_address_is_a_host_it_answers() {
        assert!(host_ok(Some("127.0.0.1:4321"), 4321));
        assert!(!host_ok(Some("localhost:4321"), 4321));
        assert!(!host_ok(Some("evil.example:4321"), 4321));
        assert!(!host_ok(Some("127.0.0.1:1"), 4321));
        assert!(!host_ok(None, 4321));
    }
}
