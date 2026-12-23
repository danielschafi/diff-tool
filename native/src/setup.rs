//! Desktop-only installation. The review service never accepts setup requests.
use diff_tool_native::ui::{mark_press, pulse};
use gpui::{Context, Entity, Focusable as _, Render, Window, div, prelude::*, px};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _,
    button::Button,
    input::{Input, InputState},
    label::Label,
    radio::{Radio, RadioGroup},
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
    distros: WslDistros,
    selected_distro: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WslDistros {
    Idle,
    Loading,
    Ready(Vec<String>),
    Empty,
    Failed(String),
}

fn wsl_list_command() -> Command {
    let mut command = Command::new("wsl.exe");
    command.args(["--list", "--quiet"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    command
}

fn decode_wsl_output(bytes: &[u8]) -> String {
    let decode_utf16 = |bytes: &[u8], big_endian: bool| {
        let units: Vec<u16> = bytes
            .chunks(2)
            .map(|chunk| {
                if chunk.len() == 2 {
                    if big_endian {
                        u16::from_be_bytes([chunk[0], chunk[1]])
                    } else {
                        u16::from_le_bytes([chunk[0], chunk[1]])
                    }
                } else {
                    0xFFFD
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        decode_utf16(rest, false)
    } else if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        decode_utf16(rest, true)
    } else if bytes.contains(&0) {
        decode_utf16(bytes, false)
    } else {
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
        String::from_utf8_lossy(bytes).into_owned()
    }
}

fn parse_wsl_distros(bytes: &[u8]) -> Vec<String> {
    decode_wsl_output(bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

const NO_WSL_DISTROS: &str = "Windows Subsystem for Linux has no installed distributions.";

fn reports_no_wsl_distros(bytes: &[u8]) -> bool {
    decode_wsl_output(bytes)
        .lines()
        .map(str::trim)
        .any(|line| line.eq_ignore_ascii_case(NO_WSL_DISTROS))
}

fn parse_wsl_result(success: bool, stdout: &[u8], stderr: &[u8]) -> Result<Vec<String>, String> {
    if success {
        if reports_no_wsl_distros(stdout) || reports_no_wsl_distros(stderr) {
            return Ok(Vec::new());
        }
        return Ok(parse_wsl_distros(stdout));
    }
    let detail = |bytes: &[u8]| {
        decode_wsl_output(bytes)
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(str::to_owned)
    };
    let detail = detail(stderr).or_else(|| detail(stdout));
    Err(match detail {
        Some(detail) => detail.chars().take(240).collect(),
        None => "wsl.exe --list --quiet failed".into(),
    })
}

fn list_wsl_distros() -> Result<Vec<String>, String> {
    let output = wsl_list_command()
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("Could not run wsl.exe: {error}"))?;
    parse_wsl_result(output.status.success(), &output.stdout, &output.stderr)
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
                format!("Installed. From Windows, run diff-tool wsl /path/to/repo \"{name}\".")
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
    /// Focus the install target field.
    pub fn focus_target(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.target.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Whether the install target field has keyboard focus.
    #[cfg(test)]
    pub fn target_is_focused(&self, window: &Window, cx: &gpui::App) -> bool {
        self.target.read(cx).focus_handle(cx).is_focused(window)
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let target = cx.new(|cx| InputState::new(window, cx).placeholder("SSH alias or user@host"));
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
            distros: WslDistros::Idle,
            selected_distro: None,
        }
    }

    fn load_distros(&mut self, cx: &mut Context<Self>) {
        if self.running || matches!(self.distros, WslDistros::Loading) {
            return;
        }
        self.selected_distro = None;
        self.distros = WslDistros::Loading;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async { list_wsl_distros() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.distros = match result {
                    Ok(names) if names.is_empty() => WslDistros::Empty,
                    Ok(names) => WslDistros::Ready(names),
                    Err(error) => WslDistros::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn select_distro(&mut self, index: usize, cx: &mut Context<Self>) {
        let name = match &self.distros {
            WslDistros::Ready(names) => names.get(index).cloned(),
            _ => None,
        };
        if let Some(name) = name {
            self.selected_distro = Some(name);
            cx.notify();
        }
    }

    fn start(&mut self, wsl: bool, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let Some(installer) = self.installer.clone() else {
            return;
        };
        let name = if wsl {
            let Some(name) = self.selected_distro.clone() else {
                self.status = "Select a WSL distro.".into();
                cx.notify();
                return;
            };
            name
        } else {
            self.target.read(cx).value().trim().to_string()
        };
        if !wsl && name.is_empty() {
            self.status = "Enter an SSH host alias.".into();
            cx.notify();
            return;
        }
        self.status = format!("Installing on {name}…");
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

impl Setup {
    fn render_wsl(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut section = div().flex().flex_col().gap_1().child("Install in WSL");
        match &self.distros {
            WslDistros::Idle | WslDistros::Loading => {
                section = section.child("Loading WSL distros…");
            }
            WslDistros::Ready(names) => {
                let selected_index = self
                    .selected_distro
                    .as_ref()
                    .and_then(|selected| names.iter().position(|name| name == selected));
                let radios = names.iter().enumerate().map(|(index, name)| {
                    Radio::new(format!("wsl-distro-{index}")).label(name.clone())
                });
                section = section
                    .child(
                        div()
                            .id("wsl-distros-scroll")
                            .max_h(px(160.))
                            .overflow_y_scroll()
                            .child(
                                RadioGroup::vertical("wsl-distros")
                                    .selected_index(selected_index)
                                    .children(radios)
                                    .on_change(cx.listener(|this, index, _, cx| {
                                        this.select_distro(*index, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(pulse(
                                "install-wsl",
                                Button::new("install-wsl")
                                    .small()
                                    .outline()
                                    .label("Install in WSL")
                                    .disabled(
                                        self.running
                                            || self.installer.is_none()
                                            || self.selected_distro.is_none(),
                                    )
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        mark_press("install-wsl");
                                        s.start(true, cx);
                                    })),
                            ))
                            .child(pulse(
                                "refresh-wsl-distros",
                                Button::new("refresh-wsl-distros")
                                    .small()
                                    .outline()
                                    .label("Refresh")
                                    .disabled(self.running)
                                    .on_click(cx.listener(|s, _, _, cx| {
                                        mark_press("refresh-wsl-distros");
                                        s.load_distros(cx);
                                    })),
                            )),
                    );
            }
            WslDistros::Empty => {
                section = section
                    .child("No WSL distros found. Install a distro, then retry.")
                    .child(pulse(
                        "retry-wsl-distros",
                        Button::new("retry-wsl-distros")
                            .small()
                            .outline()
                            .label("Retry")
                            .disabled(self.running)
                            .on_click(cx.listener(|s, _, _, cx| {
                                mark_press("retry-wsl-distros");
                                s.load_distros(cx);
                            })),
                    ));
            }
            WslDistros::Failed(error) => {
                section = section
                    .child(format!("Could not list WSL distros: {error}"))
                    .child(pulse(
                        "retry-wsl-distros",
                        Button::new("retry-wsl-distros")
                            .small()
                            .outline()
                            .label("Retry")
                            .disabled(self.running)
                            .on_click(cx.listener(|s, _, _, cx| {
                                mark_press("retry-wsl-distros");
                                s.load_distros(cx);
                            })),
                    ));
            }
        }
        section
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cfg!(windows) && matches!(self.distros, WslDistros::Idle) {
            self.load_distros(cx);
        }
        let wsl = if cfg!(windows) {
            Some(self.render_wsl(cx).into_any_element())
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .text_sm()
            .child("Install or update server")
            .child(
                Label::new("SSH target (alias or user@host)")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(Input::new(&self.target).aria_label("Installation target"))
            .child(pulse(
                "install-ssh",
                Button::new("install-ssh")
                    .small()
                    .outline()
                    .label("Install via SSH")
                    .disabled(self.running || self.installer.is_none())
                    .on_click(cx.listener(|s, _, _, cx| {
                        mark_press("install-ssh");
                        s.start(false, cx);
                    })),
            ))
            .children(wsl)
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

    fn utf16le(text: &str) -> Vec<u8> {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    }

    #[test]
    fn wsl_list_command_lists_all_installed_distros_quietly() {
        let command = wsl_list_command();
        assert_eq!(command.get_program(), "wsl.exe");
        assert!(command.get_args().eq(["--list", "--quiet"]));
    }

    #[test]
    fn wsl_distro_output_decodes_utf16_and_utf8_with_bom() {
        assert_eq!(
            parse_wsl_distros(&utf16le("Ubuntu\r\nDebian\r\n")),
            ["Ubuntu", "Debian"]
        );
        assert_eq!(
            parse_wsl_distros(&[
                0xEF, 0xBB, 0xBF, b'U', b'b', b'u', b'n', b't', b'u', b'\r', b'\n'
            ]),
            ["Ubuntu"]
        );
        assert_eq!(
            parse_wsl_distros(&utf16le("Ubuntu 24.04\r\n\r\n")),
            ["Ubuntu 24.04"]
        );
    }

    #[test]
    fn wsl_no_distributions_message_is_an_empty_success() {
        let message = utf16le("Windows Subsystem for Linux has no installed distributions.\r\n");
        assert_eq!(parse_wsl_result(true, &message, b""), Ok(vec![]));
        assert_eq!(parse_wsl_result(true, b"", &message), Ok(vec![]));
    }

    #[test]
    fn wsl_distro_result_handles_empty_success_and_failure_details() {
        assert_eq!(parse_wsl_result(true, &utf16le("\r\n"), b""), Ok(vec![]));
        assert_eq!(
            parse_wsl_result(false, b"", &utf16le("WSL is not installed\r\n")),
            Err("WSL is not installed".into())
        );
        assert_eq!(
            parse_wsl_result(false, b"details", b""),
            Err("details".into())
        );
        assert_eq!(
            parse_wsl_result(false, b"", b""),
            Err("wsl.exe --list --quiet failed".into())
        );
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
