use rusqlite::StatementStatus;

use super::{Location, open_store, query};

fn must_ok<T, E: std::fmt::Display>(res: Result<T, E>, context: &str) -> T {
    match res {
        Ok(value) => value,
        Err(err) => panic!("{context}: {err}"),
    }
}

#[test]
fn statement_cache_reuses_prepared_handles_across_repeated_and_many_distinct_queries() {
    let conn = must_ok(open_store(&Location::Memory), "open in-memory store");
    let hot_sql = "SELECT COUNT(*) FROM instances";

    for expected_prior_runs in 0..5_i32 {
        let mut stmt = must_ok(query(hot_sql).prepared(&conn), "prepare hot query");
        let before = stmt.get_status(StatementStatus::Run);
        assert_eq!(
            before, expected_prior_runs,
            "hot SQL statement must be reused from cache (expected {expected_prior_runs} prior runs, got {before})"
        );
        let mut rows = stmt.raw_query();
        assert!(
            must_ok(rows.next(), "step hot query").is_some(),
            "COUNT(*) must return one row"
        );
    }

    for i in 0..40_i32 {
        let distinct_sql = format!("SELECT {i}");
        let mut stmt = must_ok(
            query(&distinct_sql).prepared(&conn),
            "prepare distinct query",
        );
        let mut rows = stmt.raw_query();
        assert!(
            must_ok(rows.next(), "step distinct query").is_some(),
            "distinct SELECT {i} must return one row"
        );
    }

    let stmt = must_ok(query(hot_sql).prepared(&conn), "re-fetch hot query");
    let after_eviction_pressure = stmt.get_status(StatementStatus::Run);
    assert_eq!(
        after_eviction_pressure, 5,
        "cache capacity must retain hot SQL past default 16-entry LRU after 40 distinct queries (got {after_eviction_pressure})"
    );
}
