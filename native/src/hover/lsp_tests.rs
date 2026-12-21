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
    let answer = session(&mut out, &mut replies().as_slice(), &root, &doc, &target()).unwrap();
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
