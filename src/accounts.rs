//! Accounts live in the vendors' own tools (Claude Code, GitHub, Kilo, OpenCode).
//! Servo never reads, copies or stores their tokens: "import" means *detecting*
//! that you are already signed in (a credentials file that exists and isn't empty,
//! or an environment variable), and "sign in" opens the vendor's login in a terminal.

use crate::agent::Backend;
use crate::config::Config;
use anyhow::{anyhow, bail, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy)]
enum Base {
    Home,
    Config,
    Data,
}

pub struct Spec {
    pub backend: Backend,
    pub name: &'static str,
    env: &'static [&'static str],
    files: &'static [(Base, &'static str)],
    login: &'static str,
}

pub const ACCOUNTS: [Spec; 4] = [
    Spec {
        backend: Backend::Claude,
        name: "Claude",
        env: &["CLAUDE_CODE_OAUTH_TOKEN", "ANTHROPIC_API_KEY"],
        files: &[(Base::Home, ".claude/.credentials.json")],
        login: "claude auth login",
    },
    Spec {
        backend: Backend::Copilot,
        name: "GitHub",
        env: &["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"],
        files: &[
            (Base::Config, "gh/hosts.yml"),
            (Base::Config, "github-copilot/apps.json"),
        ],
        login: "gh auth login",
    },
    Spec {
        backend: Backend::Kilo,
        name: "Kilo Code",
        env: &["KILO_API_KEY"],
        files: &[
            (Base::Data, "kilo/auth.json"),
            (Base::Home, ".kilocode/auth.json"),
        ],
        login: "kilo auth login",
    },
    Spec {
        backend: Backend::OpenCode,
        name: "OpenCode",
        env: &[],
        files: &[(Base::Data, "opencode/auth.json")],
        login: "opencode auth login",
    },
];

#[cfg(test)]
pub fn spec(b: Backend) -> Option<&'static Spec> {
    ACCOUNTS.iter().find(|s| s.backend == b)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Detected, with a short description of how (never the secret itself).
    SignedIn(String),
    SignedOut,
}

impl Status {
    pub fn signed_in(&self) -> bool {
        matches!(self, Status::SignedIn(_))
    }
}

pub struct Dirs {
    pub home: PathBuf,
    pub config: PathBuf,
    pub data: PathBuf,
}

impl Dirs {
    pub fn system() -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        Self {
            config: dirs::config_dir().unwrap_or_else(|| home.join(".config")),
            data: dirs::data_dir().unwrap_or_else(|| home.join(".local/share")),
            home,
        }
    }
    fn base(&self, b: Base) -> &Path {
        match b {
            Base::Home => &self.home,
            Base::Config => &self.config,
            Base::Data => &self.data,
        }
    }
}

/// A credentials file only counts if it has real content (not empty / `{}`).
fn has_content(p: &Path) -> bool {
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.len() > 4)
        .unwrap_or(false)
}

pub fn detect(s: &Spec, dirs: &Dirs, env: &dyn Fn(&str) -> Option<String>) -> Status {
    for (base, rel) in s.files {
        if has_content(&dirs.base(*base).join(rel)) {
            return Status::SignedIn(format!("found {rel}"));
        }
    }
    for k in s.env {
        if env(k).is_some_and(|v| !v.is_empty()) {
            return Status::SignedIn(format!("${k} is set"));
        }
    }
    Status::SignedOut
}

pub fn detect_all() -> Vec<(&'static Spec, Status)> {
    let dirs = Dirs::system();
    let env = |k: &str| std::env::var(k).ok();
    ACCOUNTS
        .iter()
        .map(|s| (s, detect(s, &dirs, &env)))
        .collect()
}

/// The login command for `s`, overridable with `[logins] <backend id> = "..."`.
pub fn login_argv(s: &Spec, cfg: &Config) -> Result<Vec<String>> {
    let t = cfg
        .logins
        .get(s.backend.id())
        .map(String::as_str)
        .unwrap_or(s.login);
    crate::agent::build_argv(t, "")
}

/// Wrap `login` so it runs in a terminal window (interactive logins need a TTY).
pub fn terminal_argv(login: &[String], has: &dyn Fn(&str) -> bool) -> Result<Vec<String>> {
    if login.is_empty() {
        bail!("empty login command");
    }
    if cfg!(target_os = "macos") {
        let cmd = login.join(" ").replace('\\', "\\\\").replace('"', "\\\"");
        return Ok(vec![
            "osascript".into(),
            "-e".into(),
            format!("tell application \"Terminal\" to do script \"{cmd}\""),
        ]);
    }
    if cfg!(target_os = "windows") {
        let mut v: Vec<String> = ["cmd", "/C", "start", "cmd", "/K"].map(String::from).into();
        v.extend(login.iter().cloned());
        return Ok(v);
    }
    // (program, args before the command)
    const TERMS: [(&str, &[&str]); 6] = [
        ("x-terminal-emulator", &["-e"]),
        ("gnome-terminal", &["--"]),
        ("konsole", &["-e"]),
        ("alacritty", &["-e"]),
        ("kitty", &[]),
        ("xterm", &["-e"]),
    ];
    for (prog, pre) in TERMS {
        if has(prog) {
            let mut v = vec![prog.to_string()];
            v.extend(pre.iter().map(|s| s.to_string()));
            v.extend(login.iter().cloned());
            return Ok(v);
        }
    }
    Err(anyhow!("no terminal emulator found"))
}

pub fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(bin).is_file()))
        .unwrap_or(false)
}

/// Open the vendor's login in a terminal. On failure the error carries the
/// command to run by hand.
pub fn sign_in(s: &Spec, cfg: &Config) -> Result<()> {
    let login = login_argv(s, cfg)?;
    let manual = login.join(" ");
    let term = terminal_argv(&login, &on_path)
        .map_err(|e| anyhow!("{e}. Run this in a terminal yourself: {manual}"))?;
    std::process::Command::new(&term[0])
        .args(&term[1..])
        .spawn()
        .map_err(|e| anyhow!("could not open a terminal ({e}). Run this yourself: {manual}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(name: &str) -> Dirs {
        let h = std::env::temp_dir().join(format!("servo-acc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&h);
        std::fs::create_dir_all(&h).unwrap();
        Dirs {
            config: h.join(".config"),
            data: h.join(".local/share"),
            home: h,
        }
    }
    fn no_env(_: &str) -> Option<String> {
        None
    }
    fn put(p: PathBuf, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    #[test]
    fn signed_out_by_default() {
        let d = dirs("none");
        for s in &ACCOUNTS {
            assert_eq!(detect(s, &d, &no_env), Status::SignedOut, "{}", s.name);
        }
    }

    #[test]
    fn detects_credential_files() {
        let d = dirs("files");
        put(
            d.home.join(".claude/.credentials.json"),
            r#"{"claudeAiOauth":{"accessToken":"x"}}"#,
        );
        put(
            d.data.join("opencode/auth.json"),
            r#"{"anthropic":{"type":"api"}}"#,
        );
        put(d.config.join("gh/hosts.yml"), "github.com:\n  user: me\n");
        put(d.data.join("kilo/auth.json"), "{}"); // empty -> not signed in
        let st = |b| detect(spec(b).unwrap(), &d, &no_env);
        assert!(st(Backend::Claude).signed_in());
        assert!(st(Backend::OpenCode).signed_in());
        assert!(st(Backend::Copilot).signed_in());
        assert_eq!(st(Backend::Kilo), Status::SignedOut);
    }

    #[test]
    fn detects_env_without_leaking_the_value() {
        let d = dirs("env");
        let env = |k: &str| (k == "GH_TOKEN").then(|| "ghp_secret".to_string());
        let s = detect(spec(Backend::Copilot).unwrap(), &d, &env);
        assert_eq!(s, Status::SignedIn("$GH_TOKEN is set".into()));
        assert!(!format!("{s:?}").contains("ghp_secret"));
        // empty variable doesn't count
        assert_eq!(
            detect(spec(Backend::Kilo).unwrap(), &d, &|_: &str| Some(
                String::new()
            )),
            Status::SignedOut
        );
    }

    #[test]
    fn login_commands_and_overrides() {
        let mut cfg = Config::default();
        let s = spec(Backend::OpenCode).unwrap();
        assert_eq!(login_argv(s, &cfg).unwrap(), ["opencode", "auth", "login"]);
        cfg.logins
            .insert("opencode".into(), "my-opencode login".into());
        assert_eq!(login_argv(s, &cfg).unwrap(), ["my-opencode", "login"]);
        assert!(spec(Backend::Anaconda).is_none());
    }

    #[test]
    fn picks_first_available_terminal() {
        let login = vec!["gh".to_string(), "auth".into(), "login".into()];
        if cfg!(target_os = "linux") {
            let v = terminal_argv(&login, &|p| p == "konsole" || p == "xterm").unwrap();
            assert_eq!(v, ["konsole", "-e", "gh", "auth", "login"]);
            let v = terminal_argv(&login, &|p| p == "gnome-terminal").unwrap();
            assert_eq!(v[..2], ["gnome-terminal", "--"]);
            assert!(terminal_argv(&login, &|_| false).is_err());
        }
        assert!(terminal_argv(&[], &|_| true).is_err());
    }
}
