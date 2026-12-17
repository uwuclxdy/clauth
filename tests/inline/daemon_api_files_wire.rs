//! `POST /api/v1/files` over a real TLS connection: what is decided before the
//! body is read, what a client still sending receives, and how long a body may
//! take. The store itself is `daemon_api_files.rs`.

#![cfg(unix)]

use super::super::{Limits, prepare, serve_connection, serve_prepared, tls};
use super::*;

use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Instant;

use crate::daemon::api::devices::{Tier, seed_for_tests};
use crate::daemon::api::tests::{SERVER_NAME, client_config, generate_chain};
use crate::logline::LogLines;
use crate::testutil::{HomeSandbox, hold_rotation_lock, hold_state_flock, set_mtime};

const PHONE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const TABLET: &str = "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789";
const MIB: usize = 1_048_576;

const CONTROL_REQUIRED: &str = "this device is paired view-only; this needs a device paired with \
                                `clauth devices pair <name> --control` on the host";
const ORIGIN_NOT_ALLOWED: &str = "this page's origin is not in `[serve] app_origins` in \
                                  profiles.toml on the host";

/// A sandboxed daemon with a control device `phone` and a view device
/// `tablet`, and a listener its connections are accepted off.
struct Wire {
    home: HomeSandbox,
    _certs: tempfile::TempDir,
    ctx: Arc<ApiContext>,
    listener: TcpListener,
    port: u16,
    server_tls: Arc<rustls::ServerConfig>,
    client_tls: Arc<rustls::ClientConfig>,
    lines: LogLines,
    /// Connections served to their end.
    ended: AtomicUsize,
}

/// `None` when openssl cannot produce a certificate here.
fn wire() -> Option<Wire> {
    wire_with(|_| {})
}

/// [`wire`] over a store `adjust` has changed. The disk always has room unless
/// it says otherwise.
fn wire_with(adjust: impl FnOnce(&mut Store)) -> Option<Wire> {
    let certs = tempfile::tempdir().expect("tempdir");
    let (paths, ca) = generate_chain(certs.path()).expect("fixture")?;
    let server_tls = tls::server_config_from(&paths).expect("server config");
    let client_tls = client_config(&ca)?;

    let home = HomeSandbox::new();
    let dir = clauth_dir().expect("clauth dir");
    mkdir_700(&dir).expect("make ~/.clauth");
    seed_for_tests("phone", Tier::Control, PHONE).expect("pair the phone");
    seed_for_tests("tablet", Tier::View, TABLET).expect("pair the tablet");
    let mut store = Store::default();
    store.disk.free = Box::new(|_| Ok(u64::MAX));
    adjust(&mut store);
    let mut ctx = ApiContext::for_tests(
        empty_config(),
        dir.join("status.json"),
        None,
        crate::daemon::api::panes::absent_probe(),
    );
    Arc::get_mut(&mut ctx).expect("not shared yet").uploads = Arc::new(store);

    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind");
    let port = listener.local_addr().expect("addr").port();
    Some(Wire {
        home,
        _certs: certs,
        ctx,
        listener,
        port,
        server_tls,
        client_tls,
        lines: LogLines::new(),
        ended: AtomicUsize::new(0),
    })
}

fn empty_config() -> crate::profile::ConfigHandle {
    Arc::new(RankedMutex::new(crate::profile::AppConfig {
        state: crate::profile::AppState::default(),
        profiles: Vec::new(),
    }))
}

impl Wire {
    /// Run `clients` against a server taking `connections`, each on a thread of
    /// its own under `limits`.
    fn serving(&self, limits: Limits, connections: usize, clients: impl FnOnce()) {
        std::thread::scope(|scope| {
            scope.spawn(move || {
                self.listener.set_nonblocking(true).expect("nonblocking");
                for _ in 0..connections {
                    // Bounded, so a client that died before connecting fails
                    // the test instead of hanging it.
                    let deadline = Instant::now() + Duration::from_secs(60);
                    let (stream, peer) = loop {
                        match self.listener.accept() {
                            Ok(accepted) => break accepted,
                            Err(_) if Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => return,
                        }
                    };
                    stream.set_nonblocking(false).expect("blocking");
                    scope.spawn(move || {
                        let _capture = self.lines.capture_here();
                        serve_connection(stream, peer, &self.server_tls, &self.ctx, limits);
                        self.ended.fetch_add(1, Ordering::SeqCst);
                    });
                }
            });
            clients();
        });
    }

    fn connect(&self) -> Client {
        let name = rustls::pki_types::ServerName::try_from(SERVER_NAME).expect("a name");
        let conn = rustls::ClientConnection::new(Arc::clone(&self.client_tls), name)
            .expect("a client session");
        let socket = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        socket
            .set_read_timeout(Some(Duration::from_secs(60)))
            .expect("read timeout");
        socket
            .set_write_timeout(Some(Duration::from_secs(60)))
            .expect("write timeout");
        Client(rustls::StreamOwned::new(conn, socket))
    }

    fn files(&self) -> PathBuf {
        self.home.home().join(".clauth").join("files")
    }

    fn set(&self, serve: &str) {
        std::fs::write(
            self.home.home().join(".clauth").join("profiles.toml"),
            format!("profiles = []\n\n{serve}\n"),
        )
        .expect("write profiles.toml");
    }

    /// What lies in the store, and what its ledger counts.
    fn is_empty(&self) -> bool {
        let on_disk = std::fs::read_dir(self.files()).map_or(0, Iterator::count);
        let ledger = self.ctx.uploads.ledger();
        on_disk == 0 && ledger.kept.is_empty() && ledger.running.is_empty()
    }

    /// Each upload's line, past the peer's address.
    fn upload_lines(&self) -> Vec<String> {
        self.lines
            .snapshot()
            .iter()
            .filter_map(|line| {
                let (_, rest) = line.split_once("clauth api: 127.0.0.1:")?;
                let (_, rest) = rest.split_once(' ')?;
                rest.contains("/files").then(|| rest.to_string())
            })
            .collect()
    }

    fn wait_ended(&self, connections: usize, within: Duration) {
        let deadline = Instant::now() + within;
        while self.ended.load(Ordering::SeqCst) < connections {
            assert!(
                Instant::now() < deadline,
                "a connection outlived {within:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

struct Client(rustls::StreamOwned<rustls::ClientConnection, TcpStream>);

impl Client {
    fn send(&mut self, bytes: &[u8]) {
        self.0
            .write_all(bytes)
            .expect("the server takes every byte");
        self.0.flush().expect("flush");
    }

    /// One whole answer: its status, its head and its body.
    fn recv(&mut self) -> (u16, String, serde_json::Value) {
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut byte = [0u8];
            self.0.read_exact(&mut byte).expect("an answer's head");
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).expect("a text head");
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .expect("a length")
            .parse()
            .expect("a number");
        let mut body = vec![0u8; length];
        self.0.read_exact(&mut body).expect("the whole body");
        let status = head
            .split(' ')
            .nth(1)
            .expect("a status")
            .parse()
            .expect("a number");
        (status, head, serde_json::from_slice(&body).expect("JSON"))
    }
}

/// An upload's head: `headers` is whole lines, the bearer's included.
fn post(query: &str, token: &str, headers: &str) -> Vec<u8> {
    format!(
        "POST /api/v1/files{query} HTTP/1.1\r\nHost: {SERVER_NAME}\r\n\
         Authorization: Bearer {token}\r\n{headers}\r\n"
    )
    .into_bytes()
}

fn refusal(code: &str, reason: &str) -> serde_json::Value {
    serde_json::json!({"ok": false, "error": code, "reason": reason, "notice": null})
}

fn bare(code: &str) -> serde_json::Value {
    serde_json::json!({"ok": false, "error": code, "notice": null})
}

/// Not one byte of these bodies is sent, so an answer is the head's alone.
#[test]
fn the_head_alone_decides_an_upload() {
    let Some(wire) = wire() else {
        return;
    };
    wire.set("[serve]\napp_origins = [\"https://app.example.com\"]");
    let big = "Content-Length: 41943040\r\n";
    let anonymous = |path: &str, headers: &str| {
        format!("POST {path} HTTP/1.1\r\nHost: {SERVER_NAME}\r\n{headers}\r\n").into_bytes()
    };
    let cases = [
        (
            anonymous("/api/v1/files?name=a", big),
            401,
            bare("unauthorized"),
        ),
        (
            // An unpaired peer learns nothing about the length or the name.
            anonymous("/api/v1/files", "Transfer-Encoding: chunked\r\n"),
            401,
            bare("unauthorized"),
        ),
        (
            post("?name=a", &"f".repeat(64), big),
            401,
            bare("unauthorized"),
        ),
        (
            post("?name=a", TABLET, big),
            403,
            refusal("control_required", CONTROL_REQUIRED),
        ),
        (
            post(
                "?name=a",
                PHONE,
                &format!("Origin: https://evil.example.com\r\n{big}"),
            ),
            403,
            refusal("origin_not_allowed", ORIGIN_NOT_ALLOWED),
        ),
        (post("?name=a", PHONE, ""), 411, bare("length_required")),
        (
            post("?name=a", PHONE, big),
            413,
            refusal("payload_too_large", "that file is over the limit of 30 MB"),
        ),
        (
            post("?name=..", PHONE, "Content-Length: 9\r\n"),
            400,
            bare("bad_request"),
        ),
        // Every other route keeps its cap ahead of its bearer, its neighbours
        // by path and by method included.
        (
            anonymous("/api/v1/sessions/x/prompt", "Content-Length: 65537\r\n"),
            413,
            bare("payload_too_large"),
        ),
        (
            anonymous("/api/v1/files/", "Content-Length: 65537\r\n"),
            413,
            bare("payload_too_large"),
        ),
        (
            b"PUT /api/v1/files?name=a HTTP/1.1\r\nHost: h\r\nContent-Length: 65537\r\n\r\n"
                .to_vec(),
            413,
            bare("payload_too_large"),
        ),
        (
            anonymous("/api/v1/switch", "Transfer-Encoding: chunked\r\n"),
            400,
            bare("chunked_encoding_unsupported"),
        ),
    ];
    wire.serving(Limits::DEFAULT, cases.len(), || {
        for (request, status, body) in &cases {
            let mut client = wire.connect();
            client.send(request);
            let (got, head, answer) = client.recv();
            let request = String::from_utf8_lossy(request);
            assert_eq!((got, &answer), (*status, body), "{request}");
            assert!(head.contains("Connection: close\r\n"), "{request}");
        }
    });
    assert!(!wire.files().exists(), "no refusal makes the store");
    assert!(wire.is_empty());
}

/// A client that writes its whole body before it reads gets every refusal
/// whole, over a connection that then closes in order.
#[test]
fn a_client_still_sending_gets_the_whole_refusal() {
    let Some(wire) = wire() else {
        return;
    };
    let roomy = "[serve.files]\nmax_mb = 60\nstore_mb = 100";
    let listed = format!("[serve]\napp_origins = [\"https://app.example.com\"]\n{roomy}");
    let declared = format!("Content-Length: {}\r\n", 40 * MIB);
    let origin = format!("Origin: https://evil.example.com\r\n{declared}");
    let chunked = "Transfer-Encoding: chunked\r\n";
    let cases = [
        (
            (roomy, 0, 0),
            post("?name=a", TABLET, &declared),
            (403, refusal("control_required", CONTROL_REQUIRED)),
        ),
        (
            (listed.as_str(), 0, 0),
            post("?name=a", PHONE, &origin),
            (403, refusal("origin_not_allowed", ORIGIN_NOT_ALLOWED)),
        ),
        (
            (roomy, 0, 0),
            post("?name=a", PHONE, chunked),
            (411, bare("length_required")),
        ),
        (
            ("", 0, 0),
            post("?name=a", PHONE, &declared),
            (
                413,
                refusal("payload_too_large", "that file is over the limit of 30 MB"),
            ),
        ),
        (
            (roomy, 0, 0),
            post("?name=a%0Ab", PHONE, &declared),
            (400, bare("bad_request")),
        ),
        (
            (roomy, 4, 0),
            post("?name=a", PHONE, &declared),
            (
                503,
                refusal(
                    "uploads_busy",
                    "4 uploads are already running; send it again when one ends",
                ),
            ),
        ),
        (
            (roomy, 2, 31 * MIB),
            post("?name=a", PHONE, &declared),
            (
                507,
                refusal(
                    "store_full",
                    "clauth has no room for that file; uploads are deleted 24 hours after they \
                     arrive",
                ),
            ),
        ),
    ];
    let body = vec![b'x'; 40 * MIB];
    wire.serving(Limits::DEFAULT, cases.len(), || {
        for ((settings, running, size), request, (status, answer)) in &cases {
            wire.set(settings);
            let settings = wire.ctx.uploads.settings().expect("settings");
            let held: Vec<_> = (0..*running)
                .map(|_| {
                    wire.ctx
                        .uploads
                        .admit(*size as u64, &settings)
                        .ok()
                        .expect("a running upload")
                })
                .collect();

            let mut client = wire.connect();
            client.send(request);
            client.send(&body);
            let (got, _, got_body) = client.recv();
            let request = String::from_utf8_lossy(request);
            assert_eq!((got, &got_body), (*status, answer), "{request}");
            if *status != 411 {
                let rest = client
                    .0
                    .read_to_end(&mut Vec::new())
                    .expect("an orderly close, never a reset");
                assert_eq!(rest, 0, "nothing follows the answer");
            }
            drop(held);
        }
    });
    assert!(wire.is_empty());
}

/// The disk fills up under an upload whose client is nowhere near done sending.
#[test]
fn a_disk_that_fills_up_answers_a_client_still_sending() {
    let written = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&written);
    let Some(wire) = wire_with(|store| {
        store.disk.write = Box::new(move |file, piece| {
            if counted.fetch_add(piece.len(), Ordering::SeqCst) > MIB {
                return Err(ErrorKind::StorageFull.into());
            }
            file.write_all(piece)
        });
    }) else {
        return;
    };
    wire.set("[serve.files]\nmax_mb = 60");
    wire.serving(Limits::DEFAULT, 1, || {
        let mut client = wire.connect();
        client.send(&post(
            "?name=a",
            PHONE,
            &format!("Content-Length: {}\r\n", 40 * MIB),
        ));
        client.send(&vec![1; 40 * MIB]);
        let (status, _, body) = client.recv();
        assert_eq!(
            (status, body),
            (
                507,
                refusal(
                    "store_full",
                    "clauth has no room for that file; uploads are deleted 24 hours after they \
                     arrive"
                )
            )
        );
    });
    assert!(written.load(Ordering::SeqCst) > MIB, "the fault fired");
    assert!(wire.is_empty());
}

/// With 8 of 16 MiB sent, all but at most 1 MiB of them is on disk already; the
/// finished file holds every byte, and the request sent behind it is answered
/// on the same connection.
#[test]
fn a_body_reaches_the_disk_while_the_client_still_sends() {
    let Some(wire) = wire() else {
        return;
    };
    let body: Vec<u8> = (0..16 * MIB).map(|at| (at / 7 % 251) as u8).collect();
    let mut id = String::new();
    wire.serving(Limits::DEFAULT, 1, || {
        let mut client = wire.connect();
        let mut first = post(
            "?name=c%CC%8C.bin",
            PHONE,
            &format!("Content-Length: {}\r\n", 16 * MIB),
        );
        // The head and the body's start in one write, so some of it arrives
        // with the head.
        first.extend_from_slice(&body[..8 * MIB]);
        client.send(&first);

        let deadline = Instant::now() + Duration::from_secs(60);
        let on_disk = || -> Option<u64> {
            let dir = std::fs::read_dir(wire.files()).ok()?.next()?.ok()?.path();
            let file = std::fs::read_dir(dir).ok()?.next()?.ok()?;
            Some(file.metadata().ok()?.len())
        };
        while on_disk().unwrap_or(0) < 7 * MIB as u64 {
            assert!(
                Instant::now() < deadline,
                "{:?} bytes on disk after 8 MiB sent",
                on_disk()
            );
            std::thread::sleep(Duration::from_millis(5));
        }

        let mut last = body[8 * MIB..].to_vec();
        last.extend_from_slice(
            format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: {SERVER_NAME}\r\n\
                 Authorization: Bearer {PHONE}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        client.send(&last);
        let (status, head, stored) = client.recv();
        assert!(head.contains("Connection: keep-alive\r\n"), "{head}");
        id = stored["id"].as_str().expect("an id").to_string();
        assert_eq!(
            (status, stored),
            (
                200,
                serde_json::json!(
                    {"ok": true, "id": id, "name": "\u{10d}.bin", "size": 16 * MIB}
                )
            )
        );
        let (status, _, health) = client.recv();
        assert_eq!((status, &health["ok"]), (200, &serde_json::json!(true)));
    });
    let stored = std::fs::read(wire.files().join(&id).join("\u{10d}.bin")).expect("the file");
    assert!(stored == body, "the bytes stored are the bytes sent");
}

/// A connection's lifetime ends its idle wait, not an upload running on it.
#[test]
fn an_upload_outlives_the_connections_lifetime() {
    let Some(wire) = wire() else {
        return;
    };
    let limits = Limits {
        io_timeout: Duration::from_secs(10),
        lifetime: Duration::from_secs(4),
        max_requests: 100,
    };
    wire.serving(limits, 1, || {
        let mut client = wire.connect();
        client.send(&post("?name=slow.txt", PHONE, "Content-Length: 20\r\n"));
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(250));
            client.send(b"x");
        }
        let (status, head, stored) = client.recv();
        assert_eq!((status, &stored["size"]), (200, &serde_json::json!(20)));
        assert!(head.contains("Connection: close\r\n"), "{head}");
    });
}

/// Feed `socket` one byte every 50 ms until told to stop or the peer is gone.
fn trickle(socket: &TcpStream, stop: &AtomicBool) {
    let mut socket = socket;
    for _ in 0..600 {
        if stop.load(Ordering::SeqCst) || socket.write_all(&[0]).is_err() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The head of a TLS record of 16 KiB that will never be whole.
const RECORD: [u8; 5] = [0x17, 0x03, 0x03, 0x40, 0x00];

/// An upload ends when its own time is up, even inside one TLS record whose
/// bytes keep every single socket read short of its timeout.
#[test]
fn an_upload_ends_when_its_time_is_up() {
    let Some(wire) = wire_with(|store| store.minute = Duration::from_secs(1)) else {
        return;
    };
    wire.set("[serve.files]\nupload_minutes = 2");
    wire.serving(Limits::DEFAULT, 1, || {
        let mut client = wire.connect();
        client.send(&post("?name=a", PHONE, "Content-Length: 100000\r\n"));
        client.send(b"some of it");
        let started = Instant::now();
        let mut raw = client.0.sock.try_clone().expect("the socket");
        raw.write_all(&RECORD).expect("a record's head");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| trickle(&raw, &stop));
            let (status, head, body) = client.recv();
            let took = started.elapsed();
            stop.store(true, Ordering::SeqCst);
            assert_eq!((status, body), (408, bare("request_timeout")));
            assert!(head.contains("Connection: close\r\n"), "{head}");
            assert!(
                took > Duration::from_millis(1_500) && took < Duration::from_secs(20),
                "two units of upload time, well inside the trickle's 30 s: {took:?}"
            );
        });
        drop((client, raw));
    });
    assert!(wire.is_empty());
    assert_eq!(
        wire.upload_lines(),
        ["phone POST /api/v1/files -> 408 size=100000 stopped after 10 bytes"]
    );
}

/// What is read past a refusal is bounded too, and an unpaired peer is owed
/// none of it.
#[test]
fn a_refused_client_cannot_hold_the_connection() {
    let Some(wire) = wire_with(|store| store.minute = Duration::from_secs(1)) else {
        return;
    };
    wire.set("[serve.files]\nupload_minutes = 1");
    let limits = Limits {
        io_timeout: Duration::from_secs(8),
        ..Limits::DEFAULT
    };
    wire.serving(limits, 2, || {
        let mut client = wire.connect();
        client.send(&post("?name=a", TABLET, "Content-Length: 100000\r\n"));
        assert_eq!(client.recv().0, 403);
        let mut raw = client.0.sock.try_clone().expect("the socket");
        raw.write_all(&RECORD).expect("a record's head");
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| trickle(&raw, &stop));
            wire.wait_ended(1, Duration::from_secs(25));
            stop.store(true, Ordering::SeqCst);
        });

        let mut client = wire.connect();
        client.send(&post(
            "?name=a",
            &"f".repeat(64),
            "Content-Length: 100000\r\n",
        ));
        assert_eq!(client.recv().0, 401);
        // A wait for the rest of the body would last a whole `io_timeout`.
        wire.wait_ended(2, Duration::from_secs(5));
    });
}

/// A client that goes quiet past one read's bound, and one that hangs up: both
/// leave nothing, and the room is back before the next upload asks.
#[test]
fn a_client_that_stalls_or_leaves_costs_no_room() {
    let Some(wire) = wire() else {
        return;
    };
    wire.set("[serve.files]\nmax_mb = 60\nstore_mb = 100");
    let limits = Limits {
        io_timeout: Duration::from_secs(5),
        ..Limits::DEFAULT
    };
    let head = || {
        post(
            "?name=a",
            PHONE,
            &format!("Content-Length: {}\r\n", 60 * MIB),
        )
    };
    wire.serving(limits, 3, || {
        let mut stalled = wire.connect();
        stalled.send(&head());
        stalled.send(&vec![1; 3 * MIB]);
        let (status, _, body) = stalled.recv();
        assert_eq!((status, body), (408, bare("request_timeout")));
        assert!(wire.is_empty());
        drop(stalled);

        let mut leaving = wire.connect();
        leaving.send(&head());
        leaving.send(&vec![1; 3 * MIB]);
        leaving.0.sock.shutdown(Shutdown::Both).expect("hang up");
        wire.wait_ended(2, Duration::from_secs(30));
        assert!(wire.is_empty());

        let mut next = wire.connect();
        next.send(&head());
        next.send(&vec![1; 60 * MIB]);
        assert_eq!(next.recv().0, 200);
    });
    let lines = wire.upload_lines();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(wire.lines.snapshot().len(), 3, "one line per upload");
    assert_eq!(
        lines[0],
        "phone POST /api/v1/files -> 408 size=62914560 stopped after 3145728 bytes"
    );
    assert!(
        lines[1].starts_with("phone POST /api/v1/files -> 400 size=62914560 stopped after "),
        "{lines:?}"
    );
}

/// Four bodies on their way hold up no other route, no state-flock hold and no
/// rotation lock, and they end while another process sits in both.
#[test]
fn four_running_uploads_hold_up_nothing_else() {
    let Some(wire) = wire() else {
        return;
    };
    // Long enough that the four bodies can sit half sent through all of this.
    let limits = Limits {
        io_timeout: Duration::from_secs(60),
        ..Limits::DEFAULT
    };
    wire.serving(limits, 6, || {
        let mut running: Vec<_> = (0..4)
            .map(|_| {
                let mut client = wire.connect();
                client.send(&post("?name=a", PHONE, "Content-Length: 4\r\n"));
                client.send(b"ab");
                client
            })
            .collect();
        let deadline = Instant::now() + Duration::from_secs(30);
        while wire.ctx.uploads.ledger().running.len() < 4 {
            assert!(Instant::now() < deadline, "four uploads never ran");
            std::thread::sleep(Duration::from_millis(5));
        }

        let started = Instant::now();
        let mut fifth = wire.connect();
        fifth.send(&post("?name=a", PHONE, "Content-Length: 1\r\n"));
        fifth.send(b"x");
        assert_eq!(fifth.recv().0, 503);
        let mut other = wire.connect();
        other.send(
            format!(
                "GET /api/v1/health HTTP/1.1\r\nHost: {SERVER_NAME}\r\n\
                 Authorization: Bearer {TABLET}\r\n\r\n"
            )
            .as_bytes(),
        );
        assert_eq!(other.recv().0, 200);
        let state = hold_state_flock();
        let rotation = hold_rotation_lock("alpha");
        assert!(
            started.elapsed() < Duration::from_secs(40),
            "nothing waited for a body"
        );

        for client in &mut running {
            client.send(b"cd");
            assert_eq!(client.recv().0, 200);
        }
        drop((state, rotation));
    });
}

/// One line per upload, with the device, the outcome and the size, and on a
/// stored one the id and the stored name. A refused name is in none.
#[test]
fn each_upload_writes_one_line() {
    let Some(wire) = wire() else {
        return;
    };
    let mut id = String::new();
    wire.serving(Limits::DEFAULT, 5, || {
        let mut send = |query: &str, token: &str, headers: &str, body: &[u8]| {
            let done = wire.ended.load(Ordering::SeqCst) + 1;
            let mut client = wire.connect();
            client.send(&post(query, token, headers));
            client.send(body);
            let (_, _, answer) = client.recv();
            if let Some(stored) = answer["id"].as_str() {
                id = stored.to_string();
            }
            drop(client);
            wire.wait_ended(done, Duration::from_secs(30));
        };
        send("?name=a%20b.txt", PHONE, "Content-Length: 5\r\n", b"hello");
        send("?name=x%0Aforged%1B", PHONE, "Content-Length: 2\r\n", b"hi");
        send("?name=a", TABLET, "Content-Length: 2\r\n", b"hi");
        send("?name=a", PHONE, "", b"");
        send("?name=a", PHONE, "Content-Length: 31457281\r\n", b"");
    });
    assert_eq!(
        wire.upload_lines(),
        [
            format!("phone POST /api/v1/files -> 200 size=5 id={id} name=\"a_b.txt\""),
            "phone POST /api/v1/files -> 400 size=2".to_string(),
            "tablet POST /api/v1/files -> 403 size=2".to_string(),
            "phone POST /api/v1/files -> 411 size=-".to_string(),
            "phone POST /api/v1/files -> 413 size=31457281".to_string(),
        ]
    );
    assert!(
        wire.lines
            .snapshot()
            .iter()
            .all(|line| !line.contains("forged") && !line.contains(char::is_control)),
        "{:?}",
        wire.lines.snapshot()
    );
}

/// A listener starts from a swept and counted store: what is past its time and
/// what an upload left are gone before the first request, and what stays takes
/// its room.
#[test]
fn a_listener_starts_from_a_swept_store() {
    let certs = tempfile::tempdir().expect("tempdir");
    let Some((paths, _)) = generate_chain(certs.path()).expect("fixture") else {
        return;
    };
    let home = HomeSandbox::new();
    let dir = clauth_dir().expect("clauth dir");
    let files = home.home().join(".clauth").join("files");
    let now = SystemTime::now();
    let put = |id: &str, name: &str, bytes: u64, uploaded: SystemTime| {
        mkdir_700(&files.join(id)).expect("the upload's directory");
        let path = files.join(id).join(name);
        std::fs::File::create(&path)
            .expect("the file")
            .set_len(bytes)
            .expect("its size");
        set_mtime(&path, uploaded);
    };
    let hour = Duration::from_secs(3_600);
    put(&"a".repeat(32), "old.txt", 10, now - 25 * hour);
    put(&"b".repeat(32), PARTIAL, 10, now);
    put(&"c".repeat(32), "new.bin", 60 * MIB as u64, now);
    std::fs::write(
        dir.join("profiles.toml"),
        "profiles = []\n\n[serve.files]\nmax_mb = 60\nstore_mb = 100\n",
    )
    .expect("write profiles.toml");

    let prepared = prepare(
        "127.0.0.1:0".parse().expect("addr"),
        &tls::CertSource::Explicit(paths),
    )
    .expect("the certificate reads");
    let ctx = serve_prepared(
        prepared,
        empty_config(),
        dir.join("status.json"),
        crate::daemon::LiveStores::default(),
        crate::usage::MemoryStores::empty_for_test(),
    )
    .expect("the listener serves");

    let left: Vec<_> = std::fs::read_dir(&files)
        .expect("the store")
        .map(|entry| entry.expect("an entry").file_name())
        .collect();
    assert_eq!(left, ["c".repeat(32).as_str()]);
    let settings = ctx.uploads.settings().expect("settings");
    let admitted = |bytes: usize| match ctx.uploads.admit(bytes as u64, &settings) {
        Ok(_) => 200,
        Err(refusal) => refusal.response().status,
    };
    assert_eq!(admitted(40 * MIB + 1), 507, "60 MB are taken already");
}
