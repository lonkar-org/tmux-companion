# Media from another host

Status: phases 1 to 3 built on HTTP/1.1 (2026-12-04); HTTP/2 next, `analysis-media-http.md`
Owner: tmux-companion
Author: claude
Problem: a video, a song, a photo or a PDF sits on a VM you reach through a mirror session `api@vm`. The VM has no display so looking at it means `scp` to the Mac and opening the copy, which for a 2 GB recording is the whole transfer before the first frame and no skimming until it's done. The two daemons already hold a link to each other so the Mac's player can read the file from the VM a range at a time and play it while it reads.

This is the design for that: who may start it, how the bytes travel, which app opens each kind of file on macOS and Linux, what it costs, what fails and how it says so. It builds on `design-remote-sessions.md` and uses its terms: local, host, link, bridge, mirror session and grouped session.

## Terms

- Offer: the VM telling the Mac there's a file to open, with a handle, a display name, a size and a kind.
- Handle: 16 random bytes the VM's daemon minted for one file. The only way the Mac can name a file on the VM.
- Kind: `video`, `audio`, `image` or `pdf`. The VM decides it from the extension and the file's first bytes, the Mac checks the extension again and picks the app.
- Gateway: the HTTP server the Mac's daemon runs on loopback while something is playing, answering the player's range requests from the link.

## Who may start it

Two ways in, both gated on a mirror session. A mirror session is the one place the VM knows a person is looking at it from the Mac: its pane poll already lists the grouped sessions whose `@tc-mirror` names a machine and that have a client.

1. **From the VM.** In a mirror session the prefix goes to the VM so copy mode and the `open` binding run on the VM's tmux-companion. `open` on a media file in a session whose `@tc-mirror` is set offers it to that machine instead of looking for an editor. `tmux-companion play FILE` typed in any pane of such a session does the same from a shell.
2. **From the Mac, while a mirror session to that host is open.** `tmux-companion media open vm:PATH` asks the bridge to offer `PATH`. The VM checks, at the time of the request, that a grouped session with `@tc-mirror` naming the asking machine has a client. With none, the answer is a refusal and nothing is read.

The VM mints every handle in both cases so it stays the side that decides what it serves. The Mac's request is a path to consider, the same way `sessions start api@vm` names a directory the VM then checks.

Handover (`open = "handover"`) and a plain `ssh vm` typed into a pane are out of scope for v1. Neither carries `@tc-mirror` and in a plain ssh there's no link either so the VM has no machine to offer to. See [Out of scope](#out-of-scope).

## Options

Measured against two jobs: the first frame soon, and a seek anywhere in the file without waiting for what's before it.

| Option | First frame | Seeking | Why not |
| --- | --- | --- | --- |
| `scp` or `rsync`, then open | after the whole file | local once copied | a 2 GB file at 20 MB/s is 100 s before anything plays |
| sshfs | a few sftp round trips | yes | macFUSE on the Mac is a kernel extension to install and approve, and a stalled network stalls every process touching the mount |
| mpv `sftp://` | a new ssh handshake per open | yes | needs ffmpeg built with libssh, mpv only, and QuickTime and VLC can't use it |
| a pipe into the player | soon | none | no skimming |
| `ssh -L` to an HTTP server on the VM | a second handshake | HTTP Range | a listener on the VM and a second ssh beside the link |
| HTTP Range on the Mac's loopback, bytes over the link | the player's start plus a few round trips | HTTP Range | the Mac listens on loopback, see [Security](#security) |

Every player here already buffers, reads ahead and seeks to a keyframe over HTTP Range so speaking HTTP to the player and Cap'n Proto to the VM gets all of that without writing any of it.

## Decision

The last row. The Mac's daemon serves the player over HTTP on 127.0.0.1 and fetches each range from the VM over the existing link with `Bridge.read`. Video and audio stream. Images and PDFs are fetched whole into a private directory first, because Preview, Loupe and Papers open files and not URLs, and those files are small enough that a whole fetch is the fast path anyway.

## The link

Additions at the end of `schema/link.capnp`, with the next ordinals, listed in `METHODS` so the hello says which bridge has them:

```capnp
interface SessionSink {
  # ... sessions @0, inbox @1, segments @2
  offer @3 (handle :Data, name :Text, size :UInt64, kind :Text) -> ();
}

interface Bridge {
  # ... hello @0 through ping @6
  read  @7 (handle :Data, offset :UInt64, len :UInt32) -> (data :Data);
  stat  @8 (handle :Data) -> (size :UInt64, mtime :UInt64);
  open  @9 (path :Text) -> (handle :Data, name :Text, size :UInt64, kind :Text);
}
```

`offer` reaches the Mac through the sink it handed the VM with `watch` so a VM-side open needs a link that's watching and a mirror session keeps one up. `open` is the Mac-started path and answers a refusal unless the mirror check above passes.

`read` returns at most 1 MiB. The link's reader allows 32 MiB per message (`TRAVERSAL_WORDS`) so the limit is the design's, not Cap'n Proto's.

### Sharing the link

Media rides the link that carries sessions, segments, the inbox and pings so while bytes are in flight the bar's next push waits behind them. The gateway keeps at most 2 MiB in flight per host, in 512 KiB reads, which at 10 MB/s holds a bar update back by about 200 ms. That figure is arithmetic, not a measurement. The ping allows three misses at `ping_secs` (15) before it calls the link dead so playback can't trip it.

A second ssh connection only for media would keep the bar clear of it but wouldn't be faster: OpenSSH gives each session channel the same window, about 2 MiB so one channel's throughput is about that window per round trip either way, and the second connection costs a handshake on the first open. If measurement shows the bar suffering, `media_link = "own"` on a host is the escape hatch, not the default.

### On the VM

The daemon mints a handle when `open` or `play` offers a file, recording the path, device, inode, size and mtime. The bridge resolves a handle by asking its daemon, opens the file itself, checks device and inode against the record and serves `read` with `pread` on that descriptor so a symlink swapped in after the offer is refused rather than followed. Bytes never pass through the daemon's JSON socket.

A handle dies when the grouped session it was offered from closes, when the link that carried it goes, or after `handle_ttl_secs`.

## The gateway

One server per Mac daemon, started on the first offer and stopped once no stream has been read for six hours: a paused film has to be there when it resumes.

- Bound to 127.0.0.1 on a port the OS picks. Never `0.0.0.0`, never `::`.
- URLs are `http://127.0.0.1:PORT/m/TOKEN/NAME`. `TOKEN` is the Mac's own 16 random bytes for the stream, separate from the VM's handle, and `NAME` is the sanitised display name so the player's title says something.
- GET and HEAD only, `Range` honoured with 206, `Accept-Ranges: bytes`, `Content-Length` and `Content-Type` from the kind. AVFoundation expects all of them before it'll seek and phase 1 checks which ones QuickTime actually needs.
- The `Host` header has to be `127.0.0.1:PORT`, which stops a browser tab that rebinds a name to loopback from reaching it. No CORS headers.
- A cache of the last few MiB per stream because players probe the same blocks more than once: an mkv's cues and an mp4 `moov` atom at the end of the file are read on open and again on the first seek.

### HTTP version

HTTP/2 at least, with HTTP/3 beside it if the effort allows. That's the requirement, and it's harder than it reads, so the work is split out into `docs/dev/analysis-media-http.md`.

On a plain `http://` URL each player here speaks HTTP/1.1. VLC's HTTP/2 lives in its https module and falls back to the old HTTP plugin for a cleartext origin ([VLC #16413](https://code.videolan.org/videolan/vlc/-/issues/16413)). ffmpeg has no HTTP/3 client in a release, only a proposed `http3://` protocol ([ffmpeg-devel](https://mail-archive.com/ffmpeg-devel@ffmpeg.org/msg189491.html)). Apple's stack uses HTTP/3 only after a TLS server advertises it ([TN3102](https://developer.apple.com/documentation/technotes/tn3102-http3-in-your-app.md)). So HTTP/2 to a player means TLS on loopback with a certificate the player trusts, and HTTP/3 means QUIC on top of that. The analysis answers what that costs: which players actually negotiate each version, how a loopback certificate gets trusted on macOS and Linux and what that exposes, which crates it adds to a binary that builds static for musl, and whether any of it changes the core structure of tmux-companion. A change to the core structure gets its own resolution before this design builds on it.

## Players

The VM names a kind and never an app, a URL scheme or a command. The Mac maps the kind to its own list and opens the first app on the list that's installed. Each list is configurable.

| Kind | macOS | Linux |
| --- | --- | --- |
| video | QuickTime Player for `mp4`, `m4v`, `mov`; VLC for the rest | VLC |
| audio | QuickTime Player for `m4a`, `mp3`, `aac`, `wav`, `aiff`; VLC for the rest | VLC |
| image | Preview | Loupe, then Eye of GNOME, then Gwenview, then `xdg-open` |
| pdf | Preview | Papers, then Evince, then Okular, then `xdg-open` |

- Video and audio open the gateway URL: `open -a "QuickTime Player" URL` or `open -a VLC URL` on macOS, `vlc URL` on Linux. QuickTime taking an HTTP URL from `open -a` works in practice ([example](https://gist.github.com/thiemo/18083982c1367d7b8df0ea3c4ac91273)) but nothing official says so and phase 1 checks it before anything else is built on it.
- Images and PDFs are fetched whole into `$TMPDIR/tmux-companion-media-<uid>/`, mode 0700, then opened as files. Files there older than a day go at the daemon's start.
- Loupe has been GNOME's image viewer since GNOME 45 and doesn't open PDFs, which is why PDF has its own list. Papers replaced Evince in GNOME 49, and Ubuntu 25.04 switched early so Evince stays second for older desktops. Gwenview and Okular are KDE's.

Another user can read a process's arguments on Linux, so VLC gets the URL through a 0600 playlist file instead of argv, on both systems. QuickTime Player gets it as the argument of `open -a`, which lives for as long as `open` takes to hand it over; whether another user on a Mac can read that wasn't checked.

What was built is flatter than a list per kind: one key per app, empty meaning the default for the system, and a path naming a command on either system.

```toml
[media]
player = ""                 # VLC on macOS, vlc on Linux
quicktime = ["mp4", "m4v", "mov", "m4a", "mp3", "aac", "wav", "aif", "aiff"]
image = ""                  # Preview; loupe, eog, gwenview, xdg-open
pdf = ""                    # Preview; papers, evince, okular, xdg-open
max_fetch_mb = 256
handle_ttl_secs = 21600     # on the host
```

## Opening, step by step

From the VM, a video:

1. Copy-mode `open` on the VM finds `rec.mkv`, sees `@tc-mirror = mac` on the session and asks its daemon to offer it.
2. The VM's daemon mints a handle and its bridge calls `offer` on the Mac's sink.
3. The Mac's daemon checks that one of its clients is in `api@vm` right now and that offers from `vm` are under one a second and drops the offer otherwise.
4. It starts the gateway if it isn't running, picks VLC for `mkv`, opens it on the URL and says `playing rec.mkv from vm in VLC` on the message line.
5. VLC asks for byte 0. The gateway calls `read`, answers 206 and keeps 2 MiB in flight while VLC keeps reading.

From the Mac, `tmux-companion media open vm:~/rec.mkv` is the same from step 3, with `open` on the bridge in place of steps 1 and 2.

The first frame waits for the player's own start, then the offer, the first `read` and usually one more for the tail of the file so a few round trips. That's an estimate. Phase 1 measures it.

## Security

The security of `design-remote-sessions.md` holds with one change, the loopback listener, written down here.

- **The Mac never reads a path.** It reads handles and only the VM mints them, for a file somebody opened on the VM or for a path the VM checked while a mirror session from the asking machine had a client.
- **Handles are narrow.** A handle covers a regular file only, checked against device and inode when it's read, bound to the machine it was offered to, and it dies with its mirror session, its link or its TTL.
- **The VM can't make the Mac open things.** An offer only gets acted on while one of the Mac's clients is in a mirror session to that host, at most one a second. The app comes from the Mac's config by kind. The name is cleaned like any remote string (control characters out, 255 bytes at most) and is never a path on the Mac: a fetched image is written under the private directory with a generated name and the original extension.
- **The gateway is the one listener.** It's loopback only and needs a 128-bit token, which another user doesn't see because it travels in a 0600 playlist file rather than argv. It checks `Host`, answers GET and HEAD only, and stops once no stream has been read for six hours. A process of the same user can reach it and that process could already run `ssh vm` itself.
- **A malicious file stays a risk.** A crafted file can still exploit a bug in the player's parser, the same as if it had been copied with `scp`. The manual says so in a sentence.

## Failure modes

| What happens | What a person is told |
| --- | --- |
| Offer with no client in a mirror session to that host | nothing opens; `media --print` lists it as `dropped, nobody in api@vm` |
| Mac-started open with no mirror session open | `open a session on vm first, media from vm needs one` |
| The bridge is older and lacks `read` | `vm runs tmux-companion 0.x, which can't serve media`, from the hello |
| The file changed or moved since the offer | the player's next read fails and `media --print` says `rec.mkv changed on vm` |
| The link drops mid-play | the player stalls on its buffer, the link reconnects as it does today, and the handle is gone so it's offered again from the VM |
| No app on the kind's list is installed | `no player for mkv: install VLC or set [media] video` |
| Image or PDF over the size limit | `photo.tiff is 900 MB, over the limit of N for a whole fetch` |

## Accessibility

The job: play, view or read a file that lives on another host, from the Mac.

- `tmux-companion media --print` is the source of truth. One line per stream in the order they started, `rec.mkv, 1.2 GB, from vm, playing in VLC`, with dropped and failed offers saying why in words. `media stop NAME` ends one.
- Focus moves to another app so every open is announced on the message line first, `playing rec.mkv from vm in VLC`, and a dropped offer is announced too so pressing `open` on the VM never does nothing silently.
- The players are outside tmux-companion. QuickTime Player and Preview are Apple's own and speak to VoiceOver. How far VLC's controls work with VoiceOver and with Orca hasn't been checked. Whatever the apps can't do is their limit and the manual's entry says `a11y: limited` with a sentence on it.

- Audio may want no window at all: VLC's ncurses interface in a pocket pane is keyboard-driven and its lines can be read.

- Nothing here is timed for a person: the six-hour gateway stop and the handle TTL never cut off a stream that's being read.

## Cost under a capped CPU

- Nothing runs until an offer. No new loop, no new poll: offers ride the `watch` stream that's already up for the mirror session.
- While playing: the gateway's task on the Mac, the bridge's reads on the VM, and one player. No process per range, no process per chunk.
- No picker changes in v1 so rules 1 to 3 of the capped-CPU design don't come in. `scripts/bench-capped.py` gets the gateway: time from offer to first byte served, and seek to byte served, over the fake host at load 0 and 32, with the bar's push delay while a stream reads.

## Testing

- Unit: kind from extension and magic bytes, name cleaning, Range parsing (single range, suffix `bytes=-N`, open-ended, out of bounds to 416), the `Host` check, the token check, handle expiry.
- Link: `read` and `stat` over the `sh -c` fake host, a handle whose file was swapped for a symlink, an older bridge answering `unimplemented`.
- Gateway: curl with Range against a fake host, and the e2e suite drives an offer from a grouped session through to a 206.
- The players can't run in CI so `just media-check` opens one file of each kind on this machine by hand, through QuickTime, VLC and Preview.

## Phases

1. `read`, `stat`, handles on the VM, the gateway and `play FILE`. QuickTime and VLC on a URL checked on a real Mac first.
2. Copy-mode `open` on the VM offers media. Images and PDFs fetched whole into Preview.
3. `media open vm:PATH` from the Mac, behind the mirror-session check.
4. Linux players: VLC, Loupe and Papers with their fallbacks.

## Out of scope

- **Handover and plain ssh.** A client handed over to the VM's tmux, or an `ssh vm` typed into a local pane, has no `@tc-mirror` session and in the second case no link so there's nobody for the VM to offer to. Handover could carry it later if the handed-over session is marked the way a grouped one is.
- **Writing.** Nothing is uploaded, edited or saved back to the VM.
- **Transcoding.** The VM sends the file's own bytes. A format no app on the list can play is the app's limit, said as such.
- **Thumbnails and scrub previews.** A player that builds them reads the whole file, which over the link is the whole transfer this design avoids.
- **The VM reaching back** to open a Mac file on the VM.

## Open questions

What's built stands until one of these is answered.

- Whether an open started from the Mac should also be limited to directories the VM's `[media]` config names. Today an open mirror session is enough.
- Whether six hours is right for `handle_ttl_secs` and 256 MB for `max_fetch_mb`.
- Whether the QuickTime extension list is the right one, or QuickTime should be tried first and VLC take what it refuses.
- Whether another user on the Mac can read the URL in `open`'s arguments in the moment it runs. It wasn't checked.
- How VLC's controls work with VoiceOver on the Mac and Orca on Linux. Neither was tried, so the manual says `a11y: limited`.
- Whether audio should be able to play in a pocket pane through VLC's ncurses interface.
- The budgets for offer to first byte and for seek to byte at load 32. `scripts/bench-capped.py` has no media entries yet.
