import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AGENT_PROFILES,
  DATA_DATE_BOUNDS,
  INITIAL_RATE_CATALOG,
  SAMPLE_SESSIONS,
  computeDataset,
} from "./prototype/mockData";
import { computeDatasetFromSnapshot } from "./prototype/datasetEngine";
import {
  getInitialPricingSyncMeta,
  isDailySyncDue,
  loadStoredPricingCache,
  syncRemotePricingCatalog,
  type PricingSyncMeta,
} from "./prototype/pricingSync";
import { isTauriRuntime, listenSnapshotUpdates, tauriApi } from "./prototype/tauriBridge";
import { getDict, type Locale } from "./prototype/i18n";
import type {
  AgentId,
  AgentProfile,
  CustomDateRange,
  ModelRateCard,
  PersistedAppSettings,
  PrototypeScheme,
  RefreshSettings,
  ResolvedTheme,
  TelemetrySnapshot,
  ThemePreference,
  TimeRange,
  WindowFrameMode,
} from "./prototype/types";
import {
  RefreshIcon,
  WinCloseIcon,
  WinMaximizeIcon,
  WinMinimizeIcon,
} from "./prototype/icons";
import { ErrorBoundary } from "./prototype/components/ErrorBoundary";
import { PricingOverrideDrawer } from "./prototype/components/Drawers";
import { SettingsModal } from "./prototype/components/SettingsModal";
import { SchemeA } from "./prototype/schemes/SchemeA";
import { SchemeB } from "./prototype/schemes/SchemeB";
import { SchemeC } from "./prototype/schemes/SchemeC";

const DEFAULT_CONNECTED_IDS = AGENT_PROFILES.filter(
  (a) => a.state !== "not_detected",
).map((a) => a.id);

function useSystemTheme(): ResolvedTheme {
  const [sys, setSys] = useState<ResolvedTheme>(() =>
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
      ? "dark"
      : "light",
  );

  useEffect(() => {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const listener = (e: MediaQueryListEvent) => setSys(e.matches ? "dark" : "light");
    mq.addEventListener("change", listener);
    return () => mq.removeEventListener("change", listener);
  }, []);

  return sys;
}

function StatusboardShell() {
  const inTauri = useMemo(() => isTauriRuntime(), []);
  const systemTheme = useSystemTheme();
  const [locale, setLocale] = useState<Locale>("zh-CN");
  const t = useMemo(() => getDict(locale), [locale]);

  const [themePref, setThemePref] = useState<ThemePreference>("system");
  const resolvedTheme: ResolvedTheme = themePref === "system" ? systemTheme : themePref;

  const [scheme, setScheme] = useState<PrototypeScheme>("B");
  const [frameMode, setFrameMode] = useState<WindowFrameMode>("win10_composited");
  const [isMaximized, setIsMaximized] = useState(false);

  const [liveSnapshot, setLiveSnapshot] = useState<TelemetrySnapshot | null>(null);
  const [range, setRange] = useState<TimeRange>("90d");
  const [customRange, setCustomRange] = useState<CustomDateRange>({
    start: "2026-11-15",
    end: DATA_DATE_BOUNDS.max,
  });

  const activeAgents: AgentProfile[] = useMemo(
    () => (liveSnapshot ? liveSnapshot.agents : AGENT_PROFILES),
    [liveSnapshot],
  );

  const connectedAgentIds = useMemo(() => {
    const list = activeAgents
      .filter((a) => a.state !== "not_detected")
      .map((a) => a.id);
    return list.length > 0 ? list : activeAgents.map((a) => a.id);
  }, [activeAgents]);

  const [selectedAgents, setSelectedAgents] = useState<Set<AgentId>>(
    () => new Set<AgentId>(DEFAULT_CONNECTED_IDS),
  );
  const initializedAgentsRef = useRef(false);

  const [projectFilter, setProjectFilter] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<Record<string, ModelRateCard>>(() => {
    const cached = loadStoredPricingCache();
    return cached ? { ...INITIAL_RATE_CATALOG, ...cached.remoteRates } : INITIAL_RATE_CATALOG;
  });
  const [pricingSyncMeta, setPricingSyncMeta] = useState<PricingSyncMeta>(getInitialPricingSyncMeta);
  const [pricingSyncing, setPricingSyncing] = useState(false);
  const [pricingModelId, setPricingModelId] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const [refreshSettings, setRefreshSettings] = useState<RefreshSettings>({
    mode: "smart",
    intervalSeconds: 5,
    trayEcoMode: true,
    autostart: false,
    closeBehavior: "tray",
    approxUsdPrefix: true,
    autoDailyPricingSync: true,
    customPaths: {},
  });

  const bootstrappedRef = useRef(false);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", resolvedTheme);
    document.documentElement.lang = locale;
    if (inTauri) {
      document.documentElement.setAttribute("data-tauri", "true");
    }
  }, [resolvedTheme, locale, inTauri]);

  const showToast = useCallback((message: string) => {
    setToast(message);
  }, []);

  useEffect(() => {
    if (!toast) return;
    const timer = window.setTimeout(() => setToast(null), 3200);
    return () => window.clearTimeout(timer);
  }, [toast]);

  // Bootstrap native Tauri v2 state (<300ms cache-first) & subscribe to background scan updates
  useEffect(() => {
    if (!inTauri) return;
    let unlisten: (() => void) | null = null;
    let cancelled = false;

    const applySnapshot = (snap: TelemetrySnapshot) => {
      if (cancelled) return;
      setLiveSnapshot(snap);
      if (!initializedAgentsRef.current) {
        initializedAgentsRef.current = true;
        const connected = snap.agents
          .filter((a) => a.state !== "not_detected")
          .map((a) => a.id);
        if (connected.length > 0) {
          setSelectedAgents(new Set<AgentId>(connected));
        }
      }
      if (snap.maxDate) {
        setCustomRange((prev) => ({
          start: prev.start <= snap.maxDate ? prev.start : snap.minDate,
          end: snap.maxDate,
        }));
      }
    };

    void (async () => {
      try {
        unlisten = await listenSnapshotUpdates((snap) => {
          setRefreshing(false);
          applySnapshot(snap);
        });
        const boot = await tauriApi.getBootstrapState();
        if (cancelled) return;
        setFrameMode(boot.frameMode);
        setLocale(boot.settings.locale === "en-US" ? "en-US" : "zh-CN");
        setScheme(boot.settings.scheme);
        setThemePref(boot.settings.theme);
        setRefreshSettings({
          mode: boot.settings.mode,
          intervalSeconds: boot.settings.intervalSeconds,
          trayEcoMode: boot.settings.trayEcoMode,
          autostart: boot.settings.autostart,
          closeBehavior: boot.settings.closeBehavior,
          approxUsdPrefix: boot.settings.approxUsdPrefix,
          autoDailyPricingSync: boot.settings.autoDailyPricingSync,
          customPaths: boot.settings.customPaths ?? {},
        });
        if (Object.keys(boot.catalog).length > 0) {
          setCatalog(boot.catalog);
        }
        setPricingSyncMeta(boot.pricingSyncMeta);
        if (boot.snapshot) {
          applySnapshot(boot.snapshot);
        } else {
          setRefreshing(true);
        }
        const maxState = await tauriApi.windowIsMaximized();
        if (!cancelled) setIsMaximized(maxState);
        bootstrappedRef.current = true;
      } catch (err) {
        console.error("Bootstrap IPC failed:", err);
      }
    })();

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, [inTauri]);

  // Persist user settings atomically whenever changed in Tauri mode
  const persistSettings = useCallback(
    (next: {
      locale?: Locale;
      scheme?: PrototypeScheme;
      theme?: ThemePreference;
      refresh?: RefreshSettings;
    }) => {
      if (!inTauri || !bootstrappedRef.current) return;
      const merged: PersistedAppSettings = {
        schemaVersion: 2,
        locale: next.locale ?? locale,
        scheme: next.scheme ?? scheme,
        theme: next.theme ?? themePref,
        ...(next.refresh ?? refreshSettings),
      };
      void tauriApi.saveSettings(merged).catch((err) => {
        console.error("Failed persisting settings:", err);
      });
    },
    [inTauri, locale, scheme, themePref, refreshSettings],
  );

  const handleLocaleChange = useCallback(
    (next: Locale) => {
      setLocale(next);
      persistSettings({ locale: next });
    },
    [persistSettings],
  );

  const handleSchemeChange = useCallback(
    (next: PrototypeScheme) => {
      setScheme(next);
      persistSettings({ scheme: next });
    },
    [persistSettings],
  );

  const handleThemeChange = useCallback(
    (next: ThemePreference) => {
      setThemePref(next);
      persistSettings({ theme: next });
    },
    [persistSettings],
  );

  const handleRefreshSettingsChange = useCallback(
    (next: RefreshSettings) => {
      setRefreshSettings(next);
      persistSettings({ refresh: next });
    },
    [persistSettings],
  );

  const triggerSync = useCallback(async () => {
    setRefreshing(true);
    if (inTauri) {
      try {
        const snap = await tauriApi.triggerRefresh();
        if (snap) setLiveSnapshot(snap);
        showToast(t.syncDoneToast);
      } catch (err) {
        showToast(String(err));
      } finally {
        setRefreshing(false);
      }
      return;
    }
    window.setTimeout(() => {
      setRefreshing(false);
      showToast(t.syncDoneToast);
    }, 320);
  }, [inTauri, showToast, t.syncDoneToast]);

  const handleSyncPricing = useCallback(
    async (silent = false) => {
      setPricingSyncing(true);
      try {
        if (inTauri) {
          const res = await tauriApi.syncRemotePricing();
          setCatalog(res.catalog);
          setPricingSyncMeta(res.meta);
          if (!silent) {
            showToast(res.offlineFallback ? t.priceOfflineToast : t.priceUpdateToast);
          }
          return;
        }
        const res = await syncRemotePricingCatalog(catalog);
        setCatalog(res.catalog);
        setPricingSyncMeta(res.meta);
        if (!silent) {
          showToast(res.offlineFallback ? t.priceOfflineToast : t.priceUpdateToast);
        }
      } finally {
        setPricingSyncing(false);
      }
    },
    [inTauri, catalog, showToast, t.priceOfflineToast, t.priceUpdateToast],
  );

  // Daily automatic pricing catalog sync (once per 24h when enabled)
  useEffect(() => {
    if (!refreshSettings.autoDailyPricingSync) return;
    if (isDailySyncDue(pricingSyncMeta)) {
      void handleSyncPricing(true);
    }
    const timer = window.setInterval(() => {
      if (isDailySyncDue(pricingSyncMeta)) {
        void handleSyncPricing(true);
      }
    }, 60 * 60 * 1000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [refreshSettings.autoDailyPricingSync]);

  // Global desktop keyboard shortcuts
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "r") {
        e.preventDefault();
        void triggerSync();
      } else if ((e.ctrlKey || e.metaKey) && e.key === ",") {
        e.preventDefault();
        setSettingsOpen((v) => !v);
      } else if (e.altKey && e.key === "1") {
        e.preventDefault();
        handleSchemeChange("A");
      } else if (e.altKey && e.key === "2") {
        e.preventDefault();
        handleSchemeChange("B");
      } else if (e.altKey && e.key === "3") {
        e.preventDefault();
        handleSchemeChange("C");
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [triggerSync, handleSchemeChange]);

  const dataset = useMemo(() => {
    if (liveSnapshot) {
      return computeDatasetFromSnapshot(
        liveSnapshot,
        selectedAgents,
        range,
        catalog,
        scheme === "C" ? projectFilter : null,
        customRange,
      );
    }
    return computeDataset(
      selectedAgents,
      range,
      catalog,
      scheme === "C" ? projectFilter : null,
      customRange,
    );
  }, [liveSnapshot, selectedAgents, range, catalog, scheme, projectFilter, customRange]);

  const handleToggleAgent = useCallback((id: AgentId) => {
    setSelectedAgents((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        if (next.size > 1) next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  }, []);

  const handleSelectAllAgents = useCallback(() => {
    setSelectedAgents(new Set<AgentId>(connectedAgentIds));
  }, [connectedAgentIds]);

  const handleFocusSingleAgent = useCallback((id: AgentId) => {
    setSelectedAgents(new Set<AgentId>([id]));
  }, []);

  const handleSavePricing = useCallback(
    async (modelId: string, next: ModelRateCard) => {
      if (inTauri) {
        try {
          const updated = await tauriApi.savePricingOverride(next);
          setCatalog(updated);
          showToast(`${modelId} · ${t.pricingSavedToast}`);
          return;
        } catch (err) {
          showToast(String(err));
          return;
        }
      }
      setCatalog((prev) => ({ ...prev, [modelId]: next }));
      showToast(`${modelId} · ${t.pricingSavedToast}`);
    },
    [inTauri, showToast, t.pricingSavedToast],
  );

  const handleRebuildCache = useCallback(async () => {
    if (!inTauri) {
      showToast(t.rebuildCacheToast);
      return;
    }
    setRefreshing(true);
    try {
      const snap = await tauriApi.rebuildCache();
      if (snap) setLiveSnapshot(snap);
      showToast(t.rebuildCacheToast);
    } catch (err) {
      showToast(String(err));
    } finally {
      setRefreshing(false);
    }
  }, [inTauri, showToast, t.rebuildCacheToast]);

  const handleExportDiagnostics = useCallback(async () => {
    if (!inTauri) {
      showToast(t.exportDiagnosticsToast);
      return;
    }
    try {
      const res = await tauriApi.exportDiagnostics();
      showToast(`${t.exportDiagnosticsToast} → ${res.path}`);
    } catch (err) {
      showToast(String(err));
    }
  }, [inTauri, showToast, t.exportDiagnosticsToast]);

  const handleMinimize = useCallback(() => {
    if (inTauri) {
      void tauriApi.windowMinimize();
    } else {
      showToast(t.trayNotice);
    }
  }, [inTauri, showToast, t.trayNotice]);

  const handleToggleMaximize = useCallback(async () => {
    if (inTauri) {
      const next = await tauriApi.windowToggleMaximize();
      setIsMaximized(next);
    } else {
      setIsMaximized((v) => !v);
    }
  }, [inTauri]);

  const handleCloseWindow = useCallback(() => {
    if (inTauri) {
      void tauriApi.windowClose();
    } else {
      showToast(t.trayNotice);
    }
  }, [inTauri, showToast, t.trayNotice]);

  // Windows 11 native DWM already supplies hardware rounded corners + shadow;
  // Windows 10 transparent composited mode draws full-bleed rounded corners with ZERO outer padding/shadow
  // so no rectangular tinted halo appears outside the rounded edge.
  const useNativeDwm = inTauri && frameMode === "win11_dwm";
  const frameRadius = isMaximized || useNativeDwm ? "0px" : "12px";
  const outerPadding = isMaximized || inTauri ? "0px" : "8px";
  const dateBounds = useMemo(
    () =>
      liveSnapshot
        ? { min: liveSnapshot.minDate, max: liveSnapshot.maxDate }
        : DATA_DATE_BOUNDS,
    [liveSnapshot],
  );

  const statusText = refreshing
    ? t.syncing
    : liveSnapshot
      ? `${t.syncIdle} · ${liveSnapshot.scanDurationMs}ms`
      : t.syncIdle;

  return (
    <div
      className="flex h-screen w-screen flex-col overflow-hidden"
      style={{
        padding: outerPadding,
        backgroundColor: inTauri ? "transparent" : "var(--bg-desktop)",
        transition: "padding 0.2s cubic-bezier(0.22, 1, 0.36, 1)",
      }}
    >
      {/* Frameless Rounded Window Shell (Win10/11 auto-adapted; maximized -> square) */}
      <div
        className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
        style={{
          borderRadius: frameRadius,
          border: isMaximized || useNativeDwm ? "none" : "1px solid var(--window-frame-border)",
          boxShadow: isMaximized || inTauri ? "none" : "var(--window-shadow)",
          backgroundColor: "var(--bg-canvas)",
          transition: "border-radius 0.2s cubic-bezier(0.22, 1, 0.36, 1)",
        }}
      >
        {/* Minimal 38px Frameless Titlebar */}
        <header
          data-tauri-drag-region
          className="glass-bar z-40 flex h-[38px] shrink-0 select-none items-center justify-between pl-4"
          onDoubleClick={() => void handleToggleMaximize()}
        >
          <div data-tauri-drag-region className="flex min-w-0 flex-1 items-center gap-3">
            <span
              data-tauri-drag-region
              className="text-[13.5px] font-semibold tracking-tight"
              style={{ color: "var(--glass-fg)" }}
            >
              {t.appName}
            </span>
            <span
              data-tauri-drag-region
              className="tnum text-[11.5px]"
              style={{ color: "var(--text-muted)" }}
            >
              {statusText}
            </span>
          </div>

          <div className="flex items-center">
            <div className="mr-1.5 flex items-center gap-0.5">
              <button
                type="button"
                onClick={() => void triggerSync()}
                title={t.refreshTooltip}
                aria-label={t.refreshTooltip}
                className="glass-btn inline-flex h-7 w-7 items-center justify-center rounded-md"
              >
                <RefreshIcon
                  size={14}
                  style={{
                    transform: refreshing ? "rotate(180deg)" : "rotate(0deg)",
                    transition: "transform 0.35s ease",
                  }}
                />
              </button>
            </div>

            <div className="flex items-center" style={{ borderLeft: "1px solid var(--glass-border)" }}>
              <button
                type="button"
                aria-label={t.minimizeTooltip}
                title={t.minimizeTooltip}
                onClick={handleMinimize}
                className="win-caption-btn"
              >
                <WinMinimizeIcon />
              </button>
              <button
                type="button"
                aria-label={isMaximized ? t.restoreTooltip : t.maximizeTooltip}
                title={isMaximized ? t.restoreTooltip : t.maximizeTooltip}
                onClick={() => void handleToggleMaximize()}
                className="win-caption-btn"
              >
                <WinMaximizeIcon maximized={isMaximized} />
              </button>
              <button
                type="button"
                aria-label={t.closeTooltip}
                title={t.closeTooltip}
                onClick={handleCloseWindow}
                className="win-caption-btn win-caption-close"
              >
                <WinCloseIcon />
              </button>
            </div>
          </div>
        </header>

        {/* Active Workspace Layout */}
        <div className="min-h-0 flex-1 overflow-hidden">
          {scheme === "A" && (
            <SchemeA
              dataset={dataset}
              agents={activeAgents}
              selectedAgents={selectedAgents}
              onToggleAgent={handleToggleAgent}
              onSelectAllAgents={handleSelectAllAgents}
              range={range}
              customRange={customRange}
              onRangeChange={setRange}
              onCustomRangeApply={setCustomRange}
              catalog={catalog}
              pricingSyncMeta={pricingSyncMeta}
              dateBounds={dateBounds}
              t={t}
              locale={locale}
              approxUsd={refreshSettings.approxUsdPrefix}
              onOpenPricing={setPricingModelId}
              onOpenSettings={() => setSettingsOpen(true)}
            />
          )}
          {scheme === "B" && (
            <SchemeB
              dataset={dataset}
              agents={activeAgents}
              selectedAgents={selectedAgents}
              onToggleAgent={handleToggleAgent}
              onSelectAllAgents={handleSelectAllAgents}
              range={range}
              customRange={customRange}
              onRangeChange={setRange}
              onCustomRangeApply={setCustomRange}
              catalog={catalog}
              pricingSyncMeta={pricingSyncMeta}
              dateBounds={dateBounds}
              t={t}
              locale={locale}
              approxUsd={refreshSettings.approxUsdPrefix}
              onOpenPricing={setPricingModelId}
              onOpenSettings={() => setSettingsOpen(true)}
            />
          )}
          {scheme === "C" && (
            <SchemeC
              dataset={dataset}
              agents={activeAgents}
              allSessions={liveSnapshot ? liveSnapshot.sessions : SAMPLE_SESSIONS}
              selectedAgents={selectedAgents}
              onFocusSingleAgent={handleFocusSingleAgent}
              onSelectAllAgents={handleSelectAllAgents}
              projectFilter={projectFilter}
              onProjectFilterChange={setProjectFilter}
              range={range}
              customRange={customRange}
              onRangeChange={setRange}
              onCustomRangeApply={setCustomRange}
              catalog={catalog}
              pricingSyncMeta={pricingSyncMeta}
              dateBounds={dateBounds}
              t={t}
              locale={locale}
              approxUsd={refreshSettings.approxUsdPrefix}
              onOpenPricing={setPricingModelId}
              onOpenSettings={() => setSettingsOpen(true)}
            />
          )}
        </div>

        {/* Floating Apple Frosted Glass Toast */}
        {toast && (
          <div
            role="status"
            aria-live="polite"
            className="glass-floating fixed bottom-5 left-1/2 z-50 -translate-x-1/2 rounded-full px-4 py-2 text-[12.5px] font-medium"
          >
            {toast}
          </div>
        )}
      </div>

      {/* Pricing Override Glass Drawer */}
      <PricingOverrideDrawer
        modelId={pricingModelId}
        rateCard={pricingModelId ? catalog[pricingModelId] : undefined}
        t={t}
        onClose={() => setPricingModelId(null)}
        onSave={(id, next) => void handleSavePricing(id, next)}
      />

      {/* Centered Floating Settings Modal with Left Secondary Menu */}
      <SettingsModal
        open={settingsOpen}
        onClose={() => setSettingsOpen(false)}
        locale={locale}
        onLocaleChange={handleLocaleChange}
        t={t}
        scheme={scheme}
        onSchemeChange={handleSchemeChange}
        theme={themePref}
        onThemeChange={handleThemeChange}
        refresh={refreshSettings}
        onRefreshChange={handleRefreshSettingsChange}
        models={dataset.models}
        agents={activeAgents}
        pricingSyncMeta={pricingSyncMeta}
        pricingSyncing={pricingSyncing}
        onSyncPricing={() => void handleSyncPricing(false)}
        onOpenPricing={setPricingModelId}
        onRebuildCache={() => void handleRebuildCache()}
        onExportDiagnostics={() => void handleExportDiagnostics()}
        onNotify={showToast}
      />
    </div>
  );
}

export default function App() {
  return (
    <ErrorBoundary>
      <StatusboardShell />
    </ErrorBoundary>
  );
}
