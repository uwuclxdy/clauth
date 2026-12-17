//! The upload store without a socket: names, bounds, how an upload ends, the
//! sweep and the settings. The same route over a real connection is
//! `daemon_api_files_wire.rs`.

use super::*;

use std::io::Cursor;
use std::time::Instant;

use crate::daemon::api::http::RequestReader;
use crate::testutil::{HomeSandbox, hold_state_flock, set_mtime};

const HOUR: Duration = Duration::from_secs(3_600);
const ID_A: &str = "0123456789abcdef0123456789abcdef";
const ID_B: &str = "fedcba9876543210fedcba9876543210";

/// A sandboxed home with its `~/.clauth`, and a store on a disk with room.
struct Rig {
    home: HomeSandbox,
    store: Arc<Store>,
}

fn rig() -> Rig {
    rig_on(|_| Ok(u64::MAX))
}

fn rig_on(free: impl Fn(&Path) -> std::io::Result<u64> + Send + Sync + 'static) -> Rig {
    let home = HomeSandbox::new();
    mkdir_700(&clauth_dir().expect("clauth dir")).expect("make ~/.clauth");
    let mut store = Store::default();
    store.disk.free = Box::new(free);
    Rig {
        home,
        store: Arc::new(store),
    }
}

impl Rig {
    fn files(&self) -> PathBuf {
        self.home.home().join(".clauth").join("files")
    }

    /// `[serve.files]` as a hand edit writes it.
    fn set(&self, table: &str) {
        std::fs::write(
            self.home.home().join(".clauth").join("profiles.toml"),
            format!("profiles = []\n\n[serve.files]\n{table}\n"),
        )
        .expect("write profiles.toml");
    }

    /// A finished upload as a daemon before this one left it.
    fn put(&self, id: &str, name: &str, bytes: usize, uploaded: SystemTime) -> PathBuf {
        let dir = self.files().join(id);
        mkdir_700(&dir).expect("make the upload's directory");
        let file = dir.join(name);
        std::fs::write(&file, vec![7u8; bytes]).expect("write the file");
        set_mtime(&file, uploaded);
        file
    }

    /// Every path under the store, `/`-joined and sorted.
    fn listing(&self) -> Vec<String> {
        fn walk(dir: &Path, above: &str, into: &mut Vec<String>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries {
                let entry = entry.expect("read an entry");
                let path = format!("{above}{}", entry.file_name().to_string_lossy());
                if entry.file_type().expect("its type").is_dir() {
                    walk(&entry.path(), &format!("{path}/"), into);
                }
                into.push(path);
            }
        }
        let mut paths = Vec::new();
        walk(&self.files(), "", &mut paths);
        paths.sort();
        paths
    }

    /// What the ledger counts: files on disk, their bytes, running uploads.
    fn counts(&self) -> (usize, u64, usize) {
        let ledger = self.store.ledger();
        (
            ledger.kept.len(),
            ledger.kept.values().sum(),
            ledger.running.len(),
        )
    }

    fn post(&self, query: &str, body: &[u8]) -> Answer {
        self.post_from(query, body.len() as u64, &mut Cursor::new(body))
    }

    /// One upload declaring `declared` bytes, its body read off `stream`.
    fn post_from(&self, query: &str, declared: u64, stream: &mut dyn Read) -> Answer {
        let mut request = head(query, &format!("Content-Length: {declared}\r\n"));
        match admit(&self.store, &request) {
            Ok(intake) => {
                let mut body = request.unread.take().expect("an upload's body is unread");
                let (response, log_note) = intake.receive(&mut body, stream);
                Answer {
                    log_note,
                    ..answer(&response)
                }
            }
            Err(refusal) => answer(&refusal.response()),
        }
    }

    /// An upload of `declared` bytes has room, which it gives back at once.
    #[track_caller]
    fn assert_room(&self, declared: u64) {
        drop(self.hold(declared).unwrap_or_else(|refusal| {
            panic!("{declared} bytes were refused: {refusal:?}");
        }));
    }

    /// Only admit an upload, so its room stays held.
    fn hold(&self, declared: u64) -> Result<Intake, Answer> {
        admit(
            &self.store,
            &head("?name=held.bin", &format!("Content-Length: {declared}\r\n")),
        )
        .map_err(|refusal| answer(&refusal.response()))
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Answer {
    status: u16,
    body: serde_json::Value,
    log_note: String,
}

fn answer(response: &Response) -> Answer {
    Answer {
        status: response.status,
        body: serde_json::from_slice(&response.body).expect("a JSON answer"),
        log_note: String::new(),
    }
}

fn refused(status: u16, code: &str, reason: &str) -> Answer {
    Answer {
        status,
        body: serde_json::json!({"ok": false, "error": code, "reason": reason, "notice": null}),
        log_note: String::new(),
    }
}

fn bare(status: u16, code: &str) -> Answer {
    Answer {
        status,
        body: serde_json::json!({"ok": false, "error": code, "notice": null}),
        log_note: String::new(),
    }
}

/// An upload's head as the connection loop reads it, with no byte of the body.
fn head(query: &str, headers: &str) -> Request {
    let raw = format!("POST /api/v1/files{query} HTTP/1.1\r\nHost: h\r\n{headers}\r\n");
    let mut reader = RequestReader::new(Cursor::new(raw), Instant::now() + HOUR);
    match reader.next_request() {
        Ok(Some(request)) => request,
        _ => panic!("the head parses"),
    }
}

/// Every answer the upload route gives a control device, with its status, for
/// the walk of the document: through the router for the head's half, and the
/// body fed by hand as the connection loop would.
#[cfg(unix)]
pub(in crate::daemon::api) fn upload_answers(base: &ApiContext) -> Vec<(u16, Response)> {
    use crate::daemon::api::routes::handle;
    use crate::testutil::{TOKEN, peer};

    let mut ctx = ApiContext::for_tests(
        Arc::clone(&base.config),
        base.status_path.clone(),
        None,
        crate::daemon::api::panes::absent_probe(),
    );
    let mut store = Store::default();
    store.disk.free = Box::new(|_| Ok(u64::MAX));
    Arc::get_mut(&mut ctx).expect("not shared yet").uploads = Arc::new(store);

    let bearer = format!("Authorization: Bearer {TOKEN}\r\n");
    let send = |query: &str, headers: &str, body: &mut dyn Read| {
        let mut request = head(query, &format!("{bearer}{headers}"));
        let mut response = handle(&ctx, &request, peer()).response;
        match response.intake.take() {
            Some(intake) => {
                let mut unread = request.unread.take().expect("an upload's body is unread");
                intake.receive(&mut unread, body).0
            }
            None => response,
        }
    };
    let mut answers = vec![
        (
            200,
            send("?name=a", "Content-Length: 2\r\n", &mut &b"hi"[..]),
        ),
        (
            400,
            send("?name=..", "Content-Length: 2\r\n", &mut Untouched),
        ),
        (
            400,
            send("?name=a", "Content-Length: 2\r\n", &mut &b"h"[..]),
        ),
        (
            408,
            send(
                "?name=a",
                "Content-Length: 2\r\n",
                &mut Short {
                    left: 1,
                    then: || Err(ErrorKind::TimedOut.into()),
                },
            ),
        ),
        (411, send("?name=a", "", &mut Untouched)),
        (
            413,
            send("?name=a", "Content-Length: 31457281\r\n", &mut Untouched),
        ),
    ];
    let settings = UploadSettings::default();
    let admit = |declared| {
        ctx.uploads
            .admit(declared, &settings)
            .ok()
            .expect("room for a running upload")
    };
    let most = admit(1024 * MB - 2);
    answers.push((
        507,
        send("?name=a", "Content-Length: 1\r\n", &mut Untouched),
    ));
    drop(most);
    let _running = [admit(0), admit(0), admit(0), admit(0)];
    answers.push((
        503,
        send("?name=a", "Content-Length: 1\r\n", &mut Untouched),
    ));
    answers
}

/// A body nobody may ask for.
struct Untouched;

impl Read for Untouched {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("a refused upload read its body");
    }
}

/// `left` bytes, then whatever `then` answers.
struct Short<F> {
    left: usize,
    then: F,
}

impl<F: FnMut() -> std::io::Result<usize>> Read for Short<F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return (self.then)();
        }
        let n = buf.len().min(self.left);
        buf[..n].fill(3);
        self.left -= n;
        Ok(n)
    }
}

// ---------------------------------------------------------------- names

/// A name is decoded once, composed, then every character that is no letter,
/// digit or mark of some script becomes `_`.
#[test]
fn a_name_is_decoded_once_composed_and_cleaned() {
    for (raw, want) in [
        ("report.pdf", "report.pdf"),
        // `c` + U+030C and the one character U+010D are the same name.
        ("c%CC%8C.txt", "\u{10d}.txt"),
        ("%C4%8D.txt", "\u{10d}.txt"),
        ("%E6%97%A5%E6%9C%AC%E8%AA%9E.md", "日本語.md"),
        // A virama and a vowel sign are marks, and an Arabic-Indic digit a digit.
        (
            "%E0%A4%A8%E0%A4%AE%E0%A4%B8%E0%A5%8D%E0%A4%A4%E0%A5%87%D9%A3.pdf",
            "नमस्ते٣.pdf",
        ),
        ("a%20b%2Bc+d.txt", "a_b_c_d.txt"),
        ("%252e%252e%252fescape", "_2e_2e_2fescape"),
        ("%3Ca%3E%22%7C%3F%2A.txt", "_a_____.txt"),
        (".env", ".env"),
        ("-rf_x", "-rf_x"),
        ("%F0%9F%98%80%C2%BD%E2%80%8C.png", "___.png"),
        ("%7Eupload", "_upload"),
        // Near misses of a device name.
        ("CONSOLE.txt", "CONSOLE.txt"),
        ("com10", "com10"),
        ("LPT", "LPT"),
        ("my.con", "my.con"),
    ] {
        assert_eq!(stored_name(raw).as_deref(), Some(want), "{raw}");
    }
}

#[test]
fn a_name_that_could_leave_its_place_or_forge_a_line_is_refused() {
    for raw in [
        "",
        "%",
        "%4",
        "%zz",
        "a%",
        "%FF",
        "a%C3",
        ".",
        "..",
        "%2e%2e",
        "...",
        "a.",
        "a%20",
        "a%2Fb",
        "..%2Fescape",
        "/etc",
        "a%5Cb",
        "a%3Ab",
        "photo%0AInjected",
        "a%00b",
        "a%7F",
        "a%C2%85b",
        "%E2%80%AEfdp.exe",
        "a%E2%80%8Fb",
        "%E2%81%A6x",
        "a%D8%9Cb",
        "CON",
        "con",
        "Nul.txt",
        "aux.tar.gz",
        "PRN",
        "com1",
        "LPT9.log",
        "COM%C2%B9",
        "conin%24",
        "CONOUT%24.txt",
        "con%20.txt",
    ] {
        assert_eq!(stored_name(raw), None, "{raw}");
    }
}

/// The bound is on the composed name: 64 two-character `č` are 192 bytes sent
/// and 128 stored.
#[test]
fn a_name_holds_128_bytes_once_composed() {
    let composed = "\u{10d}".repeat(64);
    assert_eq!(
        stored_name(&"c%CC%8C".repeat(64)).as_deref(),
        Some(composed.as_str())
    );
    assert_eq!(stored_name(&"c%CC%8C".repeat(65)), None);
    assert_eq!(stored_name(&"a".repeat(128)), Some("a".repeat(128)));
    assert_eq!(stored_name(&"a".repeat(129)), None);
}

/// A bad name answers the bare 400 and stores nothing, whether it was sent
/// empty, refused, or left out.
#[test]
fn a_bad_name_answers_400_and_stores_nothing() {
    let rig = rig();
    for query in [
        "",
        "?",
        "?name",
        "?name=",
        "?nam=a.txt",
        "?name=..%2Fescape",
    ] {
        assert_eq!(
            rig.post_from(query, 3, &mut Untouched),
            bare(400, "bad_request"),
            "{query:?}"
        );
    }
    assert_eq!(rig.listing(), Vec::<String>::new());
    assert!(!rig.files().exists(), "no refusal makes the store");

    assert_eq!(rig.post("?name=%252e%252e%252fescape", b"x").status, 200);
    let [dir, file] = <[String; 2]>::try_from(rig.listing()).expect("one directory, one file");
    assert_eq!(file, format!("{dir}/_2e_2e_2fescape"));
}

// ------------------------------------------------------------- a stored file

#[test]
fn a_stored_file_holds_the_bytes_sent_under_a_random_id() {
    let rig = rig();
    // Either side of one piece, several pieces, and none at all.
    for len in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 17] {
        let bytes: Vec<u8> = (0..len).map(|at| (at % 251) as u8).collect();
        let stored = rig.post("?name=c%CC%8C%20x.txt", &bytes);
        let id = stored.body["id"].as_str().expect("an id").to_string();
        assert_eq!(
            stored,
            Answer {
                status: 200,
                body: serde_json::json!(
                    {"ok": true, "id": id, "name": "\u{10d}_x.txt", "size": len}
                ),
                log_note: format!(" id={id} name=\"\u{10d}_x.txt\""),
            }
        );
        assert_eq!(id.len(), 32, "{id}");
        assert!(
            id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{id}"
        );
        let dir = rig.files().join(&id);
        assert_eq!(
            std::fs::read(dir.join("\u{10d}_x.txt")).expect("the file"),
            bytes
        );
        assert_eq!(
            std::fs::read_dir(&dir).expect("its directory").count(),
            1,
            "nothing lies beside the file"
        );
    }
    assert_eq!(
        std::fs::read_dir(rig.files()).expect("the store").count(),
        6
    );
    assert_eq!(rig.counts().0, 6, "each upload got an id of its own");
}

/// The directories are the owner's alone and so is the file, from the moment
/// it exists: the first read of the body looks at it.
#[cfg(unix)]
#[test]
fn an_upload_is_private_from_its_first_byte() {
    use std::os::unix::fs::PermissionsExt as _;

    let rig = rig();
    let files = rig.files();
    let mode = |path: &Path| {
        std::fs::symlink_metadata(path)
            .expect("stat")
            .permissions()
            .mode()
            & 0o777
    };
    let only = |dir: &Path| {
        let mut entries = std::fs::read_dir(dir).expect("read a directory");
        entries.next().expect("one entry").expect("read it").path()
    };
    let mut looked = false;
    let stored = rig.post_from(
        "?name=run.sh",
        2,
        &mut Short {
            left: 1,
            then: || {
                let dir = only(&files);
                assert_eq!(mode(&files), 0o700);
                assert_eq!(mode(&dir), 0o700);
                assert_eq!(mode(&only(&dir)), 0o600);
                looked = true;
                Ok(1)
            },
        },
    );
    assert_eq!(stored.status, 200);
    assert!(looked);
    assert_eq!(mode(&only(&only(&files))), 0o600);
}

/// However long the body, what was read and is not on disk yet stays under
/// 1 MiB: every read looks at the file so far.
#[test]
fn a_body_goes_to_disk_as_it_arrives() {
    struct Watched {
        files: PathBuf,
        served: u64,
        reads: usize,
    }
    impl Read for Watched {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let dir = std::fs::read_dir(&self.files)?
                .next()
                .expect("the upload's directory")?
                .path();
            let file = std::fs::read_dir(dir)?
                .next()
                .expect("the upload's file")?
                .path();
            let held = self.served - std::fs::metadata(file)?.len() + buf.len() as u64;
            assert!(held <= 1_048_576, "{held} bytes held in memory");
            self.served += buf.len() as u64;
            self.reads += 1;
            buf.fill(9);
            Ok(buf.len())
        }
    }

    let rig = rig();
    let mut body = Watched {
        files: rig.files(),
        served: 0,
        reads: 0,
    };
    let size = 20 * 1_048_576;
    assert_eq!(rig.post_from("?name=big.bin", size, &mut body).status, 200);
    assert_eq!(body.served, size, "not one byte past the declared length");
    assert!(body.reads >= 20);
}

// --------------------------------------------------------------- the bounds

#[test]
fn a_length_is_required_and_bounded_before_a_byte_is_read() {
    let rig = rig();
    for headers in [
        "",
        "Transfer-Encoding: chunked\r\n",
        "Content-Length: 3\r\nTransfer-Encoding: chunked\r\n",
    ] {
        let refusal = admit(&rig.store, &head("?name=a.txt", headers))
            .err()
            .expect("no length, no upload");
        assert_eq!(answer(&refusal.response()), bare(411, "length_required"));
    }

    // 30 MB of 1,048,576 bytes.
    let too_large = refused(
        413,
        "payload_too_large",
        "that file is over the limit of 30 MB",
    );
    for declared in [31_457_281, u64::MAX] {
        assert_eq!(
            rig.post_from("?name=a.txt", declared, &mut Untouched),
            too_large
        );
    }
    assert!(!rig.files().exists());
    rig.assert_room(31_457_280);

    rig.set("max_mb = 1");
    assert_eq!(
        rig.post_from("?name=a.txt", 1_048_577, &mut Untouched),
        refused(
            413,
            "payload_too_large",
            "that file is over the limit of 1 MB"
        )
    );
}

/// The declared length counts from the admission on, with not a byte written,
/// and is given back when the upload ends.
#[test]
fn running_uploads_hold_the_room_they_declared() {
    let rig = rig();
    rig.set("max_mb = 60\nstore_mb = 100\nkeep_hours = 1");
    let mb = 1_048_576;
    let full = refused(
        507,
        "store_full",
        "clauth has no room for that file; uploads are deleted 1 hour after they arrive",
    );

    let first = rig.hold(60 * mb).expect("an empty store has room");
    assert_eq!(rig.hold(40 * mb + 1).err(), Some(full));
    let second = rig.hold(40 * mb).expect("exactly the rest fits");
    assert_eq!(
        rig.hold(1).err().map(|refusal| refusal.status),
        Some(507),
        "one byte over"
    );
    rig.assert_room(0);
    drop(first);
    rig.assert_room(60 * mb);
    drop(second);
    assert_eq!(rig.counts(), (0, 0, 0));

    // What is stored counts beside what runs.
    rig.set("max_mb = 60\nstore_mb = 100\nkeep_hours = 48");
    assert_eq!(rig.post("?name=a.txt", &[1]).status, 200);
    assert_eq!(rig.counts(), (1, 1, 0));
    let _first = rig.hold(60 * mb).expect("room beside one byte");
    assert_eq!(
        rig.hold(40 * mb).err(),
        Some(refused(
            507,
            "store_full",
            "clauth has no room for that file; uploads are deleted 48 hours after they arrive"
        ))
    );
    rig.assert_room(40 * mb - 1);
}

/// Eight admissions at the same instant: 60 MB each into 100 MB is one, every
/// time.
#[test]
fn uploads_admitted_together_never_pass_the_bound() {
    let rig = rig();
    rig.set("max_mb = 60\nstore_mb = 100");
    for round in 0..50 {
        let barrier = std::sync::Barrier::new(8);
        let held: Vec<_> = std::thread::scope(|scope| {
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    scope.spawn(|| {
                        barrier.wait();
                        rig.hold(60 * 1_048_576).ok()
                    })
                })
                .collect();
            threads
                .into_iter()
                .map(|thread| thread.join().expect("an admission"))
                .collect()
        });
        assert_eq!(held.iter().flatten().count(), 1, "round {round}");
    }
}

#[test]
fn the_store_holds_a_thousand_files_running_ones_included() {
    let rig = rig();
    let now = SystemTime::now();
    for at in 0..998 {
        rig.put(&format!("{at:032x}"), "a", 0, now);
    }
    rig.store.sweep(now);
    assert_eq!(rig.counts(), (998, 0, 0));

    let running = rig.hold(0).expect("the 999th");
    assert_eq!(rig.post("?name=a", b"").status, 200, "the 1000th");
    assert_eq!(
        rig.hold(0).err(),
        Some(refused(
            507,
            "store_full",
            "clauth has no room for that file; uploads are deleted 24 hours after they arrive"
        ))
    );
    drop(running);
    rig.assert_room(0);
}

#[test]
fn four_uploads_run_at_once() {
    let rig = rig();
    let mut running: Vec<_> = (0..4).map(|_| rig.hold(5).expect("one of four")).collect();
    assert_eq!(
        rig.post_from("?name=a.txt", 5, &mut Untouched),
        refused(
            503,
            "uploads_busy",
            "4 uploads are already running; send it again when one ends"
        )
    );
    running.pop();
    assert_eq!(rig.post("?name=a.txt", b"hello").status, 200);
}

/// 1 GB of the disk stays free. What the running uploads still owe the disk
/// counts, and what they already wrote does not count twice.
#[test]
fn an_upload_leaves_a_gigabyte_of_the_disk_free() {
    let free = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let seen = Arc::clone(&free);
    let rig = rig_on(move |_| Ok(seen.load(std::sync::atomic::Ordering::SeqCst)));
    let set_free = |bytes| free.store(bytes, std::sync::atomic::Ordering::SeqCst);
    let reserve = 1_073_741_824;

    set_free(reserve + 99);
    assert_eq!(rig.hold(100).err().map(|refusal| refusal.status), Some(507));
    assert!(!rig.files().exists());
    set_free(reserve + 100);
    let first = rig.hold(100).expect("exactly the reserve is left");
    assert_eq!(rig.hold(1).err().map(|refusal| refusal.status), Some(507));
    set_free(reserve + 101);
    rig.assert_room(1);

    // 60 of the first's 100 bytes are on disk: the disk has less free, and the
    // first owes it less.
    first.place.wrote(60);
    set_free(reserve + 41);
    rig.assert_room(1);
    set_free(reserve + 40);
    assert_eq!(rig.hold(1).err().map(|refusal| refusal.status), Some(507));
}

/// A disk that does not answer is no room found: the upload fails closed.
#[test]
fn a_disk_that_does_not_answer_stores_nothing() {
    let rig = rig_on(|_| Err(std::io::Error::other("planted")));
    assert_eq!(
        rig.post_from("?name=a.txt", 3, &mut Untouched),
        bare(500, "internal")
    );
    assert!(!rig.files().exists());
    assert_eq!(rig.counts(), (0, 0, 0));
}

// ------------------------------------------------- an upload that ends short

/// Every end but a 200 leaves no file and no directory, and gives its place
/// and its room back before the answer goes out.
#[test]
fn an_upload_cut_short_leaves_nothing() {
    type End = Box<dyn FnMut() -> std::io::Result<usize>>;
    let ends: [(&str, End, Answer); 4] = [
        (
            "the client left",
            Box::new(|| Ok(0)),
            Answer {
                log_note: " stopped after 100000 bytes".to_string(),
                ..bare(400, "bad_request")
            },
        ),
        (
            "the connection broke",
            Box::new(|| Err(ErrorKind::ConnectionReset.into())),
            Answer {
                log_note: " stopped after 100000 bytes".to_string(),
                ..bare(400, "bad_request")
            },
        ),
        (
            "unix's read timeout",
            Box::new(|| Err(ErrorKind::WouldBlock.into())),
            Answer {
                log_note: " stopped after 100000 bytes".to_string(),
                ..bare(408, "request_timeout")
            },
        ),
        (
            "the deadline",
            Box::new(|| Err(ErrorKind::TimedOut.into())),
            Answer {
                log_note: " stopped after 100000 bytes".to_string(),
                ..bare(408, "request_timeout")
            },
        ),
    ];
    let rig = rig();
    for (what, then, want) in ends {
        let mut body = Short {
            left: 100_000,
            then,
        };
        assert_eq!(
            rig.post_from("?name=a.txt", 200_000, &mut body),
            want,
            "{what}"
        );
        assert_eq!(rig.listing(), Vec::<String>::new(), "{what}");
        assert_eq!(rig.counts(), (0, 0, 0), "{what}");
    }
}

/// A signal during a read ends nothing.
#[test]
fn an_interrupted_read_is_asked_again() {
    let rig = rig();
    let mut interrupted = false;
    let mut body = Short {
        left: 4,
        then: || {
            if std::mem::replace(&mut interrupted, true) {
                return Ok(1);
            }
            Err(ErrorKind::Interrupted.into())
        },
    };
    assert_eq!(rig.post_from("?name=a.txt", 5, &mut body).status, 200);
}

/// A disk that fills up mid-write answers what a full store answers; any other
/// write failure is clauth's own, named in the log alone.
#[test]
fn a_write_that_fails_leaves_nothing() {
    for (kind, want, logged) in [
        (
            ErrorKind::StorageFull,
            refused(
                507,
                "store_full",
                "clauth has no room for that file; uploads are deleted 24 hours after they arrive",
            ),
            0,
        ),
        (
            ErrorKind::QuotaExceeded,
            refused(
                507,
                "store_full",
                "clauth has no room for that file; uploads are deleted 24 hours after they arrive",
            ),
            0,
        ),
        (ErrorKind::PermissionDenied, bare(500, "internal"), 1),
    ] {
        let mut rig = rig();
        let pieces = std::sync::atomic::AtomicUsize::new(0);
        Arc::get_mut(&mut rig.store)
            .expect("not shared yet")
            .disk
            .write = Box::new(move |file, piece| {
            if pieces.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 2 {
                return Err(kind.into());
            }
            file.write_all(piece)
        });
        let lines = crate::logline::LogLines::new();
        let capture = lines.capture_here();
        assert_eq!(
            rig.post("?name=a.txt", &vec![0; 4 * CHUNK]),
            Answer {
                // Three pieces of 65,536 were read, and the third did not land.
                log_note: " stopped after 196608 bytes".to_string(),
                ..want
            },
            "{kind:?}"
        );
        drop(capture);
        assert_eq!(rig.listing(), Vec::<String>::new(), "{kind:?}");
        assert_eq!(rig.counts(), (0, 0, 0), "{kind:?}");
        assert_eq!(lines.snapshot().len(), logged, "{:?}", lines.snapshot());
    }
}

/// A link where the store belongs is never written or swept through.
#[cfg(unix)]
#[test]
fn a_link_in_place_of_the_store_is_refused() {
    let rig = rig();
    let elsewhere = rig.home.home().join("elsewhere");
    mkdir_700(&elsewhere.join(ID_A)).expect("a directory named like an id");
    std::os::unix::fs::symlink(&elsewhere, rig.files()).expect("link the store away");

    assert_eq!(
        rig.post_from("?name=a.txt", 1, &mut Untouched),
        bare(500, "internal")
    );
    rig.store.sweep(SystemTime::now());
    assert!(elsewhere.join(ID_A).is_dir());
    assert_eq!(
        std::fs::read_dir(&elsewhere).expect("its target").count(),
        1
    );
}

/// An upload and a credential write never wait on each other: the first ends
/// while another process sits in the state flock.
#[test]
fn an_upload_ends_while_the_state_flock_is_held() {
    let rig = rig();
    let held = hold_state_flock();
    let started = Instant::now();
    assert_eq!(rig.post("?name=a.txt", b"hello").status, 200);
    rig.store.sweep(SystemTime::now());
    assert!(started.elapsed() < Duration::from_secs(10));
    drop(held);
    assert_eq!(rig.counts(), (1, 5, 0));
}

// ----------------------------------------------------------------- the sweep

#[test]
fn a_file_is_deleted_at_its_age_and_not_before() {
    let rig = rig();
    let uploaded = SystemTime::UNIX_EPOCH + Duration::from_secs(1_780_000_000);
    rig.put(ID_A, "a.txt", 10, uploaded);
    rig.put(ID_B, "b.txt", 7, uploaded + HOUR);

    let last = uploaded + 24 * HOUR - Duration::from_secs(1);
    rig.store.sweep(last);
    assert_eq!(rig.counts(), (2, 17, 0), "counted off the disk");
    rig.store.sweep(uploaded + 24 * HOUR);
    assert_eq!(
        rig.listing(),
        [ID_B.to_string(), format!("{ID_B}/b.txt")],
        "the whole directory goes"
    );
    assert_eq!(rig.counts(), (1, 7, 0));

    // The age is judged by the setting in force at the sweep.
    rig.set("keep_hours = 168");
    rig.store.sweep(uploaded + 100 * HOUR);
    assert_eq!(rig.counts(), (1, 7, 0));
    rig.set("keep_hours = 1");
    rig.store.sweep(uploaded + 2 * HOUR);
    assert_eq!(rig.listing(), Vec::<String>::new());
    assert_eq!(rig.counts(), (0, 0, 0));
}

/// A clock set back leaves a file dated ahead: it has no age yet.
#[test]
fn a_file_dated_ahead_of_the_clock_stays() {
    let rig = rig();
    let now = SystemTime::now();
    rig.put(ID_A, "a.txt", 1, now + 48 * HOUR);
    rig.store.sweep(now);
    assert_eq!(rig.counts(), (1, 1, 0));
}

/// What an upload left that no longer runs goes at once, whatever its age: its
/// file still carries the running name, or was never made.
#[test]
fn what_an_interrupted_upload_left_goes_at_once() {
    let rig = rig();
    let now = SystemTime::now();
    rig.put(ID_A, PARTIAL, 50, now);
    mkdir_700(&rig.files().join(ID_B)).expect("an upload cut before its file");
    rig.store.sweep(now);
    assert_eq!(rig.listing(), Vec::<String>::new());
    assert_eq!(rig.counts(), (0, 0, 0));
}

/// A running upload is never touched, however old its file looks and however
/// often the sweep passes; it stores its file afterwards.
#[test]
fn a_running_upload_survives_the_sweep() {
    let rig = rig();
    let now = SystemTime::now();
    let mut swept = 0;
    let stored = rig.post_from(
        "?name=a.txt",
        3,
        &mut Short {
            left: 2,
            then: || {
                rig.store.sweep(now + 1_000 * HOUR);
                assert_eq!(rig.listing().len(), 2, "its directory and its file");
                swept += 1;
                Ok(1)
            },
        },
    );
    assert_eq!((stored.status, swept), (200, 1));
    assert_eq!(rig.counts(), (1, 3, 0));
    rig.store.sweep(now);
    assert_eq!(rig.counts(), (1, 3, 0), "a later sweep counts it once");
}

/// Only a directory named like an id is the store's: 32 lowercase hex digits.
#[test]
fn the_sweep_leaves_what_is_not_the_stores() {
    let rig = rig();
    let old = SystemTime::UNIX_EPOCH;
    let mut kept = Vec::new();
    for name in [
        "notes".to_string(),
        ID_A.to_uppercase(),
        ID_A[1..].to_string(),
        format!("{ID_A}0"),
        format!("{}g", &ID_A[1..]),
    ] {
        rig.put(&name, "a.txt", 1, old);
        kept.extend([name.clone(), format!("{name}/a.txt")]);
    }
    // A file, not a directory, under an id's name.
    std::fs::write(rig.files().join(ID_B), "x").expect("write a file");
    set_mtime(&rig.files().join(ID_B), old);
    kept.push(ID_B.to_string());
    kept.sort();

    rig.store.sweep(SystemTime::now());
    assert_eq!(rig.listing(), kept);
    assert_eq!(rig.counts(), (0, 0, 0));
}

/// A link is never followed: not one named like an id, and not one inside an
/// expired upload, which goes as a link with its directory.
#[cfg(unix)]
#[test]
fn the_sweep_never_touches_what_a_link_names() {
    let rig = rig();
    let target = rig.home.home().join("target");
    mkdir_700(&target).expect("the links' target");
    let precious = target.join("precious.txt");
    std::fs::write(&precious, "precious").expect("write");
    set_mtime(&precious, SystemTime::UNIX_EPOCH);
    set_mtime(&target, SystemTime::UNIX_EPOCH);

    rig.put(ID_A, "a.txt", 1, SystemTime::UNIX_EPOCH);
    std::os::unix::fs::symlink(&target, rig.files().join(ID_A).join("link")).expect("link");
    std::os::unix::fs::symlink(&target, rig.files().join(ID_B)).expect("link");

    rig.store.sweep(SystemTime::now());
    assert!(!rig.files().join(ID_A).exists(), "the expired upload went");
    assert_eq!(
        std::fs::read_to_string(&precious).expect("the target stands"),
        "precious"
    );
}

/// A directory the sweep cannot delete is named once while that lasts, still
/// counts, and stops no other deletion.
#[cfg(unix)]
#[test]
fn a_delete_that_fails_is_logged_once_and_still_counts() {
    use std::os::unix::fs::PermissionsExt as _;

    let rig = rig();
    rig.put(ID_A, "a.txt", 4, SystemTime::now());
    let locked = rig.files().join(ID_A);
    let chmod = |mode| {
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).expect("chmod");
    };
    chmod(0o500);
    if std::fs::write(locked.join("probe"), "").is_ok() {
        // Root writes through any mode, so there is no fault to pose.
        return;
    }
    rig.put(ID_B, "b.txt", 1, SystemTime::UNIX_EPOCH);

    let lines = crate::logline::LogLines::new();
    let capture = lines.capture_here();
    let later = SystemTime::now() + 25 * HOUR;
    rig.store.sweep(later);
    rig.store.sweep(later);
    drop(capture);
    chmod(0o700);
    assert_eq!(rig.listing(), [ID_A.to_string(), format!("{ID_A}/a.txt")]);
    assert_eq!(rig.counts(), (1, 4, 0));
    let logged = lines.snapshot();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(
        logged[0].contains(&format!("the upload {ID_A} cannot be deleted")),
        "{logged:?}"
    );

    rig.store.sweep(later);
    assert_eq!(rig.counts(), (0, 0, 0), "and it goes once it can");
}

/// What an ended upload could not delete goes on counting, and the next sweep
/// takes it.
#[cfg(unix)]
#[test]
fn an_ended_upload_that_cannot_be_deleted_still_counts() {
    use std::os::unix::fs::PermissionsExt as _;

    let rig = rig();
    let chmod = |mode| {
        for entry in std::fs::read_dir(rig.files()).expect("the store") {
            let dir = entry.expect("the upload's directory").path();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).expect("chmod");
        }
    };
    let mut body = Short {
        left: 70_000,
        then: || {
            chmod(0o500);
            Ok(0)
        },
    };
    let cut = rig.post_from("?name=a.txt", 80_000, &mut body);
    assert_eq!(cut.status, 400);
    if rig.listing().is_empty() {
        // Root deletes through any mode, so there is no fault to pose.
        return;
    }
    assert_eq!(rig.counts(), (1, 70_000, 0));
    chmod(0o700);
    rig.store.sweep(SystemTime::now());
    assert_eq!(rig.listing(), Vec::<String>::new());
    assert_eq!(rig.counts(), (0, 0, 0));
}

/// A `profiles.toml` caught mid-edit must not delete by the default what the
/// user keeps for longer; what an upload left is still no one's file.
#[test]
fn an_unreadable_setting_deletes_nothing_by_age() {
    let rig = rig();
    let profiles = rig.home.home().join(".clauth").join("profiles.toml");
    let now = SystemTime::now();
    rig.put(ID_A, "a.txt", 1, now - 100 * HOUR);
    rig.put(ID_B, PARTIAL, 1, now);

    // No settings ever read.
    std::fs::write(&profiles, "profiles = [").expect("write");
    rig.store.sweep(now);
    assert_eq!(rig.listing(), [ID_A.to_string(), format!("{ID_A}/a.txt")]);

    // The last ones that read stand, over a torn file and over a missing one.
    rig.set("keep_hours = 168");
    rig.store.sweep(now);
    std::fs::write(&profiles, "profiles = [").expect("write");
    rig.store.sweep(now);
    std::fs::remove_file(&profiles).expect("remove");
    rig.store.sweep(now);
    assert_eq!(rig.counts(), (1, 1, 0));
    rig.store.sweep(now + 68 * HOUR);
    assert_eq!(rig.counts(), (0, 0, 0));
}

/// The daemon's own loop: a first sweep at once, then one per interval, which
/// is well inside the five minutes a file may outlive its time.
#[test]
fn the_sweeper_keeps_sweeping_until_it_is_stopped() {
    assert!(SWEEP_EVERY <= Duration::from_secs(300));

    let rig = rig();
    rig.put(ID_A, "a.txt", 1, SystemTime::UNIX_EPOCH);
    let (stop, stopped) = crossbeam_channel::bounded(0);
    let sweeper = spawn_sweeper_every(Arc::clone(&rig.store), Duration::from_millis(50), stopped)
        .expect("start the sweeper");
    let gone = |id: &str| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while rig.files().join(id).exists() {
            assert!(Instant::now() < deadline, "{id} was never swept");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    gone(ID_A);
    rig.put(ID_B, "b.txt", 1, SystemTime::UNIX_EPOCH);
    gone(ID_B);
    drop(stop);
    sweeper.join().expect("the sweeper ends");
}

// -------------------------------------------------------------- the settings

/// A change counts from the next upload on, and a value that does not count as
/// written is named once, however many uploads meet it.
#[test]
fn a_setting_counts_from_the_next_upload_and_is_logged_once() {
    let rig = rig();
    let lines = crate::logline::LogLines::new();
    let _capture = lines.capture_here();
    let reason = |answer: Answer| answer.body["reason"].as_str().map(str::to_string);
    let over = 300 * 1_048_576;

    rig.set("max_mb = 2\nper_prompt = 3");
    assert_eq!(
        reason(rig.post_from("?name=a", over, &mut Untouched)).as_deref(),
        Some("that file is over the limit of 2 MB")
    );
    assert_eq!(rig.store.settings().expect("settings").per_prompt, 3);
    assert_eq!(lines.snapshot(), Vec::<String>::new());

    rig.set("max_mb = 500\nkeep_hours = \"a\\nweek\"");
    for _ in 0..3 {
        assert_eq!(
            reason(rig.post_from("?name=a", over, &mut Untouched)).as_deref(),
            Some("that file is over the limit of 200 MB")
        );
    }
    let said = |lines: &crate::logline::LogLines| -> Vec<String> {
        lines
            .snapshot()
            .iter()
            .map(|line| line[line.find("clauth api").expect("the API's line")..].to_string())
            .collect()
    };
    let first = [
        "clauth api: [serve.files] max_mb in profiles.toml holds \"500\": it is outside 1 to \
         200, so 200 counts",
        // TOML's own spelling of a text holding a line break, flattened to one
        // line.
        "clauth api: [serve.files] keep_hours in profiles.toml holds \"\\\"\\\"\\\" a \
         week\\\"\\\"\\\"\": it is not a whole number, so the default 24 counts",
    ];
    assert_eq!(said(&lines), first);

    // Another value is another line, and the first one back is none.
    rig.set("max_mb = 501");
    rig.store.settings();
    rig.set("max_mb = 500");
    rig.store.settings();
    assert_eq!(said(&lines).len(), 3, "{:?}", said(&lines));

    // `upload_minutes` is the time an upload gets.
    rig.set("upload_minutes = 7");
    assert_eq!(rig.store.upload_time(), Duration::from_secs(420));
}
