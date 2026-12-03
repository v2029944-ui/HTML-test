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

export interface IpcReadCommands {
  unified_name_options: { args: UnifiedNameOptionsArgs; result: UnifiedNameOptions };
  native_import_sheets: { args: NativeImportSheetsArgs; result: Array<NativeWorksheet> };
  native_analysis_index_page: { args: NativeAnalysisIndexPageArgs; result: NativeAnalysisProgress };
}
