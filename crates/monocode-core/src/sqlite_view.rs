//! Read-only SQLite browsing for the file preview pane: table list with
//! row counts, schema SQL, and paged row reads. Opens with
//! `SQLITE_OPEN_READ_ONLY` — previewing a live database never writes to
//! it (WAL sidecars are read through the normal WAL mechanism).

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct TableInfo {
    pub name: String,
    pub sql: String,
    pub rows: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SqlitePage {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total: u64,
    pub offset: u64,
}

fn open_readonly(path: &Path) -> Result<Connection, String> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn value_text(value: rusqlite::types::ValueRef<'_>) -> String {
    use rusqlite::types::ValueRef;
    match value {
        ValueRef::Null => "NULL".to_string(),
        ValueRef::Integer(i) => i.to_string(),
        ValueRef::Real(r) => {
            let text = r.to_string();
            text
        }
        ValueRef::Text(bytes) => String::from_utf8_lossy(bytes).chars().take(240).collect(),
        ValueRef::Blob(bytes) => format!("<blob {} B>", bytes.len()),
    }
}

pub fn tables(path: &Path) -> Result<Vec<TableInfo>, String> {
    let conn = open_readonly(path)?;
    let mut stmt = conn
        .prepare(
            "SELECT name, sql FROM sqlite_master WHERE type IN ('table','view') \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut tables = Vec::new();
    for row in rows {
        let (name, sql) = row.map_err(|e| e.to_string())?;
        let count: u64 = conn
            .query_row(
                &format!("SELECT count(*) FROM {}", quote_ident(&name)),
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|value| value.max(0) as u64)
            .unwrap_or(0);
        tables.push(TableInfo {
            name,
            sql,
            rows: count,
        });
    }
    Ok(tables)
}

pub fn page(path: &Path, table: &str, offset: u64, limit: u32) -> Result<SqlitePage, String> {
    let conn = open_readonly(path)?;
    // Only ever query tables that actually exist (identifier quoting
    // alone is not a substitute for the allowlist check).
    let known: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type IN ('table','view') \
                 AND name NOT LIKE 'sqlite_%'",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    if !known.iter().any(|name| name == table) {
        return Err(format!("no such table: {table}"));
    }
    let quoted = quote_ident(table);
    let total: u64 = conn
        .query_row(&format!("SELECT count(*) FROM {quoted}"), [], |r| {
            r.get::<_, i64>(0)
        })
        .map(|value| value.max(0) as u64)
        .map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {quoted} LIMIT ?1 OFFSET ?2"))
        .map_err(|e| e.to_string())?;
    let columns: Vec<String> = stmt
        .column_names()
        .iter()
        .map(|name| name.to_string())
        .collect();
    let mapped = stmt
        .query_map(
            [i64::from(limit), offset.min(i64::MAX as u64) as i64],
            |row| {
                let mut cells = Vec::with_capacity(columns.len());
                for ix in 0..columns.len() {
                    let value = row.get_ref(ix)?;
                    cells.push(value_text(value));
                }
                Ok(cells)
            },
        )
        .map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    for row in mapped {
        rows.push(row.map_err(|e| e.to_string())?);
    }
    Ok(SqlitePage {
        columns,
        rows,
        total,
        offset,
    })
}

/// True when the file at `path` starts with the SQLite magic header.
pub fn is_sqlite_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 16];
    file.read_exact(&mut magic).is_ok() && &magic == b"SQLite format 3\0"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "monocode-sqlite-view-{name}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE leads (id INTEGER PRIMARY KEY, name TEXT, score REAL, blob BLOB, note TEXT);
             CREATE VIEW v_leads AS SELECT id, name FROM leads;
             INSERT INTO leads VALUES (1, 'Ada', 1.5, x'00ff', NULL);
             INSERT INTO leads VALUES (2, 'Grace', 2.25, NULL, 'hi');",
        )
        .unwrap();
        path
    }

    #[test]
    fn lists_tables_views_and_pages_rows() {
        let path = fixture("basic");
        assert!(is_sqlite_file(&path));
        let tables = tables(&path).unwrap();
        let names: Vec<&str> = tables.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["leads", "v_leads"], "{tables:?}");
        assert_eq!(tables[0].rows, 2);
        assert!(tables[0].sql.contains("CREATE TABLE"));
        let first = page(&path, "leads", 0, 1).unwrap();
        assert_eq!(first.total, 2);
        assert_eq!(first.columns, vec!["id", "name", "score", "blob", "note"]);
        assert_eq!(first.rows.len(), 1);
        assert_eq!(first.rows[0][1], "Ada");
        assert_eq!(first.rows[0][3], "<blob 2 B>");
        assert_eq!(first.rows[0][4], "NULL");
        let second = page(&path, "leads", 1, 1).unwrap();
        assert_eq!(second.rows[0][1], "Grace");
        assert!(page(&path, "leads; DROP TABLE leads", 0, 1).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
    #[test]
    fn real_outreach_db_lists_when_present() {
        // Live check against the user's outreach.db when present
        // (skips cleanly elsewhere).
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let path = PathBuf::from(home).join("Downloads/cold email/pipeline/state/outreach.db");
        if !path.exists() {
            return;
        }
        assert!(is_sqlite_file(&path));
        let tables = tables(&path).unwrap();
        assert!(!tables.is_empty(), "expected tables in outreach.db");
        let first = &tables[0];
        let page = page(&path, &first.name, 0, 5).unwrap();
        assert!(page.total == first.rows || first.sql.contains("VIEW"));
    }
}
