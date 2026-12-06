//! Bounded analysis API; no GUI commands. See storage-core/ANALYTICS.md.
use super::csv_export::{csv_record, export, Cell};
use super::read_model::{check_metadata_bounds, check_revision, ReportPeriodIndex};
use super::*;
use super::analysis_connection::AnalysisConnection;
use chrono::{Datelike, Duration, Months};
use rusqlite::OptionalExtension;
use std::io::Write;

// SQLite counts Sunday as zero. Subtract the offset from Monday while
// preserving NULL. Compose with fixed column names at compile time so the
// report queries keep their ordinary SQLite date expressions.
macro_rules! sql_week_start {
    ($column:literal) => {
        concat!("date(", $column, ", '-' || ((CAST(strftime('%w',", $column,
                ") AS INTEGER)+6)%7) || ' days')")
    };
}

macro_rules! sql_timeline_bucket {
    ($column:literal) => {
        concat!("CASE ?1 WHEN 1 THEN substr(", $column, ",1,7) WHEN 2 THEN ",
                sql_week_start!($column), " WHEN 3 THEN substr(", $column,
                ",1,4)||'-01-01' ELSE ", $column, " END")
    };
}

#[path = "presentation/advanced_analysis.rs"]
mod advanced_analysis;
pub use advanced_analysis::*;
#[path = "presentation/analysis_presentation.rs"]
mod analysis_presentation;
#[path = "presentation/reference_trend_csv.rs"]
mod reference_trend_csv;
pub use reference_trend_csv::*;
#[path = "presentation/reference_changes.rs"]
mod reference_changes;
pub use reference_changes::*;
#[path = "presentation/unified_analytics.rs"]
mod unified_analytics;
pub use unified_analytics::*;
#[path = "presentation/reference_detail_csv.rs"]
mod reference_detail_csv;
pub use reference_detail_csv::*;
#[path = "presentation/unified_group_audit.rs"]
mod unified_group_audit;
pub use unified_group_audit::*;
#[path = "presentation/analysis_coverage.rs"]
mod analysis_coverage;
pub use analysis_coverage::*;
const BOUND: usize = 65536;
#[path = "index.rs"]
mod index;
pub(super) use index::{index_analysis_report_in, rebuild_settings_index};
#[path = "workspace.rs"]
mod workspace;
#[path = "snapshot_cache.rs"]
mod snapshot_cache;
#[cfg(test)]
#[path = "tests/snapshot_cache.rs"]
mod snapshot_cache_tests;
#[path = "temporary_filters.rs"]
mod temporary_filters;
#[path = "daily_filter_context.rs"]
mod daily_filter_context;
pub use daily_filter_context::*;
#[path = "daily_source.rs"]
mod daily_source;
pub use daily_source::{DailyDataScope, DailySummary, DailySummaryRequest, DailyTrendRequest, DailyTrendResult, DailyTrendTarget};
#[path = "ranges.rs"]
mod ranges;
#[path = "trends.rs"]
mod trends;
#[path = "changes.rs"]
mod changes;
#[path = "comparison.rs"]
mod comparison;
#[path = "csv.rs"]
mod csv;

pub use changes::{AverageChange, AverageFlags, ChangeCursor, ChangeMeasure, ChangePair, ChangePairCursor, ChangeQuery, ChangeValue, ChangesSummary};
pub use comparison::{ComparisonDashboard, ComparisonQuery, ComparisonSummary, ComparisonValue, DivisionPeriodChange, OrganizationComparisonRanges};
pub use index::{AnalysisNameOption, AnalysisNameOptions};
pub use ranges::{AnalysisIssue, IssueCursor, MissingPeriod, OrganizationSummary, RangeSummary, RangeValue, RankingSummary};
pub use trends::{DailyRollupPage, DailyRollupPoint, OrganizationTrendPoint, OrganizationTrendSeries, OrganizationTrends, TimelinePoint, TimelineSummary, WorkTrendSummary};

use changes::{average_change, change_value, changes_summary, fill_changes, finish_changes, measure, status, status_with_observed_amounts, thresholds};
use comparison::{comparison, comparison_value};
use csv::{change_csv, changes_csv_header, write_changes_rows};
pub(super) use index::initialize;
#[cfg(test)]
pub(super) use workspace::CONFLICT_SQL;
use index::filter_check;
use ranges::{org_check, range_summary};
use trends::{fill_timeline_report_buckets, timeline_grouping, timeline_point_limit, TIMELINE_BUCKET_TOTALS};
use workspace::{complete, count_sql, create_name_catalog, fill_range, observed_reports, selected_organization_count, validate_numbers, workspace};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisScope {
    pub report_type: String,
    pub organizations: String,
    pub names: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RangeQuery {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Serialize)]
pub struct AnalysisTotals {
    pub count: Option<f64>,
    pub amount: Option<f64>,
    pub average: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_average_quantity: Option<f64>,
}

/// Runs analytical reads against the storage's revision and filter handles.
pub(crate) struct Analytics<'a> {
    database: &'a dyn AnalysisDatabase,
    control: Option<&'a AnalysisReadControl>,
    daily_data: Option<&'a DailyDataScope>,
}

trait AnalysisDatabase {
    fn connect(&self) -> Result<AnalysisConnection<'_>, String> {
        self.connect_with_control(None)
    }

    fn connect_with_control(&self, control: Option<&AnalysisReadControl>) -> Result<AnalysisConnection<'_>, String>;
    fn connect_snapshot(&self, control: Option<&AnalysisReadControl>) -> Result<AnalysisConnection<'_>, AnalysisReadError>;
}

impl AnalysisDatabase for Storage {
    fn connect_with_control(&self, control: Option<&AnalysisReadControl>) -> Result<AnalysisConnection<'_>, String> {
        self.connect_analysis_with(control, || self.connect())
    }

    fn connect_snapshot(&self, control: Option<&AnalysisReadControl>) -> Result<AnalysisConnection<'_>, AnalysisReadError> {
        self.connect_analysis_snapshot(control)
    }
}

impl Storage {
    fn analysis(&self) -> Analytics<'_> {
        Analytics { database: self, control: None, daily_data: None }
    }
}

impl Analytics<'_> {
    pub(crate) fn with_read_control<'a>(&'a self, control: Option<&'a AnalysisReadControl>) -> Analytics<'a> {
        Analytics { database: self.database, control, daily_data: self.daily_data }
    }

    fn check_read_control(&self) -> Result<(), AnalysisReadError> {
        self.control.map_or(Ok(()), AnalysisReadControl::check)
    }

    fn with_snapshot<T, E: From<AnalysisReadError> + From<String>>(
        &self,
        revision: i64,
        scope: &AnalysisScope,
        read: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut connection = self.database.connect_with_control(self.control)?;
        let transaction = connection.transaction().map_err(AnalysisReadError::from)?;
        self.prepare_read_scope(&transaction, revision, scope)?;
        read(&transaction)
    }

    fn prepare_read_scope(&self, transaction: &Connection, revision: i64, scope: &AnalysisScope) -> Result<(), AnalysisReadError> {
        if let Some(data) = self.daily_data {
            super::read_model::check_analysis_revision(transaction, revision)?;
            data.install(transaction)?;
        }
        workspace(transaction, revision, scope)?;
        Ok(())
    }
}

fn bounded(s: &str) -> Result<(), String> {
    if s.len() > BOUND {
        Err("Analysis label/cursor exceeds 64 KiB".into())
    } else {
        Ok(())
    }
}
fn key_bound(s: &str) -> Result<(), String> {
    if s.len() > BOUND + 7 {
        Err("Analysis key cursor exceeds 64 KiB plus generated prefix".into())
    } else {
        Ok(())
    }
}
fn cap(n: usize) -> Result<i64, String> {
    if (1..=500).contains(&n) {
        Ok(n as i64)
    } else {
        Err("Analysis page/batch limit must be 1..=500".into())
    }
}
fn finite(n: f64) -> Result<f64, String> {
    if n.is_finite() {
        Ok(n)
    } else {
        Err("Analysis numeric overflow".into())
    }
}
// Report coverage and monetary completeness are independent. An absent work in
// a covered report is zero, while a present row can have an unknown amount.
fn totals(count: f64, amount: Option<f64>, complete: bool) -> Result<AnalysisTotals, String> {
    finite(count)?;
    amount.map(finite).transpose()?;
    Ok(AnalysisTotals {
        count: complete.then_some(count),
        partial_average_quantity: None,
        amount: if complete { amount } else { None },
        average: if complete && count > 0. {
            amount.map(|amount| finite(amount / count)).transpose()?
        } else {
            None
        },
    })
}
// Partial absolute amounts only sum the known cells.
fn observed_totals(count: f64, amount: Option<f64>, known_amount: Option<f64>, observed: bool) -> Result<AnalysisTotals, String> {
    let mut result = totals(count, amount, observed)?;
    if observed && amount.is_none() {
        result.amount = known_amount.map(finite).transpose()?;
    }
    Ok(result)
}
// Quantities are comparable for the same original work and report format.
// Identity and quantity are both based on the rows with a known amount. At
// each rollup, ignore groups without paired rows and reject mixed identities.
fn paired_observed_totals(
    count: f64,
    amount: Option<f64>,
    known_amount: Option<f64>,
    paired_count: Option<f64>,
    observed: bool,
) -> Result<AnalysisTotals, String> {
    let mut result = observed_totals(count, amount, known_amount, observed)?;
    if observed && amount.is_none() {
        let denominator = paired_count.map(finite).transpose()?.filter(|count| *count > 0.);
        if let Some((sum, quantity)) = result.amount.zip(denominator) {
            result.average = Some(finite(sum / quantity)?);
            result.partial_average_quantity = Some(quantity);
        }
    }
    Ok(result)
}
fn comparable_averages(
    base: &AnalysisTotals,
    current: &AnalysisTotals,
    same_work: bool,
) -> Option<(f64, f64)> {
    let partial = base.partial_average_quantity.is_some() || current.partial_average_quantity.is_some();
    base.average.zip(current.average).filter(|_| !partial || same_work)
}

fn same_priced_sample(c: &Connection, rows_sql: &str) -> rusqlite::Result<bool> {
    // Each caller supplies trusted SQL for the priced (slot,org,name) rows.
    c.query_row(
        &format!("WITH priced AS ({rows_sql})
         SELECT count(DISTINCT name)=1 AND count(name)=count(*) AND NOT EXISTS (
             SELECT 1 FROM priced a LEFT JOIN priced b ON a.slot<>b.slot AND a.org=b.org AND a.name=b.name
             WHERE b.slot IS NULL
         ) FROM priced"),
        [], |row| row.get(0),
    )
}

fn observed_average_change(before: &RangeSummary, after: &RangeSummary, threshold: f64) -> Result<AverageChange, String> {
    let base = &before.available_total;
    let current = &after.available_total;
    average_change(base.average, current.average, threshold)
}
fn date(s: &str) -> Result<NaiveDate, String> {
    if !valid_date(s) {
        return Err("Invalid analysis date".into());
    }
    NaiveDate::parse_from_str(s, "%Y-%m-%d").map_err(err)
}
fn shift(kind: &str, d: NaiveDate, n: i32) -> Result<NaiveDate, String> {
    let out = if kind == "month" {
        if n >= 0 {
            d.checked_add_months(Months::new(n as u32))
        } else {
            d.checked_sub_months(Months::new(n.unsigned_abs()))
        }
    } else {
        d.checked_add_signed(Duration::days(
            i64::from(n) * if kind == "week" { 7 } else { 1 },
        ))
    };
    out.filter(|d| (0..=9999).contains(&d.year()))
        .ok_or_else(|| "Analysis period exceeds supported calendar".into())
}
fn end(kind: &str, start: NaiveDate) -> Result<NaiveDate, String> {
    if kind == "month" {
        shift(kind, start, 1)?
            .checked_sub_signed(Duration::days(1))
            .ok_or("Invalid period end".into())
    } else {
        start
            .checked_add_signed(Duration::days(if kind == "week" { 6 } else { 0 }))
            .ok_or("Invalid period end".into())
    }
}
fn valid_bounds(kind: &str, start: &str, stop: &str) -> bool {
    date(start)
        .and_then(|d| {
            if kind == "month" && d.day() != 1 {
                return Err("month start".into());
            }
            Ok(end(kind, d)?.to_string() == stop)
        })
        .unwrap_or(false)
}
fn range_bounds(kind: &str, q: &RangeQuery) -> Result<(NaiveDate, NaiveDate), String> {
    let a = date(&q.from)?;
    let b = date(&q.to)?;
    if a > b
        || !REPORT_TYPES.contains(&kind)
        || (kind == "month" && (a.day() != 1 || b.day() != 1))
        || (kind == "week" && (b - a).num_days() % 7 != 0)
    {
        return Err(
            "Invalid analysis range: endpoints must be period starts in one exact sequence".into(),
        );
    }
    Ok((a, b))
}
