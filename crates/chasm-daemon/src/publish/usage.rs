//! The last plan usage read for each profile's harness, kept in
//! `chasm.sqlite` across chasmd's restarts, with the account it is of.

use chasm_model::{Harness, PlanUsage};
use chasm_protocol::Account;
use rusqlite::{Connection, params};

use crate::agy_usage::Reading;

/// The stored reading for `harness` in `profile`; `None` when there is none
/// or it isn't in a form this build reads.
pub(super) fn read(db: &Connection, profile: &str, harness: Harness) -> Option<Reading> {
    let (email, usage): (String, String) = db
        .query_row(
            "SELECT account, usage FROM plan_usage WHERE profile_id = ?1 AND harness = ?2",
            params![profile, harness.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()?;
    Some(Reading {
        usage: serde_json::from_str(&usage).ok()?,
        account: Some(Account { email, plan: None }),
    })
}

/// Stores `usage` of `account` as the last reading for `harness` in
/// `profile`.
pub(super) fn write(
    db: &Connection,
    profile: &str,
    harness: Harness,
    account: &Account,
    usage: &PlanUsage,
) -> rusqlite::Result<()> {
    let json = serde_json::to_string(usage)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    db.execute(
        "INSERT OR REPLACE INTO plan_usage (profile_id, harness, account, usage) \
         VALUES (?1, ?2, ?3, ?4)",
        params![profile, harness.as_str(), account.email, json],
    )?;
    Ok(())
}

/// Deletes the stored reading for `harness` in `profile`.
pub(super) fn delete(db: &Connection, profile: &str, harness: Harness) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM plan_usage WHERE profile_id = ?1 AND harness = ?2",
        params![profile, harness.as_str()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use chasm_model::{PlanSpan, PlanWindow};

    use super::*;

    #[test]
    fn a_reading_is_kept_per_profile_and_an_unreadable_one_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let db = crate::db::open(&tmp.path().join(crate::db::DB_FILE)).unwrap();
        let account = Account {
            email: "sam@example.com".into(),
            plan: None,
        };
        let usage = |used_pct| PlanUsage {
            at_ms: 1,
            windows: vec![PlanWindow {
                span: PlanSpan::SevenDays,
                used_pct,
                resets_at_ms: Some(2),
                group: Some("Gemini Models".into()),
            }],
        };
        let kept = |profile| read(&db, profile, Harness::Agy);
        let reading = |used_pct| {
            Some(Reading {
                usage: usage(used_pct),
                account: Some(account.clone()),
            })
        };
        assert_eq!(kept("a"), None);
        write(&db, "a", Harness::Agy, &account, &usage(10)).unwrap();
        write(&db, "b", Harness::Agy, &account, &usage(20)).unwrap();
        write(&db, "a", Harness::Agy, &account, &usage(30)).unwrap();
        assert_eq!(kept("a"), reading(30));
        delete(&db, "a", Harness::Agy).unwrap();
        assert_eq!(kept("a"), None);
        assert_eq!(kept("b"), reading(20));
        for unreadable in ["not json", r#"{"percent":20}"#] {
            db.execute("UPDATE plan_usage SET usage = ?1", [unreadable])
                .unwrap();
            assert_eq!(kept("b"), None);
        }
    }
}
