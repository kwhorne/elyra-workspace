//! A trial merge of a folder as it is (committed or not) with the remote's
//! default branch, made in git's object store with `git merge-tree`: the
//! working tree, the index and the branches stay as they are. A clean merge
//! becomes a dangling commit, which a [`crate::scratch::ScratchCheckout`] can
//! show to run the checks against.

use crate::checkpoint::IDENTITY;
use crate::{git, run, run_ok};
use anyhow::{Context as _, Result, bail};
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Trial {
    /// The branch merged in (`origin/main`).
    pub base: String,
    pub base_sha: String,
    /// The folder as it was, as a snapshot commit.
    pub ours: String,
    /// Commits on `base` the folder doesn't have yet.
    pub behind: usize,
    /// Files that conflict (empty: a clean merge).
    pub conflicts: Vec<String>,
    /// The merge, when it is clean and there was something to merge.
    pub merged: Option<String>,
}

/// Fetch the remote's default branch (`origin/main`), quietly; never asks
/// for credentials.
pub fn fetch_default(repo: &Path) -> Result<()> {
    let base = crate::remote_default(repo)
        .ok_or_else(|| anyhow::anyhow!("no origin/main or origin/master"))?;
    let (remote, branch) = base
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("unexpected remote branch {base}"))?;
    run_ok(repo, &["fetch", "--quiet", remote, branch])?;
    Ok(())
}

/// Merge the folder at `repo` with the remote's default branch as last
/// fetched, without touching either. Blocking.
pub fn trial(repo: &Path) -> Result<Trial> {
    let base = crate::remote_default(repo)
        .ok_or_else(|| anyhow::anyhow!("no origin/main or origin/master to merge with"))?;
    let base_sha = run_ok(
        repo,
        &["rev-parse", "--verify", &format!("{base}^{{commit}}")],
    )?
    .trim()
    .to_string();
    let ours = crate::checkpoint::snapshot(repo, "elyra: trial merge")?;
    let behind: usize = run_ok(
        repo,
        &["rev-list", "--count", &format!("{ours}..{base_sha}")],
    )?
    .trim()
    .parse()
    .context("counting commits")?;
    let mut trial = Trial {
        base,
        base_sha,
        ours,
        behind,
        conflicts: Vec::new(),
        merged: None,
    };
    if behind == 0 {
        return Ok(trial);
    }
    let output = run(
        repo,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "-z",
            &trial.ours,
            &trial.base_sha,
        ],
    )?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split('\0');
    let tree = parts.next().unwrap_or_default().trim().to_string();
    match output.status.code() {
        Some(0) => {}
        Some(1) => {
            trial.conflicts = parts
                .take_while(|part| !part.is_empty())
                .map(str::to_string)
                .collect();
            trial.conflicts.dedup();
            return Ok(trial);
        }
        _ => bail!(
            "git merge-tree failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    }
    let commit = git(repo)
        .envs(IDENTITY)
        .args([
            "commit-tree",
            &tree,
            "-p",
            &trial.ours,
            "-p",
            &trial.base_sha,
            "-m",
            &format!("elyra: trial merge with {}", trial.base),
        ])
        .output()
        .context("running git commit-tree")?;
    if !commit.status.success() {
        bail!(
            "git commit-tree failed: {}",
            String::from_utf8_lossy(&commit.stderr).trim()
        );
    }
    trial.merged = Some(String::from_utf8_lossy(&commit.stdout).trim().to_string());
    Ok(trial)
}

#[cfg(test)]
mod tests {
    use super::trial;
    use crate::tests::temp_repo;
    use std::path::Path;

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
    fn merges_with_the_default_branch_without_touching_the_folder() {
        let repo = temp_repo("trial");
        let root = repo.as_path();
        std::fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "start"]);
        // main moves on (as origin/main), the branch changes another line.
        git(root, &["checkout", "-qb", "feature"]);
        git(root, &["checkout", "-q", "main"]);
        std::fs::write(root.join("a.txt"), "ONE\ntwo\nthree\n").unwrap();
        git(root, &["commit", "-qam", "main moves"]);
        git(root, &["update-ref", "refs/remotes/origin/main", "main"]);
        git(root, &["checkout", "-q", "feature"]);
        // Not up to date with main: nothing to merge yet.
        std::fs::write(root.join("a.txt"), "one\ntwo\nTHREE\n").unwrap();
        let clean = trial(root).unwrap();
        assert_eq!((clean.base.as_str(), clean.behind), ("origin/main", 1));
        assert!(clean.conflicts.is_empty());
        let merged = clean.merged.unwrap();
        let out = std::process::Command::new("git")
            .current_dir(root)
            .args(["show", &format!("{merged}:a.txt")])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "ONE\ntwo\nTHREE\n");
        // The folder (uncommitted change included) is as it was.
        assert_eq!(
            std::fs::read_to_string(root.join("a.txt")).unwrap(),
            "one\ntwo\nTHREE\n"
        );

        std::fs::write(root.join("a.txt"), "uno\ntwo\nthree\n").unwrap();
        let conflict = trial(root).unwrap();
        assert_eq!(conflict.conflicts, ["a.txt"]);
        assert_eq!(conflict.merged, None);

        // Up to date: nothing to merge.
        git(root, &["update-ref", "refs/remotes/origin/main", "feature"]);
        let current = trial(root).unwrap();
        assert_eq!((current.behind, current.merged), (0, None));
        std::fs::remove_dir_all(root).unwrap();
    }
}
