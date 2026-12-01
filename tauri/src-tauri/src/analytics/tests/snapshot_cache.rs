use super::snapshot_cache::{SnapshotSize, RANGE_KEYS};
use super::*;
use crate::storage::analytics_tests::{fixture, prepare, query, scope};
use tempfile::tempdir;

fn cached_schema_version(store: &Storage) -> i64 {
    let c = store.connect_analysis_snapshot().unwrap();
    assert_eq!(
        count_sql(&c, "SELECT COUNT(*) FROM temp.an_snapshot_memo").unwrap(),
        1
    );
    c.pragma_query_value(Some("temp"), "schema_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn pages_share_a_snapshot_across_equivalent_filter_handles() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().to_owned()).unwrap();
    let revision = prepare(&store, &fixture());
    let first_scope = scope(&store, revision, "day", &["A"], None);
    let second_scope = scope(&store, revision, "day", &["A"], None);
    let range = query("2024-02-28", "2024-02-29");
    let first = store
        .analysis_range_page(revision, &first_scope, &range, None, None, 1)
        .unwrap();
    let before = cached_schema_version(&store);
    let second = store
        .analysis_range_page(
            revision,
            &second_scope,
            &range,
            None,
            Some(&first[0].key),
            1,
        )
        .unwrap();
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].key, second[0].key);
    assert_eq!(cached_schema_version(&store), before);
}

#[test]
fn temporary_filters_share_the_prepared_snapshot_without_shadowing_legacy_filters() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().to_owned()).unwrap();
    let revision = prepare(&store, &fixture());
    let selected = ["A".into()];
    let names = [];
    let range = query("2024-02-28", "2024-02-29");
    let legacy_scope = scope(&store, revision, "day", &["A"], None);
    let load = |after| {
        store
            .with_temporary_analysis_scope(
                revision,
                "day",
                &selected,
                &names,
                |analysis, selected_scope| {
                    analysis.analysis_range_page(revision, selected_scope, &range, None, after, 1)
                },
            )
            .unwrap()
    };
    let first = load(None);
    {
        let c = store.connect_analysis_snapshot().unwrap();
        c.execute_batch(
            "CREATE TEMP TABLE snapshot_probe(value); INSERT INTO snapshot_probe VALUES(1);",
        )
        .unwrap();
    }
    let second = load(Some(&first[0].key));
    assert_eq!(second.len(), 1);
    assert_ne!(first[0].key, second[0].key);
    {
        let c = store.connect_analysis_snapshot().unwrap();
        assert_eq!(
            count_sql(&c, "SELECT COUNT(*) FROM temp.snapshot_probe").unwrap(),
            1
        );
        assert_eq!(count_sql(&c, "SELECT COUNT(*) FROM sqlite_temp_schema WHERE name IN ('analysis_filters','analysis_filter_items')").unwrap(), 0);
    }
    let legacy = store
        .analysis_range_page(revision, &legacy_scope, &range, None, None, 1)
        .unwrap();
    assert_eq!(json!(legacy), json!(first));
}

#[test]
fn snapshots_follow_report_updates_and_stay_inside_their_database() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("first")).unwrap();
    let other = Storage::new(dir.path().join("second")).unwrap();
    let mut data = fixture();
    let revision = prepare(&store, &data);
    let first_scope = scope(&store, revision, "day", &["A"], None);
    let range = query("2024-02-28", "2024-02-29");
    let first = store
        .analysis_range_summary(revision, &first_scope, &range)
        .unwrap();

    data["reports"][0]["rows"][0]["count"] = json!(200.);
    assert_eq!(prepare(&other, &data), revision);
    let other_scope = scope(&other, revision, "day", &["A"], None);
    let second = other
        .analysis_range_summary(revision, &other_scope, &range)
        .unwrap();
    assert_ne!(first.total.count, second.total.count);
    assert_eq!(
        store
            .analysis_range_summary(revision, &first_scope, &range)
            .unwrap()
            .total
            .count,
        first.total.count
    );

    let next = prepare(&store, &data);
    assert_ne!(next, revision);
    assert!(store
        .analysis_range_summary(revision, &first_scope, &range)
        .is_err());
    let updated_scope = scope(&store, next, "day", &["A"], None);
    assert_eq!(
        store
            .analysis_range_summary(next, &updated_scope, &range)
            .unwrap()
            .total
            .count,
        second.total.count
    );

    // A write from a different SQLite connection also invalidates the
    // preparation when it does not change the report revision.
    store
        .connect()
        .unwrap()
        .execute(
            "UPDATE report_rows SET count=count+1 WHERE report_id='a' AND work='one'",
            [],
        )
        .unwrap();
    assert_ne!(
        store
            .analysis_range_summary(next, &updated_scope, &range)
            .unwrap()
            .total
            .count,
        second.total.count
    );
}

#[test]
fn comparison_keeps_the_unchanged_range_slot() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().to_owned()).unwrap();
    let revision = prepare(&store, &fixture());
    let scope = scope(&store, revision, "day", &["A"], None);
    let mut comparison = ComparisonQuery {
        before: query("2024-02-28", "2024-02-28"),
        after: query("2024-02-29", "2024-02-29"),
        percent: 5.,
        min_count: 0.,
        min_amount: 0.,
    };
    let first = store
        .analysis_comparison_summary(revision, &scope, &comparison)
        .unwrap();
    store
        .connect_analysis_snapshot()
        .unwrap()
        .execute_batch(
            "CREATE TEMP TRIGGER protect_range BEFORE DELETE ON an_values
         WHEN OLD.slot=1 BEGIN SELECT RAISE(ABORT,'unchanged range was cleared'); END;",
        )
        .unwrap();
    comparison.after = query("2024-03-01", "2024-03-01");
    let second = store
        .analysis_comparison_summary(revision, &scope, &comparison)
        .unwrap();
    assert_eq!(json!(first.before), json!(second.before));
    assert_ne!(first.after.total.count, second.after.total.count);
}

#[test]
fn oversized_and_failed_reads_do_not_replace_the_previous_snapshot() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().to_owned()).unwrap();
    let revision = prepare(&store, &fixture());
    let scope = scope(&store, revision, "day", &["A"], None);
    let normal = query("2024-02-28", "2024-02-29");
    let oversized = query("2024-02-28", "2024-03-01");
    store
        .analysis_range_summary(revision, &scope, &normal)
        .unwrap();
    let before = cached_schema_version(&store);
    let expected = store
        .analysis()
        .with_snapshot(revision, &scope, |tx| {
            fill_range(tx, &scope, &oversized, 1)?;
            range_summary(tx, &scope, 1)
        })
        .unwrap();
    let actual = store
        .analysis()
        .with_cached_snapshot(
            revision,
            &scope,
            json!(["range", oversized]),
            SnapshotSize::range("SELECT 500001"),
            |tx| fill_range(tx, &scope, &oversized, 1),
            |tx| range_summary(tx, &scope, 1),
        )
        .unwrap();
    assert_eq!(json!(actual), json!(expected));
    assert_eq!(cached_schema_version(&store), before);

    let failure = store.analysis().with_cached_snapshot(
        revision,
        &scope,
        json!(["failed-read"]),
        SnapshotSize::range(RANGE_KEYS),
        |tx| fill_range(tx, &scope, &oversized, 1),
        |tx| -> Result<(), String> {
            tx.execute_batch("CREATE TEMP TABLE cancelled(value)")
                .map_err(err)?;
            Err("cancelled".into())
        },
    );
    assert_eq!(failure.unwrap_err(), "cancelled");
    assert_eq!(cached_schema_version(&store), before);
}
