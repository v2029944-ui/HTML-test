interface Window {
  // The host APIs are dynamic. Checked reads use the generated IPC contract.
  __TAURI__?: any;
  sharedWorkspace?: {
    state?: { workspace_token: string } | null;
    invoke(command: string, args: object): Promise<any>;
  };
  tauriOperations: { saves: number; reads: number; updating: boolean };
  desktopAPI: object;
}
