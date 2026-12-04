// Generated from Rust by npm run generate:ipc.

export interface UnifiedNameOptionsArgs {
  revision: number;
  search: string;
  after?: string | null;
  limit: number;
  pageIndex?: number | null;
  selectedKeys?: Array<string> | null;
  allSeries?: boolean | null;
  parentKey?: string | null;
  workPicker?: boolean | null;
  excludedGroupKeys?: Array<string> | null;
  workspaceToken?: string | null;
}

export interface NativeImportSheetsArgs {
  source: string;
  rule?: Rule | null;
  workspaceToken?: string | null;
}

export interface NativeAnalysisIndexPageArgs {
  revision: number;
  reportType: string;
  after?: NativeReportCursor | null;
  limit: number;
  workspaceToken?: string | null;
}

export interface NativeDeleteReportArgs {
  revision: number;
  id: string;
  workspaceToken?: string | null;
}

export interface UnifiedClearReportsArgs {
  revision: number;
  workspaceToken?: string | null;
}

export interface UnifiedReportDeletionCountArgs {
  revision: number;
  scope: UnifiedReportDeletion;
  workspaceToken?: string | null;
}

export interface UnifiedDeleteReportsArgs {
  revision: number;
  scope: UnifiedReportDeletion;
  confirmedCount: number;
  workspaceToken?: string | null;
}

export interface NativeFolderImportSessionArgs {
  enabled: boolean;
  workspaceToken?: string | null;
}

export interface NativeFolderImportPreviewArgs {
  request: FolderImportRequest;
  workspaceToken?: string | null;
}

export interface NativeFolderImportApplyArgs {
  request: FolderImportRequest;
  reviewToken: string;
  workspaceToken?: string | null;
}

export interface NativeBackupSqliteArgs {
  destination: string;
  workspaceToken?: string | null;
}

export interface NativeRestorePendingArgs {
  workspaceToken?: string | null;
}

export interface NativeRestorePreviewArgs {
  source: string;
  workspaceToken?: string | null;
}

export interface NativeRestoreCopyArgs {
  source: string;
  verification: string;
  destination: string;
  workspaceToken?: string | null;
}

export interface NativeRestoreScheduleArgs {
  source: string;
  verification: string;
  revision?: number | null;
  workspaceToken?: string | null;
}

export interface NativeRestoreCancelArgs {
  workspaceToken?: string | null;
}

export interface UnifiedNameOption {
  key: string;
  name: string;
  kind: string;
  ancestor_keys?: Array<string>;
  has_children?: boolean;
}

export interface UnifiedWorkCounts {
  selected: number;
  total: number;
}

export interface UnifiedNameOptions {
  has_omitted_names: boolean;
  rows: Array<UnifiedNameOption>;
  next: string | null;
  total_rows: number;
  work_counts?: UnifiedWorkCounts;
}

export interface SheetMapping {
  workCol: number;
  headerRow: number;
  firstDayCol: number;
  totalCountCol?: number | null;
  totalAmountCol?: number | null;
}

export interface Rule {
  type: string;
  start: string;
  sheet?: string;
  format?: string;
  year?: number;
  sheets?: Array<string>;
  mappings?: Record<string, SheetMapping>;
}

export interface NativeWorksheet {
  name: string;
  component: string;
  dailyWide?: boolean;
  layout: string | null;
  classicDaily: boolean;
}

export interface NativeReportCursor {
  start: string;
  id: string;
}

export interface NativeAnalysisProgress {
  processed: number;
  next: NativeReportCursor | null;
  done: boolean;
}

export interface ManagementReceipt {
  revision: number;
  deleted: number;
  cleanup_error: string | null;
}

export interface RestorePreview {
  reportCount: number;
  bytes: number;
  verification: string;
}

export interface ScheduledRestore {
  reportCount: number;
  restartRequired: boolean;
}

export interface FolderImportRequest {
  session: string;
  folder: string;
  revision: number;
  name: string;
  signature: string;
}

export interface ImportReceipt {
  operation_id: string;
  revision: number;
  reports: number;
  rows: number;
  replaced: number;
}

export interface ImportCounts {
  new_reports: number;
  replacements: number;
  cross_type_overlaps: number;
}

export interface QualityCounts {
  reports: number;
  rows: number;
  issues: number;
  invalid: number;
  skipped: number;
  mismatches: number;
  other_notices: number;
  controls: number;
  mismatch_reports: number;
  source_issues: number;
  relevant_source_issues: number;
  deferred_source_issues: number;
}

export interface SourceDiagnostics {
  issues: number;
  relevant: number;
  deferred: number;
  sha256: string;
}

export interface NativePeriodRange {
  kind: string;
  from: string;
  to: string;
  mixedWeekStarts?: boolean;
}

export interface NativeReportSample {
  id: string;
  kind: string;
  start: string;
  end: string;
  rows: number;
  issues: number;
}

export interface NativeWideReview {
  reviewToken: string;
  sourceName: string;
  sourceHash: string;
  revision: number;
  reportCount: number;
  periodRange: NativePeriodRange | null;
  rowCount: number;
  processedCellCount: number;
  catalogEntries: number;
  conflicts: ImportCounts;
  quality: QualityCounts;
  diagnostics: SourceDiagnostics;
  qualityPeriodMonths: Record<string, number>;
  qualityPeriodsPartial: boolean;
  sampleReports: Array<NativeReportSample>;
  sampleReportIssues: Array<unknown>;
  sampleSourceIssues: unknown;
}

export type UnifiedReportDeletion =
  | { kind: 'selected'; ids: Array<string> }
  | { kind: 'period'; from: string; to: string };

export interface IpcCommands {
  unified_name_options: { args: UnifiedNameOptionsArgs; result: UnifiedNameOptions };
  native_import_sheets: { args: NativeImportSheetsArgs; result: Array<NativeWorksheet> };
  native_analysis_index_page: { args: NativeAnalysisIndexPageArgs; result: NativeAnalysisProgress };
  native_delete_report: { args: NativeDeleteReportArgs; result: ManagementReceipt };
  unified_clear_reports: { args: UnifiedClearReportsArgs; result: ManagementReceipt };
  unified_report_deletion_count: { args: UnifiedReportDeletionCountArgs; result: number };
  unified_delete_reports: { args: UnifiedDeleteReportsArgs; result: ManagementReceipt };
  native_folder_import_session: { args: NativeFolderImportSessionArgs; result: string | null };
  native_folder_import_preview: { args: NativeFolderImportPreviewArgs; result: NativeWideReview };
  native_folder_import_apply: { args: NativeFolderImportApplyArgs; result: ImportReceipt };
  native_backup_sqlite: { args: NativeBackupSqliteArgs; result: number };
  native_restore_pending: { args: NativeRestorePendingArgs; result: boolean };
  native_restore_preview: { args: NativeRestorePreviewArgs; result: RestorePreview };
  native_restore_copy: { args: NativeRestoreCopyArgs; result: RestorePreview };
  native_restore_schedule: { args: NativeRestoreScheduleArgs; result: ScheduledRestore };
  native_restore_cancel: { args: NativeRestoreCancelArgs; result: boolean };
}
