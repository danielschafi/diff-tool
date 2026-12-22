//! Desktop-only installation. The review service never accepts setup requests.
use gpui::{Context, Entity, Render, Window, div, prelude::*};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::Button,
    input::{Input, InputState},
};
use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Setup {
    target: Entity<InputState>,
    installer: Option<Installer>,
    running: bool,
    status: String,
}

fn install_command(node: PathBuf, cli: PathBuf, wsl: bool, name: &str) -> Command {
    let mut command = Command::new(node);
    command
        .arg(cli)
        .arg("install-server")
        .arg(if wsl { "wsl" } else { "ssh" });
    if !name.is_empty() {
        command.arg(name);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

#[derive(Clone)]
struct Installer {
    node: PathBuf,
    cli: PathBuf,
}

const UNAVAILABLE: &str = "Setup needs the Diff Tool package and Node.js 24+ on PATH. Open the app from the installed package or CLI.";

fn packaged_cli(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    let dist = [
        // Packaged desktop binaries (including the macOS app bundle).
        dir.parent()
            .filter(|_| dir.ends_with("native"))
            .map(Path::to_path_buf),
        dir.ends_with("Diff Tool.app/Contents/MacOS")
            .then(|| dir.join("../../../..")),
        // The binary built from this checkout.
        (dir.ends_with("native/target/debug") || dir.ends_with("native/target/release"))
            .then(|| dir.join("../../../dist")),
    ];
    dist.into_iter().flatten().find_map(|dist| {
        let cli = dist.join("bin/diff-tool.js");
        (cli.is_absolute() && cli.is_file() && dist.join("ssh-lock.json").is_file()).then_some(cli)
    })
}

impl Installer {
    fn discover() -> Option<Self> {
        let path = |key: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute() && p.is_file())
        };
        if let (Some(node), Some(cli)) = (path("DIFF_TOOL_SETUP_NODE"), path("DIFF_TOOL_SETUP_CLI"))
        {
            return Some(Self { node, cli });
        }
        let cli = packaged_cli(&std::env::current_exe().ok()?)?;
        let search = std::env::var_os("PATH").unwrap_or_default();
        let package = cli.parent()?.parent()?.parent()?;
        let mut dirs = vec![package.to_path_buf()]; // Alpha packages include their own Node.
        dirs.extend(std::env::split_paths(&search));
        #[cfg(target_os = "macos")]
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
        let node = find_node(dirs.drain(..))?;
        Some(Self { node, cli })
    }
}

fn find_node(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    let name = if cfg!(windows) { "node.exe" } else { "node" };
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|node| node.is_file())
}

fn install(installer: Installer, wsl: bool, name: &str) -> String {
    let mut command = install_command(installer.node, installer.cli, wsl, name);
    match command.stdin(Stdio::null()).output() {
        Ok(out) if out.status.success() => {
            if wsl {
                let distro = if name.is_empty() {
                    String::new()
                } else {
                    format!(" \"{name}\"")
                };
                format!("Installed. From Windows, run diff-tool wsl /path/to/repo{distro}.")
            } else {
                format!(
                    "Installed. Run diff-tool watch {name} locally, then ~/.local/bin/diff-tool on the host."
                )
            }
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let detail = stderr
                .lines()
                .find(|s| !s.trim().is_empty())
                .unwrap_or("Check Git, tar, Node.js 24+ and npm on the destination.");
            format!(
                "Setup failed: {}",
                detail.chars().take(240).collect::<String>()
            )
        }
        Err(err) => format!("Could not start setup: {err}"),
    }
}

impl Setup {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if cfg!(windows) {
                "SSH alias or WSL distro"
            } else {
                "SSH alias or user@host"
            })
        });
        let installer = Installer::discover();
        let status = if installer.is_some() {
            String::new()
        } else {
            UNAVAILABLE.into()
        };
        Self {
            target,
            installer,
            running: false,
            status,
        }
    }

    fn start(&mut self, wsl: bool, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let Some(installer) = self.installer.clone() else {
            return;
        };
        let name = self.target.read(cx).value().trim().to_string();
        if !wsl && name.is_empty() {
            self.status = "Enter an SSH host alias.".into();
            cx.notify();
            return;
        }
        self.status = format!(
            "Installing on {}…",
            if name.is_empty() {
                "default WSL distro"
            } else {
                &name
            }
        );
        self.running = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async move { install(installer, wsl, &name) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.running = false;
                this.status = status;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child("Install or update server")
            .child(Input::new(&self.target).aria_label("Installation target"))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("install-ssh")
                            .small()
                            .label("Install via SSH")
                            .disabled(self.running || self.installer.is_none())
                            .on_click(cx.listener(|s, _, _, cx| s.start(false, cx))),
                    )
                    .when(cfg!(windows), |bar| {
                        bar.child(
                            Button::new("install-wsl")
                                .small()
                                .label("Install in WSL")
                                .disabled(self.running || self.installer.is_none())
                                .on_click(cx.listener(|s, _, _, cx| s.start(true, cx))),
                        )
                    }),
            )
            .when(cfg!(windows), |el| {
                el.child("Leave blank for the default WSL distro.")
            })
            .when(!self.status.is_empty(), |el| el.child(self.status.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_package_finds_its_cli_and_an_absolute_node() {
        let temp = std::env::temp_dir().join(format!(
            "diff-tool-standalone-fixture-{}",
            std::process::id()
        ));
        let dist = temp.join("dist");
        let bin = dist.join("bin");
        let node_dir = temp.join("node");
        for dir in [&bin, &node_dir, &dist.join("native")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let cli = bin.join("diff-tool.js");
        std::fs::write(&cli, "fixture").unwrap();
        let exe = dist.join("native/diff-tool-native.exe");
        assert!(packaged_cli(&exe).is_none());
        std::fs::write(dist.join("ssh-lock.json"), "fixture").unwrap();
        assert_eq!(packaged_cli(&exe), Some(cli));
        let node = node_dir.join(if cfg!(windows) { "node.exe" } else { "node" });
        std::fs::write(&node, "fixture").unwrap();
        assert_eq!(find_node([PathBuf::from("."), node_dir]), Some(node));
        std::fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn installer_passes_the_cli_and_target_as_separate_args() {
        for (wsl, name, expected) in [
            (
                true,
                "Test Distro",
                vec!["cli with spaces.js", "install-server", "wsl", "Test Distro"],
            ),
            (
                true,
                "",
                vec!["cli with spaces.js", "install-server", "wsl"],
            ),
            (
                false,
                "user@test",
                vec!["cli with spaces.js", "install-server", "ssh", "user@test"],
            ),
        ] {
            let command = install_command(
                "node fixture".into(),
                "cli with spaces.js".into(),
                wsl,
                name,
            );
            assert_eq!(command.get_program(), "node fixture");
            assert!(command.get_args().eq(expected));
        }
    }
}
