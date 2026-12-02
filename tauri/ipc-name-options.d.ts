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
