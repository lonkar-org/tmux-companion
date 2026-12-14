# HTTP/2 and HTTP/3 for the media gateway

Status: analysis; the gateway is built on HTTP/1.1 and HTTP/2 comes after it, see [Decisions](#decisions)
Owner: tmux-companion
Author: claude
Problem: `design-remote-media.md` serves media to a local player from a loopback gateway and the requirement is that the gateway speaks HTTP/2 at least and HTTP/3 too if the effort is reasonable. No player here speaks HTTP/2 on a cleartext URL so meeting it means TLS on loopback with a certificate the player trusts. This is what each player actually negotiates, what trusting a loopback certificate takes and exposes, what HTTP/3 would buy, and which of it changes tmux-companion's core structure rather than adding to it.

Measured on one Intel Mac running macOS 26.7.3 on 2026-12-04, with a throwaway prototype in a scratch directory that isn't in the repository. Every number below says how it was taken. Anything not measured has a link, and anything with neither says `unverified`.

## Terms

- Gateway: the loopback HTTP server from `design-remote-media.md`.
- ALPN: the TLS extension a client uses to offer `h2`, `http/1.1` or `h3`. A server picks one from the list or the connection is HTTP/1.1.
- h2c: HTTP/2 without TLS, either by prior knowledge (the client opens with the HTTP/2 preface) or by an `Upgrade: h2c` header on an HTTP/1.1 request.
- Trust setting: on macOS, a certificate in a keychain plus a record saying what it's trusted for. Without the record a certificate in a keychain is trusted for nothing.
- The prototype: hyper 1.13 with hyper-util's `auto` builder (HTTP/1.1 and HTTP/2 on one port, h2c prior knowledge included), tokio-rustls 0.26 over rustls 0.23.48, a self-signed certificate from rcgen 0.14 for `127.0.0.1` and `localhost`, and in one build quinn 0.11 with h3 0.0.8 on UDP at the same port number with an `Alt-Svc` header. It logs each TLS ClientHello's ALPN list before the handshake so a client that fails trust still shows what it offered.

## What each player negotiates

Each client opened a 20 s H.264 and AAC mp4 made with ffmpeg, first over `http://127.0.0.1:PORT/...` and then over `https://127.0.0.1:PORT/...`, with the prototype logging the HTTP version of every request and the ALPN of every ClientHello.

| Client | Cleartext `http://` | ALPN offered over TLS | TLS stack and trust store | HTTP/3 |
| --- | --- | --- | --- | --- |
| AVFoundation (`AVURLAsset` from a Swift script), user agent `AppleCoreMedia/1.0.0` | HTTP/1.1, no `Upgrade`, no preface | `h2`, `http/1.1` | Apple's, the keychain's trust settings | not seen; see [HTTP/3](#http3) |
| VLC 3.0.24 on macOS (`-I dummy`) | HTTP/1.1 | none, TLS 1.2 | Secure Transport, the keychain's trust settings | no |
| VLC 3.x on Linux | HTTP/1.1 (from source) | `h2`, `http/1.1` (from source) | GnuTLS: the system store, or a directory given with `--gnutls-dir-trust` | no |
| ffmpeg 9.0.1 (`ffprobe`, Homebrew, OpenSSL) | HTTP/1.1 | none | OpenSSL with its own CA file; fails an untrusted certificate by default | no |
| curl 8.7.1 (macOS's, as a reference) | HTTP/1.1; `--http2-prior-knowledge` gives 2; `--http2` sends `Upgrade: h2c` and stays on 1.1 | `h2`, `http/1.1` | Secure Transport, or `--cacert` | not in this build |
| URLSession (Swift script, trust accepted in its delegate) | not tried | `h2`, `http/1.1`, then `h2` on each request | Apple's | yes, with `assumesHTTP3Capable` set; not from `Alt-Svc` |

What the rows rest on:

- **AVFoundation** offered `h2` and `http/1.1`, then dropped the connection when trust failed and it didn't try again without ALPN. It's the only client in that run with that list, which is how the line is told apart from curl's. QuickTime Player itself wasn't run. That it negotiates what AVFoundation negotiates is the likely reading and unverified.
- **VLC 3 on macOS** has two TLS client modules and picks `securetransport` (priority 2) over `gnutls` (priority 1). Its log said `Ignoring ALPN request due to lack of support in the backend`, the server saw no ALPN and TLS 1.2 and the certificate failed with `cerfificate verification failed, result is 5`. The source says the same: ALPN is missing from Secure Transport in [3.0.x](https://raw.githubusercontent.com/videolan/vlc/3.0.x/modules/misc/securetransport.c) and present on [master](https://raw.githubusercontent.com/videolan/vlc/master/modules/misc/securetransport.c), which is VLC 4. VLC 3 on macOS can't do HTTP/2 to any server. `VLC -H --advanced` lists no option that picks the TLS module.
- **VLC 4** has ALPN in Secure Transport on master. I found no stable 4.0 release on 2026-12-04 so nobody's default VLC uses it yet (unverified beyond a search).
- **VLC on any platform** asks only for `http/1.1` on a cleartext URL: its connection manager calls `vlc_h1_request` for `http://` and offers `{ "h2", "http/1.1" }` only for `https://` ([connmgr.c](https://raw.githubusercontent.com/videolan/vlc/3.0.x/modules/access/http/connmgr.c)). That matches [#16413](https://code.videolan.org/videolan/vlc/-/issues/16413), which the main design cites. GnuTLS sets ALPN from that list ([gnutls.c](https://raw.githubusercontent.com/videolan/vlc/3.0.x/modules/misc/gnutls.c)), so VLC 3 on Linux would negotiate `h2` over TLS (from source, not run).
- **VLC's certificate prompt.** An untrusted certificate gives an `Insecure site` dialog with `Accept certificate temporarily` in the Secure Transport module, and `Accept 24 hours` or `Accept permanently` in the GnuTLS one (same source files). Under `-I dummy` there's no dialog and the open fails. In the Mac GUI it's a modal question a person has to answer before anything plays.
- **ffmpeg** sent no ALPN at all and spoke HTTP/1.1 over TLS once `-ca_file` named the certificate. mpv plays network URLs through ffmpeg's protocols so it's expected to behave the same (unverified: mpv isn't installed here).
- **No client sent SNI.** Every ClientHello had no server name because the URL's host is an IP literal. The certificate has to carry `IP:127.0.0.1` in its subject alternative names and the URL has to use `127.0.0.1`, not `localhost`.

So on the players the main design names, over TLS:

- QuickTime Player on macOS: HTTP/2, if it behaves like AVFoundation and trusts the certificate.
- VLC on macOS: HTTP/1.1 over TLS 1.2, and only once the keychain trusts the certificate.
- VLC on Linux: HTTP/2, trusting the certificate through a flag on its command line.
- Nothing on the list: HTTP/3.

"HTTP/2 at least" can't mean "HTTP/2 only". VLC is the macOS player for every extension QuickTime doesn't take and refusing HTTP/1.1 would stop `mkv` playing on a Mac. The gateway has to answer HTTP/1.1 beside HTTP/2, which hyper-util's `auto` builder does on one port with one service function.

## What HTTP/2 buys a player here

Nothing in this analysis measured a playback gain from HTTP/2. Over cleartext AVFoundation opened two connections for one asset, a 2-byte probe and then the full range and ffmpeg and VLC each opened two, the second for a seek to byte 48. HTTP/2 would carry those on one connection. The bottleneck is the link to the VM, with 2 MiB in flight so whether one connection or two to loopback makes a difference a person notices is unmeasured.

## Trusting a loopback certificate

### The options

| Option | What gets trusted | Rotation | If its private key leaks |
| --- | --- | --- | --- |
| A. One self-signed leaf | a certificate for `IP:127.0.0.1` and `DNS:localhost`, `CA:FALSE`, trusted for SSL only | a new leaf is a new trust setting so a new password dialog | someone can pass as `127.0.0.1` and `localhost` to this user's apps, which already requires running code on the machine to answer on loopback |
| B. A name-constrained CA | a CA whose `nameConstraints` permit only `IP:127.0.0.1/32` and `DNS:localhost`, trusted for SSL only | the gateway issues new leaves from the kept CA key with no dialog | the same as A for as long as the constraint is honoured, since any leaf it signs is good only for loopback |
| C. An unconstrained local CA, mkcert's shape | a CA trusted for every name, installed in the System keychain with sudo | as B | someone can pass as any site to this user, which mkcert's README spells out: the key "gives complete power to intercept secure requests from your machine" ([mkcert](https://raw.githubusercontent.com/FiloSottile/mkcert/master/README.md)) |

C is out. It's the right tool for a web developer who wants `https://myapp.test` and it's the wrong exposure for a media player.

**macOS honours `nameConstraints`**, measured with `security verify-cert -c LEAF -r CA -p ssl -s NAME`, where `-r` makes the CA the anchor for that one evaluation and nothing goes into a keychain. A CA constrained to `IP:127.0.0.1/32` and `DNS:localhost` passed leaves for `127.0.0.1` and `localhost` and failed one for `example.com` with `CSSMERR_TP_INVALID_CERTIFICATE`, while an unconstrained CA passed the same `example.com` leaf. OpenSSL 3 failed it too, with `permitted subtree violation`. That a constraint in an anchor installed in a keychain goes through the same evaluation is likely and unverified.

**Apple's certificate rules apply to a private certificate as well.** "All TLS server certificates" need a SAN, a SHA-2 signature, an `id-kp-serverAuth` extended key usage and at most 825 days of validity if issued after 1 July 2019 ([Apple](https://support.apple.com/en-us/103769)). The 398-day limit doesn't touch "certificates issued from user-added or administrator-added Root CAs" ([Apple](https://support.apple.com/en-us/102028)). Measured with `security verify-cert` and a self-signed P-256 leaf as its own anchor: 800 days passed and 900 days failed with `CSSMERR_TP_CERT_SUSPENDED`. rcgen's default certificate, valid from 1975 to 4096, passed because its `notBefore` predates the rule, which is a quirk to stay away from rather than a design. The gateway's leaf gets an explicit validity under 825 days, `serverAuth` and both SANs.

### Installing it on macOS

`security add-trusted-cert` writes a trust setting. Its manual on this machine says: "When modifying per-user Trust Settings, user authentication is required via an authentication dialog. When modifying admin Trust Settings, the process must be running as root or admin authentication is required." `-p ssl` limits the trust to SSL and `-r trustRoot` is the default result. Apple's DTS says there's no supported way for an app to trust a root without the user: "the system trust store is under the control of the user" ([Apple Developer Forums](https://developer.apple.com/forums/thread/793566?answerId=849631022)).

So the smallest install is the user domain, one dialog for the login password, no sudo:

```sh
security add-trusted-cert -p ssl -k ~/Library/Keychains/login.keychain-db CERT
```

That command wasn't run here, by instruction so the dialog's wording and whether AVFoundation and VLC's Secure Transport then accept the certificate are unverified. Both evaluate through the Security framework, AVFoundation per the run above and VLC through `SecTrustEvaluate` in its source, which is why they're expected to read the user domain.

mkcert goes further: `security add-trusted-cert -d -k /Library/Keychains/System.keychain` under sudo, then rewrites the trust settings to name `sslServer` and `basicX509` ([truststore_darwin.go](https://raw.githubusercontent.com/FiloSottile/mkcert/master/truststore_darwin.go)). Nothing here needs the admin domain.

The install fits how `setup` already works: it shows the lines, copies them and offers to apply them with no as the default. This would be the first setup item that changes the system's security state rather than a file tmux-companion owns, and it's the person who runs it.

### Installing it on Linux

Only VLC uses the gateway on Linux and it takes `--gnutls-dir-trust DIR`, "Trust the root certificates of Certificate Authorities stored in the specified directory" (`VLC -H --advanced` here; the same option is in the 3.0.x [source](https://raw.githubusercontent.com/videolan/vlc/3.0.x/modules/misc/gnutls.c)). The gateway already launches VLC so it can pass its own CA's directory and touch no store at all: no `update-ca-certificates`, no p11-kit anchor, no root. Whether VLC on Linux takes a P-256 CA from that directory and negotiates `h2` with it is unverified, since nothing here ran VLC on Linux.

The system stores (`update-ca-certificates` on Debian and Ubuntu, `update-ca-trust` on Fedora) need root and trust the CA for every program (unverified beyond common knowledge). They're the fallback if `--gnutls-dir-trust` doesn't work.

### What a screen reader and a keyboard meet

- The macOS authentication dialog is Apple's own SecurityAgent window. That VoiceOver reads it and that it takes the password and Return from the keyboard is likely and unverified. It does move focus to another window so the step says what's coming on the message line first: `macOS will ask for your login password to trust the media certificate`.
- VLC's `Insecure site` dialog is the trap. A person who meets it hasn't got the certificate trusted, has to decide about a certificate warning they didn't expect and in the Mac GUI the question blocks playback. The gateway should never hand VLC an `https://` URL it can't trust: `doctor` checks trust and an open without it says `the media certificate isn't trusted: run tmux-companion setup` and doesn't launch the player.
- Nothing here is timed. Rotation, if B is chosen, happens without a dialog. With A it's a dialog again every 800 days or so, announced the same way.

## HTTP/3

**Server side.** quinn 0.11 with h3 0.0.8 and h3-quinn 0.0.10 built and served HTTP/3 on loopback UDP in the prototype, about 40 lines beside the TCP server. h3's README calls it "still very experimental" and says "the API could change as we continue to explore" ([h3](https://raw.githubusercontent.com/hyperium/h3/master/README.md)). Its 0.0.x versions already changed shape: 0.0.8's `accept` returns a request resolver. Loopback UDP worked with no special setup on macOS.

**Clients.** URLSession used `h3` to the prototype on every request once `assumesHTTP3Capable` was set so Apple's stack does QUIC to `127.0.0.1`. Without that flag it stayed on `h2` for three requests in a row in one ephemeral session, each answer carrying `Alt-Svc: h3=":PORT"; ma=3600`. Apple's note says discovery is through a DNS HTTPS record or `Alt-Svc` and suggests running the transaction again ([TN3102](https://developer.apple.com/documentation/technotes/tn3102-http3-in-your-app.md)). There's no DNS record for an IP literal and three runs weren't enough here. AVFoundation has no `assumesHTTP3Capable` to set from the outside and whether it follows `Alt-Svc` to a loopback QUIC server is unverified because its connection never got past trust. VLC 3 has no QUIC client in its HTTP access (from the 3.0.x connection manager above). ffmpeg has only a proposed `http3://` protocol ([ffmpeg-devel](https://mail-archive.com/ffmpeg-devel@ffmpeg.org/msg189491.html)), and this curl build has none.

**Cost.** One more listener, a UDP socket, on the same port number. About 1.4 MB of binary (below). Another experimental dependency whose API moves and an HTTP/3 path no player on the list exercises so nothing would catch it breaking.

HTTP/3 isn't worth doing now. Its one plausible client is QuickTime Player, through AVFoundation, which hasn't been seen to use it and the transport it improves on is a loopback socket with no loss to recover from. It's worth one check in phase 1, once a trusted certificate exists anyway: serve `Alt-Svc` to QuickTime Player and watch the UDP port. If AVFoundation never comes, HTTP/3 is never.

## Structural impact on tmux-companion

### Crates and the build

tmux-companion has no HTTP crate today. The prototype's sizes, built with `cargo build --release` (the default profile, which strips debug info) on x86_64-apple-darwin with rustc 1.98.0, each a feature set of the same program:

| Build | Bytes | Added |
| --- | ---: | ---: |
| tokio only, binding a listener | 852,008 | |
| plus hyper and hyper-util, HTTP/1.1 and HTTP/2 | 2,296,000 | 1,443,992 over tokio |
| plus tokio-rustls, rustls and rcgen on ring | 4,019,808 | 1,723,808 over hyper |
| the same on aws-lc-rs instead of ring | 6,371,140 | 4,075,140 over hyper |
| ring plus quinn, h3 and h3-quinn | 5,386,376 | 1,366,568 over ring |

These are deltas in a small program. In tmux-companion, which already has tokio and futures, the additions should be close to the deltas, but that wasn't measured. cargo's MSRV-aware resolver picked every one of these versions under the repository's `rust-version` of 1.95.

The crypto backend is where the build changes:

- **ring and aws-lc-rs both compile C.** Built the way `scripts/build-linux.sh` builds the static Linux binary on a Mac (rustup's toolchain, rust-lld, no C toolchain for Linux), tokio alone built and ring failed with `failed to find tool "x86_64-linux-musl-gcc"`. With `CC=clang` ring failed again, on `'stddef.h' file not found`, since there's no musl sysroot here. aws-lc-sys failed the same way as ring. That script's header says it works "with no Docker and no C toolchain for Linux", and `release.yml` says "the crate has no C dependencies, which is what makes a static link available". Both stop being true.
- **CI would probably still build.** The release's musl jobs run on native x86_64 and arm64 Ubuntu runners with `musl-tools`, which gives `musl-gcc`, and ring builds with that in the usual case. Unverified: this wasn't run in CI.
- **crates.io.** `cargo install tmux-companion` would need a C compiler for ring. A Mac with the command line tools has one and so does most of Linux.
- **brew.** The tap's formula takes the release's binaries and checksums (`scripts/update-formula.sh`) so it doesn't build anything and isn't affected.
- **A pure-Rust backend exists.** `rustls-graviola` 0.4.0 cross-built for `x86_64-unknown-linux-musl` with the same rust-lld setup and nothing else. Its README says "no C compiler, assembler or other tooling needed: just the Rust compiler", that it's for aarch64 and x86_64 only, that x86_64 needs AES, AVX2, ADX and BMI2 among others and "this project is very new so exercise due caution" ([graviola](https://raw.githubusercontent.com/ctz/graviola/main/README.md)). An Intel Mac whose CPU lacks ADX would be left out; which supported Macs those are is unverified. rcgen signs with ring or aws-lc-rs so with graviola the certificate would be signed through rcgen's own signing-key trait or by a pure-Rust P-256 crate. Not prototyped.

### TLS on a capped CPU

Measured by serving a 1 GiB file of random bytes once to curl on loopback, one fresh server per run, two runs each, the server's own CPU from `getrusage` when it exited. curl's own work isn't counted.

| Path | Server CPU per GiB, user plus system | curl's wall time |
| --- | ---: | ---: |
| cleartext HTTP/1.1 | 0.50 s, 0.51 s | 0.43 s, 0.44 s |
| TLS 1.3, HTTP/1.1, ring | 0.83 s, 0.87 s | 1.24 s, 1.26 s |
| TLS 1.3, HTTP/2, ring | 1.09 s, 1.08 s | 1.56 s, 1.52 s |
| TLS 1.3, HTTP/2, aws-lc-rs | 1.14 s, 1.14 s | 1.55 s, 1.54 s |

TLS with HTTP/2 took the gateway's CPU per GiB from 0.50 s to 1.09 s, on a CPU with AES instructions and no load. At the 10 MB/s the main design uses for its arithmetic that works out to 1% of one core while a stream reads and the player pays something similar again to decrypt (not measured). Neither was measured under `just bench-capped` load 32. The link's own cost per byte, Cap'n Proto and the ssh process, wasn't measured either so how TLS compares with it is open. The bench entry the main design asks for under capped-CPU rule 6 should run with TLS on.

### Reaching the link's threads

Each host's link runs on its own thread with a current-thread runtime and a `LocalSet`, because Cap'n Proto's RPC isn't `Send` (`src/link/manager.rs`). Today the daemon asks a link for something by marking a field on `ServerState`, ringing `Control::wake` and reading the answer back from state later, which is how `ask_dirs` and `dirs_answer` work. That shape doesn't fit a stream of range reads.

The gateway needs a request channel per host: a `tokio::sync::mpsc` sender kept beside `Control`, carrying the handle, offset, length and a `oneshot` sender for the bytes or the reason. The host thread drains it and `spawn_local`s each `Bridge.read`. tokio's channels work across runtimes and `Bytes` is `Send`, so nothing about the link's threading changes. This is needed for any HTTP version, HTTP/1.1 included. It's an addition to `manager.rs`, not a change to its structure.

### The certificate's lifecycle

- Generated by the daemon or by `setup`: P-256, under 825 days, `serverAuth`, `IP:127.0.0.1` and `DNS:localhost`. Kept in the state directory under `media-tls/`, mode 0700, the key 0600.
- Installed by the person through a `setup` item, as above. Never by the daemon on its own.
- `doctor` gets one line. On macOS `security verify-cert -c CERT -p ssl -s 127.0.0.1` without `-r` evaluates against the keychain's trust settings and says whether the players will accept it (the command is from its manual; this use of it wasn't run against an installed certificate). On Linux it checks the directory VLC is pointed at. One process, only when `doctor` runs.
- Rotated 30 days before it expires. With option A that's a dialog, announced first. With B it's silent.
- A new daemon binary doesn't touch any of it.

### Testing TLS in CI

None of it needs a trust store. A test generates a certificate into a temp directory, starts the gateway on it and connects with a rustls client given that certificate as its only root, checking ALPN `h2` and `http/1.1`, a 206 over each, and `Host` and the token. curl with `--cacert` did the same in the prototype. `security verify-cert -r` checks the generated certificate against Apple's rules on the macOS runner, with nothing installed. The players can't run in CI, which the main design already says. `just media-check` grows a TLS line per player.

### The library surface

The gateway is a new module and stays `#[doc(hidden)]` like every new one. No rustls, hyper or quinn type appears in a visible signature. Nothing visible changes, so there's no semver consequence.

### "Nothing on the Mac listens"

`design-remote-sessions.md` says nothing on the Mac listens. The HTTP/1.1 gateway in the main design is already the exception and says so in its security section. TLS doesn't add a listener. It does put a private key on disk that some of the user's own apps trust, for loopback only under A or B. It also adds a defence: a browser tab that rebinds a name to `127.0.0.1` now fails the TLS name check before the `Host` check is even reached. HTTP/3 would add a second listener, a UDP socket.

### Which of these are core-structure changes

Each of these needs its own resolution before the media design builds on it:

1. **A C compiler in the build**, if the backend is ring or aws-lc-rs. The static Linux build stops being buildable from a Mac with `just build-linux` as it is, and the "no C dependencies" property the release workflow leans on goes. graviola avoids it at the price of a very new crate and an x86_64 CPU floor.
2. **Changing the system's trust settings**, even in the user domain and even run by the person. Nothing tmux-companion does today asks for a password or changes how other programs verify TLS.
3. **A long-lived private key** in the state directory that other programs trust. There's no secret of that kind in the tool today.

The rest are additions: hyper as the gateway's HTTP server (HTTP/1.1 needs a server too), the per-host request channel (needed for any version), the `doctor` line, the CI tests, the hidden module, and HTTP/3's UDP listener if it's ever built.

## Recommendation

The smallest design that meets "HTTP/2 at least":

- One gateway on hyper-util's `auto` builder behind rustls, ALPN `h2` and `http/1.1`, one service function for both.
- A name-constrained CA (B) for `127.0.0.1/32` and `localhost`, its key in the state directory, issuing a leaf the gateway serves. On macOS it's trusted for SSL in the user domain through a `setup` item the person runs, with one announced password dialog. On Linux it's passed to VLC with `--gnutls-dir-trust`, and no store is touched.
- An open whose player won't trust the certificate refuses with a sentence and never launches the player into VLC's `Insecure site` dialog.
- What players negotiate: QuickTime Player HTTP/2 (if it behaves like AVFoundation), VLC on Linux HTTP/2, VLC on macOS HTTP/1.1 over TLS until VLC 4 ships.

If B is turned down, A is the same with one dialog per rotation and no CA key kept.

HTTP/3 adds nothing to any player on the list today. It costs a UDP listener, about 1.4 MB and an experimental crate. One phase 1 check decides it: `Alt-Svc` to QuickTime Player.

Effort, as rough estimates for one person who knows the code, not measurements:

| Part | Estimate |
| --- | --- |
| The per-host read channel and the HTTP/1.1 gateway (the main design's own phase 1, any version) | 2 to 3 days |
| HTTP/2 on top: rustls, ALPN, the `auto` builder | half a day |
| The certificate: generation, storage, rotation, the `setup` item, the `doctor` line, the Linux VLC flag | 2 to 3 days |
| CI tests for TLS end to end, the manual, CHANGELOG | 1 day |
| The build decision carried out: a musl toolchain in `build-linux.sh`, or graviola with its own signing | half a day to 2 days |
| HTTP/3 beside it, with Range, tests and a way to exercise it | 2 to 4 days, plus following h3's API changes |

## Decisions

- HTTP/1.1 ships first and HTTP/2 follows as its own change, carrying the three core-structure changes above.
- ring is the crypto backend, so the static Linux build needs a C compiler for musl.
- Option B, the name-constrained CA, so there's no dialog after the first.
- VLC on macOS gets a cleartext HTTP/1.1 URL and skips TLS.

Still open:

- What HTTP/2 is wanted for besides playback speed, which this analysis measured no gain in.
- HTTP/3. The recommendation above is to drop it unless QuickTime Player is seen using it.
- Whether the certificate is made at the first open or only from `setup`.
- How the `add-trusted-cert` dialog reads with VoiceOver. It wasn't tried.
- Whether the prototype's probe of the players becomes a script under `scripts/`.
