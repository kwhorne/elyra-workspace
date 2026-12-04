//! What a turn did to the database of an app Grove runs: with database
//! checkpoints on, the database is snapshotted before every turn; after the
//! turn, its tables, columns, indexes and row counts are compared with the
//! snapshot's. A SQLite database is read directly (the snapshot is a copy);
//! a MySQL one (also ElyraSQL) is read from Grove's dumps, the one before the
//! turn and one taken after it, and only after a turn that touched
//! migrations (dumps take a while).
//!
//! The card lists what changed and warns about what would hurt a database
//! with data in it: a column added `NOT NULL` without a default to a table
//! with rows, a column or table dropped with rows in it, a column made
//! `NOT NULL`, and a table that lost most of its rows.

use std::collections::BTreeMap;
use std::io::BufRead;
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Column {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub has_default: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub columns: Vec<Column>,
    pub indexes: Vec<String>,
    pub rows: Option<u64>,
}

pub type Schema = BTreeMap<String, Table>;

/// Tables whose row counts change with normal use (sessions, caches, queues,
/// the migration log): their counts aren't reported.
const BUSY: [&str; 9] = [
    "migrations",
    "sessions",
    "cache",
    "cache_locks",
    "jobs",
    "job_batches",
    "failed_jobs",
    "personal_access_tokens",
    "password_reset_tokens",
];

/// The schema of a SQLite database file, with exact row counts.
pub fn of_sqlite(path: &Path) -> anyhow::Result<Schema> {
    let db = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let names: Vec<String> = db
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )?
        .query_map([], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    let mut schema = Schema::new();
    for name in names {
        let quoted = name.replace('"', "\"\"");
        let columns = db
            .prepare(&format!("PRAGMA table_info(\"{quoted}\")"))?
            .query_map([], |row| {
                let kind: String = row.get(2)?;
                let not_null: bool = row.get(3)?;
                let default: Option<String> = row.get(4)?;
                let primary: i64 = row.get(5)?;
                Ok(Column {
                    name: row.get(1)?,
                    kind: kind.to_lowercase(),
                    nullable: !not_null && primary == 0,
                    has_default: default.is_some(),
                })
            })?
            .collect::<Result<_, _>>()?;
        let indexes = db
            .prepare(&format!("PRAGMA index_list(\"{quoted}\")"))?
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .filter(|index| !index.starts_with("sqlite_autoindex_"))
            .collect();
        let rows: i64 = db.query_row(&format!("SELECT COUNT(*) FROM \"{quoted}\""), [], |row| {
            row.get(0)
        })?;
        schema.insert(
            name,
            Table {
                columns,
                indexes,
                rows: Some(rows as u64),
            },
        );
    }
    Ok(schema)
}

/// The schema of a mysqldump file (Grove's MySQL and ElyraSQL snapshots),
/// with the rows its inserts hold.
pub fn of_dump(reader: impl BufRead) -> anyhow::Result<Schema> {
    let mut schema = Schema::new();
    let mut creating: Option<String> = None;
    for line in reader.split(b'\n') {
        let line = line?;
        if let Some(table) = &creating {
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if text.starts_with(')') {
                creating = None;
                continue;
            }
            let entry = schema.entry(table.clone()).or_default();
            if let Some(rest) = text.strip_prefix('`') {
                let Some((name, definition)) = rest.split_once('`') else {
                    continue;
                };
                entry.columns.push(column_of(name, definition));
            } else if let Some(index) = index_of(text) {
                entry.indexes.push(index);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix(b"CREATE TABLE `") {
            let rest = String::from_utf8_lossy(rest);
            if let Some((name, _)) = rest.split_once('`') {
                schema.insert(
                    name.to_string(),
                    Table {
                        rows: Some(0),
                        ..Table::default()
                    },
                );
                creating = Some(name.to_string());
            }
        } else if let Some(rest) = line.strip_prefix(b"INSERT INTO `") {
            let Some(end) = rest.iter().position(|b| *b == b'`') else {
                continue;
            };
            let name = String::from_utf8_lossy(&rest[..end]).to_string();
            let rows = tuples(&rest[end..]);
            if let Some(table) = schema.get_mut(&name) {
                *table.rows.get_or_insert(0) += rows;
            }
        }
    }
    Ok(schema)
}

/// A column from its line in `CREATE TABLE` (after its name).
fn column_of(name: &str, definition: &str) -> Column {
    let upper = definition.to_uppercase();
    let kind = definition
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .trim_end_matches(',')
        .to_lowercase();
    Column {
        name: name.to_string(),
        kind,
        nullable: !upper.contains("NOT NULL"),
        has_default: upper.contains(" DEFAULT ") || upper.contains("AUTO_INCREMENT"),
    }
}

/// An index's name from its line in `CREATE TABLE`.
fn index_of(text: &str) -> Option<String> {
    let rest = ["UNIQUE KEY `", "KEY `", "FULLTEXT KEY `", "SPATIAL KEY `"]
        .iter()
        .find_map(|start| text.strip_prefix(start))?;
    rest.split_once('`').map(|(name, _)| name.to_string())
}

/// How many rows a `VALUES (…),(…);` holds: the parentheses opened at the
/// top, outside quoted strings.
fn tuples(values: &[u8]) -> u64 {
    let (mut depth, mut count, mut quote, mut escaped) = (0u32, 0u64, None::<u8>, false);
    for &byte in values {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == q {
                quote = None;
            }
            continue;
        }
        match byte {
            b'\'' | b'"' => quote = Some(byte),
            b'(' => {
                if depth == 0 {
                    count += 1;
                }
                depth += 1;
            }
            b')' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    count
}

/// The schema a database snapshot (`sqlite:<copy>` or `grove:<id>`, see
/// `grove::snapshot_database`) holds; None for a kind this can't read.
pub fn of_snapshot(reference: &str) -> anyhow::Result<Option<Schema>> {
    match reference.split_once(':') {
        Some(("sqlite", copy)) => of_sqlite(Path::new(copy)).map(Some),
        Some(("grove", _)) => {
            let Some(file) = crate::grove::snapshot_file(reference) else {
                return Ok(None);
            };
            of_dump(std::io::BufReader::new(std::fs::File::open(file)?)).map(Some)
        }
        _ => Ok(None),
    }
}

/// The schema of `database` now. A Grove server's is read from a dump taken
/// for it (under `into` for nothing: Grove keeps it) and deleted after;
/// Postgres isn't read (None).
pub fn of_database(
    database: &crate::grove::Database,
    into: &Path,
) -> anyhow::Result<Option<Schema>> {
    use crate::grove::Database;
    match database {
        Database::Sqlite(file) => of_sqlite(file).map(Some),
        Database::Server { engine, .. } if engine == "postgres" => Ok(None),
        Database::Server { .. } => {
            let reference = crate::grove::snapshot_database(
                database,
                into,
                "Elyra Workspace: after a turn (comparing the schema)",
            )?;
            let schema = of_snapshot(&reference);
            crate::grove::drop_snapshot(&reference);
            schema
        }
    }
}

/// A database's name for the card.
pub fn label(database: &crate::grove::Database, root: &Path) -> String {
    use crate::grove::Database;
    match database {
        Database::Sqlite(file) => {
            let canonical =
                |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
            let file = canonical(file);
            file.strip_prefix(canonical(root))
                .unwrap_or(&file)
                .display()
                .to_string()
        }
        Database::Server { engine, name } => format!("{engine} {name}"),
    }
}

/// What changed from `before` to `after`, and what would hurt a database
/// with data in it.
pub fn diff(before: &Schema, after: &Schema) -> (Vec<String>, Vec<String>) {
    let mut changes = Vec::new();
    let mut warnings = Vec::new();
    let rows = |n: u64| format!("{n} row{}", if n == 1 { "" } else { "s" });
    for (name, table) in after {
        let Some(old) = before.get(name) else {
            changes.push(format!(
                "+ table {name} ({} column{})",
                table.columns.len(),
                if table.columns.len() == 1 { "" } else { "s" }
            ));
            continue;
        };
        let had = old.rows.unwrap_or(0);
        for column in &table.columns {
            match old.columns.iter().find(|c| c.name == column.name) {
                None => {
                    changes.push(format!("+ {name}.{} {}", column.name, describe(column)));
                    if !column.nullable && !column.has_default && had > 0 {
                        warnings.push(format!(
                            "{name}.{} is NOT NULL without a default, and {name} had {}: on a database with data the migration fails, or fills it with an empty value.",
                            column.name,
                            rows(had)
                        ));
                    }
                }
                Some(was) if was.kind != column.kind || was.nullable != column.nullable => {
                    changes.push(format!(
                        "~ {name}.{} {} → {}",
                        column.name,
                        describe(was),
                        describe(column)
                    ));
                    if was.nullable && !column.nullable && had > 0 {
                        warnings.push(format!(
                            "{name}.{} was made NOT NULL, and {name} had {}: rows with no value there make the migration fail.",
                            column.name,
                            rows(had)
                        ));
                    }
                }
                Some(_) => {}
            }
        }
        for was in &old.columns {
            if !table.columns.iter().any(|c| c.name == was.name) {
                changes.push(format!("− {name}.{}", was.name));
                if had > 0 {
                    warnings.push(format!(
                        "{name}.{} was dropped from a table with {}: what it held is gone.",
                        was.name,
                        rows(had)
                    ));
                }
            }
        }
        for index in &table.indexes {
            if !old.indexes.contains(index) {
                changes.push(format!("+ index {index} on {name}"));
            }
        }
        for index in &old.indexes {
            if !table.indexes.contains(index) {
                changes.push(format!("− index {index} on {name}"));
            }
        }
        if let (Some(was), Some(now)) = (old.rows, table.rows)
            && was != now
            && !BUSY.contains(&name.as_str())
        {
            changes.push(format!("{name}: {} → {now}", rows(was)));
            if was >= 10 && now <= was / 2 {
                warnings.push(format!("{name} lost {} of its {}.", was - now, rows(was)));
            }
        }
    }
    for (name, table) in before {
        if !after.contains_key(name) {
            changes.push(format!("− table {name}"));
            if let Some(had) = table.rows.filter(|n| *n > 0) {
                warnings.push(format!("{name} was dropped with {} in it.", rows(had)));
            }
        }
    }
    (changes, warnings)
}

fn describe(column: &Column) -> String {
    let mut text = column.kind.clone();
    if column.nullable {
        text.push_str(", nullable");
    } else if column.has_default {
        text.push_str(", not null with a default");
    } else {
        text.push_str(", not null");
    }
    text
}

/// Whether the only changes are row counts (the app was used): not worth a
/// card unless something was lost.
pub fn only_rows(changes: &[String]) -> bool {
    changes
        .iter()
        .all(|change| !change.starts_with(['+', '−', '~']))
}

/// The message asking the agent to make the change safe.
pub fn ask_prompt(database: &str, warnings: &[String]) -> String {
    let mut text = format!(
        "What your last turn did to the database ({database}) would hurt a database with data in it:\n"
    );
    for warning in warnings {
        text.push_str(&format!("\n- {warning}"));
    }
    text.push_str("\n\nMake the migrations safe for a database that has data (a default, a nullable column filled in a later step, keeping what is dropped), or say why it is fine as it is.");
    text
}

#[cfg(test)]
mod tests {
    use super::{diff, of_dump, of_sqlite, only_rows, tuples};

    const DUMP: &str = "-- MySQL dump\n\
CREATE TABLE `orders` (\n\
  `id` bigint unsigned NOT NULL AUTO_INCREMENT,\n\
  `customer_id` bigint unsigned NOT NULL,\n\
  `note` varchar(255) DEFAULT NULL,\n\
  `legacy_code` varchar(20) DEFAULT NULL,\n\
  PRIMARY KEY (`id`),\n\
  KEY `orders_customer_id_index` (`customer_id`)\n\
) ENGINE=InnoDB;\n\
INSERT INTO `orders` VALUES (1,7,'a (b), c','x'),(2,7,'it''s \\\\'' (','y'),(3,8,NULL,NULL);\n\
CREATE TABLE `sessions` (\n\
  `id` varchar(255) NOT NULL\n\
) ENGINE=InnoDB;\n\
INSERT INTO `sessions` VALUES ('a');\n";

    #[test]
    fn reads_a_dump() {
        let schema = of_dump(DUMP.as_bytes()).unwrap();
        let orders = &schema["orders"];
        let columns: Vec<(&str, &str, bool, bool)> = orders
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.kind.as_str(), c.nullable, c.has_default))
            .collect();
        assert_eq!(
            columns,
            [
                ("id", "bigint", false, true),
                ("customer_id", "bigint", false, false),
                ("note", "varchar(255)", true, true),
                ("legacy_code", "varchar(20)", true, true),
            ]
        );
        assert_eq!(orders.indexes, ["orders_customer_id_index"]);
        assert_eq!((orders.rows, schema["sessions"].rows), (Some(3), Some(1)));
        assert_eq!(tuples(b"` VALUES ('(',\"))\"),((1))"), 2);
    }

    #[test]
    fn says_what_changed_and_what_would_hurt() {
        let before = of_dump(DUMP.as_bytes()).unwrap();
        let changed =
            DUMP.replace(
                "`legacy_code` varchar(20) DEFAULT NULL,\n",
                "`discount_cents` int NOT NULL,\n`paid_at` timestamp NULL DEFAULT NULL,\n",
            )
            .replace("`note` varchar(255) DEFAULT NULL,", "`note` text NOT NULL,")
            .replace(",(3,8,NULL,NULL);", ";")
            .replace(
                "INSERT INTO `sessions` VALUES ('a');",
                "INSERT INTO `sessions` VALUES ('a'),('b');",
            ) + "CREATE TABLE `coupons` (\n  `code` varchar(20) NOT NULL\n) ENGINE=InnoDB;\n";
        let after = of_dump(changed.as_bytes()).unwrap();
        let (changes, warnings) = diff(&before, &after);
        assert_eq!(
            changes,
            [
                "+ table coupons (1 column)",
                "~ orders.note varchar(255), nullable → text, not null",
                "+ orders.discount_cents int, not null",
                "+ orders.paid_at timestamp, nullable",
                "− orders.legacy_code",
                "orders: 3 rows → 2",
            ]
        );
        assert_eq!(warnings.len(), 3, "{warnings:#?}");
        assert!(warnings[0].starts_with("orders.note was made NOT NULL, and orders had 3 rows"));
        assert!(warnings[1].starts_with("orders.discount_cents is NOT NULL without a default"));
        assert!(warnings[2].starts_with("orders.legacy_code was dropped from a table with 3 rows"));
        assert!(!only_rows(&changes));
        assert!(only_rows(&["orders: 3 rows → 2".to_string()]));
    }

    #[test]
    fn reads_a_sqlite_database() {
        let path = std::env::temp_dir().join(format!("elyra-schema-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE orders (id INTEGER PRIMARY KEY, total INTEGER NOT NULL DEFAULT 0, note TEXT);
             CREATE INDEX orders_total_index ON orders(total);
             INSERT INTO orders (total) VALUES (1), (2);",
        )
        .unwrap();
        drop(db);
        let before = of_sqlite(&path).unwrap();
        let orders = &before["orders"];
        assert_eq!(orders.rows, Some(2));
        assert_eq!(orders.indexes, ["orders_total_index"]);
        assert_eq!(
            orders
                .columns
                .iter()
                .map(|c| (c.name.as_str(), c.nullable, c.has_default))
                .collect::<Vec<_>>(),
            [
                ("id", false, false),
                ("total", false, true),
                ("note", true, false)
            ]
        );
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("ALTER TABLE orders DROP COLUMN note; DELETE FROM orders;")
            .unwrap();
        drop(db);
        let (changes, warnings) = diff(&before, &of_sqlite(&path).unwrap());
        assert_eq!(changes, ["− orders.note", "orders: 2 rows → 0"]);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        std::fs::remove_file(&path).unwrap();
    }
}
