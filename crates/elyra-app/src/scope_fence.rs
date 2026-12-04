//! Scope Fence: with Settings → Hold turns to the approved plan, the files a
//! plan names fence in what its instruction may change. After each of the
//! instruction's turns (its automatic fixes included), the files changed
//! since the instruction that the plan doesn't cover are shown on a card: put
//! them back, or allow them (they belong to the plan from then on). The checks
//! wait for the answer.
//!
//! A plan covers a file it names (also by its name alone, or a path below the
//! thread's folder), the files in a folder it names, the lock file next to a
//! manifest it covers (`Cargo.lock` with `Cargo.toml`), and tests named after
//! a file it names. A plan that names no files fences nothing; Elyra's own
//! `.elyra/` files are never fenced.

use elyra_core::ApprovalDecision;
use elyra_core::{FenceDecision, ItemContent, TranscriptItem};
use std::path::Path;

/// The fence for the instruction being worked on: what its approved plan
/// covers, where the instruction started, and what was allowed since.
#[derive(Clone, Debug, PartialEq)]
pub struct Fence {
    pub plan: Vec<String>,
    /// The checkpoint taken before the instruction.
    pub base: String,
    pub allowed: Vec<String>,
}

/// The fence for the last instruction in `items`: there is one when a plan
/// that names files was approved after it.
pub fn active(items: &[TranscriptItem]) -> Option<Fence> {
    let start = items.iter().rposition(|item| match &item.content {
        ItemContent::User { text, .. } => crate::checks::fix_prompt_label(text).is_none(),
        _ => false,
    })?;
    let ItemContent::User {
        checkpoint: Some(base),
        ..
    } = &items[start].content
    else {
        return None;
    };
    let later = &items[start + 1..];
    let plan = later.iter().rev().find_map(|item| match &item.content {
        ItemContent::Approval {
            tool_name,
            input,
            decision: Some(ApprovalDecision::Allowed | ApprovalDecision::AllowedForSession),
            ..
        } if tool_name == "ExitPlanMode" => input.get("plan").and_then(|plan| plan.as_str()),
        _ => None,
    })?;
    let plan = paths(plan);
    if plan.is_empty() {
        return None;
    }
    let allowed = later
        .iter()
        .filter_map(|item| match &item.content {
            ItemContent::ScopeFence {
                outside,
                decision: Some(FenceDecision::Allowed),
            } => Some(outside.clone()),
            _ => None,
        })
        .flatten()
        .collect();
    Some(Fence {
        plan,
        base: base.clone(),
        allowed,
    })
}

/// The file and folder paths a plan names, as written (without `./`, line
/// numbers or a leading `/`).
pub fn paths(plan: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let tokens = plan.split(|c: char| {
        !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '@' | '+' | '~' | '$'))
    });
    for token in tokens {
        if token.starts_with("//") {
            continue;
        }
        let token = token.trim_start_matches("./").trim_matches('.');
        let path = token.trim_start_matches('/').trim_end_matches('/');
        let looks_like_one = if token.contains('/') {
            path.chars().any(char::is_alphanumeric)
        } else {
            is_file_name(path)
        };
        if looks_like_one && !found.iter().any(|p| p == path) {
            found.push(path.to_string());
        }
    }
    found
}

/// `name.ext`, and not a number (`1.19`) or an abbreviation (`e.g`).
fn is_file_name(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    !ext.is_empty()
        && ext.len() <= 10
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !ext.chars().all(|c| c.is_ascii_digit())
        && !stem.chars().all(|c| c.is_ascii_digit() || c == '.')
        && !(stem.len() == 1 && ext.len() == 1)
}

/// What of `changed` (paths from the top of the repository) `fence` doesn't
/// cover, sorted.
pub fn outside(fence: &Fence, changed: &[String]) -> Vec<String> {
    let mut outside: Vec<String> = changed
        .iter()
        .filter(|path| !path.starts_with(".elyra/") && !fence.allowed.contains(path))
        .filter(|path| !covers(&fence.plan, path))
        .cloned()
        .collect();
    outside.sort();
    outside.dedup();
    outside
}

fn covers(plan: &[String], path: &str) -> bool {
    if plan.iter().any(|named| names(named, path)) {
        return true;
    }
    // A lock file goes with its manifest.
    let (dir, file) = match path.rsplit_once('/') {
        Some((dir, file)) => (format!("{dir}/"), file),
        None => (String::new(), path),
    };
    if let Some(manifest) = manifest_of(file)
        && plan
            .iter()
            .any(|named| names(named, &format!("{dir}{manifest}")))
    {
        return true;
    }
    // A test named after a file the plan names.
    crate::keep_test::is_test(path)
        && plan.iter().any(|named| {
            let named = named.rsplit('/').next().unwrap_or(named);
            let Some((stem, _)) = named.rsplit_once('.') else {
                return false;
            };
            let file = file.to_lowercase();
            stem.len() >= 4 && file.contains(&stem.to_lowercase())
        })
}

/// Whether `named` (from a plan) names `path`: the file, a folder it is in,
/// the same below the thread's folder or by its name alone, or the file by
/// its absolute path.
fn names(named: &str, path: &str) -> bool {
    path == named
        || path.starts_with(&format!("{named}/"))
        || path.ends_with(&format!("/{named}"))
        || path.contains(&format!("/{named}/"))
        || (named.contains('/') && named.ends_with(&format!("/{path}")))
}

fn manifest_of(lock: &str) -> Option<&'static str> {
    Some(match lock {
        "Cargo.lock" => "Cargo.toml",
        "package-lock.json" | "yarn.lock" | "pnpm-lock.yaml" | "bun.lockb" | "bun.lock" => {
            "package.json"
        }
        "composer.lock" => "composer.json",
        "Gemfile.lock" => "Gemfile",
        "poetry.lock" | "uv.lock" | "pdm.lock" => "pyproject.toml",
        "go.sum" => "go.mod",
        "mix.lock" => "mix.exs",
        "Package.resolved" => "Package.swift",
        _ => return None,
    })
}

/// The files changed since `fence.base` in the repository at `root` that the
/// fence doesn't cover. Blocking.
pub fn check(root: &Path, fence: &Fence) -> anyhow::Result<Vec<String>> {
    let now = elyra_git::checkpoint::snapshot(root, "elyra: scope fence")?;
    let changed = elyra_git::undo::changed_paths(root, &fence.base, &now)?;
    Ok(outside(fence, &changed))
}

/// Put `paths` back as they were at `base`. Blocking.
pub fn put_back(root: &Path, base: &str, paths: &[String]) -> std::io::Result<()> {
    for path in paths {
        crate::duel::put_back(root, base, path)?;
    }
    Ok(())
}

/// What the agent hears with its next message after files were put back.
pub fn note(put_back: &[String]) -> String {
    format!(
        "<scope-fence>\nThe user put back your changes to files outside the approved plan: {}. Keep to the files the plan names. If one of these must change after all, say why and wait for the user instead of changing it again.\n</scope-fence>",
        put_back.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::{Fence, active, check, outside, paths, put_back};
    use elyra_core::ApprovalDecision;
    use elyra_core::{FenceDecision, ItemContent, TranscriptItem};

    #[test]
    fn finds_the_files_a_plan_names() {
        let plan = "## Plan\n1. Add `discount_cents` to `app/Models/Order.php` (see ./app/Models/Order.php:42).\n\
                    2. New migration in database/migrations/.\n3. Update OrderController.php and src/lib.rs#L10, e.g. as in v1.19.\n\
                    See https://example.com/docs/x.html and /Users/me/p/README.md.";
        assert_eq!(
            paths(plan),
            [
                "app/Models/Order.php",
                "database/migrations",
                "OrderController.php",
                "src/lib.rs",
                "Users/me/p/README.md",
            ]
        );
        assert!(paths("1. Add a discount to CartTotal\n2. Apply it in checkout").is_empty());
    }

    #[test]
    fn covers_what_the_plan_names_and_what_goes_with_it() {
        let fence = Fence {
            plan: paths(
                "Change `src/orders.rs`, `Cargo.toml`, the files in `db/migrations/`, CartTotal.php and /Users/me/shop/README.md",
            ),
            base: "base".into(),
            allowed: vec!["notes.md".into()],
        };
        let changed: Vec<String> = [
            "src/orders.rs",
            "crates/app/src/orders.rs",
            "Cargo.toml",
            "Cargo.lock",
            "db/migrations/004_discount.sql",
            "app/Billing/CartTotal.php",
            "tests/Unit/CartTotalTest.php",
            "tests/orders_test.rs",
            "README.md",
            "docs/README.md",
            "notes.md",
            ".elyra/journeys/layout/orders.json",
            "src/shared/helpers.rs",
            "package-lock.json",
            "db/other/schema.sql",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            outside(&fence, &changed),
            [
                "db/other/schema.sql",
                "docs/README.md",
                "package-lock.json",
                "src/shared/helpers.rs"
            ]
        );
    }

    fn item(content: ItemContent) -> TranscriptItem {
        TranscriptItem {
            id: elyra_core::new_id(),
            thread_id: elyra_core::new_id(),
            seq: 0,
            content,
            created_at: chrono::Utc::now(),
        }
    }

    fn user(text: &str, checkpoint: &str) -> TranscriptItem {
        item(ItemContent::User {
            text: text.into(),
            checkpoint: Some(checkpoint.into()),
            attachments: Vec::new(),
        })
    }

    fn plan(text: &str, decision: Option<ApprovalDecision>) -> TranscriptItem {
        item(ItemContent::Approval {
            request_id: "r".into(),
            tool_name: "ExitPlanMode".into(),
            description: None,
            input: serde_json::json!({ "plan": text }),
            decision,
        })
    }

    fn card(outside: &[&str], decision: Option<FenceDecision>) -> TranscriptItem {
        item(ItemContent::ScopeFence {
            outside: outside.iter().map(|p| p.to_string()).collect(),
            decision,
        })
    }

    #[test]
    fn holds_for_the_instruction_the_plan_was_approved_in() {
        let fix = crate::checks::fix_prompt(
            "make test",
            &crate::checks::Outcome {
                passed: false,
                exit_code: Some(1),
                duration_ms: 1,
                output: "failed".into(),
            },
            1,
            2,
        );
        let items = vec![
            user("Add discounts", "c1"),
            plan("Change src/orders.rs", Some(ApprovalDecision::Allowed)),
            card(&["notes.md"], Some(FenceDecision::Allowed)),
            card(&["src/shared.rs"], Some(FenceDecision::PutBack)),
            user(&fix, "c2"),
        ];
        assert_eq!(
            active(&items),
            Some(Fence {
                plan: vec!["src/orders.rs".into()],
                base: "c1".into(),
                allowed: vec!["notes.md".into()],
            })
        );
        // Not approved, or a new instruction: no fence.
        assert_eq!(
            active(&[
                user("Add discounts", "c1"),
                plan("Change src/orders.rs", Some(ApprovalDecision::Denied))
            ]),
            None
        );
        let mut later = items.clone();
        later.push(user("Now rename it", "c3"));
        assert_eq!(active(&later), None);
    }

    #[test]
    fn puts_back_what_the_plan_doesnt_name() {
        let repo = std::env::temp_dir().join(format!("elyra-scope-fence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&repo)
                .output()
                .unwrap()
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("src/orders.rs"), "fn total() {}\n").unwrap();
        std::fs::write(repo.join("src/helpers.rs"), "fn shared() {}\n").unwrap();
        let base = elyra_git::checkpoint::snapshot(&repo, "before").unwrap();
        // The turn: the planned file, a shared helper and a new file.
        std::fs::write(repo.join("src/orders.rs"), "fn total() { discount() }\n").unwrap();
        std::fs::write(repo.join("src/helpers.rs"), "fn shared_and_changed() {}\n").unwrap();
        std::fs::write(repo.join("src/new.rs"), "fn new() {}\n").unwrap();
        let fence = Fence {
            plan: paths("1. Apply the discount in `src/orders.rs`"),
            base: base.clone(),
            allowed: Vec::new(),
        };
        let found = check(&repo, &fence).unwrap();
        assert_eq!(found, ["src/helpers.rs", "src/new.rs"]);
        put_back(&repo, &base, &found).unwrap();
        let read = |p: &str| std::fs::read_to_string(repo.join(p)).unwrap();
        assert_eq!(read("src/helpers.rs"), "fn shared() {}\n");
        assert!(!repo.join("src/new.rs").exists());
        assert_eq!(read("src/orders.rs"), "fn total() { discount() }\n");
        assert!(check(&repo, &fence).unwrap().is_empty());
        std::fs::remove_dir_all(&repo).unwrap();
    }
}
