use super::*;
use tempfile::tempdir;

#[test]
fn cancellable_pattern_reads_keep_the_warm_range_snapshot_and_can_retry() {
    let (_dir, store, revision, scope) = fixture();
    let q = query();
    let range = RangeQuery { from: q.from.clone(), to: q.to.clone() };
    let first = store.analysis_range_page(revision, &scope, &range, None, None, 1).unwrap();
    let snapshot = json!(store.analysis_cache_diagnostics())["snapshot"].clone();
    assert!(snapshot["retainedTempBytes"].as_u64().unwrap() > 0);
    let options = UnifiedPatternOptions {
        range_window: false, baseline: None, search: String::new(), status: "all".into(),
    };
    let cancelled = AnalysisReadControl::default();
    cancelled.cancel();
    let read = |control: &AnalysisReadControl, mode: &str| {
        store.with_analysis_work_selection(revision, "day", &["A".into()], &[], &[], |analysis, scope| {
            analysis.with_read_control(Some(control))
                .unified_pattern_page_at_page(revision, scope, &q, None, mode, 4, &options, 1)
        })
    };
    for (mode, total) in [("usual", 76), ("regularity", 75)] {
        assert!(matches!(read(&cancelled, mode), Err(message) if message == AnalysisReadError::Cancelled.to_string()));
        let page = read(&AnalysisReadControl::default(), mode).unwrap();
        assert_eq!(page.total_rows, total);
        assert_eq!(page.rows.len() as i64, total - 50);
    }
    let repeated = store.analysis_range_page(revision, &scope, &range, None, None, 1).unwrap();
    assert_eq!(json!(repeated), json!(first));
    let hits = json!(store.analysis_cache_diagnostics())["snapshot"]["hits"].as_u64().unwrap();
    assert_eq!(hits, snapshot["hits"].as_u64().unwrap() + 1);
}
fn fixture() -> (tempfile::TempDir, Storage, i64, AnalysisScope) {
    fixture_with_works(75)
}

fn fixture_with_works(works: usize) -> (tempfile::TempDir, Storage, i64, AnalysisScope) {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("store")).unwrap();
    let reports:Vec<Value>=(0..2).map(|day|json!({"id":format!("d{day}"),"type":"day","start":format!("2024-01-0{}",day+1),"end":format!("2024-01-0{}",day+1),"organizations":["A"],"rows":(0..works).map(|i|json!({"organization":"A","work":if i==74 {"ЯРКАЯ услуга".into()}else{format!("Работа {i:02}")},"count":if i==0 {-1.}else{(day+1) as f64},"amount":if i==0 {-10.}else if i==1 {0.}else{((day+1)*10+i) as f64}})).collect::<Vec<_>>()})).collect();
    store
        .save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}}))
        .unwrap();
    let rev = store.revision().unwrap();
    for id in ["d0", "d1"] {
        store.analysis_index_report(id, rev).unwrap()
    }
    store.analysis_index_settings(rev).unwrap();
    let id = store.analysis_filter_create(rev, "organizations").unwrap();
    store
        .analysis_filter_append(rev, &id, &["A".into()])
        .unwrap();
    store.analysis_filter_seal(rev, &id).unwrap();
    (
        dir,
        store,
        rev,
        AnalysisScope {
            report_type: "day".into(),
            organizations: id,
            names: None,
        },
    )
}
#[test]
fn unified_metadata_and_pattern_filters_are_paged() {
    let (_dir, s, r, scope) = fixture();
    let q = query();
    let names = s.unified_name_options(r, "", None, 50).unwrap();
    assert_eq!(names.rows.len(), 50);
    assert_eq!(names.total_rows, 75);
    let tail = s
        .unified_name_options(r, "", names.next.as_deref(), 50)
        .unwrap();
    assert_eq!(tail.rows.len(), 25);
    assert_eq!(
        s.unified_name_options(r, "яркая", None, 50)
            .unwrap()
            .rows
            .len(),
        1
    );
    assert!(s
        .unified_name_options(r, "other", names.next.as_deref(), 50)
        .is_err());
    let periods = s.unified_period_options(r, "day", None, None, 1, None).unwrap();
    assert_eq!(periods.total_rows, 2);
    assert_eq!(periods.min.as_deref(), Some("2024-01-01"));
    assert_eq!(periods.max.as_deref(), Some("2024-01-02"));
    assert!(periods.next.is_some());
    let month = s
        .unified_period_options(r, "day", Some("month"), None, 10, None)
        .unwrap();
    assert_eq!(month.rows[0].end, "2024-01-31");
    let options = UnifiedPatternOptions {
        range_window: false,
        baseline: None,
        search: "яркая".into(),
        status: "all".into(),
    };
    let pattern = s
        .unified_pattern_page(r, &scope, &q, None, "regularity", 4, &options, None)
        .unwrap();
    assert_eq!(pattern.total_rows, 1);
    assert_eq!(pattern.rows.len(), 1);
    assert_eq!(pattern.rows[0]["name"], "ЯРКАЯ услуга");
    let none = s
        .unified_pattern_page(
            r,
            &scope,
            &q,
            None,
            "regularity",
            4,
            &UnifiedPatternOptions {
                range_window: false,
                baseline: None,
                search: "яркая".into(),
                status: "rare".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(none.total_rows, 0);
}
fn query() -> ChangeQuery {
    ChangeQuery {
        method: "previous".into(),
        from: "2024-01-02".into(),
        to: "2024-01-02".into(),
        percent: 30.,
        min_count: 5.,
        min_amount: 1000.,
    }
}
fn options() -> UnifiedChangeOptions {
    UnifiedChangeOptions {
        metrics: vec!["count".into(), "amount".into()],
        mode: "all".into(),
        search: "".into(),
        direction: "all".into(),
        sort: "name".into(),
    }
}
#[test]
fn large_adjacent_search_keeps_filtered_totals_with_bounded_sql_work() {
    let (_dir, store, revision, scope) = fixture_with_works(4000);
    let mut conn = store.connect().unwrap();
    workspace(&conn, revision, &scope).unwrap();
    let mut options = options();
    options.search = "Работа 1".into();
    let query = query();

    // Count SQLite instructions instead of timing a particular runner.
    let mut ticks = 0;
    conn.progress_handler(1000, Some(move || {
        ticks += 1;
        ticks >= 8000
    })).unwrap();
    prepare_unified(&conn, &scope, &query, None, &options, false)
        .expect("adjacent-period search exceeded its SQLite instruction budget");
    let summary = changes_summary(&conn, &query).unwrap();
    assert_eq!(summary.rows, 1110);
    assert_eq!(summary.count.as_ref().unwrap().base, 1110.);
    assert_eq!(summary.count.as_ref().unwrap().current, 2220.);
    assert_eq!(count_sql(&conn, "SELECT count(*) FROM unified_visible").unwrap(), 1110);
}

#[test]
fn direct_sql_pages_seek_without_cursor_walk_and_keep_filtered_totals() {
    let (_dir, store, revision, scope) = fixture();
    let first = store.unified_name_options(revision, "", None, 50).unwrap();
    let rest = store.unified_name_options(revision, "", first.next.as_deref(), 50).unwrap();
    let all: Vec<_> = first.rows.iter().chain(&rest.rows).map(|row| row.key.clone()).collect();
    let seek = store.unified_name_options_at_page(revision, "", 6, 10).unwrap();
    assert_eq!(seek.total_rows, 75);
    assert_eq!(seek.rows.iter().map(|row| row.key.clone()).collect::<Vec<_>>(), all[60..70]);
    assert!(store.unified_name_options_at_page(revision, "яркая", 1, 10).is_err());
    assert!(store.unified_name_options_at_page(revision, "", usize::MAX, 50).is_err());
    assert!(store.unified_name_options_at_page(revision + 1, "", 0, 50).is_err());
    let q = query();
    let options = options();
    let first = store.unified_changes_page(revision, &scope, &q, None, &options, None).unwrap();
    let expected = store.unified_changes_page(revision, &scope, &q, None, &options, first.next.as_deref()).unwrap();
    let seek = store.unified_changes_page_at_page(revision, &scope, &q, None, &options, 1).unwrap();
    assert_eq!(seek.total_rows, first.total_rows);
    assert_eq!(serde_json::to_value(seek.rows).unwrap(), serde_json::to_value(expected.rows).unwrap());
    let before = RangeQuery { from: "2024-01-01".into(), to: "2024-01-01".into() };
    let compare = ComparisonQuery { before: before.clone(), after: RangeQuery { from: q.from.clone(), to: q.to.clone() }, percent: 0., min_count: 0., min_amount: 0. };
    let window = store.analysis_comparison_window(revision, &scope, &compare, None, 6, 10).unwrap();
    assert_eq!(window.total_rows, 75);
    assert_eq!(window.rows.len(), 10);
    let pattern_options=UnifiedPatternOptions { range_window:false, baseline:None, search:String::new(), status:"all".into() };
    let first = store.unified_pattern_page(revision,&scope,&q,None,"regularity",4,&pattern_options,None).unwrap();
    let tail = store.unified_pattern_page_at_page(revision,&scope,&q,None,"regularity",4,&pattern_options,1).unwrap();
    assert_eq!(tail.total_rows, first.total_rows);
    assert_eq!(tail.rows.len(), 25);
    let first = store.advanced_composition(revision,&scope,&q,None,&before,"contributions","amount",None).unwrap();
    let tail = store.advanced_composition_at_page(revision,&scope,&q,None,&before,"contributions","amount",12,1).unwrap();
    assert_eq!(tail["total_rows"], first["total_rows"]);
    assert_eq!(tail["rows"].as_array().unwrap().len(), first["total_rows"].as_u64().unwrap().saturating_sub(50) as usize);
}
#[test]
fn unified_search_before_limit_unicode_and_stable_cursor() {
    let (_dir, s, r, scope) = fixture();
    let q = query();
    let mut o = options();
    let first = s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .unwrap();
    assert_eq!(first.rows.len(), 50);
    assert_eq!(first.total_rows, 75);
    let second = s
        .unified_changes_page(r, &scope, &q, None, &o, first.next.as_deref())
        .unwrap();
    assert_eq!(second.rows.len(), 25);
    assert!(!first
        .rows
        .iter()
        .any(|a| second.rows.iter().any(|b| a.key == b.key)));
    o.search = "яркая".into();
    let found = s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .unwrap();
    assert_eq!(found.rows.len(), 1);
    assert_eq!(found.summary.rows, 1);
    assert_eq!(found.rows[0].name, "ЯРКАЯ услуга");
    assert!(s
        .unified_changes_page(r, &scope, &q, None, &o, first.next.as_deref())
        .is_err());
    o.direction = "negative".into();
    o.search.clear();
    let negative = s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .unwrap();
    assert_eq!(negative.rows.len(), 1);
    assert_eq!(negative.summary.rows, 1);
    o.direction = "up".into();
    assert_eq!(
        s.unified_changes_page(r, &scope, &q, None, &o, None)
            .unwrap()
            .summary
            .rows,
        74
    );
}
#[test]
fn significant_change_filter_matches_the_indicator_and_csv_respects_metric_order() {
    let (dir,store,rev,scope) = fixture();
    let mut q = query();
    q.min_amount=10.;
    let mut o = options();
    o.metrics=vec!["amount".into()]; o.sort="name".into(); o.mode="all".into();
    let summary=store.unified_changes_page(rev,&scope,&q,None,&o,None).unwrap().summary;
    assert_eq!(summary.grown,22);
    o.direction="up".into();
    assert_eq!(store.unified_changes_page(rev,&scope,&q,None,&o,None).unwrap().total_rows,73);
    o.direction="significant-up".into();
    let selected=store.unified_changes_page(rev,&scope,&q,None,&o,None).unwrap();
    assert_eq!(selected.total_rows,summary.grown);
    assert!(selected.rows.iter().all(|r|r.amount.as_ref().is_some_and(|m|m.significant && !m.small_base && m.delta>0.)));
    let dest=dir.path().join("amount.csv");
    store.unified_changes_csv(rev,&scope,&q,None,&o,&dest).unwrap();
    let csv=std::fs::read_to_string(dest).unwrap();
    let rows:Vec<_>=csv.lines().skip(1).collect();
    assert_eq!(rows.len(),23);
    assert!(rows[0].ends_with(r#""amount.base";"amount.current";"amount.delta";"amount.percent""#));
    assert!(rows.iter().all(|r|r.split(';').count()==11));
    assert!(rows[1].starts_with(r#""work:Работа 02";"Работа 02""#) && rows[1].contains(r#""12";"22";"10""#));
    o.metrics=vec!["average".into(),"count".into()];o.direction="all".into();
    let dest=dir.path().join("two.csv");
    store.unified_changes_csv(rev,&scope,&q,None,&o,&dest).unwrap();
    let text=std::fs::read_to_string(dest).unwrap();
    let header=text.lines().nth(1).unwrap();
    assert!(header.find("average.base").unwrap()<header.find("count.base").unwrap());
    assert!(!header.contains("amount."));
}

#[test]
fn unified_mode_summary_csv_and_validation() {
    let (dir, s, r, scope) = fixture();
    let q = query();
    let mut o = options();
    o.search = "Яркая".into();
    o.mode = "strong".into();
    let page = s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .unwrap();
    assert_eq!(page.summary.rows, 1);
    assert_eq!(page.total_rows, 1); // small-base notable count
    let path = dir.path().join("result.csv");
    s.unified_changes_csv(r, &scope, &q, None, &o, &path)
        .unwrap();
    let csv = std::fs::read_to_string(&path).unwrap();
    assert!(csv.contains("ЯРКАЯ услуга"));
    assert!(!csv.contains("Работа 01"));
    assert!(s
        .unified_changes_csv(r, &scope, &q, None, &o, &path)
        .is_err());
    assert!(s
        .unified_changes_page(r + 1, &scope, &q, None, &o, None)
        .is_err());
    o.sort = "evil SQL".into();
    assert!(s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .is_err());
    o = options();
    o.metrics = vec![];
    assert!(s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .is_err());
}

#[test]
fn unified_sorts_and_missing_reports_are_not_zero() {
    let (_dir, s, r, scope) = fixture();
    let mut q = query();
    let mut o = options();
    for sort in [
        "name",
        "significance-count",
        "significance-amount",
        "absolute-count",
        "absolute-amount",
        "percent-count",
        "percent-amount",
        "current-count",
        "current-amount",
    ] {
        o.sort = sort.into();
        let a = s
            .unified_changes_page(r, &scope, &q, None, &o, None)
            .unwrap();
        let b = s
            .unified_changes_page(r, &scope, &q, None, &o, None)
            .unwrap();
        assert_eq!(
            a.rows.iter().map(|v| &v.key).collect::<Vec<_>>(),
            b.rows.iter().map(|v| &v.key).collect::<Vec<_>>()
        );
        assert_eq!(a.summary.totals.missing_pairs, 0);
    }
    q.to = "2024-01-03".into();
    q.from = q.to.clone();
    let absent = s
        .unified_changes_page(r, &scope, &q, None, &o, None)
        .unwrap();
    assert_eq!(absent.total_rows, 0);
    assert_eq!(absent.summary.totals.missing_pairs, 1);
    assert_eq!(absent.missing_examples.len(), 1);
}

#[test]
fn unified_duplicate_reports_remain_excluded() {
    let (_dir, s, _r, _scope) = fixture();
    let mut data = s.load().unwrap();
    let mut duplicate = data["reports"][1].clone();
    duplicate["id"] = json!("duplicate");
    data["reports"].as_array_mut().unwrap().push(duplicate);
    s.save(data).unwrap();
    let r = s.revision().unwrap();
    for id in ["d0", "d1", "duplicate"] {
        s.analysis_index_report(id, r).unwrap();
    }
    s.analysis_index_settings(r).unwrap();
    let id = s.analysis_filter_create(r, "organizations").unwrap();
    s.analysis_filter_append(r, &id, &["A".into()]).unwrap();
    s.analysis_filter_seal(r, &id).unwrap();
    let scope = AnalysisScope {
        report_type: "day".into(),
        organizations: id,
        names: None,
    };
    let page = s
        .unified_changes_page(r, &scope, &query(), None, &options(), None)
        .unwrap();
    assert_eq!(page.total_rows, 0);
    assert!(page.summary.totals.duplicate_issues > 0);
    assert_eq!(page.summary.totals.missing_pairs, 1);
}

#[test]
fn unified_group_audit_search_coverage_and_handles() {
    let (_dir, s, _r, _scope) = fixture();
    let mut data = s.load().unwrap();
    data["settings"]["groups"] = json!([
        {"id":"active","name":"Действующая","works":["ЯРКАЯ услуга"]},
        {"id":"absent","name":"Неиспользованная","works":["Нет выполнений"]}
    ]);
    data["settings"]["catalog"] = json!([{"work":"Только справочник","organization":"A"}]);
    s.save(data).unwrap();
    let r = s.revision().unwrap();
    for id in ["d0", "d1"] {
        s.analysis_index_report(id, r).unwrap();
    }
    s.analysis_index_settings(r).unwrap();
    s.management_index_settings(r, &ManagementJob::new())
        .unwrap();
    let id = s.analysis_filter_create(r, "organizations").unwrap();
    s.analysis_filter_append(r, &id, &["A".into()]).unwrap();
    s.analysis_filter_seal(r, &id).unwrap();
    let scope = AnalysisScope {
        report_type: "day".into(),
        organizations: id,
        names: None,
    };
    let mut q = RangeQuery {
        from: "2024-01-01".into(),
        to: "2024-01-02".into(),
    };
    let page = s
        .unified_group_audit_page(r, &scope, &q, "all", "яркая", 0, 50)
        .unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.rows[0].group_name.as_deref(), Some("Действующая"));
    assert!(page.rows[0].group.as_ref().unwrap().parse::<i64>().is_ok());
    assert_eq!(page.rows[0].active, Some(true));
    let unused = s
        .unified_group_audit_page(r, &scope, &q, "unused", "", 0, 50)
        .unwrap();
    assert_eq!(unused.total, 1);
    assert_eq!(unused.rows[0].active, Some(false));
    assert!(unused.coverage.complete);
    let catalog = s
        .unified_group_audit_page(r, &scope, &q, "ungrouped", "только", 0, 50)
        .unwrap();
    assert_eq!(catalog.total, 1);
    assert_eq!(catalog.rows[0].active, Some(false));
    q.to = "2024-01-03".into();
    let missing = s
        .unified_group_audit_page(r, &scope, &q, "unused", "", 0, 50)
        .unwrap();
    assert!(!missing.coverage.complete);
    assert_eq!(missing.rows[0].active, None);
    assert!(s
        .unified_group_audit_page(r, &scope, &q, "bad", "", 0, 50)
        .is_err());
    assert!(s
        .unified_group_audit_page(r + 1, &scope, &q, "all", "", 0, 50)
        .is_err());
}

#[test]
fn unified_structure_limit_preserves_remainder_and_old_default() {
    let (_dir, s, r, scope) = fixture();
    let mut q = query();
    q.method = "range".into();
    let before = RangeQuery {
        from: "2024-01-01".into(),
        to: "2024-01-01".into(),
    };
    for limit in [10, 20] {
        let page = s
            .advanced_composition_limit(
                r,
                &scope,
                &q,
                None,
                &before,
                "structure",
                "amount",
                None,
                limit,
            )
            .unwrap();
        let rows = page["rows"].as_array().unwrap();
        assert_eq!(rows.len(), limit + 1);
        assert_eq!(rows.last().unwrap()["other"], true);
        let sum: f64 = rows.iter().map(|r| r["current"].as_f64().unwrap()).sum();
        assert_eq!(sum, page["total"].as_f64().unwrap());
    }
    let legacy = s
        .advanced_composition(r, &scope, &q, None, &before, "structure", "amount", None)
        .unwrap();
    assert_eq!(legacy["rows"].as_array().unwrap().len(), 13);
}

#[test]
fn unified_historical_picker_keys_have_zero_only_with_complete_coverage() {
    let (_dir,s,_r,_scope)=fixture();let mut data=s.load().unwrap();
    // Both identities remain in the global picker but have no row anywhere
    // in the selected current range, reproducing Select All across history.
    data["reports"][1]["rows"].as_array_mut().unwrap().retain(|row|row["work"]!="ЯРКАЯ услуга"&&row["work"]!="Работа 01");
    data["settings"]["groups"]=json!([{"id":"historical","name":"Историческая группа","works":["Работа 01"]}]);
    s.save(data).unwrap();let r=s.revision().unwrap();for id in ["d0","d1"] {s.analysis_index_report(id,r).unwrap();}s.analysis_index_settings(r).unwrap();
    let org=s.analysis_filter_create(r,"organizations").unwrap();s.analysis_filter_append(r,&org,&["A".into()]).unwrap();s.analysis_filter_seal(r,&org).unwrap();
    let mut scope=AnalysisScope{report_type:"day".into(),organizations:org,names:None};
    let current=RangeQuery{from:"2024-01-02".into(),to:"2024-01-02".into()};
    let missing=RangeQuery{from:"2024-01-03".into(),to:"2024-01-03".into()};
    for key in ["work:ЯРКАЯ услуга","group:historical"] {
        let zero=s.analysis_work_timeline(r,&scope,&current,None,key).unwrap();assert_eq!(zero.points.len(),1);assert_eq!(zero.points[0].missing,0);assert_eq!(zero.points[0].total.count,Some(0.));assert_eq!(zero.points[0].total.amount,Some(0.));assert_eq!(zero.points[0].total.average,None);
        let unknown=s.analysis_work_timeline(r,&scope,&missing,None,key).unwrap();assert_eq!(unknown.points[0].missing,1);assert_eq!(unknown.points[0].total.count,None);assert_eq!(unknown.points[0].total.amount,None);
    }
    assert!(s.analysis_work_timeline(r,&scope,&current,None,"work:invented").is_err());
    let filter=s.analysis_filter_create(r,"names").unwrap();s.analysis_filter_append(r,&filter,&["Работа 02".into()]).unwrap();s.analysis_filter_seal(r,&filter).unwrap();scope.names=Some(filter);
    assert!(s.analysis_work_timeline(r,&scope,&current,None,"group:historical").is_err());
    assert!(s.analysis_work_timeline(r+1,&scope,&current,None,"work:ЯРКАЯ услуга").is_err());
}

#[test]
fn reference_usual_uses_available_reports_inside_equal_windows() {
    let (_dir, store, revision, scope) = fixture();
    let options = UnifiedPatternOptions {
        search: "яркая".into(), status: "all".into(), range_window: true, baseline: None,
    };
    let run = |from: &str, to: &str| {
        let query = ChangeQuery { from: from.into(), to: to.into(), ..query() };
        store.unified_pattern_page(revision, &scope, &query, None, "usual", 4, &options, None).unwrap()
    };
    let current = run("2024-01-01", "2024-01-02");
    assert_eq!(current.rows[0]["count"]["current"], 3.0);
    assert_eq!(current.used, 0);
    assert!(current.rows[0]["count"]["base"].is_null());
    let observed = run("2024-01-02", "2024-01-03");
    assert!(!observed.current_complete);
    assert_eq!(observed.rows[0]["count"]["current"], 2.0);
    assert_eq!(observed.rows[0]["amount"]["current"], 94.0);
    assert_eq!(observed.rows[0]["average"]["current"], 47.0);
    for metric in ["count", "amount", "average"] {
        assert!(observed.rows[0][metric]["delta"].is_null());
        assert!(observed.rows[0][metric]["percent"].is_null());
    }
    let with_sample = run("2024-01-03", "2024-01-04");
    assert_eq!(with_sample.used, 1);
    assert_eq!(with_sample.rows[0]["count"]["base"], 3.0);
    assert!(with_sample.rows[0]["count"]["current"].is_null());
    let partial_sample = run("2024-01-04", "2024-01-06");
    assert_eq!(partial_sample.used, 1);
    assert_eq!(partial_sample.rows[0]["count"]["base"], 3.0);
    let mut data = store.load().unwrap();
    data["reports"][1]["rows"].as_array_mut().unwrap().retain(|row| row["work"] != "ЯРКАЯ услуга");
    store.save(data).unwrap();
    let revision = store.revision().unwrap();
    store.analysis_index_report("d0", revision).unwrap();
    store.analysis_index_report("d1", revision).unwrap();
    store.analysis_index_settings(revision).unwrap();
    let organizations = store.analysis_filter_create(revision, "organizations").unwrap();
    store.analysis_filter_append(revision, &organizations, &["A".into()]).unwrap();
    store.analysis_filter_seal(revision, &organizations).unwrap();
    let scope = AnalysisScope { organizations, ..scope };
    let query = ChangeQuery { from: "2024-01-02".into(), to: "2024-01-03".into(), ..query() };
    let observed_zero = store.unified_pattern_page(revision, &scope, &query, None, "usual", 4, &options, None).unwrap();
    assert_eq!(observed_zero.rows[0]["count"]["current"], 0.0);
    assert_eq!(observed_zero.rows[0]["amount"]["current"], 0.0);
    assert!(observed_zero.rows[0]["average"]["current"].is_null());
    assert!(observed_zero.rows[0]["count"]["delta"].is_null());
}

#[test]
fn reference_usual_calculates_deviation_for_partial_current_and_historical_windows() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("store")).unwrap();
    let reports: Vec<_> = [
        ("2023-12-31", 8, None),
        ("2024-01-02", 0, Some(0)),
        ("2024-01-04", 4, Some(20)),
        ("2024-01-06", 6, Some(60)),
    ]
        .into_iter()
        .map(|(day, count, amount)| {
            json!({"id":day,"type":"day","start":day,"end":day,"organizations":["A"],
                "rows":[{"organization":"A","work":"Работа","count":count,"amount":amount}]})
        })
        .collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let revision = store.revision().unwrap();
    for id in ["2023-12-31", "2024-01-02", "2024-01-04", "2024-01-06"] {
        store.analysis_index_report(id, revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    let scope = partial_pattern_scope(&store, revision);
    let q = ChangeQuery { from: "2024-01-05".into(), to: "2024-01-06".into(), ..query() };
    let options = UnifiedPatternOptions {
        search: "работа".into(), status: "all".into(), range_window: true, baseline: None,
    };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "usual", 4, &options, 0).unwrap();
    assert_eq!((page.used, page.expected, page.current_complete), (3, 4, false));
    for (metric, base, current, delta) in [("count", 4., 6., 2.), ("amount", 10., 60., 50.), ("average", 5., 10., 5.)] {
        let value = &page.rows[0][metric];
        assert_eq!((&value["base"], &value["current"], &value["delta"]), (&json!(base), &json!(current), &json!(delta)));
        assert_eq!(value["status"], "high");
    }

    let spec = serde_json::from_value(json!({"section":"usual","metric":"amount","window":4,"options":options})).unwrap();
    let target = dir.path().join("usual.csv");
    store.reference_detail_csv(revision, &scope, &q, None, &spec, &target).unwrap();
    let csv = std::fs::read_to_string(target).unwrap();
    assert!(csv.contains(r#""Работа";"10";"60";"50";"500";"Необычно выше""#), "{csv}");

    let q = ChangeQuery { from: "2024-01-03".into(), to: "2024-01-04".into(), ..q };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "usual", 4, &options, 0).unwrap();
    assert_eq!(page.rows[0]["count"]["delta"], 0.);
    assert_eq!(page.rows[0]["amount"]["base"], 0.);
    assert!(page.rows[0]["amount"]["delta"].is_null());
}

#[test]
fn reference_usual_total_compares_priced_rows_across_multiple_works() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("store")).unwrap();
    let days = [("2024-01-01", 10), ("2024-01-02", 10), ("2024-01-03", 20)];
    let reports: Vec<_> = days.iter().map(|(day, rate)| {
        json!({"id":day,"type":"day","start":day,"end":day,"organizations":["A"],"rows":[
            {"organization":"A","work":"Первая работа","count":1,"amount":rate},
            {"organization":"A","work":"Вторая работа","count":2,"amount":rate * 2},
            {"organization":"A","work":"Без суммы","count":10,"amount":null}
        ]})
    }).collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let revision = store.revision().unwrap();
    for (day, _) in days { store.analysis_index_report(day, revision).unwrap(); }
    store.analysis_index_settings(revision).unwrap();
    let scope = partial_pattern_scope(&store, revision);
    let q = ChangeQuery { from: "2024-01-03".into(), to: "2024-01-03".into(), ..query() };
    let options = UnifiedPatternOptions { search: String::new(), status: "all".into(), range_window: true, baseline: None };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "usual", 2, &options, 0).unwrap();
    assert_eq!(page.used, 2);
    let total = page.rows.iter().find(|row| row["key"].is_null()).unwrap();
    assert_eq!(total["average"]["base"], 10.);
    assert_eq!(total["average"]["current"], 20.);
    assert_eq!(total["average"]["delta"], 10.);
    let unknown = page.rows.iter().find(|row| row["name"] == "Без суммы").unwrap();
    assert!(unknown["average"]["delta"].is_null());
}

#[test]
fn reference_usual_classifies_decimal_thresholds_and_equivalent_totals() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("store")).unwrap();
    let works = [
        ("Точно вверх", 0.01, 0.013, 0.),
        ("Ниже порога вверх", 0.01, 0.012999, 0.),
        ("Выше порога вверх", 0.01, 0.013001, 0.),
        ("Точно вниз", 0.03, 0.021, 0.),
        ("Ниже порога вниз", 0.03, 0.021001, 0.),
        ("Выше порога вниз", 0.03, 0.020999, 0.),
        ("Равная сумма", 0.30, 0.10, 0.20),
        ("Нулевая база", 0., 0.000001, 0.),
        ("Малое реальное изменение", 0.30, 0.30, 0.00000001),
    ];
    let days = ["2024-01-01", "2024-01-02", "2024-01-03", "2024-01-04", "2024-01-05", "2024-01-06"];
    let reports: Vec<_> = days.iter().enumerate().map(|(index, day)| {
        let rows: Vec<_> = works.iter().map(|(name, base, first, second)| {
            let amount = match index { 0 | 2 => *base, 4 => *first, 5 => *second, _ => 0. };
            json!({"organization":"A","work":name,"count":1,"amount":amount})
        }).collect();
        json!({"id":day,"type":"day","start":day,"end":day,"organizations":["A"],"rows":rows})
    }).collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let revision = store.revision().unwrap();
    for day in days { store.analysis_index_report(day, revision).unwrap(); }
    store.analysis_index_settings(revision).unwrap();
    let scope = partial_pattern_scope(&store, revision);
    let options = UnifiedPatternOptions { search: String::new(), status: "all".into(), range_window: true, baseline: None };
    let read = |percent| {
        let q = ChangeQuery { from: "2024-01-05".into(), to: "2024-01-06".into(), percent, ..query() };
        let page = store.unified_pattern_page(revision, &scope, &q, None, "usual", 4, &options, None).unwrap();
        assert_eq!(page.used, 2);
        page.rows
    };
    let measure = |rows: &[Value], name: &str| {
        rows.iter().find(|r| r["name"] == name).unwrap()["amount"].clone()
    };
    let threshold = read(30.);
    let zero = read(0.);
    let report: Vec<_> = works.iter().map(|(name, ..)| measure(&threshold, name)["status"].clone()).collect();
    let equal = measure(&zero, "Равная сумма");
    assert_eq!(
        (json!(report), equal["status"].clone(), equal["delta"].clone(), equal["percent"].clone()),
        (json!(["high","normal","high","low","normal","low","normal","high","normal"]), json!("normal"), json!(0.0), json!(0.0))
    );
    assert_eq!(measure(&zero, "Малое реальное изменение")["status"], "high");
    assert!(measure(&threshold, "Нулевая база")["percent"].is_null());
}

fn partial_pattern_scope(store: &Storage, revision: i64) -> AnalysisScope {
    let organizations = store.analysis_filter_create(revision, "organizations").unwrap();
    store.analysis_filter_append(revision, &organizations, &["A".into(), "B".into()]).unwrap();
    store.analysis_filter_seal(revision, &organizations).unwrap();
    AnalysisScope { report_type: "day".into(), organizations, names: None }
}

#[test]
fn pattern_pages_preserve_search_order_totals_and_cursor_pagination() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().into()).unwrap();
    let reports: Vec<_> = (1..=4).map(|day| {
        let start = format!("2024-01-{day:02}");
        let rows: Vec<_> = (0..116)
            .filter(|index| day <= 3 || index % 2 == 0)
            .map(|index| {
                let name = if index < 64 {format!("Ремонт {index:03}")} else {format!("Аварийный ремонт {index:03}")};
                json!({"organization":"A","work":name,"count":1,"amount":10})
            }).collect();
        json!({"id":start,"type":"day","start":start,"end":start,"organizations":["A"],"rows":rows})
    }).collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let revision = store.revision().unwrap();
    for day in 1..=4 {
        store.analysis_index_report(&format!("2024-01-{day:02}"),revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    let scope = partial_pattern_scope(&store,revision);
    let q = ChangeQuery {from:"2024-01-03".into(),to:"2024-01-04".into(),..query()};
    for mode in ["usual","regularity"] {
        let options = UnifiedPatternOptions {
            search:"РЕМОНТ".into(),status:"all".into(),range_window:mode=="usual",baseline:None,
        };
        let page = |options: &UnifiedPatternOptions, index| {
            store.unified_pattern_page_at_page(revision,&scope,&q,None,mode,1,options,index)
        };
        let first = page(&options,0).unwrap();
        let second = page(&options,1).unwrap();
        let last = page(&options,2).unwrap();
        assert_eq!((first.total_rows,second.total_rows,last.total_rows),(116,116,116));
        assert_eq!((first.rows.len(),second.rows.len(),last.rows.len()),(50,50,16));
        assert_eq!(first.rows[0]["name"],"Ремонт 000");
        assert_eq!(second.rows[0]["name"],"Ремонт 050");
        assert_eq!(second.rows[14]["name"],"Аварийный ремонт 064");
        assert!(last.next.is_none());
        assert!(page(&options,3).is_err());
        let from_cursor = store.unified_pattern_page(revision,&scope,&q,None,mode,1,&options,first.next.as_deref()).unwrap();
        assert_eq!(from_cursor.rows,second.rows);
        let no_match = UnifiedPatternOptions {search:"другое".into(), ..options.clone()};
        assert_eq!(page(&no_match,0).unwrap().total_rows,0);
        assert!(store.unified_pattern_page(revision,&scope,&q,None,mode,1,&no_match,first.next.as_deref()).is_err());
        if mode=="regularity" {
            let frequent = UnifiedPatternOptions {status:"frequent".into(), ..options};
            let first_frequent = page(&frequent,0).unwrap();
            let last_frequent = page(&frequent,1).unwrap();
            assert_eq!(first_frequent.total_rows,58);
            assert_eq!(last_frequent.rows.len(),8);
            assert!(last_frequent.next.is_none());
        }
    }
}

#[test]
fn reference_frequency_counts_reports_from_partially_covered_periods() {
    let (_dir, store, revision, _) = fixture();
    let scope = partial_pattern_scope(&store, revision);
    let q = ChangeQuery { from: "2024-01-02".into(), to: "2024-01-03".into(), ..query() };
    let options = UnifiedPatternOptions {
        search: "яркая".into(), status: "all".into(), range_window: false,
        baseline: Some(RangeQuery { from: "2024-01-01".into(), to: "2024-01-01".into() }),
    };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "regularity", 4, &options, 0).unwrap();
    assert_eq!((page.used, page.expected, page.previous_used, page.current_complete), (1, 2, 1, false));
    let row = &page.rows[0];
    assert_eq!(row["hits"], 1);
    assert_eq!(row["previousHits"], 1);
    assert_eq!(row["frequency"], 100.0);
    assert_eq!(row["previousFrequency"], 100.0);

    let q = ChangeQuery { from: "2024-01-03".into(), ..q };
    let empty = store.unified_pattern_page_at_page(revision, &scope, &q, None, "regularity", 4, &options, 0).unwrap();
    assert_eq!(empty.used, 0);
    assert!(empty.rows[0]["frequency"].is_null());
    assert!(empty.rows[0]["trailing"].is_null());
}

#[test]
fn reference_frequency_counts_inactive_observed_periods_with_partial_coverage() {
    let (dir, store, _, _) = fixture();
    let mut snapshot = store.load().unwrap();
    snapshot["reports"][1]["rows"].as_array_mut().unwrap()
        .retain(|row| row["work"] != "ЯРКАЯ услуга");
    store.save(snapshot).unwrap();
    let revision = store.revision().unwrap();
    for id in ["d0","d1"] {
        store.analysis_index_report(id, revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    let scope = partial_pattern_scope(&store, revision);
    let options = UnifiedPatternOptions {
        search: "яркая".into(), status: "disappeared".into(), range_window: false,
        baseline: Some(RangeQuery { from: "2024-01-01".into(), to: "2024-01-01".into() }),
    };
    let q = ChangeQuery { from: "2024-01-02".into(), to: "2024-01-02".into(), ..query() };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "regularity", 4, &options, 0).unwrap();
    assert!(!page.current_complete);
    assert_eq!(page.rows.len(), 1);
    assert_eq!(page.rows[0]["frequency"], 0.);
    assert_eq!(page.rows[0]["trailing"], 1);
    let spec = serde_json::from_value(json!({"section":"regularity","metric":"count","window":4,"options":options})).unwrap();
    let path = dir.path().join("partial-inactivity.csv");
    store.reference_detail_csv(revision, &scope, &q, None, &spec, &path).unwrap();
    let csv = std::fs::read_to_string(path).unwrap();
    assert!(csv.contains(r#""ЯРКАЯ услуга";"0";"0";"1";"100";"-100";"2024-01-01";"2024-01-01";"1";"Перестала встречаться""#), "{csv}");
}

#[test]
fn reference_frequency_counts_overlapping_and_future_baseline_days_separately() {
    let (_dir, store, revision, scope) = fixture();
    let q = ChangeQuery { from: "2024-01-01".into(), to: "2024-01-01".into(), ..query() };
    let options = UnifiedPatternOptions {
        search: "яркая".into(), status: "all".into(), range_window: false,
        baseline: Some(RangeQuery { from: "2024-01-01".into(), to: "2024-01-02".into() }),
    };
    let result = store.unified_pattern_page(revision, &scope, &q, None, "regularity", 4, &options, None).unwrap();
    assert_eq!(result.used, 1);
    assert_eq!(result.previous_used, 2);
    assert_eq!(result.rows[0]["hits"], 1);
    assert_eq!(result.rows[0]["previousHits"], 2);
    assert_eq!(result.rows[0]["last"], "2024-01-01");
}

#[test]
fn reference_frequency_includes_observed_months_inside_exact_baseline() {
    let (dir, store, _, mut scope) = fixture();
    let first = date("2024-01-01").unwrap();
    let offsets = (0..91).filter(|&offset| offset != 62);
    let reports: Vec<Value> = offsets.clone().map(|offset| {
        let day = (first + Duration::days(offset)).to_string();
        let count = i64::from(offset < 27 || offset >= 59);
        json!({"id":day,"type":"day","start":day,"end":day,"organizations":["A"],
               "rows":[{"organization":"A","work":"Работа","count":count,"amount":0}]})
    }).collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let revision = store.revision().unwrap();
    for offset in offsets {
        store.analysis_index_report(&(first + Duration::days(offset)).to_string(), revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    scope.organizations = store.analysis_filter_create(revision, "organizations").unwrap();
    store.analysis_filter_append(revision, &scope.organizations, &["A".into()]).unwrap();
    store.analysis_filter_seal(revision, &scope.organizations).unwrap();
    let q = ChangeQuery { from: "2024-03-01".into(), to: "2024-03-31".into(), ..query() };
    for (from, to, previous_used, hits, frequency, values) in [
        ("2024-01-28", "2024-02-29", 2, 1, Some(50.), r#""Работа";"1";"100";"1";"50";"50""#),
        ("2024-01-28", "2024-02-28", 2, 0, Some(0.), r#""Работа";"1";"100";"0";"0";"100""#),
        ("2024-03-03", "2024-03-03", 0, 0, None, r#""Работа";"1";"100";"";"";"""#),
    ] {
        let options = UnifiedPatternOptions {
            search: "".into(), status: "all".into(), range_window: false,
            baseline: Some(RangeQuery { from: from.into(), to: to.into() }),
        };
        let result = store.unified_pattern_page_at_page(revision, &scope, &q, Some("month"), "regularity", 4, &options, 0).unwrap();
        assert!(!result.current_complete);
        assert_eq!(result.used, 1);
        assert_eq!(result.previous_used, previous_used);
        assert_eq!(result.rows[0]["frequency"], 100.);
        assert_eq!(result.rows[0]["previousHits"], hits);
        assert_eq!(result.rows[0]["previousFrequency"].as_f64(), frequency);

        let spec = serde_json::from_value(json!({
            "section":"regularity","metric":"count","window":4,"options":options
        })).unwrap();
        let target = dir.path().join(format!("frequency-{to}.csv"));
        store.reference_detail_csv(revision, &scope, &q, Some("month"), &spec, &target).unwrap();
        let csv = std::fs::read_to_string(target).unwrap();
        assert!(csv.contains(&format!(r#""Базовый период";"{from}";"{to}""#)));
        assert!(csv.contains(values), "{csv}");
    }
}

#[test]
fn reference_frequency_keeps_unknown_quantity_activity_in_a_clipped_month() {
    use crate::storage::report_parts::{self, DayPart, PartRow};

    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().into()).unwrap();
    store.save(json!({
        "reports": [], "settings": {"orgNames": ["A", "B", "C", "D"], "catalog": [], "groups": []}
    })).unwrap();
    store.analysis_index_settings(store.revision().unwrap()).unwrap();
    let mut conn = store.connect().unwrap();
    report_parts::migrate_v4(&mut conn).unwrap();
    let source: String = conn.query_row(
        "SELECT id FROM report_data_sources WHERE slot=1", [], |row| row.get(0),
    ).unwrap();
    let zero = PartRow { organization: "A", work: "Нулевая", count: Some(0.), amount: Some(0.) };
    let rows = [
        PartRow { work: "Частичная", count: None, ..zero },
        zero,
    ];
    let outside = [PartRow { count: Some(1.), ..zero }];
    for (day, rows, file) in [
        ("2024-01-19", &outside[..], 1),
        ("2024-01-20", &rows[..], 2),
        ("2024-02-03", &rows[..], 3),
    ] {
        let revision = crate::storage::read_model::revision(&conn).unwrap();
        let part = DayPart { day, source_id: &source, file_sha256: [file; 32], organizations: &["A"], rows };
        assert_eq!(report_parts::apply_day_part(&mut conn, revision, &part, false).unwrap(),
                   report_parts::PartChange::Published);
    }
    drop(conn);
    let store = Storage::new_personal(dir.path().into()).unwrap();
    let revision = store.revision().unwrap();
    let q = ChangeQuery { from: "2024-02-01".into(), to: "2024-02-29".into(), ..query() };
    let options = UnifiedPatternOptions {
        search: String::new(), status: "all".into(), range_window: false,
        baseline: Some(RangeQuery { from: "2024-01-20".into(), to: "2024-01-21".into() }),
    };
    let spec = serde_json::from_value(json!({
        "section": "regularity", "metric": "count", "window": 4, "options": options
    })).unwrap();
    let path = dir.path().join("frequency.csv");
    let page = store.with_analysis_work_selection(
        revision, "day", &["A".into()], &[], &[], |analysis, scope| -> Result<_, String> {
            let page = analysis.unified_pattern_page_at_page(
                revision, scope, &q, Some("month"), "regularity", 4, &options, 0,
            )?;
            analysis.reference_detail_csv(revision, scope, &q, Some("month"), &spec, &path)?;
            Ok(page)
        },
    ).unwrap();
    assert_eq!((page.used, page.previous_used), (1, 1));
    for (name, hits, frequency) in [("Частичная", 1, 100.0), ("Нулевая", 0, 0.0)] {
        let row = page.rows.iter().find(|row| row["name"] == name).unwrap();
        assert_eq!(row["hits"], hits, "current {name}");
        assert_eq!(row["previousHits"], hits, "baseline {name}");
        assert_eq!(row["frequency"], frequency);
        assert_eq!(row["previousFrequency"], frequency);
    }

    let csv = std::fs::read_to_string(path).unwrap();
    assert!(csv.contains(r#""Частичная";"1";"100";"1";"100";"0""#), "{csv}");
    assert!(csv.contains(r#""Нулевая";"0";"0";"0";"0";"0""#), "{csv}");
}

#[path="reference_detail_csv_tests.rs"]
mod reference_detail_csv_tests;

#[test]
fn group_audit_csv_keeps_all_filtered_rows_and_unknown_coverage() {
    let (root, store, _, _) = fixture();
    let mut data = store.load().unwrap();
    data["settings"]["catalog"] = json!((0..64).map(|n|json!({"work":format!("=export {n:02}"),"organization":"A"})).collect::<Vec<_>>());
    store.save(data).unwrap();
    let rev=store.revision().unwrap();
    for id in ["d0","d1"]{store.analysis_index_report(id,rev).unwrap();}
    store.analysis_index_settings(rev).unwrap();
    store.management_index_settings(rev,&ManagementJob::new()).unwrap();
    let org=store.analysis_filter_create(rev,"organizations").unwrap();
    store.analysis_filter_append(rev,&org,&["A".into()]).unwrap();store.analysis_filter_seal(rev,&org).unwrap();
    let scope=AnalysisScope{report_type:"day".into(),organizations:org,names:None};
    let query=RangeQuery{from:"2024-01-01".into(),to:"2024-01-03".into()};
    let last=store.unified_group_audit_page(rev,&scope,&query,"ungrouped","export",50,50).unwrap();
    assert_eq!(last.rows.len(),14);assert!(last.rows.iter().all(|r|r.active.is_none()));
    let target=root.path().join("audit.csv");
    store.unified_group_audit_csv(rev,&scope,&query,"ungrouped","export",&target).unwrap();
    let text=std::fs::read_to_string(&target).unwrap();
    assert_eq!(text.lines().count(),65);assert!(text.contains("'=export 63"));assert_eq!(text.matches("Недостаточно данных").count(),64);
    assert!(store.unified_group_audit_csv(rev,&scope,&query,"ungrouped","export",&target).is_err());
    let stale=root.path().join("stale.csv");
    assert!(store.unified_group_audit_csv(rev+1,&scope,&query,"ungrouped","export",&stale).is_err());
    assert!(!stale.exists());
}

#[test]
fn a_refresh_resolves_selected_keys_beyond_the_first_catalog_page() {
    let (_dir, store, revision, _) = fixture();
    let selected = vec!["work:ЯРКАЯ услуга".into(), "work:Исчезла".into()];
    let names = store.unified_selected_name_options(revision, &selected).unwrap();
    assert_eq!(names.total_rows, 75);
    assert_eq!(names.rows.len(), 1);
    assert_eq!(names.rows[0].key, selected[0]);
    assert!(names.next.is_none());
    assert!(store.unified_selected_name_options(revision + 1, &selected).is_err());
    assert!(store.unified_selected_name_options(revision, &vec!["work:a".into(); 51]).is_err());
}

#[test]
fn calendar_finds_all_saved_weeks_covering_a_day_on_mixed_schedules() {
    let dir = tempdir().unwrap();
    let store = Storage::new(dir.path().join("weeks")).unwrap();
    let weeks = [("2026-10-29","2026-11-04"), ("2026-11-04","2026-11-10"), ("2026-11-06","2026-11-12"), ("2026-11-16","2026-11-22")];
    let reports: Vec<_> = weeks.iter().map(|(start,end)| json!({
        "id":start, "type":"week", "start":start, "end":end, "organizations":["A"],
        "rows":[{"organization":"A","work":"W","count":1,"amount":2}]
    })).collect();
    store.save(json!({"reports":reports,"settings":{"orgNames":["A","B","C","D"],"groups":[],"catalog":[]}})).unwrap();
    let rev = store.revision().unwrap();
    for (id,_) in weeks { store.analysis_index_report(id,rev).unwrap(); }
    let lookup = |month| store.unified_period_options(rev,"week",None,None,37,Some(month)).unwrap();
    let november = lookup("2026-11-01");
    assert_eq!(november.rows.iter().map(|r| r.start.as_str()).collect::<Vec<_>>(),vec!["2026-10-29","2026-11-04","2026-11-06","2026-11-16"]);
    assert_eq!(november.rows[3].end,"2026-11-22");
    assert!(lookup("2026-12-01").rows.is_empty());
}

#[test]
fn changes_compare_the_available_pairs_for_one_original_work() {
    let (_dir, store, _, scope) = fixture();
    let mut data = store.load().unwrap();
    data["reports"][1]["rows"].as_array_mut().unwrap().push(json!({
        "organization":"A","work":"ЯРКАЯ услуга","count":4.0,"amount":null
    }));
    store.save(data).unwrap();
    let revision = store.revision().unwrap();
    for id in ["d0", "d1"] {
        store.analysis_index_report(id, revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    let organizations = store.analysis_filter_create(revision, "organizations").unwrap();
    store.analysis_filter_append(revision, &organizations, &["A".into()]).unwrap();
    store.analysis_filter_seal(revision, &organizations).unwrap();
    let scope = AnalysisScope { organizations, ..scope };
    let options = UnifiedChangeOptions {
        metrics: vec!["amount".into(), "average".into()],
        mode: "all".into(), search: "яркая".into(), direction: "all".into(), sort: "name".into(),
    };
    let page = store.unified_changes_page(revision, &scope, &query(), None, &options, None).unwrap();
    let row = &page.rows[0];
    assert_eq!(row.count.as_ref().unwrap().current, 6.);
    assert_eq!(row.amount.as_ref().unwrap().delta, 10.);
    assert_eq!(row.average.current, Some(47.));
    assert_eq!(row.average.delta, Some(-37.));
}

#[test]
fn configurable_pattern_history_uses_calendar_windows_and_bounds_requests() {
    let (_dir, store, revision, _) = fixture();
    let scope = partial_pattern_scope(&store, revision);
    let q = ChangeQuery { from: "2024-01-03".into(), to: "2024-01-03".into(), ..query() };
    let options = UnifiedPatternOptions {
        search: "яркая".into(), status: "all".into(), range_window: true, baseline: None,
    };
    for (window, first) in [(1, "2024-01-02"), (3, "2023-12-31"), (4, "2023-12-30"),
        (8, "2023-12-26"), (12, "2023-12-22"), (120, "2023-09-05")] {
        let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "usual", window, &options, 0).unwrap();
        assert_eq!((page.expected, page.baseline_from.as_str(), page.baseline_to.as_str()),
            (i64::from(window), first, "2024-01-02"));
        assert!(page.used < page.expected || window == 1);
    }
    let frequency = UnifiedPatternOptions { range_window: false, ..options };
    let page = store.unified_pattern_page_at_page(revision, &scope, &q, None, "regularity", 3, &frequency, 0).unwrap();
    assert_eq!(page.baseline_from, "2023-12-31");
    assert_eq!(page.baseline_to, "2024-01-02");
    let month = ChangeQuery { from: "2024-01-01".into(), to: "2024-01-31".into(), ..q.clone() };
    let full_windows = UnifiedPatternOptions { range_window: true, ..frequency.clone() };
    let bounded = store.unified_pattern_page_at_page(revision, &scope, &month, None, "usual", 120, &full_windows, 0);
    assert!(bounded.err().unwrap().contains("3660 calendar buckets"));
    for invalid in [-1, 0, 121] {
        assert!(store.unified_pattern_page_at_page(revision, &scope, &q, None, "usual", invalid, &frequency, 0).is_err());
    }
}

#[test]
fn group_audit_facets_count_before_paging_and_export_the_same_intersection() {
    let (root, store, _, _) = fixture_with_works(2);
    let mut data = store.load().unwrap();
    for report in data["reports"].as_array_mut().unwrap() {
        report["rows"][0]["count"] = json!(0);
        report["rows"][0]["amount"] = Value::Null;
    }
    data["settings"]["workGroupTreeParents"] = json!([{"child":"grp", "parent":"parent"}]);
    data["settings"]["groups"] = json!([
        {"id":"grp", "name":"Группа", "works":["Работа 00", "Работа доп. 00"]},
        {"id":"parent", "name":"Родитель", "works":[]}
    ]);
    data["settings"]["catalog"] = json!((0..55).map(|n| json!({
        "work": format!("Работа доп. {n:02}"), "organization":"A"
    })).collect::<Vec<_>>());
    store.save(data).unwrap();
    let rev = store.revision().unwrap();
    for id in ["d0", "d1"] {
        store.analysis_index_report(id, rev).unwrap();
    }
    store.analysis_index_settings(rev).unwrap();
    store.management_index_settings(rev, &ManagementJob::new()).unwrap();
    let org = store.analysis_filter_create(rev, "organizations").unwrap();
    store.analysis_filter_append(rev, &org, &["A".into()]).unwrap();
    store.analysis_filter_seal(rev, &org).unwrap();
    let scope = AnalysisScope { report_type:"day".into(), organizations:org, names:None };
    let mut query = RangeQuery { from:"2024-01-01".into(), to:"2024-01-03".into() };
    let observed = store.unified_group_audit_page(rev, &scope, &query, "all:active", "Работа 00", 0, 50).unwrap();
    assert_eq!(observed.total, 1, "An observed row may have zero count and unknown amount");
    assert_eq!(observed.rows[0].active, Some(true));
    let unused = store.unified_group_audit_page(rev, &scope, &query, "unused", "", 0, 50).unwrap();
    assert_eq!(unused.total, 0, "The parent inherits the observed work from its child");
    let mode = "ungrouped:unknown";
    let first = store.unified_group_audit_page(rev, &scope, &query, mode, "работа", 0, 50).unwrap();
    let tail = store.unified_group_audit_page(rev, &scope, &query, mode, "работа", 50, 50).unwrap();
    assert_eq!((first.rows.len(), tail.rows.len()), (50, 4));
    for page in [&first, &tail] {
        let c = &page.counts;
        assert_eq!((page.total, c.all, c.ungrouped, c.active, c.inactive, c.unknown),
                   (54, 55, 54, 1, 0, 54));
        assert!(page.rows.iter().all(|r| r.group.is_none() && r.active.is_none()));
    }
    let names: Vec<_> = first.rows.iter().chain(&tail.rows).map(|r| r.name.clone()).collect();
    let expected: Vec<_> = (1..55).map(|n| format!("Работа доп. {n:02}")).collect();
    assert_eq!(names, expected);

    let target = root.path().join("facet.csv");
    store.unified_group_audit_csv(rev, &scope, &query, mode, "работа", &target).unwrap();
    let csv = std::fs::read_to_string(target).unwrap();
    assert_eq!(csv.lines().count(), expected.len() + 1);
    for (line, name) in csv.lines().skip(1).zip(expected) {
        assert!(line.contains(&name) && line.contains("Недостаточно данных"), "{line}");
    }
    query.to = "2024-01-02".into();
    let known = store.unified_group_audit_page(rev, &scope, &query, "all:inactive", "работа", 0, 50).unwrap();
    let c = &known.counts;
    assert_eq!((known.total, c.all, c.ungrouped, c.active, c.inactive, c.unknown),
               (55, 57, 54, 2, 55, 0));
    assert!(known.rows.iter().all(|r| r.active == Some(false)));
    let empty = store.unified_group_audit_page(rev, &scope, &query, mode, "работа", 0, 50).unwrap();
    assert_eq!(empty.total, 0);
    assert!(empty.rows.is_empty());

    let target = store.management_group_page(rev, "", None, 50).unwrap()[0].handle;
    let works = ["Работа доп. 01".into(), "Работа доп. 54".into()];
    let next = store.unified_assign_works(rev, &works, Some(target)).unwrap().revision;
    for id in ["d0", "d1"] {
        store.analysis_index_report(id, next).unwrap();
    }
    store.analysis_index_settings(next).unwrap();
    let org = store.analysis_filter_create(next, "organizations").unwrap();
    store.analysis_filter_append(next, &org, &["A".into()]).unwrap();
    store.analysis_filter_seal(next, &org).unwrap();
    let scope = AnalysisScope { organizations:org, ..scope };
    let updated = store.unified_group_audit_page(next, &scope, &query, "ungrouped:inactive", "работа", 50, 50).unwrap();
    assert_eq!((updated.total, updated.counts.ungrouped, updated.rows.len()), (52, 52, 2));
    for name in works {
        let moved = store.unified_group_audit_page(next, &scope, &query, "all:inactive", &name, 0, 50).unwrap();
        assert_eq!(moved.total, 1);
        assert_eq!(moved.rows[0].group_name.as_deref(), Some("Группа"));
    }
}

#[test]
fn group_audit_assigns_all_matching_pages_atomically_and_keeps_excluded_works() {
    let (_root, store, _, _) = fixture_with_works(1);
    let mut data = store.load().unwrap();
    data["settings"]["groups"] = json!([
        {"id":"source", "name":"Источник", "works":["Задача 000", "Задача 001"]},
        {"id":"target", "name":"Назначение", "works":["Другая работа", "Задача 002"]}
    ]);
    data["settings"]["catalog"] = json!((0..550).map(|n| json!({
        "work":format!("Задача {n:03}"), "organization":"A"
    })).collect::<Vec<_>>());
    store.save(data).unwrap();
    let revision = store.revision().unwrap();
    for id in ["d0", "d1"] {
        store.analysis_index_report(id, revision).unwrap();
    }
    store.analysis_index_settings(revision).unwrap();
    store.management_index_settings(revision, &ManagementJob::new()).unwrap();
    let orgs = vec!["A".to_owned()];
    let excluded = vec!["Задача 001".to_owned()];
    let range = RangeQuery {from:"2024-01-01".into(),to:"2024-01-02".into()};
    let read = |revision, mode, excluded: &[String], count| store.with_temporary_analysis_scope(
        revision, "day", &orgs, &[], |analysis, scope| {
            analysis.unified_group_audit_assignment(revision, scope, &range, mode, "Задача", excluded, count)
        },
    );
    let free = read(revision, "ungrouped", &[], 547).unwrap();
    assert_eq!(free.len(), 547);
    assert_eq!(free.first().unwrap(), "Задача 003");
    assert_eq!(free.last().unwrap(), "Задача 549");
    assert!(read(revision, "all", &excluded, 550).is_err());
    let works = read(revision, "all", &excluded, 549).unwrap();
    assert_eq!(works.len(), 549);
    assert!(works.iter().any(|work| work == "Задача 549"));
    let target = store.management_group_page(revision, "Назначение", None, 50).unwrap()[0].handle;
    assert!(store.unified_assign_works(revision, &works, Some(-1)).is_err());
    assert_eq!(store.revision().unwrap(), revision);
    let receipt = store.unified_assign_works(revision, &works, Some(target)).unwrap();
    assert!(receipt.revision > revision);
    assert!(store.unified_assign_works(revision, &works, Some(target)).is_err());
    let groups = store.load().unwrap()["settings"]["groups"].as_array().unwrap().clone();
    assert_eq!(groups[0]["works"], json!(["Задача 001"]));
    let target_works = groups[1]["works"].as_array().unwrap();
    assert_eq!(target_works.len(), 550);
    assert!(target_works.contains(&json!("Другая работа")));
    assert!(!target_works.contains(&json!("Задача 001")));
}
