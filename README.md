# Servo.AI
A coding assistant plugin for [Nano.AI](https://github.com/developer1-vd/Nano.AI), designed like a servo:
a position dial whose needle swings to the backend you select, hunts while it works, and locks green when done.

It codes inside a project folder using:

| Backend | How | Default command |
|---------|-----|-----------------|
| **Claude** (subscription) | official Claude Code CLI, signed in to your account | `claude -p {task} --permission-mode acceptEdits` |
| **Kilo Code** | Kilo CLI, signed in to your account | `kilo run {task}` |
| **OpenCode** | OpenCode CLI, signed in to your account | `opencode run {task}` |
| **GitHub Copilot** | Copilot CLI, signed in to your account | `copilot -p {task} --allow-all-tools` |
| **Anaconda LLMs** | any OpenAI-compatible endpoint (e.g. Anaconda AI Navigator's local server) in *patch mode* | `[anaconda]` section |

The CLI backends are the vendors' own agents running in your project folder: Servo never sees your account credentials.
The `{task}` is passed as a single argument (no shell). Flags differ between CLI versions, so override any command in the config.

**Patch mode** (Anaconda): Servo sends your file tree and small files plus the task, the model replies with whole-file edits, and
Servo shows the proposed files and writes them only when you press **Apply** (paths outside the project are refused).

## Accounts
Click **ACCOUNTS** in the header. For Claude, GitHub (Copilot), Kilo Code and OpenCode it shows whether a sign-in is detected, with
**Sign in** (opens the vendor's login — `claude auth login`, `gh auth login`, `kilo auth login`, `opencode auth login` — in a terminal; override
under `[logins]`) and **Import** (detects the sign-in you already have and selects that backend). The dial shows a green dot next to a
backend when its account is detected.

Detection only checks that the vendor's credentials file exists and isn't empty (or that a token env var is set); Servo never reads,
copies or stores your tokens. On macOS the Claude login lives in the Keychain, so it may show as "not detected" even when signed in.

## Use
```bash
cargo run --release -- /path/to/project --backend claude
```
or from Nano: `nano-ai plugin servo /path/to/project` (or *Open Servo* in Nano's settings menu).
Click a label on the dial to choose a backend; **Ctrl+Enter** runs; **STOP** kills the agent and everything it spawned.

## Config — `~/.config/servo-ai/config.toml`
```toml
backend = "claude"

[commands]                      # override any CLI template
kilo = "kilocode --auto {task}"

[logins]                       # override an account's login command
claude = "claude auth login"

[anaconda]
base_url = "http://127.0.0.1:8080/v1"
model = "your-model-name"
# api_key = "..."
```

## Develop
```bash
cargo test
```
