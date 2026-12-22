use rusqlite::{params, Connection};
use serde_json::Value;
use std::path::Path;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct OfflineQueue(Connection);

impl OfflineQueue {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS offline_queue (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                group_id TEXT NOT NULL,
                operation_id TEXT UNIQUE,
                queued_at TEXT NOT NULL,
                payload_json TEXT NOT NULL
             );",
        )?;
        let columns = tx
            .prepare("PRAGMA table_info(offline_queue)")?
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, definition) in [
            (
                "status",
                "TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'rejected'))",
            ),
            ("last_error", "TEXT"),
            ("rejected_at", "TEXT"),
        ] {
            if !columns.iter().any(|col| col == name) {
                tx.execute_batch(&format!(
                    "ALTER TABLE offline_queue ADD COLUMN {name} {definition}"
                ))?;
            }
        }
        tx.commit()?;
        Ok(Self(db))
    }

    pub fn add_item(&self, item: &Value) -> Result<i64> {
        let queued = item["queuedAt"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .ok_or("Missing queuedAt")?;
        let payload = item["payload"].as_object().ok_or("Invalid payload")?;
        let group = match payload.get("groupId") {
            Some(v) => v.as_str().ok_or("Invalid groupId")?.trim(),
            None => "",
        };
        let operation = match payload.get("operationId") {
            None | Some(Value::Null) => None,
            Some(v) if v == "" => None,
            Some(v) => {
                let raw = v.as_str().ok_or("Invalid operationId")?;
                let id = raw.trim();
                if raw.len() > 128
                    || id.len() < 8
                    || !id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
                {
                    return Err("Invalid operationId".into());
                }
                Some(id)
            }
        };
        // Persist the envelope too: offline.ts binds replay to its top-level initiatorScope.
        let inserted = self.0.execute(
            "INSERT INTO offline_queue(group_id, operation_id, queued_at, payload_json)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(operation_id) DO NOTHING",
            params![group, operation, queued, item],
        )?;
        if inserted == 1 {
            return Ok(self.0.last_insert_rowid());
        }
        let (id, previous): (i64, Value) = self.0.query_row(
            "SELECT id, payload_json FROM offline_queue WHERE operation_id=?1",
            [operation],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if previous["payload"] != item["payload"]
            || previous["initiatorScope"] != item["initiatorScope"]
        {
            return Err("Conflicting operationId".into());
        }
        Ok(id)
    }

    pub fn list_items(&self, group_id: Option<&str>) -> Result<Vec<Value>> {
        let mut stmt = self.0.prepare(
            "SELECT id, payload_json, status, last_error, rejected_at FROM offline_queue
             WHERE ?1 IS NULL OR group_id=?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([group_id], |row| {
            let mut item: Value = row.get(1)?;
            let fields = item.as_object_mut().ok_or(rusqlite::Error::InvalidQuery)?;
            fields.insert("id".into(), row.get::<_, i64>(0)?.into());
            fields.insert("status".into(), row.get::<_, String>(2)?.into());
            fields.insert("lastError".into(), row.get::<_, Option<String>>(3)?.into());
            fields.insert("rejectedAt".into(), row.get::<_, Option<String>>(4)?.into());
            Ok(item)
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn is_pending(&self, id: i64, group: &str, scope: &str) -> Result<bool> {
        Ok(self.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM offline_queue WHERE id=?1 AND group_id=?2
             AND json_extract(payload_json, '$.initiatorScope')=?3 AND status='pending')",
            params![id, group, scope],
            |row| row.get(0),
        )?)
    }

    pub(crate) fn reject_pending(
        &self,
        id: i64,
        group: &str,
        scope: &str,
        message: &str,
    ) -> Result<bool> {
        Ok(self.0.execute(
            "UPDATE offline_queue SET status='rejected', last_error=substr(?4, 1, 512), rejected_at=?5
             WHERE id=?1 AND group_id=?2 AND json_extract(payload_json, '$.initiatorScope')=?3
             AND status='pending'",
            params![id, group, scope, message, crate::models::now_iso_utc()],
        )? == 1)
    }

    pub(crate) fn retry_rejected(&self, id: i64, group: &str, scope: &str) -> Result<bool> {
        Ok(self.0.execute(
            "UPDATE offline_queue SET status='pending', last_error=NULL, rejected_at=NULL
             WHERE id=?1 AND group_id=?2 AND json_extract(payload_json, '$.initiatorScope')=?3
             AND status='rejected'",
            params![id, group, scope],
        )? == 1)
    }

    pub(crate) fn delete_pending(&self, id: i64, group: &str, scope: &str) -> Result<bool> {
        self.delete_owned(id, group, scope, "pending")
    }

    pub(crate) fn dismiss_rejected(&self, id: i64, group: &str, scope: &str) -> Result<bool> {
        self.delete_owned(id, group, scope, "rejected")
    }

    fn delete_owned(&self, id: i64, group: &str, scope: &str, status: &str) -> Result<bool> {
        Ok(self.0.execute(
            "DELETE FROM offline_queue WHERE id=?1 AND group_id=?2
             AND json_extract(payload_json, '$.initiatorScope')=?3 AND status=?4",
            params![id, group, scope, status],
        )? == 1)
    }

    pub fn count_items(&self, group_id: Option<&str>) -> Result<i64> {
        Ok(self.0.query_row(
            "SELECT COUNT(*) FROM offline_queue WHERE ?1 IS NULL OR group_id=?1",
            [group_id],
            |row| row.get(0),
        )?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn wal_reopen_filter_delete_and_deduplicate() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("queue.db");
        let db = OfflineQueue::open(&path)?;
        assert_eq!(
            db.0.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))?,
            "wal"
        );
        assert_eq!(
            db.0.query_row("PRAGMA synchronous", [], |r| r.get::<_, i64>(0))?,
            1
        );
        let mut item = json!({"queuedAt":"2026-10-31T17:00:00Z","initiatorScope":"a",
            "payload":{"action":"tambahTransaksi","operationId":"write_01","groupId":"a","dataForm":{"nominal":52}}});
        let id = db.add_item(&item)?;
        assert_eq!(db.add_item(&item)?, id);
        item["id"] = id.into();
        let mut collision = item.clone();
        collision["payload"]["groupId"] = "b".into();
        assert!(db.add_item(&collision).is_err());
        let legacy = json!({"queuedAt":"2026-10-31","initiatorScope":"b","payload":{"groupId":"b","action":"editTransaksi"}});
        let second = db.add_item(&legacy)?;
        let third = db.add_item(&legacy)?;
        drop(db);
        let db = OfflineQueue::open(path)?;
        assert_eq!(db.count_items(None)?, 3);
        assert_eq!(db.count_items(Some("b"))?, 2);
        item["status"] = "pending".into();
        item["lastError"] = Value::Null;
        item["rejectedAt"] = Value::Null;
        assert_eq!(db.list_items(Some("a"))?, vec![item]);
        assert!(db.delete_pending(second, "b", "b")?);
        assert_eq!(db.list_items(None)?[1]["id"], third);
        assert_eq!(db.count_items(Some("' OR 1=1"))?, 0);
        Ok(())
    }

    #[test]
    fn migrates_legacy_rows_once_and_preserves_rejection_across_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("legacy.db");
        let legacy = Connection::open(&path)?;
        legacy.execute_batch(
            "CREATE TABLE offline_queue (
            id INTEGER PRIMARY KEY AUTOINCREMENT, group_id TEXT NOT NULL,
            operation_id TEXT UNIQUE, queued_at TEXT NOT NULL, payload_json TEXT NOT NULL)",
        )?;
        let item = json!({"queuedAt":"then","initiatorScope":"owner",
            "payload":{"operationId":"original","groupId":"grp","action":"editTransaksi"}});
        legacy.execute(
            "INSERT INTO offline_queue VALUES(42,'grp','original','then',?1)",
            [&item],
        )?;
        drop(legacy);
        for _ in 0..2 {
            let db = OfflineQueue::open(&path)?;
            assert_eq!(
                db.0.prepare("SELECT * FROM offline_queue")?.column_count(),
                8
            );
            assert_eq!(db.add_item(&item)?, 42);
            assert!(db.is_pending(42, "grp", "owner")?);
            assert!(!db.reject_pending(42, "grp", "other", "bad")?);
            assert!(db.reject_pending(42, "grp", "owner", &"é".repeat(600))?);
            drop(db);
            let db = OfflineQueue::open(&path)?;
            let row = &db.list_items(None)?[0];
            assert_eq!(row["status"], "rejected");
            assert_eq!(row["lastError"], "é".repeat(512));
            assert!(row["rejectedAt"].as_str().unwrap().ends_with('Z'));
            assert!(!db.delete_pending(42, "grp", "owner")?);
            assert!(db.retry_rejected(42, "grp", "owner")?);
            assert_eq!(db.list_items(None)?[0]["payload"], item["payload"]);
        }
        Ok(())
    }

    #[test]
    fn rejects_malformed_items() -> Result<()> {
        let db = OfflineQueue::open(":memory:")?;
        for bad in [
            json!(null),
            json!({"payload":{}}),
            json!({"queuedAt":"x","payload":true}),
            json!({"queuedAt":"x","payload":{"operationId":"bad/id"}}),
        ] {
            assert!(db.add_item(&bad).is_err());
        }
        assert_eq!(db.count_items(None)?, 0);
        Ok(())
    }
}
