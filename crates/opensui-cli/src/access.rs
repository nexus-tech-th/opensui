use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInEnvironment {
    pub ssh_connection: Option<String>,
    pub user: String,
}

impl SignInEnvironment {
    pub fn from_env() -> Self {
        Self {
            ssh_connection: std::env::var("SSH_CONNECTION")
                .ok()
                .filter(|v| !v.is_empty()),
            user: std::env::var("USER")
                .or_else(|_| std::env::var("USERNAME"))
                .unwrap_or_else(|_| "user".to_string()),
        }
    }
}

fn link_url<'a>(response: &'a Value, kind: &str) -> Option<&'a str> {
    response
        .get("links")?
        .as_array()?
        .iter()
        .find(|link| link.get("kind").and_then(Value::as_str) == Some(kind))
        .and_then(|link| link.get("url"))
        .and_then(Value::as_str)
}

fn remote_tailscale(response: &Value) -> (&str, Option<&str>) {
    let tailscale = response
        .get("remote_access")
        .and_then(|remote| remote.get("tailscale"));
    (
        tailscale
            .and_then(|tail| tail.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("not_connected"),
        tailscale
            .and_then(|tail| tail.get("detail"))
            .and_then(Value::as_str),
    )
}

fn server_ip_from_ssh_connection(value: &str) -> Option<String> {
    let server = value.split_whitespace().nth(2)?;
    if server.contains(':') && !server.starts_with('[') {
        Some(format!("[{server}]"))
    } else {
        Some(server.to_string())
    }
}

fn port_from_local_url(url: &str) -> Option<&str> {
    url.trim_end_matches('/')
        .rsplit_once(':')?
        .1
        .split('/')
        .next()
        .filter(|port| !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()))
}

/// Render the shared sign-in block purely from the daemon response and process environment.
pub fn render_sign_in_block(response: &Value, environment: &SignInEnvironment) -> String {
    let minutes = response
        .get("ttl_seconds")
        .and_then(Value::as_u64)
        .unwrap_or(900)
        / 60;
    let mut out = format!(
        "Sign-in links: each one opens OpenSUI already signed in. It works once and expires in {minutes} minutes.\n\n"
    );
    let (state, detail) = remote_tailscale(response);
    if state == "ready" {
        if let Some(url) = link_url(response, "tailscale") {
            out.push_str("  From your other devices (Tailscale):\n    ");
            out.push_str(url);
            out.push_str("\n\n");
        }
        if let Some(local) = link_url(response, "local") {
            out.push_str("  On this computer:\n    ");
            out.push_str(local);
            out.push('\n');
        }
        return out;
    }

    if let Some(local) = link_url(response, "local") {
        out.push_str("  On this computer:\n    ");
        out.push_str(local);
        out.push_str("\n\n");
    }
    out.push_str("  ");
    match state {
        "not_installed" => out.push_str("To open OpenSUI from your other devices, install Tailscale on this computer and on them (https://tailscale.com/download). OpenSUI finds it on its own; then run `opensui link` again.\n"),
        "off" => out.push_str("Tailscale access is turned off (--tailscale off).\n"),
        "error" => out.push_str(&format!(
            "Tailscale is connected, but OpenSUI could not listen on it: {}\n",
            detail.unwrap_or("unknown error")
        )),
        _ => out.push_str(&format!(
            "Tailscale is installed but not connected ({}). Run `sudo tailscale up`, then `opensui link` again.\n",
            detail.unwrap_or("not connected")
        )),
    }
    if let (Some(ssh), Some(local)) = (&environment.ssh_connection, link_url(response, "local")) {
        if let (Some(server), Some(port)) = (
            server_ip_from_ssh_connection(ssh),
            port_from_local_url(local),
        ) {
            out.push_str("  From another computer, forward the port over SSH, then open the link above there:\n");
            out.push_str(&format!(
                "    ssh -N -L {port}:127.0.0.1:{port} {}@{server}\n",
                environment.user
            ));
        }
    }
    out
}

pub fn desktop_browser_session() -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        return true;
    }
    if std::env::var_os("SSH_CONNECTION").is_some() {
        return false;
    }
    std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some()
}

/// Black-on-white for every QR line, whatever the terminal's own colours are. Without it a
/// dark terminal shows the code inverted with no light quiet zone, which many phone cameras
/// cannot read (the same reason `qrencode -t ansiutf8` paints its own background).
const QR_ANSI_LINE_START: &str = "\x1b[30;107m";
const QR_ANSI_LINE_END: &str = "\x1b[0m";

/// Render `data` as a QR code with Unicode half blocks: `█▀▄` are dark modules, spaces light.
/// With `ansi`, each line forces black modules on a white background and the quiet zone is
/// the full four modules the QR spec asks for; use it when writing to a terminal.
pub fn render_qr_half_blocks(data: &str, ansi: bool) -> Result<String, qrcode::types::QrError> {
    let code = qrcode::QrCode::new(data.as_bytes())?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = if ansi { 4 } else { 2 };
    let total = width + quiet * 2;
    let mut out = String::new();
    let dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= quiet + width || y >= quiet + width {
            false
        } else {
            colors[(y - quiet) * width + (x - quiet)] == qrcode::types::Color::Dark
        }
    };
    for y in (0..total).step_by(2) {
        if ansi {
            out.push_str(QR_ANSI_LINE_START);
        }
        for x in 0..total {
            let upper = dark(x, y);
            let lower = y + 1 < total && dark(x, y + 1);
            out.push(match (upper, lower) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        if ansi {
            out.push_str(QR_ANSI_LINE_END);
        }
        out.push('\n');
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateRestartDecision {
    RestartUserService,
    PrintSystemRestartHint,
    KeepGenericRestartHint,
}

pub fn update_restart_decision(
    updated: bool,
    no_restart: bool,
    user_service_installed: bool,
    user_service_active: bool,
    system_service_active: bool,
) -> UpdateRestartDecision {
    if !updated {
        return UpdateRestartDecision::KeepGenericRestartHint;
    }
    if user_service_installed && user_service_active && !no_restart {
        UpdateRestartDecision::RestartUserService
    } else if !(user_service_installed && user_service_active) && system_service_active {
        UpdateRestartDecision::PrintSystemRestartHint
    } else {
        UpdateRestartDecision::KeepGenericRestartHint
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn response(state: &str, detail: Option<&str>) -> Value {
        json!({
            "ttl_seconds": 900,
            "links": [
                {"kind":"tailscale","url":"http://100.80.42.103:4310/#signin=tail"},
                {"kind":"local","url":"http://127.0.0.1:4310/#signin=local"}
            ],
            "remote_access":{"local_url":"http://127.0.0.1:4310","tailscale":{"state":state,"detail":detail}}
        })
    }

    #[test]
    fn renders_ready_and_every_tailscale_state() {
        let env = SignInEnvironment {
            ssh_connection: None,
            user: "ford".into(),
        };
        for state in ["ready", "not_installed", "not_connected", "off", "error"] {
            let rendered = render_sign_in_block(&response(state, Some("detail")), &env);
            assert!(rendered.contains("Sign-in links:"), "{state}");
            assert!(
                rendered.contains("http://127.0.0.1:4310/#signin=local"),
                "{state}"
            );
        }
        assert!(render_sign_in_block(&response("ready", None), &env).contains("100.80.42.103"));
        assert!(render_sign_in_block(&response("not_installed", None), &env)
            .contains("install Tailscale"));
        assert!(
            render_sign_in_block(&response("not_connected", Some("NeedsLogin")), &env)
                .contains("sudo tailscale up")
        );
        assert!(render_sign_in_block(&response("off", None), &env).contains("turned off"));
        assert!(
            render_sign_in_block(&response("error", Some("bind failed")), &env)
                .contains("bind failed")
        );
    }

    #[test]
    fn renders_ssh_fallback_with_ipv4_and_bracketed_ipv6() {
        for (ssh, expected) in [
            ("10.0.0.5 51222 192.168.1.8 22", "ford@192.168.1.8"),
            ("10.0.0.5 51222 fd00::8 22", "ford@[fd00::8]"),
        ] {
            let env = SignInEnvironment {
                ssh_connection: Some(ssh.into()),
                user: "ford".into(),
            };
            let rendered = render_sign_in_block(&response("off", None), &env);
            assert!(rendered.contains("ssh -N -L 4310:127.0.0.1:4310"));
            assert!(rendered.contains(expected), "{rendered}");
        }
    }

    #[test]
    fn not_ready_layout_places_local_link_before_state_and_ssh_hint() {
        let env = SignInEnvironment {
            ssh_connection: Some("10.0.0.5 51222 192.168.0.133 22".into()),
            user: "quasar".into(),
        };
        let rendered = render_sign_in_block(&response("off", None), &env);
        let expected = "Sign-in links: each one opens OpenSUI already signed in. It works once and expires in 15 minutes.\n\n  On this computer:\n    http://127.0.0.1:4310/#signin=local\n\n  Tailscale access is turned off (--tailscale off).\n  From another computer, forward the port over SSH, then open the link above there:\n    ssh -N -L 4310:127.0.0.1:4310 quasar@192.168.0.133\n";
        assert_eq!(rendered, expected);
    }

    #[test]
    fn every_not_ready_state_puts_local_link_then_state_then_ssh_hint_for_both_families() {
        let states = [
            (
                "not_installed",
                None,
                "  To open OpenSUI from your other devices, install Tailscale on this computer and on them (https://tailscale.com/download). OpenSUI finds it on its own; then run `opensui link` again.\n",
            ),
            (
                "not_connected",
                Some("NeedsLogin"),
                "  Tailscale is installed but not connected (NeedsLogin). Run `sudo tailscale up`, then `opensui link` again.\n",
            ),
            (
                "off",
                None,
                "  Tailscale access is turned off (--tailscale off).\n",
            ),
            (
                "error",
                Some("address in use"),
                "  Tailscale is connected, but OpenSUI could not listen on it: address in use\n",
            ),
        ];
        let families = [
            ("10.0.0.5 51222 192.168.0.133 22", "quasar@192.168.0.133"),
            ("fd00::5 51222 fd00::8 22", "quasar@[fd00::8]"),
        ];
        for (state, detail, sentence) in states {
            for (ssh, target) in families {
                let env = SignInEnvironment {
                    ssh_connection: Some(ssh.into()),
                    user: "quasar".into(),
                };
                let rendered = render_sign_in_block(&response(state, detail), &env);
                let expected = format!(
                    "Sign-in links: each one opens OpenSUI already signed in. It works once and expires in 15 minutes.\n\n  On this computer:\n    http://127.0.0.1:4310/#signin=local\n\n{sentence}  From another computer, forward the port over SSH, then open the link above there:\n    ssh -N -L 4310:127.0.0.1:4310 {target}\n"
                );
                assert_eq!(rendered, expected, "state {state}, ssh {ssh}");
            }
        }
    }

    #[test]
    fn ready_state_never_prints_the_ssh_tunnel_hint() {
        let env = SignInEnvironment {
            ssh_connection: Some("10.0.0.5 51222 192.168.0.133 22".into()),
            user: "quasar".into(),
        };
        let rendered = render_sign_in_block(&response("ready", None), &env);
        assert!(!rendered.contains("ssh -N -L"), "{rendered}");
        assert!(rendered.contains("http://100.80.42.103:4310/#signin=tail"));
    }

    #[test]
    fn not_ready_without_ssh_omits_forwarding_hint() {
        let env = SignInEnvironment {
            ssh_connection: None,
            user: "quasar".into(),
        };
        let rendered = render_sign_in_block(&response("off", None), &env);
        assert!(!rendered.contains("ssh -N -L"));
        assert!(rendered.contains("\n\n  Tailscale access is turned off"));
    }

    #[test]
    fn ready_layout_keeps_tailscale_before_local_with_blank_lines() {
        let env = SignInEnvironment {
            ssh_connection: None,
            user: "quasar".into(),
        };
        let rendered = render_sign_in_block(&response("ready", None), &env);
        assert!(rendered.starts_with("Sign-in links: each one opens OpenSUI already signed in. It works once and expires in 15 minutes.\n\n  From your other devices"));
        let tailscale = rendered.find("From your other devices").unwrap();
        let local = rendered.find("On this computer").unwrap();
        assert!(tailscale < local);
        assert!(rendered.contains("#signin=tail\n\n  On this computer"));
    }

    #[test]
    fn qr_renderer_uses_half_block_characters() {
        let qr = render_qr_half_blocks("http://127.0.0.1:4310/#signin=test", false).unwrap();
        assert!(qr.contains('█') || qr.contains('▀') || qr.contains('▄'));
        assert!(!qr.contains('\x1b'), "plain output carries no escape codes");
    }

    #[test]
    fn terminal_qr_forces_black_on_white_with_a_full_quiet_zone() {
        let plain = render_qr_half_blocks("http://127.0.0.1:4310/#signin=test", false).unwrap();
        let ansi = render_qr_half_blocks("http://127.0.0.1:4310/#signin=test", true).unwrap();
        for line in ansi.lines() {
            assert!(line.starts_with(QR_ANSI_LINE_START), "{line:?}");
            assert!(line.ends_with(QR_ANSI_LINE_END), "{line:?}");
        }
        let body = |line: &str| {
            line.trim_start_matches(QR_ANSI_LINE_START)
                .trim_end_matches(QR_ANSI_LINE_END)
                .chars()
                .count()
        };
        let ansi_width = body(ansi.lines().next().unwrap());
        let plain_width = plain.lines().next().unwrap().chars().count();
        assert_eq!(
            ansi_width,
            plain_width + 4,
            "two extra quiet modules per side"
        );
        // The top quiet zone is two half-block rows of pure light modules.
        let first = ansi.lines().next().unwrap();
        assert!(first
            .trim_start_matches(QR_ANSI_LINE_START)
            .trim_end_matches(QR_ANSI_LINE_END)
            .chars()
            .all(|c| c == ' '));
    }

    #[test]
    fn update_restart_decision_matrix() {
        assert_eq!(
            update_restart_decision(true, false, true, true, false),
            UpdateRestartDecision::RestartUserService
        );
        assert_eq!(
            update_restart_decision(true, true, true, true, false),
            UpdateRestartDecision::KeepGenericRestartHint
        );
        assert_eq!(
            update_restart_decision(true, false, false, false, true),
            UpdateRestartDecision::PrintSystemRestartHint
        );
        assert_eq!(
            update_restart_decision(true, false, true, true, true),
            UpdateRestartDecision::RestartUserService
        );
        assert_eq!(
            update_restart_decision(false, false, true, true, true),
            UpdateRestartDecision::KeepGenericRestartHint
        );
    }
}
