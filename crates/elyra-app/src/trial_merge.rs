//! Against main: a branch can merge with no git conflict and still break,
//! when main changed something its code relies on. The PR panel fetches the
//! remote's default branch, merges the folder as it is with it in git's
//! object store (`elyra_git::trial`) and, when that is clean, runs the
//! project's checks on the merge in a temporary checkout. The working folder
//! is never touched. Results are kept per folder state and main, so opening
//! the panel again doesn't run the checks again.

use elyra_git::trial::Trial;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The folder already has everything on main.
    UpToDate,
    Conflicts {
        files: Vec<String>,
    },
    /// A clean merge; the checks on it (None: no check command).
    Merged {
        checks: Option<crate::checks::Outcome>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tried {
    /// `origin/main`.
    pub base: String,
    /// Commits on it the folder doesn't have.
    pub behind: usize,
    /// It couldn't be fetched: as last fetched.
    pub stale: bool,
    pub outcome: Outcome,
}

/// Merged and checked before: (the folder's tree, main, the command).
type Key = (String, String, String);

fn seen() -> &'static Mutex<HashMap<Key, Tried>> {
    static SEEN: std::sync::OnceLock<Mutex<HashMap<Key, Tried>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// Try the folder `dir` against the remote's default branch, running
/// `command` (the project's checks) on a clean merge; None without a remote
/// default branch. Blocking; `cancel` stops the checks.
pub fn run(
    dir: &Path,
    command: Option<&str>,
    cancel: &Arc<AtomicBool>,
) -> anyhow::Result<Option<Tried>> {
    let root = elyra_git::repo_root(dir)?;
    if elyra_git::remote_default(&root).is_none() {
        return Ok(None);
    }
    let folder = dir
        .canonicalize()
        .ok()
        .and_then(|dir| {
            let root = root.canonicalize().ok()?;
            dir.strip_prefix(&root).ok().map(Path::to_path_buf)
        })
        .unwrap_or_default();
    let stale = elyra_git::trial::fetch_default(&root).is_err();
    let trial = elyra_git::trial::trial(&root)?;
    let tried = |outcome| Tried {
        base: trial.base.clone(),
        behind: trial.behind,
        stale,
        outcome,
    };
    let Trial {
        merged: Some(merged),
        ..
    } = &trial
    else {
        return Ok(Some(tried(if trial.conflicts.is_empty() {
            Outcome::UpToDate
        } else {
            Outcome::Conflicts {
                files: trial.conflicts.clone(),
            }
        })));
    };
    let Some(command) = command else {
        return Ok(Some(tried(Outcome::Merged { checks: None })));
    };
    let key = (
        elyra_git::restack::tree_of(&root, &trial.ours)?,
        trial.base_sha.clone(),
        command.to_string(),
    );
    if let Some(known) = seen().lock().ok().and_then(|seen| seen.get(&key).cloned()) {
        return Ok(Some(Tried { stale, ..known }));
    }
    let scratch = elyra_git::scratch::ScratchCheckout::new(&root)?;
    scratch.checkout(merged)?;
    let checks =
        crate::checks::run_with(&scratch.dir().join(folder), command, &scratch.env(), cancel);
    let stopped = cancel.load(std::sync::atomic::Ordering::Relaxed);
    let result = tried(Outcome::Merged {
        checks: Some(checks),
    });
    if !stopped && let Ok(mut seen) = seen().lock() {
        seen.insert(key, result.clone());
    }
    Ok(Some(result))
}

/// The message asking the agent to bring main in and mend what it breaks.
pub fn prompt(tried: &Tried, command: Option<&str>) -> Option<String> {
    let base = &tried.base;
    match &tried.outcome {
        Outcome::UpToDate => None,
        Outcome::Conflicts { files } => Some(format!(
            "Merge {base} into this branch ({} new commit{} there). It conflicts in: {}. Resolve each conflict so both sides keep doing what they were written for, then run the checks.",
            tried.behind,
            if tried.behind == 1 { "" } else { "s" },
            files.join(", ")
        )),
        Outcome::Merged {
            checks: Some(checks),
        } if !checks.passed => Some(format!(
            "This branch merges with {base} without conflicts, but the checks fail on the merge (`{}`):\n\n```\n{}\n```\n\nMerge {base} into this branch and fix what it breaks.",
            command.unwrap_or("the checks"),
            crate::checks::tail(checks.output.trim(), 3_000)
        )),
        Outcome::Merged { .. } => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{Outcome, run};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn git(repo: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .current_dir(repo)
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn a_clean_merge_can_still_fail_the_checks() {
        let base = std::env::temp_dir().join(format!("elyra-trial-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (origin, repo) = (base.join("origin"), base.join("repo"));
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "--initial-branch=main"]);
        std::fs::write(origin.join("price.sh"), "price() { echo 10; }\n").unwrap();
        std::fs::write(origin.join("check.sh"), "grep -q 'price' price.sh\n").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "start"]);
        git(&base, &["clone", "-q", "origin", "repo"]);
        git(&repo, &["checkout", "-qb", "feature"]);
        // The branch calls price(); main renames it, in another file: no conflict.
        std::fs::write(repo.join("check.sh"), "grep -q 'price()' price.sh\n").unwrap();
        std::fs::write(origin.join("price.sh"), "cost() { echo 10; }\n").unwrap();
        git(&origin, &["commit", "-qam", "rename price to cost"]);

        let cancel = Arc::new(AtomicBool::new(false));
        let tried = run(&repo, Some("sh check.sh"), &cancel).unwrap().unwrap();
        assert_eq!(
            (tried.base.as_str(), tried.behind, tried.stale),
            ("origin/main", 1, false)
        );
        let Outcome::Merged {
            checks: Some(checks),
        } = &tried.outcome
        else {
            panic!("{tried:?}");
        };
        assert!(!checks.passed, "{checks:?}");
        let prompt = super::prompt(&tried, Some("sh check.sh")).unwrap();
        assert!(
            prompt.contains("without conflicts, but the checks fail"),
            "{prompt}"
        );
        // The folder is as it was, on its branch.
        assert_eq!(
            std::fs::read_to_string(repo.join("check.sh")).unwrap(),
            "grep -q 'price()' price.sh\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("price.sh")).unwrap(),
            "price() { echo 10; }\n"
        );
        // Asked again: the same answer, without running the checks again.
        assert_eq!(
            run(&repo, Some("sh check.sh"), &cancel).unwrap(),
            Some(tried)
        );
        // No remote: nothing to try against.
        let alone = base.join("alone");
        std::fs::create_dir_all(&alone).unwrap();
        git(&alone, &["init", "-q"]);
        assert_eq!(run(&alone, Some("true"), &cancel).unwrap(), None);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
