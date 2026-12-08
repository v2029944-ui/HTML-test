//! Revision-bound inputs for analysis of daily reports in an activated F-32 workspace.
use super::snapshot_cache::{fill_cached_range, SnapshotSize, RANGE_KEYS};
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyDataScope {
    /// Null or omitted selects the material daily reports, including unassigned legacy days.
    pub source_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailySummaryRequest {
    pub revision: i64,
    pub data: DailyDataScope,
    pub organizations: Vec<String>,
    pub base: RangeQuery,
    pub current: RangeQuery,
}

#[derive(Debug, Serialize)]
pub struct DailySummary {
    pub revision: i64,
    pub data: DailyDataScope,
    pub base: RangeSummary,
    pub current: RangeSummary,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DailyTrendRequest {
    pub revision: i64,
    pub data: DailyDataScope,
    pub organizations: Vec<String>,
    pub range: RangeQuery,
    pub grouping: String,
    pub target: DailyTrendTarget,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DailyTrendTarget {
    Total {},
    Organizations {},
    Works { keys: Vec<String>, organization: Option<String> },
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DailyTrendResult {
    Total { timeline: TimelineSummary },
    Organizations { timelines: OrganizationTrends },
    Works { timelines: Vec<WorkTrendSummary> },
}

impl DailySummaryRequest {
    fn comparison(&self) -> ComparisonQuery {
        ComparisonQuery {
            before: self.base.clone(),
            after: self.current.clone(),
            percent: 0.,
            min_count: 0.,
            min_amount: 0.,
        }
    }
}

impl DailyDataScope {
    pub(super) fn install(&self, tx: &Connection) -> Result<(), AnalysisReadError> {
        let Some(id) = &self.source_id else { return Ok(()); };
        let known = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.report_data_sources WHERE id=?1)",
            [id],
            |row| row.get::<_, bool>(0),
        )?;
        if !known {
            return Err("Источник отчётов не найден.".into());
        }

        // Shadow only the three report inputs to the existing daily coverage and
        // range SQL. A source part has the parent report's identity, its own
        // coverage and its own original rows. These are views on a read lease.
        tx.execute_batch(
            "CREATE TEMP TABLE an_daily_source(id TEXT PRIMARY KEY) WITHOUT ROWID;
             CREATE TEMP VIEW reports AS
                SELECT r.* FROM main.reports r
                JOIN main.composed_report_days d ON d.report_id=r.id
                JOIN main.daily_report_parts p ON p.day=d.day
                JOIN temp.an_daily_source s ON s.id=p.source_id;
             CREATE TEMP VIEW analysis_reports AS
                SELECT a.report_id,a.valid,a.issue,COALESCE(json_array_length(q.issues)>0,0) AS warned
                FROM main.analysis_reports a
                JOIN main.composed_report_days d ON d.report_id=a.report_id
                CROSS JOIN temp.an_daily_source s
                LEFT JOIN main.daily_report_part_quality q ON q.day=d.day AND q.source_id=s.id;
             CREATE TEMP VIEW analysis_orgs AS
                SELECT d.report_id,o.organization AS org FROM main.composed_report_days d
                JOIN main.daily_report_part_organizations o ON o.day=d.day
                JOIN temp.an_daily_source s ON s.id=o.source_id;
             CREATE TEMP VIEW an_daily_rows AS
                SELECT d.report_id,x.row_no AS row_index,x.organization,x.work,x.count,x.amount
                FROM main.composed_report_days d
                JOIN main.daily_report_part_rows x ON x.day=d.day
                JOIN temp.an_daily_source s ON s.id=x.source_id;",
        )?;
        tx.execute("INSERT INTO temp.an_daily_source VALUES(?1)", [id])?;
        let excludes_groups: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name='an_excluded_works')",
            [],
            |row| row.get(0),
        )?;
        if excludes_groups {
            tx.execute_batch(
                "DROP VIEW temp.report_rows;
                 CREATE TEMP VIEW report_rows AS SELECT * FROM temp.an_daily_rows
                     WHERE work NOT IN (SELECT work FROM temp.an_excluded_works);",
            )?;
        } else {
            tx.execute_batch("CREATE TEMP VIEW report_rows AS SELECT * FROM temp.an_daily_rows;")?;
        }
        Ok(())
    }
}

pub(super) fn lease_object(name: &str) -> bool {
    matches!(name, "reports" | "analysis_reports" | "analysis_orgs" | "an_daily_rows" | "an_daily_source")
}

impl Storage {
    pub(crate) fn with_daily_analysis_scope<T>(
        &self,
        revision: i64,
        data: &DailyDataScope,
        organizations: &[String],
        ranges: &[&RangeQuery],
        selection: (&[String], &[String]),
        control: Option<&AnalysisReadControl>,
        read: impl FnOnce(&Analytics<'_>, &AnalysisScope) -> Result<T, AnalysisReadError>,
    ) -> Result<T, AnalysisReadError> {
        if let Some(control) = control {
            control.check()?;
        }
        if !self.parts_checkout && !self.personal_parts_read_only {
            return Err("Аналитика по источникам доступна после активации формата общей базы.".into());
        }
        if !(1..=100).contains(&organizations.len()) {
            return Err("Select 1..=100 organizations for analysis".into());
        }
        for range in ranges {
            let (first, last) = range_bounds("day", range)?;
            if (last - first).num_days() > 3660 {
                return Err("Analysis range must not exceed ten years".into());
            }
        }
        if data.source_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 128) {
            return Err("Недопустимый идентификатор источника отчётов.".into());
        }

        self.with_analysis_work_selection(
            revision, "day", organizations, selection.0, selection.1,
            |analysis, scope| {
                let analysis = Analytics {
                    daily_data: Some(data),
                    ..analysis.with_read_control(control)
                };
                let result = read(&analysis, scope);
                // An export can already have published its file. Cancellation
                // before publication is checked by the writer itself.
                if result.is_err() {
                    analysis.check_read_control()?;
                }
                result
            },
        )
    }

    pub fn analysis_daily_summary(
        &self,
        request: &DailySummaryRequest,
        names: &[String],
        excluded_groups: &[String],
        control: Option<&AnalysisReadControl>,
    ) -> Result<DailySummary, AnalysisReadError> {
        self.with_daily_analysis_scope(
            request.revision, &request.data, &request.organizations, &[&request.base, &request.current],
            (names, excluded_groups), control,
            |analysis, scope| analysis.with_cached_snapshot(
                request.revision,
                scope,
                json!(["daily_summary", request.base, request.current]),
                SnapshotSize::filled_ranges(RANGE_KEYS),
                |tx| {
                    fill_cached_range(tx, scope, &request.base, 1)?;
                    fill_cached_range(tx, scope, &request.current, 2)
                },
                |tx| Ok(DailySummary {
                    revision: request.revision,
                    data: request.data.clone(),
                    base: range_summary(tx, scope, 1)?,
                    current: range_summary(tx, scope, 2)?,
                }),
            ),
        )
    }

    pub fn analysis_daily_structure(
        &self,
        request: &DailySummaryRequest,
        selection: (&[String], &[String]),
        metric: &str,
        limit: usize,
        control: Option<&AnalysisReadControl>,
    ) -> Result<Value, AnalysisReadError> {
        let current = ChangeQuery {
            method: "range".into(),
            from: request.current.from.clone(),
            to: request.current.to.clone(),
            percent: 0.,
            min_count: 0.,
            min_amount: 0.,
        };
        self.with_daily_analysis_scope(
            request.revision, &request.data, &request.organizations, &[&request.base, &request.current],
            selection, control,
            |analysis, scope| Ok(analysis.advanced_composition_limit(
                request.revision, scope, &current, Some("day"), &request.base, "structure", metric, None, limit,
            )?),
        )
    }

    pub fn analysis_daily_comparison(
        &self,
        request: &DailySummaryRequest,
        selection: (&[String], &[String]),
        include_work_leaders: bool,
        control: Option<&AnalysisReadControl>,
    ) -> Result<ComparisonDashboard, AnalysisReadError> {
        self.with_daily_analysis_scope(
            request.revision, &request.data, &request.organizations, &[&request.base, &request.current],
            selection, control,
            |analysis, scope| analysis.analysis_comparison_dashboard(
                request.revision, scope, &request.comparison(), include_work_leaders,
            ),
        )
    }

    pub fn analysis_daily_comparison_window(
        &self,
        request: &DailySummaryRequest,
        selection: (&[String], &[String]),
        organization: Option<&str>,
        page_index: usize,
        limit: usize,
        control: Option<&AnalysisReadControl>,
    ) -> Result<SqlPage<ComparisonValue>, AnalysisReadError> {
        if !(1..=50).contains(&limit) {
            return Err("Comparison page must contain 1..=50 rows".into());
        }
        self.with_daily_analysis_scope(
            request.revision, &request.data, &request.organizations, &[&request.base, &request.current],
            selection, control,
            |analysis, scope| analysis.analysis_comparison_window(
                request.revision, scope, &request.comparison(), organization, page_index, limit,
            ),
        )
    }

    pub fn analysis_daily_trends(
        &self,
        request: &DailyTrendRequest,
        selection: (&[String], &[String]),
        control: Option<&AnalysisReadControl>,
    ) -> Result<DailyTrendResult, AnalysisReadError> {
        if !matches!(request.grouping.as_str(), "day" | "week" | "month" | "year") {
            return Err("Invalid daily analysis grouping".into());
        }
        self.with_daily_analysis_scope(
            request.revision, &request.data, &request.organizations, &[&request.range],
            selection, control,
            |analysis, scope| {
                let revision = request.revision;
                let range = &request.range;
                let grouping = Some(request.grouping.as_str());
                Ok(match &request.target {
                    DailyTrendTarget::Total {} => DailyTrendResult::Total {
                        timeline: analysis.analysis_timeline_grouped(revision, scope, range, grouping)?,
                    },
                    DailyTrendTarget::Organizations {} => DailyTrendResult::Organizations {
                        timelines: analysis.analysis_organization_trends_grouped(revision, scope, range, grouping)?,
                    },
                    DailyTrendTarget::Works { keys, organization } => DailyTrendResult::Works {
                        timelines: analysis.analysis_work_timelines_grouped(
                            revision, scope, range, organization.as_deref(), keys, grouping,
                        )?,
                    },
                })
            },
        )
    }
}
