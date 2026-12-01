use super::*;
use crate::storage::ComparisonQuery;
use std::sync::Barrier;

fn fixture() -> (tempfile::TempDir, Storage, i64) {
    let dir = tempfile::tempdir().unwrap();
    let store = Storage::new(dir.path().to_owned()).unwrap();
    let reports: Vec<Value> = (1..=2)
        .map(|day| {
            let date = format!("2024-01-0{day}");
            json!({
                "id":date, "type":"day", "start":date, "end":date, "organizations":["A","B"],
                "rows":[
                    {"organization":"A","work":"Wash","count":day,"amount":null},
                    {"organization":"A","work":"Repair","count":10,"amount":70},
                    {"organization":"B","work":"Wash","count":day*3,"amount":day*12},
                    {"organization":"B","work":"Repair","count":0,"amount":0}
                ]
            })
        })
        .collect();
    store
        .save(
            json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"catalog":[],
        "groups":[{"id":"g","name":"Cleaning","works":["Wash"]}]}}),
        )
        .unwrap();
    let revision = store.revision().unwrap();
    for id in ["2024-01-01", "2024-01-02"] {
        store.analysis_index_report(id, revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    (dir, store, revision)
}

fn range(day: &str) -> RangeQuery {
    RangeQuery {
        from: day.into(),
        to: day.into(),
    }
}

fn seal(store: &Storage, revision: i64, kind: &str, values: &[String]) -> String {
    let id = store.analysis_filter_create(revision, kind).unwrap();
    store.analysis_filter_append(revision, &id, values).unwrap();
    store.analysis_filter_seal(revision, &id).unwrap();
    id
}

#[test]
fn temporary_filters_match_persistent_results_and_leave_legacy_filters_intact() {
    let (_dir, store, revision) = fixture();
    let organizations = ["B".into(), "A".into(), "B".into()];
    let names = ["Cleaning".into()];
    let query = ComparisonQuery {
        before: range("2024-01-01"),
        after: range("2024-01-02"),
        percent: 5.,
        min_count: 0.,
        min_amount: 0.,
    };
    let scope = AnalysisScope {
        report_type: "day".into(),
        organizations: seal(&store, revision, "organizations", &organizations),
        names: Some(seal(&store, revision, "names", &names)),
    };
    let expected = store
        .analysis_comparison_dashboard(revision, &scope, &query)
        .unwrap();
    let actual = store
        .with_temporary_analysis_scope(
            revision,
            "day",
            &organizations,
            &names,
            |analysis, scope| analysis.analysis_comparison_dashboard(revision, scope, &query, true),
        )
        .unwrap();
    assert_eq!(json!(actual), json!(expected));
    assert_eq!(actual.divisions[0].organization, "B");
    let legacy = store
        .analysis_comparison_dashboard(revision, &scope, &query)
        .unwrap();
    assert_eq!(json!(actual), json!(legacy));
    let c = store.connect().unwrap();
    assert_eq!(
        count_sql(&c, "SELECT COUNT(*) FROM main.analysis_filters").unwrap(),
        2
    );
    assert_eq!(
        count_sql(&c, "SELECT COUNT(*) FROM main.analysis_filter_items").unwrap(),
        3
    );
}

#[test]
fn temporary_summary_reads_during_a_main_writer_without_committing_main() {
    let (_dir, store, revision) = fixture();
    let observer = store.connect().unwrap();
    let data_version = || count_sql(&observer, "PRAGMA main.data_version").unwrap();
    let before = data_version();
    let mut writer = store.connect().unwrap();
    let write = writer
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .unwrap();
    let selected = ["A".into()];
    let range = range("2024-01-02");
    let run = |rev| {
        store.with_temporary_analysis_scope(rev, "day", &selected, &[], |analysis, scope| {
            analysis.analysis_range_summary(rev, scope, &range)
        })
    };
    assert_eq!(run(revision).unwrap().total.count, Some(12.));
    assert!(run(revision + 1)
        .unwrap_err()
        .contains("Stale storage revision"));
    write.rollback().unwrap();
    assert_eq!(run(revision).unwrap().total.count, Some(12.));
    assert_eq!(data_version(), before);
    assert_eq!(
        count_sql(&observer, "SELECT COUNT(*) FROM main.analysis_filters").unwrap(),
        0
    );
    assert_eq!(
        count_sql(&observer, "SELECT COUNT(*) FROM main.analysis_filter_items").unwrap(),
        0
    );
}

#[test]
fn overlapping_temporary_filters_are_private_to_each_sqlite_connection() {
    let (_dir, store, revision) = fixture();
    let barrier = Barrier::new(2);
    std::thread::scope(|threads| {
        for (org, count) in [("A", 2.), ("B", 6.)] {
            let barrier = &barrier;
            let store = &store;
            threads.spawn(move || {
                store
                    .with_temporary_analysis_scope(
                        revision,
                        "day",
                        &[org.into()],
                        &["Cleaning".into()],
                        |analysis, scope| {
                            let connection = analysis.database.connect();
                            barrier.wait();
                            let mut connection = connection.unwrap();
                            let tx = connection.transaction().unwrap();
                            workspace(&tx, revision, scope).unwrap();
                            fill_range(&tx, scope, &range("2024-01-02"), 1).unwrap();
                            assert_eq!(
                                range_summary(&tx, scope, 1).unwrap().total.count,
                                Some(count)
                            );
                            Ok(())
                        },
                    )
                    .unwrap();
            });
        }
    });
}

#[test]
fn temporary_reference_changes_match_the_persistent_path() {
    let (_dir, store, revision) = fixture();
    let request = ReferenceChangesRequest {
        revision,
        report_type: "day".into(),
        from: "2024-01-02".into(),
        to: "2024-01-02".into(),
        base_from: "2024-01-01".into(),
        base_to: "2024-01-01".into(),
        organizations: vec!["B".into(), "A".into()],
        metric: "amount".into(),
        percent: 5.,
        min_count: 0.,
        min_amount: 0.,
        kind: "all".into(),
        search: String::new(),
        sort: "name".into(),
        page: 0,
    };
    let expected = store.reference_changes(&request).unwrap();
    let observer = store.connect().unwrap();
    let before = count_sql(&observer, "PRAGMA main.data_version").unwrap();
    let actual = store
        .with_reference_analysis(&request, |analysis, scope| {
            analysis.reference_changes(&request, scope)
        })
        .unwrap();
    assert_eq!(json!(actual), json!(expected));
    assert!(!actual.rows.is_empty());
    assert_eq!(
        count_sql(&observer, "PRAGMA main.data_version").unwrap(),
        before
    );
}
