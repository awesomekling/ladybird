/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! A SOCKS proxy on this computer that leads to another one, which the ssh of the system provides.

use std::ffi::c_void;
use std::io::{self, BufRead, BufReader};
use std::net::{Ipv4Addr, TcpListener};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};
#[cfg(windows)]
use std::{env, fs::File, io::Seek, process, time::SystemTime};

use crate::ffi_bytes::{FfiBytes, OnBytes};
use crate::rust_panic::abort_on_panic;
use crate::ssh_askpass::{SshQuestion, SshQuestionKind, SshQuestions};

const RECONNECT_DELAY: Duration = Duration::from_secs(3);

/// What ssh writes once the host has let the user in and ssh itself listens on the port. Whether something listens there
/// would not tell, as that could be another program.
const CONNECTED_MESSAGE: &str = "Entering interactive session.";
const CANNOT_RUN_SSH: &str = "Could not run ssh";
const INVALID_HOST: &str = "invalid name of a host";
const HOST_KEY_CHANGED: &str = "has changed and you have requested strict checking";
const HOST_KEY_REFUSED: &str = "Host key verification failed";
const PERMISSION_DENIED: &str = "Permission denied";

/// Runs ssh for as long as the other end of the standard input is open, so that it ends along with this process, however
/// that comes about.
#[cfg(unix)]
const RUN_SSH_UNTIL_INPUT_ENDS: &str = r#"
command -v ssh >/dev/null || { echo "Could not run ssh" >&2; exit 127; }
exec 3<&0
ssh "$@" 3<&- </dev/null &
ssh=$!
{ read -r _ <&3; kill "$ssh"; } 2>/dev/null &
watcher=$!
exec 3<&-
wait "$ssh"
status=$?
kill "$watcher" 2>/dev/null
exit "$status"
"#;

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SshTunnelState {
    Connecting,
    Connected,
    /// The next ssh starts after a while.
    Failed,
    /// The next ssh would ask the user something again, so it only starts after webview_ssh_tunnel_retry().
    Paused,
}

pub struct SshTunnel {
    host: String,
    port: u16,
    ssh: Option<Child>,
    /// What the ssh that runs now wrote.
    messages: Arc<SshMessages>,
    #[cfg(windows)]
    log: Option<SshLog>,
    failed_at: Instant,
    last_message: Arc<Mutex<String>>,
    /// What the ssh that runs now asks the user.
    questions: Option<SshQuestions>,
    last_question: Option<SshQuestion>,
    is_paused: bool,
}

#[derive(Default)]
struct SshMessages {
    port: u16,
    is_connected: AtomicBool,
    lacks_port: AtomicBool,
    last_message: Arc<Mutex<String>>,
}

impl SshMessages {
    fn add(&self, line: &[u8]) {
        // NB: An ssh without the port goes on, but is about to be stopped for that reason.
        if self.lacks_port.load(Ordering::Acquire) {
            return;
        }
        let line = String::from_utf8_lossy(line).trim().to_owned();
        // NB: The user's configuration can make ssh write where in its code a message is from, ahead of it.
        if line.ends_with(&format!("cannot listen to port: {}", self.port)) {
            // That is the port of another program.
            set_message(&self.last_message, line);
            self.lacks_port.store(true, Ordering::Release);
        } else if line.starts_with("debug1:") && line.ends_with(CONNECTED_MESSAGE) && !line.contains("banner line") {
            // NB: ssh also repeats what a server says before anything shows who that is.
            self.is_connected.store(true, Ordering::Release);
        } else if !line.is_empty() && !line.starts_with("debug1:") {
            let mut last_message = self.last_message.lock().unwrap_or_else(PoisonError::into_inner);
            // NB: More messages follow this one, such as those of the ssh that connects by way of this host.
            if !last_message.contains(HOST_KEY_CHANGED) {
                *last_message = line;
            }
        }
    }
}

/// The file that ssh writes its messages to on Windows. Its ssh hangs after a few lines when each write to the standard
/// error is done at once, as with a pipe or a file in the cache, but not with a file whose writes go through to the disk.
#[cfg(windows)]
struct SshLog {
    reader: BufReader<File>,
    /// The start of a line that ssh has not written the rest of yet.
    line: Vec<u8>,
}

#[cfg(windows)]
impl SshLog {
    /// ssh writes a few lines for each connection, for as long as the tunnel is there.
    const MAX_SIZE: u64 = 1024 * 1024;

    /// Also returns the file for ssh to write to.
    fn create(port: u16) -> io::Result<(Self, File)> {
        use std::os::windows::fs::OpenOptionsExt;
        const DELETE: u32 = 0x0001_0000;
        // FILE_GENERIC_WRITE without FILE_WRITE_DATA, so that each write is at the end.
        const APPEND: u32 = 0x0012_0114;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;

        let time = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |time| time.as_nanos());
        let path = env::temp_dir().join(format!("ladybird-ssh-{}-{port}-{time}.log", process::id()));
        // The system deletes the file once this process and ssh are both done with it, however they end.
        let writer = File::options()
            .append(true)
            .create_new(true)
            .access_mode(APPEND | DELETE)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_WRITE_THROUGH)
            .open(&path)?;
        let reader = BufReader::new(File::options().read(true).write(true).open(&path)?);
        Ok((
            Self {
                reader,
                line: Vec::new(),
            },
            writer,
        ))
    }

    fn read_into(&mut self, messages: &SshMessages) {
        while self.reader.read_until(b'\n', &mut self.line).is_ok_and(|size| size > 0) {
            if self.line.ends_with(b"\n") {
                messages.add(&self.line);
                self.line.clear();
            }
        }
        if self.reader.stream_position().is_ok_and(|size| size > Self::MAX_SIZE)
            && self.reader.get_ref().set_len(0).is_ok()
        {
            let _ = self.reader.rewind();
            self.line.clear();
        }
    }
}

impl SshTunnel {
    fn new(host: String) -> Self {
        let mut tunnel = Self {
            host,
            port: 0,
            ssh: None,
            messages: Arc::default(),
            #[cfg(windows)]
            log: None,
            failed_at: Instant::now(),
            last_message: Arc::default(),
            questions: None,
            last_question: None,
            is_paused: false,
        };
        tunnel.start();
        tunnel
    }

    fn start(&mut self) {
        // NB: ssh cannot listen on port 0, so without a free port this attempt fails. Each attempt has a port of its own,
        //     as another program may have taken the last one.
        self.port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .map_or(0, |address| address.port());
        self.messages = Arc::new(SshMessages {
            port: self.port,
            last_message: self.last_message.clone(),
            ..Default::default()
        });
        match self.spawn_ssh() {
            Ok(ssh) => self.ssh = Some(ssh),
            Err(error) => {
                set_message(&self.last_message, format!("{CANNOT_RUN_SSH}: {error}"));
                self.failed_at = Instant::now();
            }
        }
    }

    fn spawn_ssh(&mut self) -> io::Result<Child> {
        if !is_valid_host(&self.host) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, INVALID_HOST));
        }
        #[cfg(unix)]
        let mut command = {
            let mut shell = Command::new("/bin/sh");
            shell
                .args(["-c", RUN_SSH_UNTIL_INPUT_ENDS, "ssh"])
                .stdin(Stdio::piped());
            shell
        };
        #[cfg(not(unix))]
        let mut command = {
            let mut ssh = Command::new("ssh");
            ssh.stdin(Stdio::null());
            ssh
        };
        command.args(["-N", "-T", "-D", &format!("127.0.0.1:{}", self.port)]);
        for option in [
            "ConnectTimeout=10",
            // The user's configuration can have forwards for the host. They must not take away the one above, nor end ssh
            // when another one has their ports already.
            "ClearAllForwardings=no",
            "ExitOnForwardFailure=no",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            // A connection shared with another ssh would keep the port open after this one ends.
            "ControlMaster=no",
            "ControlPath=none",
            // Nothing would end an ssh that leaves for the background. Older versions do not know the option.
            // NB: This replaces the list in the user's configuration, which can name any others.
            "IgnoreUnknown=*",
            "ForkAfterAuthentication=no",
            // For CONNECTED_MESSAGE.
            "LogLevel=DEBUG1",
        ] {
            command.args(["-o", option]);
        }
        let (destination, port) = split_host(&self.host);
        if let Some(port) = port {
            command.args(["-p", port]);
        }
        command.args(["--", &destination]);
        let questions = SshQuestions::new()?;
        questions.prepare(&mut command)?;
        self.questions = Some(questions);
        self.last_question = None;
        command.stdout(Stdio::null());
        #[cfg(not(windows))]
        command.stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
            let (log, writer) = SshLog::create(self.port)?;
            self.log = Some(log);
            command.stderr(writer);
        }

        let mut ssh = command.spawn()?;
        #[cfg(all(windows, not(test)))]
        // SAFETY: The child holds its process open.
        unsafe {
            use std::os::windows::io::AsRawHandle;
            ladybird_core_process_end_with_this_process(ssh.as_raw_handle());
        }
        // NB: ssh reports every connection that the host refuses, and would stop once nobody reads that.
        if let Some(stderr) = ssh.stderr.take() {
            let messages = self.messages.clone();
            thread::spawn(move || {
                for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                    messages.add(&line);
                }
            });
        }
        Ok(ssh)
    }

    /// Finds out how the tunnel is doing, and starts another ssh a while after the last one ended.
    fn check(&mut self) -> SshTunnelState {
        if self.is_paused {
            return SshTunnelState::Paused;
        }
        if self.ssh.is_none() {
            if self.failed_at.elapsed() < RECONNECT_DELAY {
                return SshTunnelState::Failed;
            }
            self.start();
        }
        let Some(ssh) = &mut self.ssh else {
            return SshTunnelState::Failed;
        };
        let has_ended = !matches!(ssh.try_wait(), Ok(None));
        #[cfg(windows)]
        if let Some(log) = &mut self.log {
            log.read_into(&self.messages);
        }
        if has_ended || self.messages.lacks_port.load(Ordering::Acquire) {
            let was_connected = self.messages.is_connected.load(Ordering::Acquire);
            self.stop();
            self.failed_at = Instant::now();
            // NB: What the user said did not help, or there was no answer. Nobody wants to be asked over and over. Only
            //     the user can do something about another key or a refused one, too, and a host may block a computer
            //     that keeps trying.
            let is_refused = {
                let message = self.last_message.lock().unwrap_or_else(PoisonError::into_inner);
                message.contains(HOST_KEY_CHANGED) || message.contains(PERMISSION_DENIED)
            };
            if !was_connected && (self.last_question.is_some() || is_refused) {
                self.is_paused = true;
                return SshTunnelState::Paused;
            }
            return SshTunnelState::Failed;
        }
        if self.messages.is_connected.load(Ordering::Acquire) {
            // NB: The user's configuration can make ssh ask something even now, which would hold up the connection. It
            //     goes on by itself when nobody is there to ask.
            self.questions = None;
            SshTunnelState::Connected
        } else {
            SshTunnelState::Connecting
        }
    }
}

impl SshTunnel {
    fn stop(&mut self) {
        self.questions = None;
        let Some(mut ssh) = self.ssh.take() else {
            return;
        };
        // NB: On Unix this is the shell, which ends ssh and then itself once its input ends.
        drop(ssh.stdin.take());
        #[cfg(not(unix))]
        let _ = ssh.kill();
        #[cfg(windows)]
        drop(self.log.take());
        thread::spawn(move || ssh.wait());
    }
}

impl Drop for SshTunnel {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(all(windows, not(test)))]
unsafe extern "C" {
    // The function of LibCore/RustProcessState.h.
    fn ladybird_core_process_end_with_this_process(child: *mut c_void);
}

/// Whether this can be a host for ssh, with or without a user and a port. The user's configuration can put both names into
/// a command for the shell, and older versions of ssh do not check them, so neither can have anything special in it.
fn is_valid_host(host: &str) -> bool {
    !host.is_empty()
        && !host.split('@').any(|name| name.starts_with('-'))
        && host.chars().all(|c| c.is_alphanumeric() || "._-+%:[]@".contains(c))
}

/// Splits a host into what ssh takes as one, which has no brackets around an IPv6 address, and its port. With more than
/// one colon and no brackets, it is an IPv6 address.
fn split_host(host: &str) -> (String, Option<&str>) {
    if let Some((user, rest)) = host.split_once('[')
        && let Some((address, port)) = rest.split_once(']')
    {
        return (format!("{user}{address}"), port.strip_prefix(':'));
    }
    match host.split_once(':') {
        Some((name, port)) if port.parse::<u16>().is_ok() => (name.to_owned(), Some(port)),
        _ => (host.to_owned(), None),
    }
}

/// # Safety
/// `host` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_is_valid_host(host: FfiBytes) -> bool {
    // SAFETY: The caller lends the bytes.
    abort_on_panic(|| is_valid_host(&unsafe { host.to_string_lossy() }))
}

/// What to tell the user about a failed connection, from the last line that ssh wrote.
fn explanation(message: &str) -> &str {
    let explanations = [
        (
            PERMISSION_DENIED,
            "The host didn’t let you in. Check the user name, and your password or SSH key.",
        ),
        (
            HOST_KEY_CHANGED,
            "The host’s key has changed since last time, so this may not be the same computer. If you expected this, \
             remove the old key from your known_hosts file.",
        ),
        (
            HOST_KEY_REFUSED,
            "You haven’t trusted this host, so Ladybird didn’t connect to it.",
        ),
        (
            "Could not resolve hostname",
            "There’s no host with that name. Check the address and your network connection.",
        ),
        (
            "Connection refused",
            "The host is there, but it doesn’t accept SSH connections.",
        ),
        (
            "timed out",
            "The host didn’t answer. Check that it’s running and that your network can reach it.",
        ),
        (
            INVALID_HOST,
            "That isn’t the name of an SSH host. Check its address in the settings.",
        ),
        (
            CANNOT_RUN_SSH,
            "Ladybird connects with the ssh program, which couldn’t be started. Check that it’s installed.",
        ),
    ];
    explanations
        .into_iter()
        .find(|(part, _)| message.contains(part))
        .map_or(message, |(_, explanation)| explanation)
}

fn set_message(last_message: &Mutex<String>, message: String) {
    *last_message.lock().unwrap_or_else(PoisonError::into_inner) = message;
}

/// # Safety
/// `host` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_create(host: FfiBytes) -> *mut SshTunnel {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let host = unsafe { host.to_string_lossy() };
        Box::into_raw(Box::new(SshTunnel::new(host)))
    })
}

/// # Safety
/// `tunnel` must come from `webview_ssh_tunnel_create()`, and is gone afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_destroy(tunnel: *mut SshTunnel) {
    // SAFETY: The caller gives the tunnel up.
    abort_on_panic(|| drop(unsafe { Box::from_raw(tunnel) }));
}

/// The port that the tunnel is on while it is connected. It is another one after each reconnect.
#[unsafe(no_mangle)]
pub extern "C" fn webview_ssh_tunnel_port(tunnel: &SshTunnel) -> u16 {
    tunnel.port
}

#[unsafe(no_mangle)]
pub extern "C" fn webview_ssh_tunnel_check(tunnel: &mut SshTunnel) -> SshTunnelState {
    abort_on_panic(|| tunnel.check())
}

/// Gives what ssh asks the user, if anything new. Each question needs an answer. A question comes again if the answer
/// was wrong.
///
/// # Safety
/// `on_question` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_take_question(
    tunnel: &mut SshTunnel,
    context: *mut c_void,
    on_question: extern "C" fn(
        context: *mut c_void,
        kind: SshQuestionKind,
        subject: FfiBytes,
        detail: FfiBytes,
        is_again: bool,
    ),
) {
    abort_on_panic(|| {
        let Some(question) = tunnel.questions.as_mut().and_then(SshQuestions::take_question).cloned() else {
            return;
        };
        let is_again = tunnel.last_question.as_ref() == Some(&question);
        on_question(
            context,
            question.kind,
            FfiBytes::from_slice(question.subject.as_bytes()),
            FfiBytes::from_slice(question.detail.as_bytes()),
            is_again,
        );
        tunnel.last_question = Some(question);
    });
}

/// # Safety
/// `answer` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_answer(tunnel: &mut SshTunnel, answer: FfiBytes) {
    abort_on_panic(|| {
        // SAFETY: The caller lends the bytes.
        let answer = unsafe { answer.to_string_lossy() };
        if let Some(questions) = &mut tunnel.questions {
            questions.answer(Some(&answer));
        }
    });
}

/// Ends ssh until webview_ssh_tunnel_retry(), as the user does not want to answer, or is not there to.
#[unsafe(no_mangle)]
pub extern "C" fn webview_ssh_tunnel_pause(tunnel: &mut SshTunnel) {
    abort_on_panic(|| {
        tunnel.stop();
        tunnel.is_paused = true;
    });
}

/// Starts ssh at once, unless it runs. Returns whether the tunnel was paused.
#[unsafe(no_mangle)]
pub extern "C" fn webview_ssh_tunnel_retry(tunnel: &mut SshTunnel) -> bool {
    abort_on_panic(|| {
        let was_paused = std::mem::take(&mut tunnel.is_paused);
        if tunnel.ssh.is_none() {
            set_message(&tunnel.last_message, String::new());
            tunnel.start();
        }
        was_paused
    })
}

/// Gives the reason why the last connection failed, in words for the user.
///
/// # Safety
/// `on_message` must accept `context`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_tunnel_failure(tunnel: &SshTunnel, context: *mut c_void, on_message: OnBytes) {
    abort_on_panic(|| {
        let message = tunnel
            .last_message
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // SAFETY: The caller gives a callback that takes the context.
        unsafe { on_message(context, FfiBytes::from_slice(explanation(&message).as_bytes())) };
    });
}
