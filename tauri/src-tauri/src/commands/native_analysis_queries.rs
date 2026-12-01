//! Bounded SQLite analysis queries and index commands for the desktop bridge.
use crate::{native_name_selection, NativeReportCursor};
use crate::storage::{self, AnalysisScope, ManagementJob, RangeQuery, RangeSummary, Storage};
use std::sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}};
use tauri::{ipc::JavaScriptChannelId, Listener, Webview};

#[derive(serde::Serialize)]
pub(crate) struct NativeAnalysisProgress {
    processed: usize,
    next: Option<NativeReportCursor>,
    done: bool,
}

#[tauri::command]
pub async fn native_analysis_index_page(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    after: Option<NativeReportCursor>,
    limit: usize,
    workspace_token: Option<String>,
) -> Result<NativeAnalysisProgress, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if !(1..=20).contains(&limit) {
                    return Err("Analysis indexing batch must contain 1..=20 reports".into());
                }
                let store = routed_storage;
                let headers = store.startup_report_page(
                    revision,
                    report_type,
                    after
                        .as_ref()
                        .map(|cursor| (cursor.start.as_str(), cursor.id.as_str())),
                    limit,
                )?;
                for item in &headers {
                    store.index_unified_startup_report(item, revision, &ManagementJob::new())?;
                }
                let done = headers.len() < limit;
                let next = if done {
                    None
                } else {
                    headers.last().map(|item| NativeReportCursor {
                        start: item.period_start.clone(),
                        id: item.id.clone(),
                    })
                };
                Ok(NativeAnalysisProgress {
                    processed: headers.len(),
                    next,
                    done,
                })
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn native_analysis_index_settings(
    app: tauri::AppHandle,
    revision: i64,
    workspace_token: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| routed_storage.analysis_index_settings(revision),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

// The existing SQL analysis API already supports exact group/work display
// name filters. Native callers create a short-lived sealed SQLite selection,
// never a WebView-side scan of historic report JSON. Cleanup also runs after
// an error, so stale names cannot leak into subsequent queries.
pub(crate) fn with_selected_work_names<T>(
    store: &Storage,
    revision: i64,
    name: Option<String>,
    names: Option<Vec<String>>,
    mut scope: AnalysisScope,
    action: impl FnOnce(&AnalysisScope) -> Result<T, String>,
) -> Result<T, String> {
    let names = native_name_selection::normalize(name, names)?;
    if names.is_empty() {
        return action(&scope);
    }
    let id=store.analysis_filter_create(revision,"names")?;
    let result=(|| {
        store.analysis_filter_append(revision,&id,&names)?;
        store.analysis_filter_seal(revision,&id)?;
        scope.names=Some(id.clone());
        action(&scope)
    })();
    let cleanup=store.analysis_filter_delete(&id);
    match (result,cleanup) {
        (Err(error),_)=>Err(error),
        (Ok(value),Ok(()))=>Ok(value),
        (Ok(_),Err(error))=>Err(error),
    }
}


#[tauri::command]
pub async fn native_analysis_name_options(
    app: tauri::AppHandle,
    revision: i64,
    search: String,
    limit: usize,
    workspace_token: Option<String>,
) -> Result<storage::AnalysisNameOptions, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| routed_storage.analysis_name_options(revision, &search, limit),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_range(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<RangeSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                // A request spanning thousands of years would create millions of SQL
                // period rows. Explicitly bound native UI work; D2 still validates
                // period alignment and the underlying report completeness.
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                // A temporary on-disk exact-match selection; no saved filter presets
                // or unbounded string arrays in report JSON.
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_range_summary(revision, scope, &RangeQuery { from, to })
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(summary), Ok(())) => Ok(summary),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_timeline(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::TimelineSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_timeline_grouped(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                grouping.as_deref(),
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(summary), Ok(())) => Ok(summary),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_organization_trends(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::OrganizationTrends, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_organization_trends_grouped(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                grouping.as_deref(),
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(summary), Ok(())) => Ok(summary),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_daily_rollup(
    app: tauri::AppHandle,
    revision: i64,
    from: String,
    to: String,
    granularity: String,
    organizations: Vec<String>,
    after: Option<String>,
    limit: usize,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<storage::DailyRollupPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for daily rollups".into());
                }
                if !matches!(granularity.as_str(), "day" | "week" | "month" | "year") {
                    return Err("Unknown calendar period type".into());
                }
                if !(1..=60).contains(&limit) {
                    return Err("Calendar page size must be 1..=60".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid calendar start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid calendar end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Calendar date range must not exceed ten years".into());
                }
                let store = routed_storage;
                let filter = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &filter, &organizations)?;
                    store.analysis_filter_seal(revision, &filter)?;
                    let scope = AnalysisScope {
                        report_type: "day".into(),
                        organizations: filter.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_daily_rollup(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                &granularity,
                                after.as_deref(),
                                limit,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&filter);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(page), Ok(())) => Ok(page),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_compare(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    before_from: String,
    before_to: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    include_work_leaders: Option<bool>,
    workspace_token: Option<String>,
) -> Result<storage::ComparisonDashboard, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                for (start, end) in [(&before_from, &before_to), (&from, &to)] {
                    let first = chrono::NaiveDate::parse_from_str(start, "%Y-%m-%d")
                        .map_err(|_| "Invalid comparison start date".to_string())?;
                    let last = chrono::NaiveDate::parse_from_str(end, "%Y-%m-%d")
                        .map_err(|_| "Invalid comparison end date".to_string())?;
                    if last < first || (last - first).num_days() > 3660 {
                        return Err("Comparison range must not exceed ten years".into());
                    }
                }
                let store = routed_storage;
                let filter = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &filter, &organizations)?;
                    store.analysis_filter_seal(revision, &filter)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: filter.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_comparison_dashboard_with_leaders(
                                revision,
                                scope,
                                &storage::ComparisonQuery {
                                    before: RangeQuery {
                                        from: before_from,
                                        to: before_to,
                                    },
                                    after: RangeQuery { from, to },
                                    percent: 0.,
                                    min_count: 0.,
                                    min_amount: 0.,
                                },
                                include_work_leaders.unwrap_or(false),
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&filter);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(response), Ok(())) => Ok(response),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_work_timeline(
    app: tauri::AppHandle,
    webview: Webview,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    organization: Option<String>,
    key: String,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::WorkTrendSummary, String> {
    native_analysis_work_timelines(
        app, webview, revision, report_type, from, to, organizations, organization, vec![key],
        selected_name, selected_names, grouping, workspace_token, None,
    )
    .await?
    .pop()
    .ok_or_else(|| "Work timeline is missing".into())
}

#[tauri::command]
pub async fn native_analysis_work_timelines(
    app: tauri::AppHandle,
    webview: Webview,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    organization: Option<String>,
    keys: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    grouping: Option<String>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<Vec<storage::WorkTrendSummary>, String> {
    if !(1..=50).contains(&keys.len()) {
        return Err("Select 1..=50 works or groups for timelines".into());
    }
    let control = control.map(|id| id.channel_on::<_, String>(webview));
    tauri::async_runtime::spawn_blocking(move || {
        static NEXT_CONTROL: AtomicU64 = AtomicU64::new(0);
        let cancelled = Arc::new(AtomicBool::new(false));
        let listener = if let Some(control) = control {
            let event = format!("work-timelines-cancel-{}", NEXT_CONTROL.fetch_add(1, Ordering::Relaxed));
            let stop = Arc::clone(&cancelled);
            let listener = app.listen(event.clone(), move |_| stop.store(true, Ordering::Release));
            if let Err(error) = control.send(event) {
                app.unlisten(listener);
                return Err(error.to_string());
            }
            Some(listener)
        } else {
            None
        };
        let result = crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                if organization
                    .as_deref()
                    .is_some_and(|org| !organizations.iter().any(|o| o == org))
                {
                    return Err("Selected organization is outside the analysis scope".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_work_timelines_cancellable(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                organization.as_deref(),
                                &keys,
                                grouping.as_deref(),
                                &cancelled,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(rows), Ok(())) => Ok(rows),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        );
        if let Some(listener) = listener {
            app.unlisten(listener);
        }
        if cancelled.load(Ordering::Acquire) {
            return Err("Построение графика отменено.".into());
        }
        result
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_ranking(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    organization: Option<String>,
    metric: String,
    category: String,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<storage::RankingSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                if organization
                    .as_deref()
                    .is_some_and(|o| !organizations.iter().any(|name| name == o))
                {
                    return Err("Selected organization is outside the analysis scope".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_ranking(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                organization.as_deref(),
                                &metric,
                                &category,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(rows), Ok(())) => Ok(rows),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_organizations(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<Vec<storage::OrganizationSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let filter_id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &filter_id, &organizations)?;
                    store.analysis_filter_seal(revision, &filter_id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: filter_id.clone(),
                        names: None,
                    };
                    // The exact selection contains at most 100 organizations.
                    // SQL aggregation never materializes historical report JSON in JS.
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_organization_page(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                None,
                                100,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&filter_id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(rows), Ok(())) => Ok(rows),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_range_page(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    organization: Option<String>,
    after: Option<String>,
    limit: usize,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<Vec<storage::RangeValue>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for analysis".into());
                }
                if !(1..=50).contains(&limit) {
                    return Err("Detailed analysis page must contain 1..=50 rows".into());
                }
                if organization
                    .as_deref()
                    .is_some_and(|org| !organizations.iter().any(|x| x == org))
                {
                    return Err("Selected organization is outside the analysis scope".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid analysis end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Analysis range must not exceed ten years".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_range_page(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                organization.as_deref(),
                                after.as_deref(),
                                limit,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(rows), Ok(())) => Ok(rows),
                    (Ok(_), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_export_range_csv(
    app: tauri::AppHandle,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    organization: Option<String>,
    destination: String,
    selected_name: Option<String>,
    selected_names: Option<Vec<String>>,
    workspace_token: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::Read,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if organizations.is_empty() || organizations.len() > 100 {
                    return Err("Select 1..=100 organizations for export".into());
                }
                if organization
                    .as_deref()
                    .is_some_and(|org| !organizations.iter().any(|x| x == org))
                {
                    return Err("Selected organization is outside the export scope".into());
                }
                let first = chrono::NaiveDate::parse_from_str(&from, "%Y-%m-%d")
                    .map_err(|_| "Invalid export start date".to_string())?;
                let last = chrono::NaiveDate::parse_from_str(&to, "%Y-%m-%d")
                    .map_err(|_| "Invalid export end date".to_string())?;
                if last < first || (last - first).num_days() > 3660 {
                    return Err("Export range must not exceed ten years".into());
                }
                // The file path is supplied by the explicit user-controlled Save dialog.
                // The D2 writer refuses existing files and uses a temporary file plus
                // an atomic hard link, so neither overwrite nor half-written CSV is possible.
                if destination.len() > 32767 {
                    return Err("Export destination is too long".into());
                }
                let path = std::path::Path::new(&destination);
                if !path.is_absolute()
                    || !path
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case("csv"))
                {
                    return Err("Choose an absolute path ending in .csv".into());
                }
                let store = routed_storage;
                let id = store.analysis_filter_create(revision, "organizations")?;
                let result = (|| {
                    store.analysis_filter_append(revision, &id, &organizations)?;
                    store.analysis_filter_seal(revision, &id)?;
                    let scope = AnalysisScope {
                        report_type,
                        organizations: id.clone(),
                        names: None,
                    };
                    with_selected_work_names(
                        &*store,
                        revision,
                        selected_name,
                        selected_names,
                        scope,
                        |scope| {
                            store.analysis_export_range(
                                revision,
                                scope,
                                &RangeQuery { from, to },
                                organization.as_deref(),
                                path,
                            )
                        },
                    )
                })();
                let cleanup = store.analysis_filter_delete(&id);
                match (result, cleanup) {
                    (Err(error), _) => Err(error),
                    (Ok(()), Ok(())) => Ok(()),
                    (Ok(()), Err(error)) => Err(error),
                }
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
