//! Patch mode for backends that are plain LLMs (no agent of their own):
//! build project context, ask for whole-file edits, parse and safely apply them.

use anyhow::{bail, Result};
use std::path::{Component, Path, PathBuf};

pub const SYSTEM_PROMPT: &str = "You are Servo, a careful coding assistant working inside the user's project. \
Reply with a one or two sentence summary, then give every file you create or change IN FULL, each as:\n\
FILE: relative/path/to/file\n```\n<entire new file contents>\n```\n\
Only include files you change. Never use absolute paths or `..`.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edit {
    pub path: String,
    pub content: String,
}

/// Parse `FILE: path` + fenced block pairs out of a model reply.
pub fn parse_edits(reply: &str) -> Vec<Edit> {
    let mut edits = Vec::new();
    let mut lines = reply.lines().peekable();
    while let Some(line) = lines.next() {
        let Some(rest) = line.trim().strip_prefix("FILE:") else {
            continue;
        };
        let path = rest.trim().trim_matches('`').trim().to_string();
        if path.is_empty() {
            continue;
        }
        // the opening fence must be the next non-blank line
        while lines.peek().is_some_and(|l| l.trim().is_empty()) {
            lines.next();
        }
        if !lines
            .peek()
            .is_some_and(|l| l.trim_start().starts_with("```"))
        {
            continue;
        }
        lines.next();
        let mut body = Vec::new();
        for l in lines.by_ref() {
            if l.trim_end() == "```" {
                break;
            }
            body.push(l);
        }
        let mut content = body.join("\n");
        content.push('\n');
        edits.push(Edit { path, content });
    }
    edits
}

/// Resolve `rel` inside `root`, refusing absolute paths, `..`, and symlink escapes.
pub fn safe_join(root: &Path, rel: &str) -> Result<PathBuf> {
    let p = Path::new(rel);
    if rel.trim().is_empty() || p.is_absolute() {
        bail!("refusing path \"{rel}\"");
    }
    let mut out = root.to_path_buf();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => bail!("refusing path \"{rel}\""),
        }
    }
    // the deepest existing ancestor must still live inside root (blocks symlink escapes)
    let canon_root = root.canonicalize()?;
    let mut probe = out.as_path();
    while !probe.exists() {
        probe = probe.parent().ok_or_else(|| anyhow::anyhow!("bad path"))?;
    }
    if !probe.canonicalize()?.starts_with(&canon_root) {
        bail!("refusing path \"{rel}\" (outside project)");
    }
    Ok(out)
}

pub fn apply(root: &Path, edits: &[Edit]) -> Result<Vec<String>> {
    // validate everything first so a bad path doesn't leave a half-applied change
    let targets: Vec<PathBuf> = edits
        .iter()
        .map(|e| safe_join(root, &e.path))
        .collect::<Result<_>>()?;
    for (e, t) in edits.iter().zip(&targets) {
        if let Some(d) = t.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(t, &e.content)?;
    }
    Ok(edits.iter().map(|e| e.path.clone()).collect())
}

const SKIP_DIRS: [&str; 7] = [
    ".git",
    "target",
    "node_modules",
    ".venv",
    "__pycache__",
    "dist",
    "build",
];

/// File tree plus the contents of small text files, within a byte budget.
pub fn project_context(root: &Path, budget: usize) -> String {
    let mut files = Vec::new();
    collect(root, root, &mut files, 0);
    files.sort();
    let mut out = String::from("Project files:\n");
    for f in files.iter().take(300) {
        out.push_str(&format!("- {}\n", f.display()));
    }
    let mut used = 0;
    for f in &files {
        let Ok(text) = std::fs::read_to_string(root.join(f)) else {
            continue;
        };
        if text.len() > 20_000 || used + text.len() > budget {
            continue;
        }
        used += text.len();
        out.push_str(&format!("\n--- {} ---\n{}\n", f.display(), text));
    }
    out
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                collect(root, &p, out, depth + 1);
            }
        } else if ft.is_file() {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("servo-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_edits() {
        let r = "Done.\n\nFILE: src/a.rs\n```rust\nfn a() {}\n```\nthen\nFILE: `b.txt`\n\n```\nhi\nthere\n```\n";
        let e = parse_edits(r);
        assert_eq!(e.len(), 2);
        assert_eq!(
            e[0],
            Edit {
                path: "src/a.rs".into(),
                content: "fn a() {}\n".into()
            }
        );
        assert_eq!(e[1].path, "b.txt");
        assert_eq!(e[1].content, "hi\nthere\n");
        assert!(parse_edits("no files here").is_empty());
        assert!(parse_edits("FILE: x\nnot a fence").is_empty());
    }

    #[test]
    fn rejects_unsafe_paths() {
        let d = tmp("safe");
        assert!(safe_join(&d, "../x").is_err());
        assert!(safe_join(&d, "a/../../x").is_err());
        assert!(safe_join(&d, "/etc/passwd").is_err());
        assert!(safe_join(&d, "").is_err());
        assert!(safe_join(&d, "ok/new.txt").is_ok());
        #[cfg(unix)]
        {
            let outside = tmp("outside");
            std::os::unix::fs::symlink(&outside, d.join("link")).unwrap();
            assert!(safe_join(&d, "link/x.txt").is_err());
        }
    }

    #[test]
    fn applies_all_or_nothing() {
        let d = tmp("apply");
        let good = Edit {
            path: "sub/f.txt".into(),
            content: "x\n".into(),
        };
        let bad = Edit {
            path: "../evil".into(),
            content: "y".into(),
        };
        assert!(apply(&d, &[good.clone(), bad]).is_err());
        assert!(!d.join("sub/f.txt").exists());
        assert_eq!(apply(&d, &[good]).unwrap(), ["sub/f.txt"]);
        assert_eq!(std::fs::read_to_string(d.join("sub/f.txt")).unwrap(), "x\n");
    }

    #[test]
    fn context_lists_and_skips() {
        let d = tmp("ctx");
        std::fs::create_dir_all(d.join("target")).unwrap();
        std::fs::write(d.join("target/junk"), "j").unwrap();
        std::fs::write(d.join("main.rs"), "fn main() {}").unwrap();
        let c = project_context(&d, 1000);
        assert!(c.contains("- main.rs") && c.contains("fn main() {}"));
        assert!(!c.contains("junk"));
    }
}
