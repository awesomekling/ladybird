/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! How ssh asks the user something. It has no terminal, so it starts a program for each question, which is this one
//! again. That process does nothing but to hand the question to the browser, and the answer to ssh.

use std::env;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;

use libcrypto_rust::fill_with_random;

use crate::ffi_bytes::FfiBytes;
use crate::rust_panic::abort_on_panic;

/// Where the process that ssh starts finds the browser: the port, a colon, and the key that it shows there.
const ADDRESS_VARIABLE: &str = "LADYBIRD_SSH_ASKPASS";
const KEY_LENGTH: usize = 32;
const MAX_TEXT_LENGTH: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 8;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SshQuestionKind {
    /// Whether to trust a host that this computer has not connected to before. The detail is the fingerprint of its key.
    NewHost,
    /// The same for a host that this computer knows by a key of another type, so it may be another host by now.
    OtherKey,
    /// The subject is the path of the key.
    Passphrase,
    /// The subject is the user and the host.
    Password,
    /// Something that the host wants to know, such as a code. The subject is the question.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshQuestion {
    pub kind: SshQuestionKind,
    pub subject: String,
    pub detail: String,
}

impl SshQuestion {
    fn parse(prompt: &str) -> Self {
        let question = |kind, subject: &str, detail: &str| Self {
            kind,
            subject: subject.to_owned(),
            detail: detail.to_owned(),
        };
        if prompt.contains("continue connecting (yes/no") {
            let host = prompt
                .split_once("host '")
                .and_then(|(_, rest)| rest.split_once('\''))
                .map_or("", |(host, _)| host);
            // NB: ssh adds the address, and brackets if the port is not the usual one.
            let host = host.split_once(" (").map_or(host, |(name, _)| name);
            let host = match host.strip_prefix('[').and_then(|rest| rest.split_once("]:")) {
                Some((name, port)) if !name.contains(':') => format!("{name}:{port}"),
                _ => host.to_owned(),
            };
            let fingerprint = prompt
                .split_once("key fingerprint is")
                .and_then(|(_, rest)| rest.trim_start_matches(':').split_whitespace().next())
                .map_or("", |word| word.trim_end_matches('.'));
            let kind = if prompt.contains("keys of different type are already known") {
                SshQuestionKind::OtherKey
            } else {
                SshQuestionKind::NewHost
            };
            return question(kind, &host, fingerprint);
        }
        let prompt = prompt.trim().trim_end_matches(':');
        if let Some(key) = prompt.strip_prefix("Enter passphrase for ") {
            let key = key.strip_prefix("key ").unwrap_or(key).trim_matches('\'');
            let in_home = env::home_dir().and_then(|home| Some(Path::new(key).strip_prefix(home).ok()?.to_owned()));
            // NB: On Windows, ssh itself writes the rest of the path with slashes.
            let key = in_home.map_or_else(|| key.to_owned(), |path| format!("~/{}", path.display()));
            return question(SshQuestionKind::Passphrase, &key, "");
        }
        // NB: Many hosts ask for the password in words of their own, which ssh puts the account in front of.
        let asked_by_host = prompt
            .strip_prefix('(')
            .and_then(|rest| rest.split_once(") "))
            .filter(|(_, text)| text.eq_ignore_ascii_case("password"));
        if let Some(account) = prompt
            .strip_suffix("'s password")
            .or(asked_by_host.map(|(account, _)| account))
        {
            return question(SshQuestionKind::Password, account, "");
        }
        question(SshQuestionKind::Other, prompt, "")
    }
}

struct Connection {
    stream: TcpStream,
    received: Vec<u8>,
}

impl Connection {
    /// Reads what there is. Gives the whole text once it is there, and an error if the connection is of no use.
    fn read(&mut self, key: &[u8]) -> io::Result<Option<String>> {
        let mut buffer = [0; 1024];
        loop {
            match self.stream.read(&mut buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(length) => self.received.extend_from_slice(&buffer[..length]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
            if self.received.len() > key.len() + size_of::<u32>() + MAX_TEXT_LENGTH {
                return Err(ErrorKind::InvalidData.into());
            }
        }
        // NB: Nothing tells a wrong key from a right one before all of it is there, so it cannot be guessed bit by bit.
        let Some((shown, rest)) = self.received.split_at_checked(key.len()) else {
            return Ok(None);
        };
        let difference = shown.iter().zip(key).fold(0, |difference, (a, b)| difference | (a ^ b));
        if difference != 0 {
            return Err(ErrorKind::PermissionDenied.into());
        }
        let Some((length, text)) = rest.split_first_chunk::<4>() else {
            return Ok(None);
        };
        let length = u32::from_le_bytes(*length) as usize;
        Ok(text
            .get(..length)
            .map(|text| String::from_utf8_lossy(text).into_owned()))
    }
}

/// Hears of what one ssh asks, one question at a time.
pub struct SshQuestions {
    listener: TcpListener,
    key: String,
    connections: Vec<Connection>,
    asked: Option<(SshQuestion, Connection)>,
}

impl SshQuestions {
    pub fn new() -> io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let mut key = [0; KEY_LENGTH];
        fill_with_random(&mut key).map_err(|_| io::Error::other("no random bytes"))?;
        Ok(Self {
            listener,
            // NB: Other users of this computer can connect as well, but cannot read the environment of ssh.
            key: key.iter().map(|byte| format!("{byte:02x}")).collect(),
            connections: Vec::new(),
            asked: None,
        })
    }

    /// Makes the ssh that the command starts ask here.
    pub fn prepare(&self, command: &mut Command) -> io::Result<()> {
        let port = self.listener.local_addr()?.port();
        command
            .env("SSH_ASKPASS", env::current_exe()?)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ADDRESS_VARIABLE, format!("{port}:{}", self.key));
        Ok(())
    }

    /// Gives the next question, unless another one has no answer yet.
    pub fn take_question(&mut self) -> Option<&SshQuestion> {
        while self.connections.len() < MAX_CONNECTIONS
            && let Ok((stream, _)) = self.listener.accept()
        {
            if stream.set_nonblocking(true).is_ok() {
                self.connections.push(Connection {
                    stream,
                    received: Vec::new(),
                });
            }
        }
        if self.asked.is_some() {
            return None;
        }
        let mut index = 0;
        while index < self.connections.len() {
            match self.connections[index].read(self.key.as_bytes()) {
                Ok(None) => index += 1,
                Ok(Some(prompt)) => {
                    let connection = self.connections.remove(index);
                    self.asked = Some((SshQuestion::parse(&prompt), connection));
                    return self.asked.as_ref().map(|(question, _)| question);
                }
                Err(_) => drop(self.connections.remove(index)),
            }
        }
        None
    }

    /// Answers the question that take_question() gave. Without an answer, ssh gives up on what it asked for.
    pub fn answer(&mut self, answer: Option<&str>) {
        let Some((question, mut connection)) = self.asked.take() else {
            return;
        };
        let Some(answer) = answer else {
            return;
        };
        let answer = match question.kind {
            SshQuestionKind::NewHost | SshQuestionKind::OtherKey => "yes",
            _ => answer,
        };
        let _ = connection
            .stream
            .set_nonblocking(false)
            .and_then(|()| connection.stream.write_all(answer.as_bytes()));
    }
}

fn ask_browser(address: &str, prompt: &str) -> io::Result<Vec<u8>> {
    let (port, key) = address.split_once(':').ok_or(ErrorKind::InvalidInput)?;
    let port: u16 = port.parse().map_err(|_| ErrorKind::InvalidInput)?;
    let length = u32::try_from(prompt.len()).map_err(|_| ErrorKind::InvalidInput)?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.write_all(&[key.as_bytes(), &length.to_le_bytes(), prompt.as_bytes()].concat())?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    // NB: The browser closes the connection without a word if there is no answer. No question takes an empty one.
    if answer.is_empty() {
        return Err(ErrorKind::ConnectionAborted.into());
    }
    answer.push(b'\n');
    Ok(answer)
}

/// Does what ssh wants if ssh started this process to ask the user something, and gives the exit code. Otherwise, gives
/// a negative number.
///
/// # Safety
/// `prompt` must lend its bytes for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn webview_ssh_askpass_run(prompt: FfiBytes) -> i32 {
    abort_on_panic(|| {
        let Ok(address) = env::var(ADDRESS_VARIABLE) else {
            return -1;
        };
        // SAFETY: The caller lends the bytes.
        let prompt = unsafe { prompt.to_string_lossy() };
        match env::var("SSH_ASKPASS_PROMPT").as_deref() {
            // ssh only tells the user something, such as to touch a security key, and does not wait for this process.
            Ok("none") => return 0,
            // FIXME: Ask the user whether an SSH agent may use a key.
            Ok("confirm") => return 1,
            _ => {}
        }
        let answer = ask_browser(&address, &prompt);
        i32::from(!answer.is_ok_and(|answer| io::stdout().write_all(&answer).is_ok()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_of_ssh_are_told_apart() {
        let parse = |prompt: &str| {
            let SshQuestion { kind, subject, detail } = SshQuestion::parse(prompt);
            (kind, subject, detail)
        };
        let question = |kind, subject: &str, detail: &str| (kind, subject.to_owned(), detail.to_owned());
        for fingerprint in ["is: SHA256:abc+/1", "is SHA256:abc+/1."] {
            assert_eq!(
                parse(&format!(
                    "The authenticity of host 'box (192.0.2.1)' can't be established.\nED25519 key fingerprint \
                     {fingerprint}\nThis key is not known by any other names.\nAre you sure you want to continue \
                     connecting (yes/no/[fingerprint])? "
                )),
                question(SshQuestionKind::NewHost, "box", "SHA256:abc+/1")
            );
        }
        assert_eq!(
            SshQuestion::parse(
                "The authenticity of host '[box]:2222 ([192.0.2.1]:2222)' can't be established.\nAre you sure you want to \
                 continue connecting (yes/no)? "
            )
            .subject,
            "box:2222"
        );
        assert_eq!(
            SshQuestion::parse(
                "The authenticity of host 'box (192.0.2.1)' can't be established\nbut keys of different type are already \
                 known for this host.\nRSA key fingerprint is MD5:00:11.\nAre you sure you want to continue \
                 connecting (yes/no)? "
            ),
            SshQuestion {
                kind: SshQuestionKind::OtherKey,
                subject: "box".to_owned(),
                detail: "MD5:00:11".to_owned(),
            }
        );
        assert_eq!(
            parse("Enter passphrase for key '/keys/id_ed25519': "),
            question(SshQuestionKind::Passphrase, "/keys/id_ed25519", "")
        );
        assert_eq!(
            parse("me@box's password: "),
            question(SshQuestionKind::Password, "me@box", "")
        );
        assert_eq!(
            parse("(me@box) Password: "),
            question(SshQuestionKind::Password, "me@box", "")
        );
        assert_eq!(
            parse("(me@box) Verification code: "),
            question(SshQuestionKind::Other, "(me@box) Verification code", "")
        );
    }

    #[test]
    fn only_a_process_with_the_key_can_ask() {
        let mut questions = SshQuestions::new().expect("a port is free");
        let port = questions.listener.local_addr().expect("it listens").port();
        let key = questions.key.clone();
        let wrong = std::thread::spawn(move || ask_browser(&format!("{port}:{}", "0".repeat(64)), "me@a's password: "));
        while !wrong.is_finished() {
            assert_eq!(questions.take_question(), None);
        }
        assert!(wrong.join().expect("it ends").is_err());

        let right = std::thread::spawn(move || ask_browser(&format!("{port}:{key}"), "me@b's password: "));
        while questions.asked.is_none() {
            questions.take_question();
        }
        questions.answer(Some("secret"));
        assert_eq!(right.join().expect("it ends").expect("it has an answer"), b"secret\n");
    }
}
