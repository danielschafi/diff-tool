//! A single bounded stdio session. Nothing in the repository selects a command.
#[cfg(test)]
#[path = "lsp_tests.rs"]
mod tests;

use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Component, PathBuf},
    process::{Command, Stdio},
    sync::{
        Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use url::Url;

const MAX_FILE: u64 = 1024 * 1024;
const MAX_OUTPUT: u64 = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    pub root: PathBuf,
    executable: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    language: String,
    pub extension: String,
}

impl Config {
    pub fn from_env() -> Option<Self> {
        let raw = std::env::var("DIFFTOOL_LSP").ok()?;
        let config: Self = serde_json::from_str(&raw).ok()?;
        (config.root.is_absolute()
            && config.executable.is_absolute()
            && !config.language.is_empty()
            && !config.extension.is_empty())
        .then_some(config)
    }
}

pub(super) struct Target {
    pub path: PathBuf,
    pub line: usize,
    pub text: String,
    pub character: usize,
}

fn document(config: &Config, target: &Target) -> Option<Value> {
    let root = &config.root;
    if !root.join(".git").exists()
        || !target
            .path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        || target.path.extension()?.to_str()? != config.extension
    {
        return None;
    }
    let path = root.join(&target.path);
    let canonical = root.canonicalize().ok()?;
    if path.canonicalize().ok()? != canonical.join(&target.path) || !path.is_file() {
        return None;
    }
    let mut text = String::new();
    let count = File::open(&path)
        .ok()?
        .take(MAX_FILE + 1)
        .read_to_string(&mut text)
        .ok()?;
    if count as u64 > MAX_FILE || text.lines().nth(target.line)? != target.text {
        return None;
    }
    Some(
        json!({"uri":Url::from_file_path(path).ok()?.as_str(), "languageId":config.language, "version":1, "text":text}),
    )
}

// The permit stays with the pipe reader even if a faulty server passes its
// descriptors to another process. A stuck reader cannot create more readers.
static BUSY: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}

pub(super) fn lookup(config: Config, target: Target, active: Weak<()>) -> Option<String> {
    let doc = document(&config, &target)?;
    let root = config.root.canonicalize().ok()?;
    let executable = config.executable.canonicalize().ok()?;
    if executable.starts_with(&root) || !executable.is_file() || active.upgrade().is_none() {
        return None;
    }
    #[cfg(windows)]
    if !executable
        .extension()?
        .to_str()?
        .eq_ignore_ascii_case("exe")
    {
        return None;
    }
    let root_uri = Url::from_directory_path(&config.root).ok()?;
    // A previous answer may still be closing its pipes. Never queue indefinitely.
    let start = Instant::now();
    while BUSY
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        if start.elapsed() >= Duration::from_millis(150) || active.upgrade().is_none() {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let permit = std::sync::Arc::new(Permit);
    active.upgrade()?;
    let child = Command::new(executable)
        .args(config.args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    run_session(Server(child), permit, active, root_uri, doc, target)
}

// Also runs when the cleanup thread cannot start or a lookup is cancelled.
struct Server(std::process::Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Server {
    fn finish(mut self, active: Weak<()>) {
        for _ in 0..15 {
            if active.upgrade().is_none() || matches!(self.0.try_wait(), Ok(Some(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn run_session(
    mut child: Server,
    permit: std::sync::Arc<Permit>,
    active: Weak<()>,
    root_uri: Url,
    doc: Value,
    target: Target,
) -> Option<String> {
    let (send, receive) = mpsc::sync_channel(1);
    let pipes = child.0.stdin.take().zip(child.0.stdout.take());
    let reader_permit = permit.clone();
    let worker = thread::Builder::new()
        .name("symbol-docs".into())
        .spawn(move || {
            let _permit = reader_permit;
            if let Some((mut input, output)) = pipes {
                let mut output = BufReader::new(output.take(MAX_OUTPUT));
                if let Ok(answer) = session(&mut input, &mut output, &root_uri, &doc, &target)
                    && send.send(answer).is_ok()
                {
                    let _ = shutdown(&mut input, &mut output, &doc["uri"]);
                }
            }
        });
    let start = Instant::now();
    while worker.is_ok() && start.elapsed() < TIMEOUT && active.upgrade().is_some() {
        match receive.recv_timeout(Duration::from_millis(25)) {
            Ok(answer) => {
                // Shutdown runs independently of the answer and has its own short deadline.
                let _ = thread::Builder::new()
                    .name("symbol-cleanup".into())
                    .spawn(move || {
                        child.finish(active);
                        drop(permit);
                    });
                return answer;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        }
    }
    None
}

fn send(writer: &mut impl Write, message: Value) -> io::Result<()> {
    let body = message.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    writer.flush()
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn read(reader: &mut impl BufRead) -> io::Result<Value> {
    let mut headers = reader.take(8192);
    let mut length = None;
    loop {
        let mut line = String::new();
        if headers.read_line(&mut line)? == 0 {
            return Err(invalid());
        }
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        if name.eq_ignore_ascii_case("content-length") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let mut bytes = vec![
        0;
        length
            .filter(|n| *n <= MAX_OUTPUT as usize)
            .ok_or_else(invalid)?
    ];
    reader.read_exact(&mut bytes)?;
    serde_json::from_slice(&bytes).map_err(|_| invalid())
}

fn response(writer: &mut impl Write, reader: &mut impl BufRead, id: u32) -> io::Result<Value> {
    for _ in 0..64 {
        let msg = read(reader)?;
        if msg.get("method").is_some() {
            if let Some(request) = msg.get("id") {
                // Never execute commands, apply edits, or open links for a server.
                send(
                    writer,
                    json!({"jsonrpc":"2.0","id":request,"error":{"code":-32601,"message":"Unsupported request"}}),
                )?;
            }
        } else if msg["id"] == id {
            return msg.get("result").cloned().ok_or_else(invalid);
        }
    }
    Err(invalid())
}

fn session(
    writer: &mut impl Write,
    reader: &mut impl BufRead,
    root: &Url,
    doc: &Value,
    target: &Target,
) -> io::Result<Option<String>> {
    let uri = &doc["uri"];
    send(
        writer,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "processId":std::process::id(), "rootUri":root.as_str(),
            "workspaceFolders":[{"uri":root.as_str(),"name":"worktree"}],
            "capabilities":{"general":{"positionEncodings":["utf-16"]},"textDocument":{"hover":{"contentFormat":["plaintext","markdown"]}}}
        }}),
    )?;
    let init = response(writer, reader, 1)?;
    if init["capabilities"]["positionEncoding"]
        .as_str()
        .is_some_and(|s| s != "utf-16")
    {
        return Err(invalid());
    }
    send(
        writer,
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    )?;
    send(
        writer,
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":doc}}),
    )?;
    send(
        writer,
        json!({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{
            "textDocument":{"uri":uri},"position":{"line":target.line,"character":target.character}
        }}),
    )?;
    let result = response(writer, reader, 2)?;
    Ok(contents(&result["contents"]))
}

fn shutdown(writer: &mut impl Write, reader: &mut impl BufRead, uri: &Value) -> io::Result<()> {
    send(
        writer,
        json!({"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}),
    )?;
    send(
        writer,
        json!({"jsonrpc":"2.0","id":3,"method":"shutdown","params":null}),
    )?;
    response(writer, reader, 3)?;
    send(writer, json!({"jsonrpc":"2.0","method":"exit"}))
}

fn contents(value: &Value) -> Option<String> {
    let parts = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    let mut text = String::new();
    for part in parts.iter().take(8) {
        if let Some(s) = part.as_str().or_else(|| part["value"].as_str()) {
            text.extend(
                s.trim()
                    .chars()
                    .filter(|c| !c.is_control() || *c == '\n')
                    .take(1600),
            );
            text.push('\n');
        }
    }
    let text: String = text.trim().chars().take(1600).collect();
    (!text.is_empty()).then_some(text)
}
