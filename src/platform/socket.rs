//! The local socket: a unix socket, on Windows a named pipe, for the user alone.

#[cfg(unix)]
pub use on_unix::{Listener, Stream, connect};
#[cfg(windows)]
pub use on_windows::{Listener, Stream, connect};

/// Who is at the other end of a connection, as the system says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer {
    /// Whether it runs as the user of this process.
    pub same_user: bool,
    /// The user's number, where the system has one.
    pub uid: Option<u32>,
    /// `None` when the system cannot name it here, as for one in a pid namespace of its own.
    pub pid: Option<u32>,
}

#[cfg(unix)]
mod on_unix {
    use std::{
        fs, io,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        time::Duration,
    };

    use tokio::net::UnixListener;
    pub use tokio::net::UnixStream as Stream;

    use super::Peer;
    use crate::platform::{files, random_hex};

    /// The open socket. Only the holder of the lock may have one.
    #[derive(Debug)]
    pub struct Listener {
        socket: UnixListener,
        path: PathBuf,
    }

    impl Listener {
        /// Opens the socket. One that an engine left behind is replaced.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
            files::make_folder(folder)?;
            files::close_to_others(folder)?;
            // It gets its rights under another name, so nobody ever finds it open to all.
            files::sweep_staged(folder, Duration::ZERO)?;
            let staged = folder.join(format!(".s{}.staged", random_hex(2)));
            let socket = UnixListener::bind(&staged)?;
            let placed = fs::set_permissions(&staged, fs::Permissions::from_mode(0o600))
                .and_then(|()| fs::rename(&staged, path));
            if let Err(error) = placed {
                drop(files::remove(&staged));
                return Err(error);
            }
            Ok(Self {
                socket,
                path: path.to_path_buf(),
            })
        }

        /// Waits for the next connection.
        pub async fn accept(&self) -> io::Result<(Stream, Peer)> {
            let (stream, _) = self.socket.accept().await?;
            let peer = peer_of(&stream)?;
            Ok((stream, peer))
        }

        /// Closes the socket and takes its file away.
        pub fn close(self) -> io::Result<()> {
            drop(self.socket);
            files::remove(&self.path)
        }
    }

    /// Connects to the engine. Any error means that none is there.
    pub async fn connect(path: &Path) -> io::Result<Stream> {
        Stream::connect(path).await
    }

    #[cfg(target_os = "linux")]
    fn peer_of(stream: &Stream) -> io::Result<Peer> {
        /// The kernel's own layout, read by hand: a peer whose pid has no number here has the pid
        /// 0, which rustix's type cannot hold.
        #[repr(C)]
        struct Credentials {
            pid: i32,
            uid: u32,
            gid: u32,
        }
        const SOL_SOCKET: i32 = 1;
        const SO_PEERCRED: i32 = 17;
        unsafe extern "C" {
            fn getsockopt(
                socket: i32,
                level: i32,
                name: i32,
                value: *mut std::ffi::c_void,
                size: *mut u32,
            ) -> i32;
        }
        use std::os::fd::AsRawFd;
        let mut told = Credentials {
            pid: 0,
            uid: u32::MAX,
            gid: u32::MAX,
        };
        let mut size = u32::try_from(size_of::<Credentials>()).unwrap_or_default();
        // SAFETY: the socket is open for the length of the call, and `told` is `size` bytes long
        // and writable.
        let failed = unsafe {
            getsockopt(
                stream.as_raw_fd(),
                SOL_SOCKET,
                SO_PEERCRED,
                (&raw mut told).cast(),
                &raw mut size,
            )
        } != 0;
        if failed {
            return Err(io::Error::last_os_error());
        }
        Ok(Peer {
            same_user: told.uid == rustix::process::geteuid().as_raw(),
            uid: Some(told.uid),
            pid: u32::try_from(told.pid).ok().filter(|pid| *pid != 0),
        })
    }

    #[cfg(not(target_os = "linux"))]
    fn peer_of(stream: &Stream) -> io::Result<Peer> {
        use std::os::fd::AsRawFd;
        /// `SOL_LOCAL` and `LOCAL_PEERPID` of `sys/un.h`.
        const SOL_LOCAL: i32 = 0;
        const LOCAL_PEERPID: i32 = 2;
        unsafe extern "C" {
            fn getpeereid(socket: i32, uid: *mut u32, gid: *mut u32) -> i32;
            fn getsockopt(
                socket: i32,
                level: i32,
                name: i32,
                value: *mut std::ffi::c_void,
                size: *mut u32,
            ) -> i32;
        }
        let socket = stream.as_raw_fd();
        let (mut uid, mut gid) = (u32::MAX, u32::MAX);
        // SAFETY: the socket is open for the length of the call, and both places are writable.
        if unsafe { getpeereid(socket, &raw mut uid, &raw mut gid) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut pid = 0_i32;
        let mut size = u32::try_from(size_of::<i32>()).unwrap_or_default();
        // SAFETY: the socket is open for the length of the call, and `pid` is `size` bytes long
        // and writable.
        let failed = unsafe {
            getsockopt(
                socket,
                SOL_LOCAL,
                LOCAL_PEERPID,
                (&raw mut pid).cast(),
                &raw mut size,
            )
        } != 0;
        Ok(Peer {
            same_user: uid == rustix::process::geteuid().as_raw(),
            uid: Some(uid),
            pid: u32::try_from(pid).ok().filter(|pid| *pid != 0 && !failed),
        })
    }
}

#[cfg(windows)]
mod on_windows {
    use std::{
        ffi::OsString,
        io,
        path::Path,
        pin::Pin,
        task::{Context, Poll},
        time::Duration,
    };

    use tokio::{
        io::{AsyncRead, AsyncWrite, ReadBuf},
        net::windows::named_pipe::{
            ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
        },
        sync::Mutex,
    };
    use windows_sys::Win32::{
        Foundation::ERROR_PIPE_BUSY, System::Pipes::GetNamedPipeClientProcessId,
    };

    use super::{Peer, rights::ForTheUserAlone};

    /// One end of a connection.
    #[derive(Debug)]
    pub enum Stream {
        Server(NamedPipeServer),
        Client(NamedPipeClient),
    }

    impl AsyncRead for Stream {
        fn poll_read(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_read(cx, buf),
                Self::Client(pipe) => Pin::new(pipe).poll_read(cx, buf),
            }
        }
    }

    impl AsyncWrite for Stream {
        fn poll_write(
            self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<io::Result<usize>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_write(cx, buf),
                Self::Client(pipe) => Pin::new(pipe).poll_write(cx, buf),
            }
        }

        fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_flush(cx),
                Self::Client(pipe) => Pin::new(pipe).poll_flush(cx),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            match self.get_mut() {
                Self::Server(pipe) => Pin::new(pipe).poll_shutdown(cx),
                Self::Client(pipe) => Pin::new(pipe).poll_shutdown(cx),
            }
        }
    }

    /// The open pipe. Only the holder of the lock may have one.
    #[derive(Debug)]
    pub struct Listener {
        name: OsString,
        rights: ForTheUserAlone,
        /// The instance that the next client gets.
        next: Mutex<NamedPipeServer>,
    }

    impl Listener {
        /// Opens the pipe, as the first of its name: one that stands there already belongs to
        /// somebody else.
        pub fn bind(path: &Path) -> io::Result<Self> {
            let name = path.as_os_str().to_owned();
            let rights = ForTheUserAlone::new()?;
            let next = Mutex::new(instance(&name, &rights, true)?);
            Ok(Self { name, rights, next })
        }

        /// Waits for the next connection.
        pub async fn accept(&self) -> io::Result<(Stream, Peer)> {
            // The one lock held over a wait: `accept` has one caller, so nobody waits for it.
            let mut next = self.next.lock().await;
            next.connect().await?;
            let after = instance(&self.name, &self.rights, false)?;
            let pipe = std::mem::replace(&mut *next, after);
            drop(next);
            let peer = Peer {
                // The pipe is open to this user alone, so nobody else gets this far.
                same_user: true,
                uid: None,
                pid: client_of(&pipe),
            };
            Ok((Stream::Server(pipe), peer))
        }

        /// Closes the pipe. Its name goes with its last instance.
        pub fn close(self) -> io::Result<()> {
            drop(self);
            Ok(())
        }
    }

    fn instance(
        name: &OsString,
        rights: &ForTheUserAlone,
        first: bool,
    ) -> io::Result<NamedPipeServer> {
        let mut attributes = rights.attributes();
        // SAFETY: `attributes` is a whole `SECURITY_ATTRIBUTES` whose descriptor lives as long as
        // `rights`, longer than the call.
        unsafe {
            ServerOptions::new()
                .first_pipe_instance(first)
                .reject_remote_clients(true)
                .create_with_security_attributes_raw(name, (&raw mut attributes).cast())
        }
    }

    fn client_of(pipe: &NamedPipeServer) -> Option<u32> {
        use std::os::windows::io::AsRawHandle;
        let mut pid = 0;
        // SAFETY: the handle is an open server end of a pipe, and `pid` is writable.
        let told = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut pid) };
        (told != 0 && pid != 0).then_some(pid)
    }

    /// Connects to the engine. Any error means that none is there.
    pub async fn connect(path: &Path) -> io::Result<Stream> {
        loop {
            match ClientOptions::new().open(path) {
                // Every instance is taken for the moment, so there is an engine.
                Err(error)
                    if error.raw_os_error().map(i32::cast_unsigned) == Some(ERROR_PIPE_BUSY) =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                opened => return opened.map(Stream::Client),
            }
        }
    }
}

/// Lists of rights with this user in them and nobody else.
#[cfg(windows)]
pub(super) mod rights {
    use std::{
        ffi::c_void,
        io,
        os::windows::{ffi::OsStrExt, io::FromRawHandle, io::OwnedHandle},
        path::Path,
        ptr,
    };

    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::CreateDirectoryW,
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    /// A security descriptor that opens a thing, and what is made inside it, to this user.
    #[derive(Debug)]
    pub(super) struct ForTheUserAlone(*mut c_void);

    // SAFETY: the descriptor is written once, before anybody else sees it, and only read after.
    unsafe impl Send for ForTheUserAlone {}
    // SAFETY: as above.
    unsafe impl Sync for ForTheUserAlone {}

    impl ForTheUserAlone {
        pub(super) fn new() -> io::Result<Self> {
            let user = own_sid()?;
            let text: Vec<u16> = format!("D:P(A;OICI;GA;;;{user})\0")
                .encode_utf16()
                .collect();
            let mut descriptor = ptr::null_mut();
            // SAFETY: `text` ends in a zero, `descriptor` is writable, and the size is not wanted.
            let made = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    text.as_ptr(),
                    SDDL_REVISION_1,
                    &raw mut descriptor,
                    ptr::null_mut(),
                )
            };
            if made == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self(descriptor))
        }

        /// Attributes that point into this descriptor and must not outlive it.
        pub(super) fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or_default(),
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            }
        }
    }

    impl Drop for ForTheUserAlone {
        fn drop(&mut self) {
            // SAFETY: the system allocated the descriptor for this caller, and nobody else frees it.
            unsafe { LocalFree(self.0) };
        }
    }

    /// Makes a folder that this user alone can open, whatever its parent allows.
    pub(in crate::platform) fn make_private_folder(path: &Path) -> io::Result<()> {
        let rights = ForTheUserAlone::new()?;
        let attributes = rights.attributes();
        let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `path` ends in a zero, and `attributes` points into `rights`, which lives longer
        // than the call.
        if unsafe { CreateDirectoryW(path.as_ptr(), &raw const attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The id of this user, as the lists of rights write it.
    fn own_sid() -> io::Result<String> {
        let mut token = ptr::null_mut();
        // SAFETY: the handle of the current process is always valid and needs no closing.
        let this = unsafe { GetCurrentProcess() };
        // SAFETY: `this` is valid, and `token` is writable.
        if unsafe { OpenProcessToken(this, TOKEN_QUERY, &raw mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call above gave this handle to this caller, and nobody else closes it.
        let _closes = unsafe { OwnedHandle::from_raw_handle(token) };
        // The structure and the id behind it, which is 68 bytes long at most.
        let mut about = [0_usize; 32];
        let size = u32::try_from(size_of_val(&about)).unwrap_or_default();
        let mut written = 0;
        // SAFETY: the token is open for questions, and `about` is `size` bytes long and writable.
        let told = unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                about.as_mut_ptr().cast(),
                size,
                &raw mut written,
            )
        };
        if told == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call wrote a `TOKEN_USER` there, and words are aligned for it.
        let user = unsafe { about.as_ptr().cast::<TOKEN_USER>().read() };
        let mut text = ptr::null_mut();
        // SAFETY: the id points into `about`, which is alive, and `text` is writable.
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &raw mut text) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut signs = Vec::new();
        let mut next = text;
        loop {
            // SAFETY: `next` stands inside the text, whose end, a zero, was not reached yet.
            let sign = unsafe { next.read() };
            if sign == 0 {
                break;
            }
            signs.push(sign);
            // SAFETY: behind a sign that is no zero stands another one of the same text.
            next = unsafe { next.add(1) };
        }
        // SAFETY: the system allocated the text for this caller, and nobody else frees it.
        unsafe { LocalFree(text.cast()) };
        Ok(String::from_utf16_lossy(&signs))
    }
}
