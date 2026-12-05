//! Backends and how a task is run on each.
//!
//! CLI backends (Claude subscription, Kilo Code, OpenCode, GitHub Copilot) are the
//! vendors' own agents: they hold your signed-in account and edit the project
//! themselves, so Servo never touches those credentials. Anaconda LLMs are plain
//! models, so they run in patch mode (see `patch`).

use crate::config::Config;
use crate::patch::{self, Edit};
use anyhow::{anyhow, bail, Context, Result};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Claude,
    Kilo,
    OpenCode,
    Copilot,
    Anaconda,
}

pub const ALL: [Backend; 5] = [
    Backend::Claude,
    Backend::Kilo,
    Backend::OpenCode,
    Backend::Copilot,
    Backend::Anaconda,
];

impl Backend {
    pub fn id(self) -> &'static str {
        match self {
            Backend::Claude => "claude",
            Backend::Kilo => "kilo",
            Backend::OpenCode => "opencode",
            Backend::Copilot => "copilot",
            Backend::Anaconda => "anaconda",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Backend::Claude => "Claude",
            Backend::Kilo => "Kilo",
            Backend::OpenCode => "OpenCode",
            Backend::Copilot => "Copilot",
            Backend::Anaconda => "Anaconda",
        }
    }
    pub fn from_id(s: &str) -> Option<Self> {
        ALL.into_iter().find(|b| b.id() == s)
    }
    /// Default command template; `{task}` becomes one argument. Override in config.
    pub fn default_template(self) -> Option<&'static str> {
        match self {
            Backend::Claude => Some("claude -p {task} --permission-mode acceptEdits"),
            Backend::Kilo => Some("kilo run {task}"),
            Backend::OpenCode => Some("opencode run {task}"),
            Backend::Copilot => Some("copilot -p {task} --allow-all-tools"),
            Backend::Anaconda => None,
        }
    }
}

/// Split a template on whitespace/quotes (no shell) and substitute `{task}`.
pub fn build_argv(template: &str, task: &str) -> Result<Vec<String>> {
    let (mut args, mut cur, mut quote, mut has) = (Vec::new(), String::new(), None, false);
    for c in template.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                has = true;
            }
            (None, c) if c.is_whitespace() => {
                if has || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if quote.is_some() {
        bail!("unterminated quote in command template");
    }
    if has || !cur.is_empty() {
        args.push(cur);
    }
    if args.is_empty() {
        bail!("empty command template");
    }
    Ok(args
        .into_iter()
        .map(|a| a.replace("{task}", task))
        .collect())
}

pub fn argv_for(backend: Backend, cfg: &Config, task: &str) -> Result<Vec<String>> {
    let t = cfg
        .commands
        .get(backend.id())
        .map(String::as_str)
        .or(backend.default_template())
        .ok_or_else(|| anyhow!("{} has no command template", backend.label()))?;
    build_argv(t, task)
}

pub enum Event {
    Line(String),
    Proposal(Vec<Edit>),
    Done(Result<(), String>),
}

fn send(tx: &Sender<Event>, e: Event) {
    let _ = tx.send(e);
}

/// Run `task` on `backend` in `project`, reporting through `tx`. Blocks; call from a thread.
pub fn run(
    backend: Backend,
    cfg: &Config,
    project: &Path,
    task: &str,
    cancel: Arc<AtomicBool>,
    tx: Sender<Event>,
) {
    let r = match backend {
        Backend::Anaconda => run_anaconda(cfg, project, task, &tx),
        b => run_cli(b, cfg, project, task, &cancel, &tx),
    };
    send(&tx, Event::Done(r.map_err(|e| format!("{e:#}"))));
}

fn run_cli(
    b: Backend,
    cfg: &Config,
    project: &Path,
    task: &str,
    cancel: &AtomicBool,
    tx: &Sender<Event>,
) -> Result<()> {
    let argv = argv_for(b, cfg, task)?;
    let (prog, args) = argv.split_first().unwrap();
    let mut cmd = Command::new(prog);
    // Own process group, so Stop can kill the agent *and* everything it spawned.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd
        .args(args)
        .current_dir(project)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not start `{prog}` — is it installed and on PATH?"))?;
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|s| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            for l in BufReader::new(s).lines().map_while(Result::ok) {
                send(&tx, Event::Line(l));
            }
        })
    })
    .collect();
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            kill_tree(&mut child);
            let _ = child.wait();
            // readers end on their own once the pipes close; don't block Stop on stragglers
            drop(readers);
            bail!("stopped");
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    for r in readers {
        let _ = r.join();
    }
    if !status.success() {
        bail!("`{prog}` exited with {status}");
    }
    Ok(())
}

fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    let _ = child.kill();
}

fn run_anaconda(cfg: &Config, project: &Path, task: &str, tx: &Sender<Event>) -> Result<()> {
    let a = &cfg.anaconda;
    if a.model.is_empty() {
        bail!(
            "set [anaconda] model (and base_url) in {}",
            Config::path()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        );
    }
    let context = patch::project_context(project, 60_000);
    let body = chat_body(&a.model, &context, task);
    let mut req = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()?
        .post(format!(
            "{}/chat/completions",
            a.base_url.trim_end_matches('/')
        ))
        .json(&body);
    if let Some(k) = a.api_key.as_deref().filter(|k| !k.is_empty()) {
        req = req.bearer_auth(k);
    }
    send(tx, Event::Line(format!("asking {} …", a.model)));
    let resp = req
        .send()
        .with_context(|| format!("could not reach {}", a.base_url))?;
    let status = resp.status();
    let text = resp.text()?;
    if !status.is_success() {
        bail!("Anaconda endpoint error {status}: {text}");
    }
    let reply = parse_reply(&serde_json::from_str(&text)?)?;
    for l in reply.lines() {
        send(tx, Event::Line(l.to_string()));
    }
    let edits = patch::parse_edits(&reply);
    if !edits.is_empty() {
        send(tx, Event::Proposal(edits));
    }
    Ok(())
}

pub fn chat_body(model: &str, context: &str, task: &str) -> serde_json::Value {
    serde_json::json!({
        "model": model,
        "messages": [
            {"role": "system", "content": patch::SYSTEM_PROMPT},
            {"role": "user", "content": format!("{context}\n\nTask: {task}")}
        ]
    })
}

pub fn parse_reply(v: &serde_json::Value) -> Result<String> {
    v["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("unexpected response: {v}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    #[test]
    fn task_is_a_single_argument_never_shell_expanded() {
        let argv = build_argv("tool -p {task} --yes", "fix it; rm -rf / && echo 'x y'").unwrap();
        assert_eq!(
            argv,
            ["tool", "-p", "fix it; rm -rf / && echo 'x y'", "--yes"]
        );
        assert!(build_argv("a 'b", "t").is_err());
        assert!(build_argv("   ", "t").is_err());
    }

    #[test]
    fn default_and_overridden_templates() {
        let mut cfg = Config::default();
        assert_eq!(
            argv_for(Backend::OpenCode, &cfg, "t").unwrap(),
            ["opencode", "run", "t"]
        );
        cfg.commands
            .insert("kilo".into(), "kilocode --auto {task}".into());
        assert_eq!(
            argv_for(Backend::Kilo, &cfg, "t").unwrap(),
            ["kilocode", "--auto", "t"]
        );
        assert!(argv_for(Backend::Anaconda, &cfg, "t").is_err());
        assert_eq!(Backend::from_id("copilot"), Some(Backend::Copilot));
        assert_eq!(Backend::from_id("nope"), None);
    }

    fn collect(rx: std::sync::mpsc::Receiver<Event>) -> (Vec<String>, Result<(), String>) {
        let mut lines = Vec::new();
        loop {
            match rx
                .recv_timeout(Duration::from_secs(5))
                .expect("no Done event")
            {
                Event::Line(l) => lines.push(l),
                Event::Proposal(_) => {}
                Event::Done(r) => return (lines, r),
            }
        }
    }

    #[test]
    fn cli_runs_in_project_and_streams_output() {
        let dir = std::env::temp_dir();
        let mut cfg = Config::default();
        cfg.commands.insert(
            "claude".into(),
            "sh -c 'echo \"task=$0\"; pwd; echo oops >&2' {task}".into(),
        );
        let (tx, rx) = channel();
        run(
            Backend::Claude,
            &cfg,
            &dir,
            "hello",
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        let (lines, r) = collect(rx);
        assert!(r.is_ok(), "{r:?}");
        assert!(lines.contains(&"task=hello".to_string()), "{lines:?}");
        assert!(
            lines
                .iter()
                .any(|l| l == dir.canonicalize().unwrap().to_str().unwrap()
                    || l == dir.to_str().unwrap()),
            "{lines:?}"
        );
        assert!(lines.contains(&"oops".to_string()));
    }

    #[test]
    fn cli_failure_and_missing_binary() {
        let mut cfg = Config::default();
        cfg.commands
            .insert("opencode".into(), "sh -c 'exit 4' {task}".into());
        let (tx, rx) = channel();
        run(
            Backend::OpenCode,
            &cfg,
            &std::env::temp_dir(),
            "t",
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        assert!(collect(rx).1.unwrap_err().contains("exited"));

        cfg.commands
            .insert("copilot".into(), "definitely-not-installed {task}".into());
        let (tx, rx) = channel();
        run(
            Backend::Copilot,
            &cfg,
            &std::env::temp_dir(),
            "t",
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        assert!(collect(rx).1.unwrap_err().contains("installed"));
    }

    #[test]
    fn stop_kills_a_running_command() {
        let mut cfg = Config::default();
        cfg.commands
            .insert("claude".into(), "sh -c 'sleep 30' {task}".into());
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let c2 = cancel.clone();
        let h = std::thread::spawn(move || {
            run(Backend::Claude, &cfg, &std::env::temp_dir(), "t", c2, tx)
        });
        std::thread::sleep(Duration::from_millis(200));
        cancel.store(true, Ordering::Relaxed);
        let (_, r) = collect(rx);
        assert_eq!(r.unwrap_err(), "stopped");
        h.join().unwrap();
    }

    #[test]
    fn anaconda_request_and_reply() {
        let b = chat_body("m", "ctx", "do it");
        assert_eq!(b["model"], "m");
        assert!(b["messages"][1]["content"]
            .as_str()
            .unwrap()
            .ends_with("Task: do it"));
        let v = serde_json::json!({"choices": [{"message": {"content": "ok"}}]});
        assert_eq!(parse_reply(&v).unwrap(), "ok");
        assert!(parse_reply(&serde_json::json!({})).is_err());
    }

    #[test]
    fn anaconda_requires_model() {
        let (tx, rx) = channel();
        run(
            Backend::Anaconda,
            &Config::default(),
            &std::env::temp_dir(),
            "t",
            Arc::new(AtomicBool::new(false)),
            tx,
        );
        assert!(collect(rx).1.unwrap_err().contains("model"));
    }
}
