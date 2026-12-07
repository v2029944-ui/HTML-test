//! Bounded SQLite analysis queries and index commands for the desktop bridge.
use crate::{native_name_selection, NativeReportCursor};
use crate::storage::{self, AnalysisCacheDiagnostics, AnalysisReadControl, AnalysisReadError, AnalysisScope, Analytics, ManagementJob, RangeQuery, RangeSummary, Storage};
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{ipc::JavaScriptChannelId, AppHandle, Listener, Manager, Webview};

pub(crate) async fn cancellable_read<T: Send + 'static>(
    app: AppHandle,
    webview: Webview,
    channel: Option<JavaScriptChannelId>,
    workspace_token: Option<String>,
    action: impl FnOnce(&Storage, Option<&AnalysisReadControl>) -> Result<T, AnalysisReadError> + Send + 'static,
) -> Result<T, AnalysisReadError> {
    cancellable_operation(app, webview, channel, workspace_token, true, action).await
}

pub(crate) async fn cancellable_operation<T: Send + 'static>(
    app: AppHandle,
    webview: Webview,
    channel: Option<JavaScriptChannelId>,
    workspace_token: Option<String>,
    cancel_after_completion: bool,
    action: impl FnOnce(&Storage, Option<&AnalysisReadControl>) -> Result<T, AnalysisReadError> + Send + 'static,
) -> Result<T, AnalysisReadError> {
    let channel = channel.map(|id| id.channel_on::<_, String>(webview));
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = app.state::<storage::shared_runtime::Runtime>();
        let run = |control| runtime.execute_cached_read(workspace_token.as_deref(), control,
            |store| action(store, control));
        let Some(channel) = channel else { return run(None); };

        static NEXT_CONTROL: AtomicU64 = AtomicU64::new(0);
        let control = AnalysisReadControl::default();
        let stop = control.clone();
        let event = format!("analysis-read-cancel-{}", NEXT_CONTROL.fetch_add(1, Ordering::Relaxed));
        let listener = app.listen(event.clone(), move |_| stop.cancel());
        let result = channel.send(event).map_err(|error| AnalysisReadError::Failed(error.to_string()))
            .and_then(|()| run(Some(&control)));
        app.unlisten(listener);
        if cancel_after_completion && control.is_cancelled() {
            return Err(AnalysisReadError::Cancelled);
        }
        result
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn analysis_cache_diagnostics(
    app: AppHandle,
    workspace_token: Option<String>,
) -> Result<AnalysisCacheDiagnostics, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            storage::shared_runtime::Access::CachedRead,
            |store| Ok(store.analysis_cache_diagnostics()),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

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
            crate::storage::shared_runtime::Access::CachedIndex,
            |routed_storage| {
                if !matches!(report_type.as_str(), "day" | "week" | "month") {
                    return Err("Unknown analysis report type".into());
                }
                if !(1..=20).contains(&limit) {
                    return Err("Analysis indexing batch must contain 1..=20 reports".into());
                }
                let store = routed_storage;
                let headers = store.index_unified_startup_page(
                    revision,
                    report_type,
                    after
                        .as_ref()
                        .map(|cursor| (cursor.start.as_str(), cursor.id.as_str())),
                    limit,
                    &ManagementJob::new(),
                )?;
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
            crate::storage::shared_runtime::Access::CachedIndex,
            |routed_storage| routed_storage.analysis_index_settings(revision),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

fn with_selected_work_names<T, E: From<String>>(
    store: &Storage,
    revision: i64,
    report_type: &str,
    organizations: &[String],
    name: Option<String>,
    names: Option<native_name_selection::Selection>,
    action: impl FnOnce(&Analytics<'_>, &AnalysisScope) -> Result<T, E>,
) -> Result<T, E> {
    let (names, excluded) = native_name_selection::normalize_selection(name, names)?;
    store.with_analysis_work_selection(revision, report_type, organizations, &names, &excluded, action)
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
            crate::storage::shared_runtime::Access::CachedRead,
            |routed_storage| routed_storage.analysis_name_options(revision, &search, limit),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_range(
    app: AppHandle,
    webview: Webview,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<RangeSummary, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |routed_storage, control| {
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
        with_selected_work_names(
            routed_storage,
            revision,
            &report_type,
            &organizations,
            selected_name,
            selected_names,
            |analysis, scope| {
                analysis.with_read_control(control).analysis_range_summary(revision, scope, &RangeQuery { from, to })
            },
        )
    })
    .await
}

#[tauri::command]
pub async fn native_daily_analysis_summary(
    app: AppHandle,
    webview: Webview,
    request: storage::DailySummaryRequest,
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::DailySummary, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_summary(&request, &names, &excluded, control)
    }).await
}

#[tauri::command]
pub async fn native_daily_structure(
    app: AppHandle,
    webview: Webview,
    request: storage::DailySummaryRequest,
    selected_names: Option<native_name_selection::Selection>,
    metric: String,
    structure_limit: usize,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<serde_json::Value, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_structure(&request, (&names, &excluded), &metric, structure_limit, control)
    }).await
}

#[tauri::command]
pub async fn native_daily_analysis_compare(
    app: AppHandle,
    webview: Webview,
    request: storage::DailySummaryRequest,
    selected_names: Option<native_name_selection::Selection>,
    include_work_leaders: Option<bool>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::ComparisonDashboard, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_comparison(
            &request, (&names, &excluded), include_work_leaders.unwrap_or(false), control,
        )
    }).await
}

#[tauri::command]
pub async fn native_daily_analysis_compare_window(
    app: AppHandle,
    webview: Webview,
    request: storage::DailySummaryRequest,
    selected_names: Option<native_name_selection::Selection>,
    organization: Option<String>,
    page_index: usize,
    limit: usize,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::SqlPage<storage::ComparisonValue>, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_comparison_window(
            &request, (&names, &excluded), organization.as_deref(), page_index, limit, control,
        )
    }).await
}

#[tauri::command]
pub async fn native_daily_analysis_trends(
    app: AppHandle,
    webview: Webview,
    request: storage::DailyTrendRequest,
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::DailyTrendResult, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_trends(&request, (&names, &excluded), control)
    }).await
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
    selected_names: Option<native_name_selection::Selection>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::TimelineSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::CachedRead,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    &report_type,
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_timeline_grouped(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            grouping.as_deref(),
                        ).map_err(Into::into)
                    },
                )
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
    selected_names: Option<native_name_selection::Selection>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::OrganizationTrends, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::CachedRead,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    &report_type,
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_organization_trends_grouped(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            grouping.as_deref(),
                        ).map_err(Into::into)
                    },
                )
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_daily_filter_context(
    app: AppHandle,
    webview: Webview,
    request: storage::DailyFilterContextRequest,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::DailyFilterContext, AnalysisReadError> {
    let handle = app.clone();
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        handle.state::<storage::AppRestoreLock>().check_personal_daily_filters(store)?;
        store.analysis_daily_filter_context(&request, control)
    }).await
}

#[tauri::command]
pub async fn native_daily_source_rollup(
    app: AppHandle,
    webview: Webview,
    request: storage::DailySourceRollupRequest,
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::DailyRollupPage, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |store, control| {
        let (names, excluded) = native_name_selection::normalize_selection(None, selected_names)?;
        store.analysis_daily_source_rollup(&request, (&names, &excluded), control)
    }).await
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
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
) -> Result<storage::DailyRollupPage, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::CachedRead,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    "day",
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_daily_rollup(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            &granularity,
                            after.as_deref(),
                            limit,
                        ).map_err(Into::into)
                    },
                )
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_compare(
    app: AppHandle,
    webview: Webview,
    revision: i64,
    report_type: String,
    before_from: String,
    before_to: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<native_name_selection::Selection>,
    include_work_leaders: Option<bool>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<storage::ComparisonDashboard, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |routed_storage, control| {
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
        with_selected_work_names(
            routed_storage,
            revision,
            &report_type,
            &organizations,
            selected_name,
            selected_names,
            |analysis, scope| {
                analysis.with_read_control(control).analysis_comparison_dashboard(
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
    })
    .await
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
    selected_names: Option<native_name_selection::Selection>,
    grouping: Option<String>,
    workspace_token: Option<String>,
) -> Result<storage::WorkTrendSummary, String> {
    native_analysis_work_timelines(
        app, webview, revision, report_type, from, to, organizations, organization, vec![key],
        selected_name, selected_names, grouping, workspace_token, None,
    )
    .await
    .map_err(|error| error.to_string())?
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
    selected_names: Option<native_name_selection::Selection>,
    grouping: Option<String>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<Vec<storage::WorkTrendSummary>, AnalysisReadError> {
    if !(1..=50).contains(&keys.len()) {
        return Err("Select 1..=50 works or groups for timelines".to_owned().into());
    }
    cancellable_read(app, webview, control, workspace_token, move |routed_storage, control| {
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
        with_selected_work_names(
            routed_storage,
            revision,
            &report_type,
            &organizations,
            selected_name,
            selected_names,
            |analysis, scope| {
                analysis.with_read_control(control).analysis_work_timelines_grouped(
                    revision,
                    scope,
                    &RangeQuery { from, to },
                    organization.as_deref(),
                    &keys,
                    grouping.as_deref(),
                )
            },
        )
    })
    .await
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
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
) -> Result<storage::RankingSummary, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::CachedRead,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    &report_type,
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_ranking(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            organization.as_deref(),
                            &metric,
                            &category,
                        )
                    },
                )
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}


#[tauri::command]
pub async fn native_analysis_organizations(
    app: AppHandle,
    webview: Webview,
    revision: i64,
    report_type: String,
    from: String,
    to: String,
    organizations: Vec<String>,
    selected_name: Option<String>,
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
    control: Option<JavaScriptChannelId>,
) -> Result<Vec<storage::OrganizationSummary>, AnalysisReadError> {
    cancellable_read(app, webview, control, workspace_token, move |routed_storage, control| {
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
        with_selected_work_names(
            routed_storage,
            revision,
            &report_type,
            &organizations,
            selected_name,
            selected_names,
            |analysis, scope| {
                analysis.with_read_control(control).analysis_organization_page(
                    revision,
                    scope,
                    &RangeQuery { from, to },
                    None,
                    100,
                )
            },
        )
    })
    .await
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
    selected_names: Option<native_name_selection::Selection>,
    workspace_token: Option<String>,
) -> Result<Vec<storage::RangeValue>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::native_shared_runtime::execute(
            &app,
            workspace_token.as_deref(),
            crate::storage::shared_runtime::Access::CachedRead,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    &report_type,
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_range_page(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            organization.as_deref(),
                            after.as_deref(),
                            limit,
                        )
                    },
                )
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
    selected_names: Option<native_name_selection::Selection>,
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
                with_selected_work_names(
                    routed_storage,
                    revision,
                    &report_type,
                    &organizations,
                    selected_name,
                    selected_names,
                    |analysis, scope| {
                        analysis.analysis_export_range(
                            revision,
                            scope,
                            &RangeQuery { from, to },
                            organization.as_deref(),
                            path,
                        )
                    },
                )
            },
        )
    })
    .await
    .map_err(|error| error.to_string())?
}
