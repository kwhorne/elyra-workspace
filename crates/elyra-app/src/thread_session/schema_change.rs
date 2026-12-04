//! What a turn did to the database of an app Grove runs, compared with the
//! snapshot taken before it (see `crate::schema_diff`).

use super::*;

impl ThreadSession {
    /// After a turn: compare the database with its snapshot from before the
    /// turn, and show what changed when it is more than rows coming and going.
    pub(super) fn compare_database(&mut self, cx: &mut Context<Self>) {
        if !crate::preferences::Preferences::global(cx).grove_db_checkpoints {
            return;
        }
        let Some(turn) = self
            .items
            .iter()
            .rposition(|item| matches!(item.content, ItemContent::User { .. }))
        else {
            return;
        };
        let ItemContent::User {
            checkpoint: Some(checkpoint),
            ..
        } = &self.items[turn].content
        else {
            return;
        };
        // The newest: a turn that changed no file has the checkpoint of the
        // one before it, with its own snapshot after that one's.
        let Some(reference) = self
            .db_snapshots(cx)
            .into_iter()
            .rfind(|(sha, _)| sha == checkpoint)
            .map(|(_, reference)| reference)
        else {
            return;
        };
        // A server's dump takes a while: only after turns that ran or wrote
        // migrations.
        let ran_migrations = self.items[turn..].iter().any(|item| match &item.content {
            ItemContent::ToolUse { input, .. } => {
                let input = input.to_string().to_lowercase();
                input.contains("migrat") || input.contains("db:push") || input.contains("schema")
            }
            _ => false,
        });
        let (dir, checkpoint) = (self.working_dir(), checkpoint.clone());
        let into = db_snapshot_dir(self.thread.id);
        let job = cx.background_executor().spawn(async move {
            let root = elyra_git::repo_root(&dir).ok()?;
            let database = crate::grove::database_of(&dir)?;
            if !matches!(database, crate::grove::Database::Sqlite(_)) && !ran_migrations {
                let now = elyra_git::checkpoint::snapshot(&root, "elyra: schema").ok()?;
                let wrote = elyra_git::undo::changed_paths(&root, &checkpoint, &now)
                    .unwrap_or_default()
                    .iter()
                    .any(|path| path.contains("migration") || path.contains("schema"));
                if !wrote {
                    return None;
                }
            }
            let compare = || -> anyhow::Result<Option<(Vec<String>, Vec<String>)>> {
                let Some(before) = crate::schema_diff::of_snapshot(&reference)? else {
                    return Ok(None);
                };
                let Some(after) = crate::schema_diff::of_database(&database, &into)? else {
                    return Ok(None);
                };
                Ok(Some(crate::schema_diff::diff(&before, &after)))
            };
            let (changes, warnings) = compare()
                .map_err(|err| log::warn!("comparing the database: {err:#}"))
                .ok()??;
            if changes.is_empty()
                || (warnings.is_empty() && crate::schema_diff::only_rows(&changes))
            {
                return None;
            }
            Some((
                crate::schema_diff::label(&database, &root),
                changes,
                warnings,
            ))
        });
        cx.spawn(async move |this, cx| {
            let Some((database, changes, warnings)) = job.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.append(
                    ItemContent::SchemaChange {
                        database,
                        changes,
                        warnings,
                        asked: false,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    /// Ask the agent to make what the card warns about safe.
    pub fn ask_about_schema(&mut self, card: ItemId, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let Some(index) = self.items.iter().position(|item| item.id == card) else {
            return;
        };
        let ItemContent::SchemaChange {
            database,
            warnings,
            asked,
            ..
        } = &mut self.items[index].content
        else {
            return;
        };
        if *asked || warnings.is_empty() {
            return;
        }
        let prompt = crate::schema_diff::ask_prompt(database, warnings);
        *asked = true;
        self.persist_item(index, cx);
        self.submit(Prompt::text(prompt), cx);
    }
}
