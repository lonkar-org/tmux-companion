//! The requests media answers on either side.
//!
//! On the host: `media-play` from `play` and from `open` on a media file,
//! and `__media_handle` and `__media_open` from its bridge. On the machine
//! looking: `media` and `media-open`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail};
use tokio::sync::Mutex;

use super::{Kind, PlayAnswer};
use crate::proto::{MediaArgs, MediaHandleArgs, MediaOpenArgs, MediaOpenHostArgs, MediaPlayArgs};
use crate::server::state::ServerState;

/// How old a pane listing `media-play` takes: the one the loops read anyway.
const LISTING_AGE: Duration = Duration::from_secs(3);

/// Mint a handle for a checked file, and with `push` wake the watch that
/// pushes the offer.
async fn mint(
    state: &Arc<Mutex<ServerState>>,
    path: PathBuf,
    meta: &std::fs::Metadata,
    kind: Kind,
    machine: &str,
    push: bool,
) -> anyhow::Result<super::Offer> {
    use std::os::unix::fs::MetadataExt;
    let handle = super::random16().map_err(|e| anyhow!("no random bytes: {e}"))?;
    let mut st = state.lock().await;
    let ttl = Duration::from_secs(st.config.media.handle_ttl_secs.max(60));
    let offer = st.media.mint(
        handle,
        path,
        meta.dev(),
        meta.ino(),
        meta.len(),
        kind,
        machine,
        crate::panes::now_secs(),
        ttl,
        push,
    );
    if push {
        st.watch_bump();
    }
    Ok(offer)
}

/// The machines whose mirror shows `pane`: the `@tc-mirror` of each grouped
/// session with a client that holds it.
pub fn machines_showing(
    pane: &str,
    panes: &[crate::panes::Pane],
    shown: &[(String, String)],
) -> Vec<String> {
    let sessions: Vec<&str> = panes
        .iter()
        .filter(|p| p.id == pane)
        .map(|p| p.session.as_str())
        .collect();
    let mut machines: Vec<String> = shown
        .iter()
        .filter(|(g, _)| sessions.contains(&g.as_str()))
        .map(|(_, m)| m.clone())
        .collect();
    machines.sort();
    machines.dedup();
    machines
}

/// `media-play`: offer a file to the machine looking at the pane it was
/// asked from, or say there's none so the client opens it here.
pub async fn play(args: &MediaPlayArgs, state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    let path = PathBuf::from(&args.path);
    let (meta, kind) = super::checked(&path).map_err(|e| anyhow!(e))?;
    let machines = match &args.pane {
        Some(pane) => {
            let panes = crate::panes::shared(state, LISTING_AGE).await;
            let shown = state.lock().await.grouped_shown.clone();
            machines_showing(pane, &panes, &shown)
        }
        None => Vec::new(),
    };
    let machine = match machines.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        many => bail!(
            "this pane is shown on {}: play it from one of them",
            many.join(" and ")
        ),
    };
    if let Some(m) = &machine {
        mint(state, path, &meta, kind, m, true).await?;
    }
    Ok(serde_json::to_string(&PlayAnswer { machine })?)
}

/// `__media_handle`: the file a handle names, for the machine reading it.
pub async fn handle(
    args: &MediaHandleArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let mut st = state.lock().await;
    let ttl = Duration::from_secs(st.config.media.handle_ttl_secs.max(60));
    let found = st
        .media
        .resolve(&args.handle, &args.machine, ttl)
        .ok_or_else(|| {
            anyhow!(
                "no file offered to {} by that handle, or it ran out",
                args.machine
            )
        })?;
    Ok(serde_json::to_string(&found)?)
}

/// A path another machine named, on this one: `~` and a relative path are
/// this machine's home.
pub fn host_path(path: &str, home: &str) -> PathBuf {
    let home = PathBuf::from(home);
    match path.strip_prefix('~') {
        Some("") => home,
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ if path.starts_with('/') => PathBuf::from(path),
        _ => home.join(path),
    }
}

/// `__media_open`: another machine asking for a file by path. Only while one
/// of its mirrors has a client in a grouped session here.
pub async fn open_for(
    args: &MediaOpenArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let looking = state
        .lock()
        .await
        .grouped_shown
        .iter()
        .any(|(_, m)| *m == args.machine);
    if !looking {
        bail!(
            "nobody on {} has a session from this machine open: open one first",
            args.machine
        );
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let path = host_path(&args.path, &home);
    let (meta, kind) = super::checked(&path).map_err(|e| anyhow!(e))?;
    let offer = mint(state, path, &meta, kind, &args.machine, false).await?;
    Ok(serde_json::to_string(&offer)?)
}

/// `media`: the lines, or stop what's named.
pub async fn media(args: &MediaArgs, state: &Arc<Mutex<ServerState>>) -> anyhow::Result<String> {
    let mut st = state.lock().await;
    if args.all || args.stop.is_some() {
        let n = st.media.stop(args.stop.as_deref(), args.all);
        return Ok(match (n, &args.stop) {
            (0, Some(name)) => format!("nothing called {name} is playing"),
            (0, None) => "nothing is playing".to_string(),
            (1, _) => "stopped 1 stream".to_string(),
            (n, _) => format!("stopped {n} streams"),
        });
    }
    let lines = st.media.lines(crate::panes::now_secs());
    Ok(if lines.is_empty() {
        "nothing is playing from another host".to_string()
    } else {
        lines.join("\n")
    })
}

/// `media-open`: ask a host for a file by path, and open what it offers.
pub async fn open_host(
    args: &MediaOpenHostArgs,
    state: &Arc<Mutex<ServerState>>,
) -> anyhow::Result<String> {
    let known = state.lock().await.links.get_mut(&args.host).is_some();
    if !known {
        bail!("no host called {}: `hosts --print` lists them", args.host);
    }
    let offer = crate::link::manager::media_open(state, &args.host, &args.path)
        .await
        .map_err(|e| anyhow!(e))?;
    super::gateway::open_offer(state, &args.host, offer, true)
        .await
        .map_err(|e| anyhow!(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str, session: &str) -> crate::panes::Pane {
        let line =
            format!("{session}\t1\tzsh\t0\t{id}\tzsh\t/\t\t1\t1\t1\t0\t0\th\t0\t$1\t\t1\t\t");
        let mut p = crate::panes::parse(&line).remove(0);
        p.id = id.into();
        p
    }

    #[test]
    fn a_pane_is_offered_to_the_machine_whose_mirror_shows_it() {
        let panes = [pane("%1", "api"), pane("%1", "api~mac"), pane("%2", "web")];
        let shown = vec![("api~mac".to_string(), "mac".to_string())];
        assert_eq!(machines_showing("%1", &panes, &shown), ["mac"]);
        assert!(
            machines_showing("%2", &panes, &shown).is_empty(),
            "not mirrored: here"
        );
        let two = vec![
            ("api~mac".to_string(), "mac".to_string()),
            ("api".to_string(), "pc".to_string()),
        ];
        assert_eq!(machines_showing("%1", &panes, &two), ["mac", "pc"]);
    }

    #[test]
    fn a_path_from_another_machine_is_this_machines() {
        assert_eq!(host_path("~", "/home/me"), PathBuf::from("/home/me"));
        assert_eq!(
            host_path("~/v/a.mkv", "/home/me"),
            PathBuf::from("/home/me/v/a.mkv")
        );
        assert_eq!(
            host_path("v/a.mkv", "/home/me"),
            PathBuf::from("/home/me/v/a.mkv")
        );
        assert_eq!(
            host_path("/srv/a.mkv", "/home/me"),
            PathBuf::from("/srv/a.mkv")
        );
    }
}
