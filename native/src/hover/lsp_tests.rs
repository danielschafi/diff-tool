use super::*;

fn replies() -> Vec<u8> {
    let mut frames = Vec::new();
    for message in [
        json!({"id":1,"result":{"capabilities":{"hoverProvider":true}}}),
        json!({"method":"window/logMessage","params":{}}),
        json!({"id":42,"method":"workspace/applyEdit","params":{}}),
        json!({"id":2,"result":{"contents":[{"language":"python","value":"linspace(start, stop)"}, "Return evenly spaced numbers."]}}),
        json!({"id":3,"result":null}),
    ] {
        send(&mut frames, message).unwrap();
    }
    frames
}

fn target() -> Target {
    Target {
        path: "example.py".into(),
        text: "🦀 np.linspace()".into(),
        line: 1,
        character: 6,
    }
}

#[test]
fn framed_hover_tracks_document_and_declines_server_commands() {
    let mut out = Vec::new();
    let root = Url::parse("file:///trusted/").unwrap();
    let doc = json!({"uri":"file:///trusted/example.py","text":"\n🦀 np.linspace()"});
    let frames = replies();
    let mut reader = frames.as_slice();
    let answer = session(&mut out, &mut reader, &root, &doc, &target()).unwrap();
    shutdown(&mut out, &mut reader, &doc["uri"]).unwrap();
    assert_eq!(
        answer.as_deref(),
        Some("linspace(start, stop)\nReturn evenly spaced numbers.")
    );
    let mut frames = out.as_slice();
    assert_eq!(
        read(&mut frames).unwrap()["params"]["rootUri"],
        root.as_str()
    );
    assert_eq!(read(&mut frames).unwrap()["method"], "initialized");
    assert_eq!(read(&mut frames).unwrap()["params"]["textDocument"], doc);
    let hover = read(&mut frames).unwrap();
    assert_eq!(hover["method"], "textDocument/hover");
    assert_eq!(hover["params"]["position"], json!({"line":1,"character":6}));
    assert_eq!(read(&mut frames).unwrap()["error"]["code"], -32601);
    for method in ["textDocument/didClose", "shutdown", "exit"] {
        assert_eq!(read(&mut frames).unwrap()["method"], method);
    }
    assert!(frames.is_empty());
}

#[test]
fn bad_frames_and_empty_docs_fail_closed() {
    for bad in [
        "",
        "Content-Length: 999999999\r\n\r\n",
        "Content-Length: 10\r\n\r\n{}",
        "no header",
    ] {
        assert!(read(&mut bad.as_bytes()).is_err());
    }
    assert_eq!(contents(&Value::Null), None);
    let docs = contents(&json!({"kind":"markdown","value":"é".repeat(5000)})).unwrap();
    assert_eq!(docs.chars().count(), 1600);
}

#[cfg(unix)]
fn wait_for_cleanup() {
    let start = Instant::now();
    while BUSY.load(Ordering::Acquire) {
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "server not reaped"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn local_file_checks_missing_server_and_cancelled_child() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
        sync::Arc,
    };
    let base = std::env::temp_dir().join(format!(
        "diff-lsp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&base).unwrap();
    let root = base.join("work tree");
    fs::create_dir(&root).unwrap();
    let server = base.join("fake-server");
    let config = Config {
        root: root.clone(),
        executable: server.clone(),
        args: vec![],
        language: "python".into(),
        extension: "py".into(),
    };
    fs::write(
        root.join("example.py"),
        "import numpy as np\r\n🦀 np.linspace()\r\n",
    )
    .unwrap();
    assert!(document(&config, &target()).is_none());
    fs::create_dir(root.join(".git")).unwrap();
    let doc = document(&config, &target()).unwrap();
    assert!(
        doc["uri"]
            .as_str()
            .unwrap()
            .ends_with("work%20tree/example.py")
    );
    assert!(
        document(
            &config,
            &Target {
                text: "stale".into(),
                ..target()
            }
        )
        .is_none()
    );
    fs::copy(root.join("example.py"), base.join("outside.py")).unwrap();
    symlink(base.join("outside.py"), root.join("alias.py")).unwrap();
    for path in ["alias.py", "../outside.py", "/outside.py"] {
        assert!(
            document(
                &config,
                &Target {
                    path: path.into(),
                    ..target()
                }
            )
            .is_none()
        );
    }
    let active = Arc::new(());
    assert!(lookup(config.clone(), target(), Arc::downgrade(&active)).is_none());
    fs::write(
        &server,
        format!(
            "#!/bin/sh\nprintf '%s' '{}'\nexec /bin/cat >/dev/null\n",
            String::from_utf8(replies()).unwrap()
        ),
    )
    .unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        lookup(config.clone(), target(), Arc::downgrade(&active))
            .unwrap()
            .contains("linspace")
    );
    wait_for_cleanup();

    // No response to shutdown, then a JSON-RPC shutdown error. Both servers
    // keep stdout open until the client closes stdin or kills the process.
    let mut frames = replies();
    let mut input = frames.as_slice();
    for _ in 0..4 {
        read(&mut input).unwrap();
    }
    frames.truncate(frames.len() - input.len());
    for failed in [false, true] {
        if failed {
            send(
                &mut frames,
                json!({"id":3, "error":{"code":-32603,"message":"shutdown failed"}}),
            )
            .unwrap();
        }
        fs::write(
            &server,
            format!(
                "#!/bin/sh\nprintf '%s' '{}'\nexec /bin/cat >/dev/null\n",
                String::from_utf8_lossy(&frames)
            ),
        )
        .unwrap();
        let start = Instant::now();
        let answer = lookup(config.clone(), target(), Arc::downgrade(&active));
        assert_eq!(
            answer.as_deref(),
            Some("linspace(start, stop)\nReturn evenly spaced numbers.")
        );
        assert!(start.elapsed() < Duration::from_secs(1));
        if !failed {
            assert!(BUSY.load(Ordering::Acquire), "answer waited for cleanup");
        }
        wait_for_cleanup();
    }
    fs::write(
        &server,
        "#!/bin/sh\necho $$ > started\nexec /bin/sleep 30\n",
    )
    .unwrap();
    let ticket = Arc::downgrade(&active);
    let worker = thread::spawn(move || lookup(config, target(), ticket));
    let start = Instant::now();
    while !root.join("started").exists() && start.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(10));
    }
    drop(active);
    assert!(worker.join().unwrap().is_none());
    assert!(root.join("started").exists());
    assert!(start.elapsed() < Duration::from_secs(3));
    fs::remove_dir_all(base).unwrap();
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "explicit local smoke test; starts /usr/bin/clangd twice"]
fn clangd_successive_symbols() {
    use std::{fs, sync::Arc};
    let root = std::env::temp_dir().join(format!("hover-smoke-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    assert!(
        Command::new("/usr/bin/git")
            .args(["init", "-q"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );
    let line = "int main() { return twice(3) + square(4); }";
    fs::write(root.join("example.cpp"), format!("/// Double the input.\nint twice(int x) {{ return 2*x; }}\n/// Multiply the input by itself.\nint square(int x) {{ return x*x; }}\n{line}\n")).unwrap();
    let config = Config {
        root,
        executable: "/usr/bin/clangd".into(),
        language: "cpp".into(),
        extension: "cpp".into(),
        args: vec![
            "--background-index=false".into(),
            "--enable-config=false".into(),
        ],
    };
    let active = Arc::new(());
    for (name, expected) in [
        ("twice", "Double the input"),
        ("square", "Multiply the input by itself"),
    ] {
        let target = Target {
            path: "example.cpp".into(),
            line: 4,
            text: line.into(),
            character: line.find(name).unwrap(),
        };
        let start = Instant::now();
        let answer = lookup(config.clone(), target, Arc::downgrade(&active));
        eprintln!("{name} after {:?}: {answer:?}", start.elapsed());
        let docs = answer.expect("missing hover");
        assert!(docs.contains(name) && docs.contains(expected));
    }
    wait_for_cleanup();
}
