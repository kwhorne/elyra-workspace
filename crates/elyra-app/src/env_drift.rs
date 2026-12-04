//! Config drift: a turn that starts reading an environment variable the
//! project's example environment file (`.env.example`) doesn't list leaves
//! the next person to set it up guessing. After each turn, the lines it added
//! are searched for variables read the usual ways (`env('X')`,
//! `std::env::var("X")`, `process.env.X`, `os.getenv("X")`, `ENV["X"]`,
//! `os.Getenv("X")`, …); those the nearest example file above the file
//! doesn't list, and the code didn't read before the turn, are shown on a card
//! that adds them (`X=`) in one click. Without an example file, nothing is
//! said. No model is asked.

use elyra_core::EnvUse;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;

/// The example environment files Elyra looks for, nearest first.
const EXAMPLES: [&str; 5] = [
    ".env.example",
    ".env.sample",
    ".env.dist",
    ".env.template",
    "example.env",
];

/// Set by the system, the shell or the tools, not by the project.
const AMBIENT: [&str; 16] = [
    "HOME", "PATH", "USER", "SHELL", "TERM", "PWD", "TMPDIR", "LANG", "CI", "NODE_ENV", "OUT_DIR",
    "HOSTNAME", "EDITOR", "LOGNAME", "TZ", "DEBUG",
];

fn patterns() -> &'static [regex::Regex] {
    static PATTERNS: OnceLock<Vec<regex::Regex>> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let name = r"([A-Z][A-Z0-9_]*[A-Z0-9])";
        [
            // PHP / Laravel
            format!(r#"\b(?:env|getenv)\(\s*['"]{name}['"]"#),
            format!(r#"\$_(?:ENV|SERVER)\[\s*['"]{name}['"]"#),
            // Rust
            format!(r#"\benv::var(?:_os)?\(\s*"{name}""#),
            format!(r#"\b(?:option_)?env!\(\s*"{name}""#),
            // JavaScript / TypeScript
            format!(r#"\b(?:process|import\.meta)\.env\.{name}\b"#),
            format!(r#"\b(?:process|import\.meta)\.env\[\s*['"`]{name}['"`]"#),
            // Python
            format!(r#"\bos\.environ(?:\.get)?[\[(]\s*['"]{name}['"]"#),
            format!(r#"\bos\.getenv\(\s*['"]{name}['"]"#),
            // Ruby
            format!(r#"\bENV(?:\.fetch\(|\[)\s*['"]{name}['"]"#),
            // Go
            format!(r#"\bos\.(?:Getenv|LookupEnv)\(\s*"{name}""#),
        ]
        .iter()
        .map(|pattern| regex::Regex::new(pattern).expect("env pattern"))
        .collect()
    })
}

/// The environment variables a line of code reads, in order.
pub fn reads(line: &str) -> Vec<String> {
    let mut at: Vec<(usize, String)> = patterns()
        .iter()
        .flat_map(|pattern| pattern.captures_iter(line))
        .filter_map(|capture| {
            let name = capture.get(1)?;
            Some((name.start(), name.as_str().to_string()))
        })
        .filter(|(_, name)| !AMBIENT.contains(&name.as_str()) && !name.starts_with("CARGO_"))
        .collect();
    at.sort();
    let mut found: Vec<String> = Vec::new();
    for (_, name) in at {
        if !found.contains(&name) {
            found.push(name);
        }
    }
    found
}

/// The names an example environment file lists (`X=…`, `export X=…`, and
/// `# X=…` left commented out).
pub fn listed(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches('#').trim();
            let line = line.strip_prefix("export ").unwrap_or(line).trim();
            let (name, _) = line.split_once('=')?;
            let name = name.trim();
            (!name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
                .then(|| name.to_string())
        })
        .collect()
}

/// The example file nearest above `path` (from the top of the repository at
/// `root`), as a path from the top.
fn example_for(root: &Path, path: &str) -> Option<String> {
    let mut dir = Path::new(path).parent();
    while let Some(here) = dir {
        for name in EXAMPLES {
            let candidate = here.join(name);
            if root.join(&candidate).is_file() {
                return Some(candidate.to_string_lossy().replace('\\', "/"));
            }
        }
        dir = here.parent();
    }
    None
}

/// Whether the code at `base` already read `name` somewhere.
fn read_before(root: &Path, base: &str, name: &str) -> bool {
    std::process::Command::new("git")
        .current_dir(root)
        .args(["grep", "-q", "-w", "-F", "-e", name, base, "--"])
        .status()
        .is_ok_and(|status| status.success())
}

/// What the `added` lines (path, line; from the top of the repository at
/// `root`) start reading that their example file doesn't list, by example
/// file; leaving out what the code read at `base` already and `known` (names
/// already shown in the thread). Blocking.
pub fn missing(
    root: &Path,
    base: &str,
    added: &[(String, String)],
    known: &[String],
) -> Vec<(String, Vec<EnvUse>)> {
    let mut by_file: BTreeMap<String, Vec<EnvUse>> = BTreeMap::new();
    for (path, line) in added {
        if EXAMPLES.iter().any(|name| path.ends_with(name)) {
            continue;
        }
        for name in reads(line) {
            if known.contains(&name) {
                continue;
            }
            let Some(file) = example_for(root, path) else {
                continue;
            };
            let uses = by_file.entry(file).or_default();
            if !uses.iter().any(|u| u.name == name) {
                uses.push(EnvUse {
                    name,
                    path: path.clone(),
                });
            }
        }
    }
    by_file
        .into_iter()
        .filter_map(|(file, uses)| {
            let text = std::fs::read_to_string(root.join(&file)).unwrap_or_default();
            let listed = listed(&text);
            let uses: Vec<EnvUse> = uses
                .into_iter()
                .filter(|u| !listed.contains(&u.name) && !read_before(root, base, &u.name))
                .collect();
            (!uses.is_empty()).then_some((file, uses))
        })
        .collect()
}

/// Add `names` to the example file `file` (from the top of the repository at
/// `root`) as `NAME=`, those it doesn't list yet.
pub fn add(root: &Path, file: &str, names: &[String]) -> std::io::Result<()> {
    let path = root.join(file);
    let mut text = std::fs::read_to_string(&path)?;
    let listed = listed(&text);
    let new: Vec<&String> = names.iter().filter(|n| !listed.contains(n)).collect();
    if new.is_empty() {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() && !text.ends_with("\n\n") {
        text.push('\n');
    }
    for name in new {
        text.push_str(&format!("{name}=\n"));
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::{add, listed, missing, reads};

    #[test]
    fn reads_variables_the_usual_ways() {
        let cases = [
            (
                "'key' => env('STRIPE_SECRET', null),",
                vec!["STRIPE_SECRET"],
            ),
            (
                r#"$x = getenv("APP_TOKEN") ?: $_ENV['APP_TOKEN'];"#,
                vec!["APP_TOKEN"],
            ),
            (
                r#"let url = std::env::var("DATABASE_URL")?; env!("BUILD_SHA");"#,
                vec!["DATABASE_URL", "BUILD_SHA"],
            ),
            (
                "const k = process.env.MAPS_KEY ?? import.meta.env['VITE_API'];",
                vec!["MAPS_KEY", "VITE_API"],
            ),
            (
                r#"os.environ["SENTRY_DSN"]; os.environ.get('SMTP_HOST'); os.getenv("REDIS_URL")"#,
                vec!["SENTRY_DSN", "SMTP_HOST", "REDIS_URL"],
            ),
            (
                r#"ENV.fetch("S3_BUCKET") || ENV['S3_REGION']"#,
                vec!["S3_BUCKET", "S3_REGION"],
            ),
            (r#"os.Getenv("PORT")"#, vec!["PORT"]),
            // Set by the system or the tools; not a variable; lower case.
            (
                r#"env::var("HOME"); env!("CARGO_PKG_VERSION"); process.env.NODE_ENV"#,
                vec![],
            ),
            ("environment('x'); env('lower');", vec![]),
        ];
        for (line, expected) in cases {
            assert_eq!(reads(line), expected, "{line}");
        }
    }

    #[test]
    fn lists_what_an_example_file_has() {
        let text =
            "APP_NAME=Shop\nexport DB_HOST=localhost\n# MAIL_FROM=\n\n# A comment\nBAD LINE\n";
        assert_eq!(listed(text), ["APP_NAME", "DB_HOST", "MAIL_FROM"]);
    }

    #[test]
    fn finds_new_variables_missing_from_the_example() {
        let repo = std::env::temp_dir().join(format!("elyra-env-drift-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("config")).unwrap();
        std::fs::create_dir_all(repo.join("tools/cli")).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(["-c", "user.email=t@t", "-c", "user.name=t"])
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join(".env.example"), "APP_NAME=Shop\nDB_HOST=").unwrap();
        std::fs::write(repo.join("config/old.php"), "env('LEGACY_KEY');\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "start"]);
        let base = String::from_utf8(git(&["rev-parse", "HEAD"]).stdout).unwrap();
        let added = vec![
            (
                "config/services.php".to_string(),
                "'secret' => env('STRIPE_SECRET'), 'name' => env('APP_NAME'),".to_string(),
            ),
            (
                "config/more.php".into(),
                "env('LEGACY_KEY'); env('MAPS_KEY');".into(),
            ),
            (
                "tools/cli/main.go".into(),
                r#"os.Getenv("CLI_TOKEN")"#.into(),
            ),
        ];
        let found = missing(&repo, base.trim(), &added, &["MAPS_KEY".into()]);
        assert_eq!(found.len(), 1);
        let (file, uses) = &found[0];
        assert_eq!(file, ".env.example");
        let names: Vec<(&str, &str)> = uses
            .iter()
            .map(|u| (u.name.as_str(), u.path.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("STRIPE_SECRET", "config/services.php"),
                ("CLI_TOKEN", "tools/cli/main.go")
            ]
        );

        add(&repo, file, &["STRIPE_SECRET".into(), "APP_NAME".into()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(repo.join(".env.example")).unwrap(),
            "APP_NAME=Shop\nDB_HOST=\n\nSTRIPE_SECRET=\n"
        );
        // A nearer example file for the CLI.
        std::fs::write(repo.join("tools/cli/.env.example"), "CLI_TOKEN=\n").unwrap();
        assert!(missing(&repo, base.trim(), &added[2..], &[]).is_empty());
        std::fs::remove_dir_all(&repo).unwrap();
    }
}
