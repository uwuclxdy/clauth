//! `clauth daemon --listen` — the TLS REST API.
//!
//! Opt-in, off unless an address is passed. It exists for one deployment: the
//! daemon on the machine that holds the accounts, a client (the tray) on
//! another machine on the same network. Everything else about the daemon stays
//! file-based.
//!
//! Cross-platform, like the rest of clauth: macOS, Linux, and Windows. Only
//! [`tls`] knows which platform it is on — where lego's certificates live and
//! how this host's FQDN is discovered. Nothing else below branches.
//!
//! Shape:
//!   * **TLS always.** There is no plaintext mode and no flag to ask for one —
//!     a bearer token crosses this connection on every request.
//!   * **A device always.** Every route but the pairing redemption needs
//!     `Authorization: Bearer <token>` from a paired device, and the switch
//!     needs one paired with control; see [`devices`], [`pairing`], and the
//!     table in [`routes`]. The terminal stream's upgrade also takes a
//!     [`ticket`] that device minted, since a page can set no header on a
//!     WebSocket. A CORS preflight from an origin in `[serve] app_origins` is
//!     the one answer before authentication on any path: one fixed head, the
//!     same for every path and method.
//!   * **Operations.** The health check, the status feed, the OpenAPI document,
//!     the account switch and the fallback-chain edits (order, per-member
//!     threshold, wrap-off; control devices only), and the pairing redemption.
//!     The switch goes through the same action the MCP tool uses, so anything
//!     needing human eyes is refused here too.
//!   * **Thread per connection**, capped and time-bounded. Connections persist
//!     across requests and serve pipelined ones in order; see [`http`] for the
//!     framing rules that makes safe. No async runtime.

pub(crate) mod agent;
pub(crate) mod agents;
pub(crate) mod chain;
pub(crate) mod create;
pub(crate) mod devices;
mod events;
pub(crate) mod files;
pub(crate) mod gateway;
pub(crate) mod http;
pub(crate) mod pairing;
pub(crate) mod panes;
pub(crate) mod proxies;
pub(crate) mod push;
pub(crate) mod routes;
pub(crate) mod sessions;
pub(crate) mod terminal;
pub(crate) mod ticket;
pub(crate) mod tls;

use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::logline::logline;
use crate::profile::ConfigHandle;

use routes::ApiContext;

/// How often the push follower retries a herdr that is absent or dropped:
/// each retry re-resolves the socket through one bounded herdr call.
const PUSH_FOLLOW_RETRY: Duration = Duration::from_secs(15);

/// Start Web Push for the daemon's life: the sending thread, the herdr
/// follower turning a pane's move into `blocked` into a push, and the wiring
/// that hands the bridge hub the sender's inbox. `None` when the sender cannot
/// start: the API serves on, and nothing is pushed.
#[cfg_attr(not(unix), allow(unused_variables))]
pub(crate) fn start_push(ctx: &ApiContext) -> Option<crate::push::Queue> {
    let queue = match crate::push::spawn(panes::real_probe()) {
        Ok(queue) => queue,
        Err(e) => {
            logline!("clauth daemon: {e:#}; no push is sent");
            return None;
        }
    };
    #[cfg(unix)]
    if let Some(bridge) = &ctx.bridge {
        bridge.wire_push(queue.clone());
    }
    let follower = queue.clone();
    #[cfg(unix)]
    let bridge = ctx.bridge.clone();
    #[cfg(unix)]
    let probe = std::sync::Arc::new(panes::real_probe());
    let spawned = std::thread::Builder::new()
        .name("clauth-push-herdr".to_string())
        .spawn(move || {
            let resolve = events::production_herdr_resolver();
            events::follow_blocked(resolve.as_ref(), PUSH_FOLLOW_RETRY, None, &mut |pane_id| {
                #[cfg(unix)]
                on_pane_blocked(bridge.as_deref(), probe.as_ref(), &follower, pane_id);
                #[cfg(not(unix))]
                follower.send(crate::push::Trigger::Blocked { pane_id });
                std::ops::ControlFlow::Continue(())
            });
        });
    if let Err(e) = spawned {
        logline!(
            "clauth daemon: failed to start the herdr follower ({e}); no blocked push is sent"
        );
    }
    Some(queue)
}

/// The follower's one blocked pane: skip the push when the hub holds a live
/// mod instance on the pane's agent session — the mod is the only `blocked`
/// push source for its session (WP-8) — else push as base did, as the pane's
/// own. A failed or empty probe (no session id readable) treats the pane as
/// mod-less and pushes.
#[cfg(unix)]
fn on_pane_blocked(
    bridge: Option<&crate::daemon::bridge::Hub>,
    probe: &panes::PaneProbe,
    queue: &crate::push::Queue,
    pane_id: String,
) {
    let has_mod = panes::pane_session_id(probe, &pane_id)
        .is_some_and(|session| bridge.is_some_and(|hub| hub.has_live_instance(&session)));
    if has_mod {
        return;
    }
    // Ruled exception (WP-8): a pane whose session id the probe could not read
    // pushes as base did, mod-less, even when the pane is a live mod session
    // that already announced — herdr's miss can double one push.
    queue.send(crate::push::Trigger::Blocked { pane_id });
}

/// Concurrent connections served at once. The cap is what stops a connection
/// flood from spawning threads without bound.
///
/// Raised from 8 when connections became persistent: a slot is now held for a
/// client's whole polling session rather than for one request, so the old
/// figure would have let a handful of idle clients lock everyone else out.
const MAX_CONNECTIONS: usize = 32;
/// How long the accept loop pauses after an error it cannot attribute to one
/// connection, so a persistent failure cannot spin a core.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// The three bounds on one connection, together in one place because they only
/// make sense relative to each other and because getting that relationship
/// wrong is exactly how the advertised keep-alive window came to be a lie.
///
/// Injected rather than read from constants so a test can drive a whole
/// connection lifecycle in milliseconds instead of minutes; production always
/// passes [`Limits::DEFAULT`].
#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// How long ONE read or write may block. Short, because mid-request it is
    /// the defense against a peer trickling bytes to hold a slot.
    pub(crate) io_timeout: Duration,
    /// How long a connection may live in total, idle time included. Must be
    /// well above a client's polling interval or the connection is never
    /// actually reused; must stay finite so no client holds a slot forever.
    /// A paired device's file upload alone runs past it: for at most
    /// `[serve.files] upload_minutes`, and one `io_timeout` more to take in
    /// what an upload that ran out of time still sends.
    pub(crate) lifetime: Duration,
    /// Requests served on one connection before it is closed. Bounds how long
    /// one client can hold a slot no matter how politely it behaves.
    pub(crate) max_requests: u32,
}

impl Limits {
    pub(crate) const DEFAULT: Self = Self {
        io_timeout: Duration::from_secs(10),
        // Comfortably above the tray's 30s poll, so a polling client reuses its
        // connection for several polls rather than handshaking every time.
        lifetime: Duration::from_secs(120),
        max_requests: 100,
    };
}

/// Live connection count, and whether we have already said we are saturated.
/// The flag makes the "at capacity" line fire on the transition rather than
/// once per rejected connection — otherwise the flood being rejected would
/// simply move into `daemon.log`.
static LIVE_CONNECTIONS: AtomicUsize = AtomicUsize::new(0);
static SATURATION_LOGGED: AtomicBool = AtomicBool::new(false);

/// How far the connection count must fall before another "at capacity" line is
/// allowed.
///
/// Hysteresis, and the whole reason the flag works at all. Re-arming on ANY
/// release re-armed it constantly: at the cap a flood ends one connection and
/// takes its slot immediately, so every refusal found the flag clear and logged
/// — which is the per-rejection spam the flag exists to prevent, just reached by
/// a longer route. Half the cap is a level the server only reaches by genuinely
/// coming back down, which is what makes the next line a new episode.
const SATURATION_REARM_BELOW: usize = MAX_CONNECTIONS / 2;

/// Decrements [`LIVE_CONNECTIONS`] however the handler thread ends, panic
/// included — a leaked slot here would permanently shrink the cap.
struct ConnectionSlot;

impl Drop for ConnectionSlot {
    fn drop(&mut self) {
        // `fetch_sub` returns the value BEFORE the subtraction.
        let remaining = LIVE_CONNECTIONS.fetch_sub(1, Ordering::AcqRel) - 1;
        if remaining < SATURATION_REARM_BELOW {
            SATURATION_LOGGED.store(false, Ordering::Release);
        }
    }
}

/// Claim a connection slot, or `None` when the server is already at
/// [`MAX_CONNECTIONS`].
///
/// Split out of the accept loop so the cap is testable without a socket: it is
/// the only thing standing between a connection flood and unbounded thread
/// creation, which makes it the piece most worth pinning.
///
/// The check and the increment are ONE atomic operation, so the cap cannot be
/// overshot however many threads call this. The earlier load-then-`fetch_add`
/// left a window between them and leaned on there being exactly one accepting
/// thread to keep that window harmless — an invariant that lives in the caller,
/// not here, and that a second acceptor would break silently.
fn claim_slot() -> Option<ConnectionSlot> {
    let claimed = LIVE_CONNECTIONS
        .try_update(Ordering::AcqRel, Ordering::Acquire, |live| {
            (live < MAX_CONNECTIONS).then_some(live + 1)
        })
        .is_ok();
    if claimed {
        return Some(ConnectionSlot);
    }
    // Say so once per saturation episode rather than once per rejected
    // connection: otherwise the flood being refused just moves into
    // `daemon.log`. See [`SATURATION_REARM_BELOW`] for when the next episode
    // may start.
    if !SATURATION_LOGGED.swap(true, Ordering::AcqRel) {
        logline!(
            "clauth api: at {MAX_CONNECTIONS} concurrent connections; refusing more \
             until one finishes"
        );
    }
    None
}

/// The listener's TLS identity and bind address, read by [`prepare`] above the
/// singleton claim and consumed by [`serve_prepared`] below it — a standby
/// carries one through its park. The certificate is re-read after a promotion
/// ([`Prepared::reload_certificate`]), since the park is unbounded.
pub(crate) struct Prepared {
    listen: SocketAddr,
    tls_config: Arc<rustls::ServerConfig>,
    /// The name the certificate serves ([`tls::Identity::name`]).
    served_name: Option<String>,
}

impl Prepared {
    /// Re-read the certificate into this listener's config, through the same
    /// builder [`prepare`] used. `daemon::serve` calls this right after a
    /// standby's promotion: the park it returns from is unbounded, and without
    /// the re-read a renewal landing during it would be served only at the
    /// daemon's next restart. An unreadable replacement is fatal on purpose,
    /// exactly like every failure in [`serve_prepared`]: the operator asked for
    /// a listener, and silently keeping the stale identity would look healthy
    /// while every client's trust in it expired. Nothing else calls this — a
    /// start that did not park read the certificate moments before serving.
    pub(crate) fn reload_certificate(&mut self, certs: &tls::CertSource) -> Result<()> {
        let identity = tls::server_config(certs, self.listen.ip())
            .context("failed to reload the TLS certificate after the standby promotion")?;
        self.tls_config = identity.config;
        self.served_name = identity.name;
        Ok(())
    }
}

/// Read the TLS identity and hold it for [`serve_prepared`], which binds and
/// serves below the singleton claim.
///
/// Split from [`serve_prepared`] so `daemon::serve` can settle the certificate
/// BEFORE claiming the singleton. Under `--replace` the claim terminates the
/// running daemon, so a certificate that had just been renewed badly used to
/// take the incumbent down and then abort — leaving the host with no daemon at
/// all, and with it no refresh and no auto-switch, not merely no listener.
/// `wiki/REST-API.md` recommends `clauth daemon --replace --listen` as the
/// post-`lego renew` hook, which makes the documented automation the trigger.
/// Settled first, a bad renewal is a no-op: the incumbent keeps running.
/// The `--standby` park the result can be carried through is unbounded, so
/// `daemon::serve` re-reads the certificate after a promotion
/// ([`Prepared::reload_certificate`]) rather than serving what was built here.
///
/// The legacy import runs in [`serve_prepared`] too, below the claim and below
/// a standby's promotion, so a start that dies on this certificate or yields
/// as redundant imports nothing.
///
/// The handover probe's answer runs the same read (via
/// `daemon::listener_setup`), so the probe judges the exact start the exec
/// would run.
pub(crate) fn prepare(listen: SocketAddr, certs: &tls::CertSource) -> Result<Prepared> {
    let identity = tls::server_config(certs, listen.ip())?;
    Ok(Prepared {
        listen,
        tls_config: identity.config,
        served_name: identity.name,
    })
}

/// Build the mod bridge and the API context together (unix): a bridge bind or
/// spawn failure leaves `bridge` `None` and the daemon still serving (SB-1).
/// Split from [`serve_prepared`] so a test drives the failure without a TLS
/// identity.
#[cfg(unix)]
pub(crate) fn build_context(
    config: ConfigHandle,
    status_path: PathBuf,
    live: super::LiveStores,
    memory_stores: crate::usage::MemoryStores,
) -> Arc<ApiContext> {
    let bridge = crate::daemon::bridge::start();
    ApiContext::new(
        config,
        status_path,
        Some(live),
        Some(memory_stores),
        panes::real_probe(),
        events::production_herdr_resolver(),
        terminal::real_terminal_spawn(),
        create::real_session_spawn(),
        bridge,
    )
}

/// Bind the listener [`prepare`] set up, fold in the legacy token, and start
/// serving on it.
///
/// The bind and the import deliberately happen here, below the singleton claim
/// and below a standby's promotion. The import is the one write a listener's
/// start makes to `~/.clauth`, and a start that will not serve (redundant,
/// TLS-dead, or without its port) has no business making it. Binding above
/// the claim died `--replace --listen` on the port its dying incumbent still
/// held, exited a plain second instance non-zero on a boot race its contract
/// says it wins by yielding, and had a parked standby holding a listening
/// socket nothing accepted on for the whole park. A re-exec'd image whose
/// handed-over listener validated adopts that socket instead of binding: it
/// never closed, so the port never dropped between the images. Every failure
/// here is fatal to the daemon by design (the caller propagates it): the
/// operator asked for a listener, and a daemon that silently ran without one
/// would look healthy while the remote client stayed dark.
pub(crate) fn serve_prepared(
    prepared: Prepared,
    config: ConfigHandle,
    status_path: PathBuf,
    live: super::LiveStores,
    memory_stores: crate::usage::MemoryStores,
) -> Result<Arc<ApiContext>> {
    let Prepared {
        listen,
        tls_config,
        served_name,
    } = prepared;
    let listener = match super::exec_handover::take_listener(listen) {
        Some(listener) => listener,
        None => TcpListener::bind(listen)
            .with_context(|| format!("failed to bind the REST API to {listen}"))?,
    };
    // Registered so THIS image's own re-exec hands the socket over in turn.
    #[cfg(unix)]
    super::exec_handover::register_listener({
        use std::os::fd::AsRawFd as _;
        listener.as_raw_fd()
    });
    // The port the kernel picked when `:0` was asked, not the asked-for one.
    let bound = listener
        .local_addr()
        .context("failed to read the REST API's bound address")?;
    match served_name {
        Some(host) => {
            let slot = crate::daemon::status_json::ListenSlot {
                host,
                port: bound.port(),
            };
            if live.listen.set(slot).is_err() {
                logline!("clauth daemon: a listen address was already published; keeping it");
            }
        }
        None => logline!(
            "clauth daemon: the REST API's certificate does not cover the name its file is \
             named for and carries no non-wildcard DNS name, so status.json publishes no listen \
             address; pairing links need [serve] public_address"
        ),
    }
    devices::import_legacy()?;
    devices::note_at_start();
    let ctx = {
        #[cfg(unix)]
        {
            build_context(config, status_path, live, memory_stores)
        }
        #[cfg(not(unix))]
        {
            ApiContext::new(
                config,
                status_path,
                Some(live),
                Some(memory_stores),
                panes::real_probe(),
                events::production_herdr_resolver(),
                terminal::real_terminal_spawn(),
                create::real_session_spawn(),
            )
        }
    };

    // Before the first request, so an upload is weighed against what a daemon
    // before this one left on disk.
    ctx.uploads.sweep(std::time::SystemTime::now());
    let accept_ctx = Arc::clone(&ctx);
    let spawned = std::thread::Builder::new()
        .name("clauth-api-accept".into())
        .spawn(move || accept_loop(&listener, &tls_config, &accept_ctx));
    spawned.context("failed to spawn the REST API accept thread")?;

    logline!("clauth daemon: REST API listening on https://{bound}");
    Ok(ctx)
}

fn accept_loop(
    listener: &TcpListener,
    tls_config: &Arc<rustls::ServerConfig>,
    ctx: &Arc<ApiContext>,
) {
    loop {
        let (stream, peer) = match listener.accept() {
            Ok(accepted) => accepted,
            Err(e) => {
                logline!("clauth api: accept failed: {e}");
                std::thread::sleep(ACCEPT_BACKOFF);
                continue;
            }
        };

        let Some(slot) = claim_slot() else {
            // Dropped before the handshake — the cheapest possible refusal, and
            // it costs an attacker a full TCP round trip per attempt.
            drop(stream);
            continue;
        };

        let tls_config = Arc::clone(tls_config);
        let ctx = Arc::clone(ctx);
        let spawned = std::thread::Builder::new()
            .name("clauth-api-conn".into())
            .spawn(move || {
                // Moved in, so the slot is released when this thread ends
                // however it ends.
                let _slot = slot;
                serve_connection(stream, peer, &tls_config, &ctx, Limits::DEFAULT);
            });
        if let Err(e) = spawned {
            // The slot moved into the closure that was never created, so it
            // dropped with it; nothing to release here.
            logline!("clauth api: failed to spawn a connection thread: {e}");
        }
    }
}

/// Whether a write failure on a stream answer is just the client leaving early.
/// A stream is the rest of the connection by definition, so a client that
/// closes before the lifetime is the normal end, not a write failure; the same
/// error kinds on a plain response keep the failure wording.
fn is_client_stream_close(is_stream: bool, e: &std::io::Error) -> bool {
    is_stream
        && matches!(
            e.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
        )
}

/// The socket under a TLS session for as long as an upload's body is read. A
/// TLS read asks the socket until a whole record is in, so a peer trickling one
/// record could hold a single read for hours: the deadline has to hold here,
/// below the session.
struct BoundedSocket<'a> {
    socket: &'a TcpStream,
    io_timeout: Duration,
    deadline: std::time::Instant,
}

impl std::io::Read for BoundedSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self
            .deadline
            .saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        if left < self.io_timeout {
            // Best effort: on a failure the longer timeout set before stands.
            drop(self.socket.set_read_timeout(Some(left)));
        }
        self.socket.read(buf)
    }
}

impl std::io::Write for BoundedSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.socket.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.socket.flush()
    }
}

/// Run `read` over the connection's plaintext, each read of the socket bounded
/// by `limits.io_timeout` and all of them by `deadline`.
fn with_body_stream<T>(
    tls: &mut rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
    limits: Limits,
    deadline: std::time::Instant,
    read: impl FnOnce(&mut dyn std::io::Read) -> T,
) -> T {
    let mut socket = BoundedSocket {
        socket: &tls.sock,
        io_timeout: limits.io_timeout,
        deadline,
    };
    let done = read(&mut rustls::Stream::new(&mut tls.conn, &mut socket));
    drop(tls.sock.set_read_timeout(Some(limits.io_timeout)));
    done
}

/// One connection: handshake, then requests until the client stops asking, the
/// budget runs out, or something goes wrong.
///
/// Requests are served strictly one at a time. That is what keeps a pipelining
/// client's responses in the order it asked for them, and it means a `POST
/// /api/v1/switch` on a reused connection is serialized against the next request
/// exactly as it would be on its own.
fn serve_connection(
    stream: TcpStream,
    peer: SocketAddr,
    tls_config: &Arc<rustls::ServerConfig>,
    ctx: &ApiContext,
    limits: Limits,
) {
    let _ = stream.set_read_timeout(Some(limits.io_timeout));
    let _ = stream.set_write_timeout(Some(limits.io_timeout));
    let _ = stream.set_nodelay(true);

    let conn = match rustls::ServerConnection::new(Arc::clone(tls_config)) {
        Ok(conn) => conn,
        Err(e) => {
            logline!("clauth api: TLS setup failed for {peer}: {e}");
            return;
        }
    };
    let opened = std::time::Instant::now();
    let expires = opened + limits.lifetime;
    // The FIRST request gets only `io_timeout` to arrive: a client that
    // connects and says nothing has not earned the idle allowance, and at 32
    // slots the difference between 10s and the full lifetime is what a trivial
    // flood would exploit. An established connection then gets the rest.
    let mut reader = http::RequestReader::new(
        rustls::StreamOwned::new(conn, stream),
        expires.min(opened + limits.io_timeout),
    );
    let mut served: u32 = 0;

    loop {
        // The TLS handshake runs lazily inside the first read here, so a
        // plaintext client or a bad SNI surfaces as an IO error and gets no
        // response: there is no secure channel to answer over.
        let mut request = match reader.next_request() {
            // Clean close, or an idled-out budget, between requests. Either is
            // how a kept-alive connection normally ends.
            Ok(None) => break,
            Ok(Some(req)) => req,
            Err(http::RequestError::Io(e)) => {
                if served == 0 {
                    logline!("clauth api: {peer}: connection failed before a request arrived: {e}");
                }
                break;
            }
            Err(e) => {
                // A framing error means we no longer know where the next
                // message would start, so answer and close rather than try to
                // resynchronize on a stream an attacker may be framing.
                let response = e.response();
                logline!("clauth api: {peer} - <unparsed> -> {}", response.status);
                let _ = http::write_response(
                    reader.stream_mut(),
                    response,
                    &http::Disposition::Close,
                    expires,
                );
                break;
            }
        };

        let arrived = std::time::Instant::now();
        served = served.saturating_add(1);
        let summary = http::request_summary(&request.method, &request.path);
        // Judged here, ahead of authentication and of any route lookup: a
        // preflight carries no bearer, and its one fixed answer names no path.
        let cors = http::Cors::judge(&routes::listed_origins(ctx), &request.cross_origin)
            .settle_preflight(&request);
        let origin_field = cors.log_field(&request.cross_origin);
        request.cross_origin.refused = cors.refuses(&request.cross_origin);
        let handled = if cors.is_preflight() {
            routes::Handled {
                response: http::Response::raw_json(200, Vec::new()),
                device: None,
                hijack: None,
            }
        } else {
            routes::handle(ctx, &request, peer)
        };

        // A validated WebSocket upgrade takes the connection over: write the
        // 101 head, then run the terminal bridge to the socket's end. The
        // bridge owns everything from here — framing, the herdr child, the
        // close — so this connection serves no further requests.
        if let Some(hijack) = handled.hijack {
            let device = handled
                .device
                .as_deref()
                .map_or_else(|| "-".to_string(), http::sanitize_for_log);
            logline!(
                "clauth api: {peer} {device} {summary} -> 101{origin_field}{}",
                hijack.auth_field()
            );
            if let Err(e) = http::write_upgrade_head(
                reader.stream_mut(),
                &hijack.accept,
                hijack.selected_protocol(),
            ) {
                logline!("clauth api: {peer}: failed to write the upgrade head: {e}");
                break;
            }
            let (stream, leftover) = reader.into_parts();
            terminal::run(
                stream,
                leftover,
                hijack,
                &ctx.terminal_spawn,
                &ctx.terminal_holders,
                expires,
            );
            return;
        }

        let mut response = if request.method == "HEAD" {
            handled.response.into_head()
        } else {
            handled.response
        };
        // An upload from a paired device gets its own time, counted from its
        // head, for its body and for what is read past a refusal alike. From
        // anyone else not one more byte is read.
        let mut upload = request
            .unread
            .take()
            .filter(|_| handled.device.is_some())
            .map(|body| (body, arrived + ctx.uploads.upload_time()));
        let mut upload_field = String::new();
        if let Some((body, deadline)) = &mut upload {
            let size = body.declared();
            upload_field =
                size.map_or_else(|| " size=-".to_string(), |size| format!(" size={size}"));
            if let Some(intake) = response.intake.take() {
                let note;
                (response, note) =
                    with_body_stream(reader.stream_mut(), limits, *deadline, |stream| {
                        intake.receive(body, stream)
                    });
                upload_field.push_str(&note);
            }
        }
        response.cors = cors;

        // Both sides have to agree, and the budget is ours alone to enforce.
        // What is advertised is the budget genuinely left, so a client is never
        // told it has time it does not have.
        //
        // An answer keeps the connection when a success answered it or when a
        // device earned a non-401 answer; nothing else does. A preflight earns
        // nothing whatever its status: its 200 needs only an origin, and an
        // origin is no secret. A 401 closes the connection even when a handler
        // wrote it after the router stamped the device on the request — a
        // device revoked while a long poll or a push subscription re-checked
        // its row is owed the close its next request would get; the line still
        // names it, so the refusal reads as one from that device. Otherwise
        // anyone able to reach the port could hold a slot for the whole budget
        // by sending one bogus request and going quiet, and at 32 slots that is
        // a lockout for the price of a TCP connection; and every wrong pairing
        // code costs its sender a new connection rather than one more request
        // on an open one. Before connections persisted, one socket timeout
        // capped the hold; now the budget would. A real client presents its
        // token, and a pairing that succeeds may carry on, so this costs
        // nothing legitimate.
        //
        // An upload answered before its body was in closes too: what is left
        // of the body stands where the next request would.
        let earned = !response.cors.is_preflight()
            && ((handled.device.is_some() && response.status != 401)
                || (200..300).contains(&response.status));
        let at_next_request = upload.as_ref().is_none_or(|(body, _)| body.is_spent());
        let remaining = expires.saturating_duration_since(std::time::Instant::now());
        let disposition = if request.keep_alive
            && earned
            && at_next_request
            && served < limits.max_requests
            && !remaining.is_zero()
        {
            http::Disposition::KeepAlive {
                timeout_secs: remaining.as_secs(),
                max_requests: limits.max_requests - served,
            }
        } else {
            http::Disposition::Close
        };
        // A stream is the rest of the connection by definition, so it always
        // closes once the writer returns, whatever the request asked for.
        let is_stream = response.stream.is_some();
        let disposition = if is_stream {
            http::Disposition::Close
        } else {
            disposition
        };

        let device = handled
            .device
            .as_deref()
            .map_or_else(|| "-".to_string(), http::sanitize_for_log);
        logline!(
            "clauth api: {peer} {device} {summary} -> {}{origin_field}{upload_field}",
            response.status
        );
        if let Err(e) = http::write_response(reader.stream_mut(), response, &disposition, expires) {
            if is_client_stream_close(is_stream, &e) {
                logline!("clauth api: {peer}: stream closed by the client");
            } else if at_next_request {
                // A client that left mid-upload is in that upload's own line.
                logline!("clauth api: {peer}: failed to write the response: {e}");
            }
            break;
        }
        if matches!(disposition, http::Disposition::Close) {
            // A socket closed with bytes unread resets the connection, and a
            // client still sending would lose the answer just written.
            if let Some((body, deadline)) = &mut upload {
                let until = (*deadline).max(std::time::Instant::now() + limits.io_timeout);
                with_body_stream(reader.stream_mut(), limits, until, |stream| {
                    body.discard(stream);
                });
            }
            break;
        }
        // Established: the idle wait for the next request runs to the
        // connection's own expiry, not to one socket timeout.
        reader.set_deadline(expires);
    }

    // Close cleanly so the client sees an orderly shutdown rather than a
    // truncation it has to distinguish from an attack.
    let mut tls_stream = reader.into_inner();
    tls_stream.conn.send_close_notify();
    let _ = std::io::Write::flush(&mut tls_stream);
}

#[cfg(test)]
#[path = "../../../tests/inline/daemon_api_server.rs"]
pub(crate) mod tests;
