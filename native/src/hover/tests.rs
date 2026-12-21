use super::*;

#[test]
fn only_the_explicit_local_worktree_is_trusted() {
    let local = Connection::parse("http://127.0.0.1:3010/?source=worktree").unwrap();
    let remote = Connection::parse("http://127.0.0.1:3010/?token=secret&source=worktree").unwrap();
    let root = Path::new("/trusted");
    assert!(trusted(&local, "/trusted", root));
    assert!(!trusted(&remote, "/trusted", root));
    assert!(!trusted(&local, "/other", root));
    let linked = local.with_worktree(Some("/linked"));
    assert!(!trusted(&linked, "/trusted", root));
    assert!(trusted(&linked, "/trusted", Path::new("/linked")));
}

#[test]
fn mouse_and_keyboard_select_the_same_utf8_symbol() {
    let text = "🦀 np.linspace(1, β)";
    let range = symbol(text, Input::Pointer(10), None).unwrap();
    assert_eq!(&text[range.clone()], "linspace");
    assert_eq!(text[..range.start].encode_utf16().count(), 6);
    assert_eq!(symbol(text, Input::Keyboard(false), Some(5)), Some(range));
    assert_eq!(symbol(text, Input::Pointer(7), None), None);
    let last = symbol(text, Input::Keyboard(true), Some(5)).unwrap();
    assert_eq!(&text[last.clone()], "β");
    assert_eq!(
        symbol(text, Input::Keyboard(false), Some(last.start)),
        Some(5..7)
    );
    assert_eq!(symbol(" 123...", Input::Keyboard(true), None), None);
}
