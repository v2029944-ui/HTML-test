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
    matches!(name, "reports" | "analysis_orgs" | "an_daily_rows" | "an_daily_source")
}

impl Storage {
    pub fn analysis_daily_summary(
        &self,
        request: &DailySummaryRequest,
        names: &[String],
        excluded_groups: &[String],
        control: Option<&AnalysisReadControl>,
    ) -> Result<DailySummary, AnalysisReadError> {
        if let Some(control) = control {
            control.check()?;
        }
        if !self.parts_checkout {
            return Err("Аналитика по источникам доступна после активации формата общей базы.".into());
        }
        if !(1..=100).contains(&request.organizations.len()) {
            return Err("Select 1..=100 organizations for analysis".into());
        }
        for range in [&request.base, &request.current] {
            let (first, last) = range_bounds("day", range)?;
            if (last - first).num_days() > 3660 {
                return Err("Analysis range must not exceed ten years".into());
            }
        }
        if request.data.source_id.as_ref().is_some_and(|id| id.is_empty() || id.len() > 128) {
            return Err("Недопустимый идентификатор источника отчётов.".into());
        }

        self.with_analysis_work_selection(
            request.revision, "day", &request.organizations, names, excluded_groups,
            |analysis, scope| {
                let analysis = Analytics {
                    daily_data: Some(&request.data),
                    ..analysis.with_read_control(control)
                };
                let result = analysis.with_cached_snapshot(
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
                );
                analysis.check_read_control()?;
                result
            },
        )
    }
}
