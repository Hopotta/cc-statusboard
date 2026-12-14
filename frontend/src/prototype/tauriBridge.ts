import type {
  BootstrapPayload,
  ModelRateCard,
  PersistedAppSettings,
  TelemetrySnapshot,
} from "./types";
import type { PricingSyncMeta } from "./pricingSync";

export interface RefreshAck {
  generatedAt: string;
  scanDurationMs: number;
}

export interface WindowStateEvent {
  isMaximized: boolean;
}

interface GlobalTauriApi {
  core: {
    invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  };
  event: {
    listen: <T>(
      event: string,
      handler: (event: { payload: T }) => void,
    ) => Promise<() => void>;
  };
}

declare global {
  interface Window {
    __TAURI__?: GlobalTauriApi;
    __TAURI_INTERNALS__?: unknown;
  }
}

export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    (Boolean(window.__TAURI__?.core?.invoke) || Boolean(window.__TAURI_INTERNALS__))
  );
}

async function invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const api = window.__TAURI__?.core?.invoke;
  if (!api) {
    throw new Error(`Tauri runtime unavailable for command: ${cmd}`);
  }
  return api<T>(cmd, args);
}

export async function listenSnapshotUpdates(
  handler: (snapshot: TelemetrySnapshot) => void,
): Promise<() => void> {
  const listen = window.__TAURI__?.event?.listen;
  if (!listen) return () => {};
  return listen<TelemetrySnapshot>("statusboard:snapshot-updated", (ev) => {
    handler(ev.payload);
  });
}

export async function listenWindowState(
  handler: (state: WindowStateEvent) => void,
): Promise<() => void> {
  const listen = window.__TAURI__?.event?.listen;
  if (!listen) return () => {};
  return listen<WindowStateEvent>("statusboard:window-state", (ev) => {
    handler(ev.payload);
  });
}

export const tauriApi = {
  getBootstrapState: () => invoke<BootstrapPayload>("get_bootstrap_state"),
  windowReady: () => invoke<void>("window_ready"),
  triggerRefresh: () => invoke<RefreshAck | null>("trigger_refresh"),
  saveSettings: (settings: PersistedAppSettings) =>
    invoke<PersistedAppSettings>("save_settings", { settings }),
  savePricingOverride: (card: ModelRateCard) =>
    invoke<Record<string, ModelRateCard>>("save_pricing_override", { card }),
  syncRemotePricing: () =>
    invoke<{
      catalog: Record<string, ModelRateCard>;
      meta: PricingSyncMeta;
      offlineFallback: boolean;
    }>("sync_remote_pricing"),
  rebuildCache: () => invoke<RefreshAck | null>("rebuild_cache"),
  exportDiagnostics: () =>
    invoke<{ path: string; unpricedCount: number }>("export_diagnostics"),
  windowMinimize: () => invoke<void>("window_minimize"),
  windowToggleMaximize: () => invoke<boolean>("window_toggle_maximize"),
  windowClose: () => invoke<void>("window_close"),
  windowIsMaximized: () => invoke<boolean>("window_is_maximized"),
};
