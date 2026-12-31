//! Worker-only aggregate candidate learning. Never accepts raw input or text.
#![forbid(unsafe_code)]
use rusqlite::{params, Connection, OptionalExtension};
use std::{path::Path, time::Duration};

pub mod ranking;
#[cfg(windows)]
pub mod service;

const APP_ID: i64 = 0x4d4f5855;
const MAX_ROWS: i64 = 10_000;
const MAX_COUNT: u32 = 1_000;
const MAX_DAY: u32 = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Context {
    Allowed,
    Sensitive,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateId {
    /// Must identify the immutable dictionary generation, not a session or user.
    pub generation: u32,
    pub id: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Database,
    Schema,
    Invalid,
}
type Result<T> = std::result::Result<T, Error>;

impl From<rusqlite::Error> for Error {
    fn from(_: rusqlite::Error) -> Self {
        // Do not include database paths, SQL or payload in diagnostics.
        Self::Database
    }
}

pub struct Learning {
    db: Connection,
}

fn validate(id: CandidateId, day: u32) -> Result<()> {
    if id.generation == 0 || id.id == 0 || day > MAX_DAY {
        return Err(Error::Invalid);
    }
    Ok(())
}

fn decay(count: u32, last: u32, now: u32) -> u32 {
    count >> (now.saturating_sub(last) / 7).min(31)
}

impl Learning {
    /// Caller must ensure opt-in, a trusted private local path and single worker
    /// ownership. Never open or query a database in a keystroke callback.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    fn init(mut db: Connection) -> Result<Self> {
        db.busy_timeout(Duration::from_millis(50))?;
        let app: i64 = db.pragma_query_value(None, "application_id", |r| r.get(0))?;
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if app == 0 && version == 0 {
            let objects: i64 = db.query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'",
                [],
                |r| r.get(0),
            )?;
            if objects != 0 {
                return Err(Error::Schema);
            }
            let tx = db.transaction()?;
            tx.execute_batch(
                "CREATE TABLE learned (
                    generation INTEGER NOT NULL CHECK(generation BETWEEN 1 AND 4294967295),
                    candidate INTEGER NOT NULL CHECK(candidate BETWEEN 1 AND 4294967295),
                    count INTEGER NOT NULL CHECK(count BETWEEN 1 AND 1000),
                    day INTEGER NOT NULL CHECK(day BETWEEN 0 AND 100000),
                    PRIMARY KEY(generation,candidate)
                 ) WITHOUT ROWID;",
            )?;
            tx.pragma_update(None, "application_id", APP_ID)?;
            tx.pragma_update(None, "user_version", 1)?;
            tx.commit()?;
        } else if app != APP_ID || version != 1 {
            return Err(Error::Schema);
        }
        Ok(Self { db })
    }

    /// Caller provides a confirmed explicit selection, never automatic output.
    /// Disabled/sensitive/unknown operations return before any SQL or ID handling.
    /// Caller must ensure the same confirmed selection is not replayed.
    pub fn record(
        &mut self,
        enabled: bool,
        context: Context,
        id: CandidateId,
        day: u32,
    ) -> Result<bool> {
        if !enabled || context != Context::Allowed {
            return Ok(false);
        }
        validate(id, day)?;
        let tx = self.db.transaction()?;
        let old: Option<(u32, u32)> = tx
            .query_row(
                "SELECT count,day FROM learned WHERE generation=?1 AND candidate=?2",
                params![id.generation, id.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let (count, last) = old.unwrap_or((0, day));
        // A recorded selection never moves its stored last-selection day backward.
        let effective = day.max(last);
        let count = (decay(count, last, effective) + 1).min(MAX_COUNT);
        tx.execute(
            "INSERT INTO learned(generation,candidate,count,day) VALUES(?1,?2,?3,?4)
             ON CONFLICT(generation,candidate) DO UPDATE SET count=excluded.count, day=excluded.day",
            params![id.generation, id.id, count, effective],
        )?;
        let size: i64 = tx.query_row("SELECT count(*) FROM learned", [], |r| r.get(0))?;
        if size > MAX_ROWS {
            // Bounded retention: oldest aggregate first, deterministic tie break.
            tx.execute(
                "DELETE FROM learned WHERE (generation,candidate) IN
                 (SELECT generation,candidate FROM learned ORDER BY day,generation,candidate LIMIT ?1)",
                [size - MAX_ROWS],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    /// Score for one approved dictionary candidate; no raw text queries.
    pub fn score(&self, enabled: bool, context: Context, id: CandidateId, day: u32) -> Result<u32> {
        if !enabled || context != Context::Allowed {
            return Ok(0);
        }
        validate(id, day)?;
        let old: Option<(u32, u32)> = self
            .db
            .query_row(
                "SELECT count,day FROM learned WHERE generation=?1 AND candidate=?2",
                params![id.generation, id.id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(old.map_or(0, |(count, last)| decay(count, last, day)))
    }

    /// Logical reset. Does not promise forensic erasure of filesystem remnants.
    pub fn clear(&mut self) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM learned", [])?;
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: CandidateId = CandidateId {
        generation: 1,
        id: 7,
    };

    fn memory() -> Learning {
        Learning::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn sensitive_and_disabled_never_record_or_score() {
        let mut l = memory();
        let bad = CandidateId {
            generation: 0,
            id: 0,
        };
        for (enabled, context) in [
            (false, Context::Allowed),
            (true, Context::Sensitive),
            (true, Context::Unknown),
        ] {
            assert!(!l.record(enabled, context, bad, u32::MAX).unwrap());
            assert_eq!(l.score(enabled, context, bad, u32::MAX).unwrap(), 0);
        }
        assert_eq!(l.score(true, Context::Allowed, ID, 10).unwrap(), 0);
        let n: i64 =
            l.db.query_row("SELECT count(*) FROM learned", [], |r| r.get(0))
                .unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn decay_generation_and_clock_rollback() {
        let mut l = memory();
        for _ in 0..8 {
            l.record(true, Context::Allowed, ID, 100).unwrap();
        }
        assert_eq!(l.score(true, Context::Allowed, ID, 107).unwrap(), 4);
        assert_eq!(l.score(true, Context::Allowed, ID, 114).unwrap(), 2);
        l.record(true, Context::Allowed, ID, 107).unwrap();
        l.record(true, Context::Allowed, ID, 90).unwrap();
        assert_eq!(l.score(true, Context::Allowed, ID, 114).unwrap(), 3);
        let new = CandidateId {
            generation: 2,
            ..ID
        };
        assert_eq!(l.score(true, Context::Allowed, new, 114).unwrap(), 0);
        l.clear().unwrap();
        assert_eq!(l.score(true, Context::Allowed, ID, 114).unwrap(), 0);
    }

    #[test]
    fn persists_and_reopens() {
        let root = std::env::temp_dir().join(format!("moxu-learning-test-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let path = root.join("learn.sqlite");
        {
            let mut l = Learning::open(&path).unwrap();
            l.record(true, Context::Allowed, ID, 1).unwrap();
        }
        {
            let l = Learning::open(&path).unwrap();
            assert_eq!(l.score(true, Context::Allowed, ID, 1).unwrap(), 1);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_foreign_schema_and_preserves_failed_transaction() {
        let foreign = Connection::open_in_memory().unwrap();
        foreign.execute("CREATE TABLE unrelated (x)", []).unwrap();
        assert!(matches!(Learning::init(foreign), Err(Error::Schema)));
        let mut l = memory();
        l.record(true, Context::Allowed, ID, 10).unwrap();
        l.db.execute_batch("CREATE TRIGGER fail_update BEFORE UPDATE ON learned BEGIN SELECT RAISE(ABORT,'fixture'); END;").unwrap();
        assert_eq!(
            l.record(true, Context::Allowed, ID, 11),
            Err(Error::Database)
        );
        assert_eq!(l.score(true, Context::Allowed, ID, 11).unwrap(), 1);
    }

    #[test]
    fn retention_and_saturation_are_bounded() {
        let mut l = memory();
        for _ in 0..1001 {
            l.record(true, Context::Allowed, ID, 1).unwrap();
        }
        assert_eq!(l.score(true, Context::Allowed, ID, 1).unwrap(), 1000);
        // Seed inside a transaction rather than doing 10k filesystem commits.
        let tx = l.db.transaction().unwrap();
        for i in 8..=10006u32 {
            tx.execute("INSERT INTO learned VALUES(1,?1,1,2)", [i])
                .unwrap();
        }
        tx.commit().unwrap();
        let next = CandidateId {
            generation: 1,
            id: 10007,
        };
        l.record(true, Context::Allowed, next, 3).unwrap();
        let n: i64 =
            l.db.query_row("SELECT count(*) FROM learned", [], |r| r.get(0))
                .unwrap();
        assert_eq!(n, MAX_ROWS);
        assert_eq!(l.score(true, Context::Allowed, ID, 3).unwrap(), 0);
        assert_eq!(l.score(true, Context::Allowed, next, 3).unwrap(), 1);
    }
}
