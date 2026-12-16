//! Embedded migrations, run on startup.
//!
//! Migrations are compiled into the binary so a fresh machine needs nothing but the
//! executable. Applied names are recorded in `schema_migrations`; running twice is a
//! no-op, and each migration runs in its own transaction.

use rusqlite::Connection;

use crate::error::Result;

/// Ordered list of `(name, sql)`. Append only — never edit an applied migration.
const MIGRATIONS: &[(&str, &str)] = &[
    ("001_init", include_str!("../migrations/001_init.sql")),
    ("002_users", include_str!("../migrations/002_users.sql")),
    ("003_settings", include_str!("../migrations/003_settings.sql")),
    ("004_login_attempts", include_str!("../migrations/004_login_attempts.sql")),
    ("005_credit_notes", include_str!("../migrations/005_credit_notes.sql")),
    ("006_custom_items", include_str!("../migrations/006_custom_items.sql")),
    ("007_price_lists", include_str!("../migrations/007_price_lists.sql")),
    ("008_discounts", include_str!("../migrations/008_discounts.sql")),
    ("009_ledger", include_str!("../migrations/009_ledger.sql")),
    ("010_stock", include_str!("../migrations/010_stock.sql")),
    ("011_quotations", include_str!("../migrations/011_quotations.sql")),
    ("012_report_indexes", include_str!("../migrations/012_report_indexes.sql")),
    ("013_barcodes", include_str!("../migrations/013_barcodes.sql")),
    ("014_two_way_sync", include_str!("../migrations/014_two_way_sync.sql")),
    (
        "015_sync_price_and_quote_lines",
        include_str!("../migrations/015_sync_price_and_quote_lines.sql"),
    ),
    ("016_uid_aliases", include_str!("../migrations/016_uid_aliases.sql")),
    (
        "017_shipped_rows_share_one_uid",
        include_str!("../migrations/017_shipped_rows_share_one_uid.sql"),
    ),
    ("018_remote_cancellations", include_str!("../migrations/018_remote_cancellations.sql")),
    ("019_company_profile_and_hsn", include_str!("../migrations/019_company_profile_and_hsn.sql")),
    ("020_customer_address", include_str!("../migrations/020_customer_address.sql")),
    ("021_invoice_terms", include_str!("../migrations/021_invoice_terms.sql")),
];

/// Applies every migration that hasn't run yet against `conn`.
pub fn run_migrations(conn: &mut Connection) -> Result<()> {
    migrate_upto(conn, None)
}

/// Applies migrations only as far as `last`, inclusive.
///
/// For building a database at an older schema so the next migration can be tested
/// against what it will actually meet — a backfill that is only ever run on a fresh,
/// empty database has not been tested at all.
pub fn migrate_through(conn: &mut Connection, last: &str) -> Result<()> {
    migrate_upto(conn, Some(last))
}

fn migrate_upto(conn: &mut Connection, last: Option<&str>) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         -- Another console (or the future sync worker) holding the write lock should
         -- make this one wait its turn, not fail the sale.
         PRAGMA busy_timeout = 5000;
         CREATE TABLE IF NOT EXISTS schema_migrations (
             name       TEXT PRIMARY KEY,
             applied_at TEXT NOT NULL DEFAULT (datetime('now'))
         );",
    )?;

    for (name, sql) in MIGRATIONS {
        let already_applied: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM schema_migrations WHERE name = ?1)",
            [name],
            |row| row.get(0),
        )?;
        if already_applied {
            continue;
        }

        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.execute("INSERT INTO schema_migrations (name) VALUES (?1)", [name])?;
        tx.commit()?;

        if last == Some(*name) {
            break;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_create_every_table_and_are_idempotent() {
        let mut conn = Connection::open_in_memory().unwrap();
        run_migrations(&mut conn).unwrap();
        run_migrations(&mut conn).unwrap();

        for table in
            ["customers", "items", "invoices", "invoice_lines", "sync_queue", "users", "settings"]
        {
            let found: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(found, 1, "missing table {table}");
        }

        let applied: i64 =
            conn.query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| row.get(0)).unwrap();
        assert_eq!(applied, MIGRATIONS.len() as i64);
    }
}
