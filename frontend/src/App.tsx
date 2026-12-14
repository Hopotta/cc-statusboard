import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { ALL_AGENT_IDS, DEFAULT_DATE_BOUNDS, EMPTY_DATASET } from "./prototype/agentMeta";
import { computeDatasetFromSnapshot } from "./prototype/datasetEngine";
import { resolveRateCard } from "./prototype/pricingEngine";
import {
  getBundledCatalog,
  getInitialPricingSyncMeta,
  isDailySyncDue,
  loadStoredPricingCache,
  syncRemotePricingCatalog,
  type PricingSyncMeta,
} from "./prototype/pricingSync";
import {
  isTauriRuntime,
  listenSnapshotUpdates,
  listenWindowState,
  tauriApi,
} from "./prototype/tauriBridge";
import { getDict, type Locale } from "./prototype/i18n";
import type {
  AgentId,
  AgentProfile,
  ComputedDataset,
  CustomDateRange,
  ModelRateCard,
  PersistedAppSettings,
  PrototypeScheme,
  RefreshSettings,
  ResolvedTheme,
  SessionRecord,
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

type MockModule = typeof import("./prototype/mockData");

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
  const [mockModule, setMockModule] = useState<MockModule | null>(null);
  const [bootstrapReady, setBootstrapReady] = useState(!inTauri);

  const [range, setRange] = useState<TimeRange>("90d");
  const [customRange, setCustomRange] = useState<CustomDateRange>({
    start: "2026-11-15",
    end: DEFAULT_DATE_BOUNDS.max,
  });

  // Load preview mock data ONLY when running outside Tauri (browser dev preview)
  useEffect(() => {
    if (inTauri) return;
    let active = true;
    void import("./prototype/mockData").then((mod) => {
      if (!active) return;
      setMockModule(mod);
      setCustomRange({ start: "2026-11-15", end: mod.DATA_DATE_BOUNDS.max });
      const connected = mod.AGENT_PROFILES.filter((a) => a.state !== "not_detected").map(
        (a) => a.id,
      );
      setSelectedAgents(new Set<AgentId>(connected));
    });
    return () => {
      active = false;
    };
  }, [inTauri]);

  const activeAgents: AgentProfile[] = useMemo(() => {
    if (liveSnapshot) return liveSnapshot.agents;
    if (!inTauri && mockModule) return mockModule.AGENT_PROFILES;
    return [];
  }, [liveSnapshot, inTauri, mockModule]);

  const connectedAgentIds = useMemo(() => {
    const list = activeAgents
      .filter((a) => a.state !== "not_detected")
      .map((a) => a.id);
    return list.length > 0 ? list : activeAgents.map((a) => a.id);
  }, [activeAgents]);

  const [selectedAgents, setSelectedAgents] = useState<Set<AgentId>>(
    () => new Set<AgentId>(ALL_AGENT_IDS),
  );
  const initializedAgentsRef = useRef(false);
  const initializedRangeRef = useRef(false);

  const [projectFilter, setProjectFilter] = useState<string | null>(null);
  const [catalog, setCatalog] = useState<Record<string, ModelRateCard>>(() => {
    const bundled = getBundledCatalog();
    if (inTauri) return bundled;
    const cached = loadStoredPricingCache();
    return cached ? { ...bundled, ...cached.remoteRates } : bundled;
  });
  const [pricingSyncMeta, setPricingSyncMeta] = useState<PricingSyncMeta>(getInitialPricingSyncMeta);
  const pricingSyncMetaRef = useRef(pricingSyncMeta);
  pricingSyncMetaRef.current = pricingSyncMeta;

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

  // Signal native window reveal right after first hydrated frame to eliminate white/mock flash
  useEffect(() => {
    if (!inTauri || !bootstrapReady) return;
    const raf = window.requestAnimationFrame(() => {
      void tauriApi.windowReady().catch(() => {});
    });
    return () => window.cancelAnimationFrame(raf);
  }, [inTauri, bootstrapReady]);

  // Bootstrap native Tauri v2 state (<300ms cache-first) & subscribe to background scan + window state updates
  useEffect(() => {
    if (!inTauri) return;
    let unlistenSnap: (() => void) | null = null;
    let unlistenWin: (() => void) | null = null;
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
      // Initialize customRange once from real snapshot bounds; never clobber user's active custom range
      if (!initializedRangeRef.current && snap.maxDate) {
        initializedRangeRef.current = true;
        setCustomRange((prev) => ({
          start: prev.start <= snap.maxDate ? prev.start : snap.minDate,
          end: snap.maxDate,
        }));
      }
    };

    void (async () => {
      try {
        unlistenSnap = await listenSnapshotUpdates((snap) => {
          setRefreshing(false);
          applySnapshot(snap);
        });
        unlistenWin = await listenWindowState((winState) => {
          if (!cancelled) {
            setIsMaximized(winState.isMaximized);
          }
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
        pricingSyncMetaRef.current = boot.pricingSyncMeta;
        if (boot.snapshot) {
          applySnapshot(boot.snapshot);
        } else {
          setRefreshing(true);
        }
        const maxState = await tauriApi.windowIsMaximized();
        if (!cancelled) setIsMaximized(maxState);
        bootstrappedRef.current = true;
        setBootstrapReady(true);
      } catch (err) {
        console.error("Bootstrap IPC failed:", err);
        setBootstrapReady(true);
      }
    })();

    return () => {
      cancelled = true;
      if (unlistenSnap) unlistenSnap();
      if (unlistenWin) unlistenWin();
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
        await tauriApi.triggerRefresh();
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

  const catalogRef = useRef(catalog);
  catalogRef.current = catalog;

  const handleSyncPricing = useCallback(
    async (silent = false) => {
      setPricingSyncing(true);
      try {
        if (inTauri) {
          const res = await tauriApi.syncRemotePricing();
          setCatalog(res.catalog);
          setPricingSyncMeta(res.meta);
          pricingSyncMetaRef.current = res.meta;
          if (!silent) {
            showToast(res.offlineFallback ? t.priceOfflineToast : t.priceUpdateToast);
          }
          return;
        }
        const res = await syncRemotePricingCatalog(catalogRef.current);
        setCatalog(res.catalog);
        setPricingSyncMeta(res.meta);
        pricingSyncMetaRef.current = res.meta;
        if (!silent) {
          showToast(res.offlineFallback ? t.priceOfflineToast : t.priceUpdateToast);
        }
      } finally {
        setPricingSyncing(false);
      }
    },
    [inTauri, showToast, t.priceOfflineToast, t.priceUpdateToast],
  );

  // Daily automatic pricing catalog sync (waits for Tauri bootstrap and always reads latest meta ref)
  useEffect(() => {
    if (!bootstrapReady || !refreshSettings.autoDailyPricingSync) return;
    if (isDailySyncDue(pricingSyncMetaRef.current)) {
      void handleSyncPricing(true);
    }
    const timer = window.setInterval(() => {
      if (isDailySyncDue(pricingSyncMetaRef.current)) {
        void handleSyncPricing(true);
      }
    }, 60 * 60 * 1000);
    return () => window.clearInterval(timer);
  }, [bootstrapReady, refreshSettings.autoDailyPricingSync, handleSyncPricing]);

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

  const dataset: ComputedDataset = useMemo(() => {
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
    if (!inTauri && mockModule) {
      return mockModule.computeDataset(
        selectedAgents,
        range,
        catalog,
        scheme === "C" ? projectFilter : null,
        customRange,
      );
    }
    return EMPTY_DATASET;
  }, [liveSnapshot, inTauri, mockModule, selectedAgents, range, catalog, scheme, projectFilter, customRange]);

  const allSessionsForTree: SessionRecord[] = useMemo(() => {
    if (liveSnapshot) return liveSnapshot.sessions;
    if (!inTauri && mockModule) return mockModule.SAMPLE_SESSIONS;
    return [];
  }, [liveSnapshot, inTauri, mockModule]);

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
      await tauriApi.rebuildCache();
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
  // Windows 10 transparent composited mode draws full-bleed rounded corners with ZERO outer padding/shadow.
  const useNativeDwm = inTauri && frameMode === "win11_dwm";
  const frameRadius = isMaximized || useNativeDwm ? "0px" : "12px";
  const outerPadding = isMaximized || inTauri ? "0px" : "8px";
  const dateBounds = useMemo(() => {
    if (liveSnapshot) return { min: liveSnapshot.minDate, max: liveSnapshot.maxDate };
    if (!inTauri && mockModule) return mockModule.DATA_DATE_BOUNDS;
    return DEFAULT_DATE_BOUNDS;
  }, [liveSnapshot, inTauri, mockModule]);

  const statusText = refreshing
    ? t.syncing
    : liveSnapshot
      ? `${t.syncIdle} · ${liveSnapshot.scanDurationMs}ms`
      : t.syncIdle;

  const resolvedOverrideRateCard = useMemo(
    () => (pricingModelId ? resolveRateCard(pricingModelId, catalog).rate : undefined),
    [pricingModelId, catalog],
  );

  return (
    <div
      className="flex h-screen w-screen flex-col overflow-hidden"
      style={{
        padding: outerPadding,
        backgroundColor: inTauri ? "transparent" : "var(--bg-desktop)",
      }}
    >
      {/* Frameless Rounded Window Shell (Win10/11 auto-adapted; maximized -> instant square) */}
      <div
        className="relative flex min-h-0 flex-1 flex-col overflow-hidden"
        style={{
          borderRadius: frameRadius,
          border: isMaximized || useNativeDwm ? "none" : "1px solid var(--window-frame-border)",
          boxShadow: isMaximized || inTauri ? "none" : "var(--window-shadow)",
          backgroundColor: "var(--bg-canvas)",
        }}
      >
        {/* Minimal 38px Frameless Titlebar with 3px non-drag top resize strip when restored */}
        <div className="glass-bar z-40 shrink-0 select-none">
          {!isMaximized && inTauri && <div className="h-[3px] w-full" />}
          <header
            data-tauri-drag-region
            className="flex items-center justify-between pl-4"
            style={{ height: !isMaximized && inTauri ? "35px" : "38px" }}
          >
            <div
              data-tauri-drag-region
              className="flex min-w-0 flex-1 items-center gap-3"
              onDoubleClick={!inTauri ? () => void handleToggleMaximize() : undefined}
            >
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
        </div>

        {/* Active Workspace Layout (never flashes mock data before Tauri bootstrap resolves) */}
        <div className="min-h-0 flex-1 overflow-hidden">
          {!bootstrapReady ? (
            <div className="canvas-ambient flex h-full items-center justify-center">
              <div className="text-[13px]" style={{ color: "var(--text-muted)" }}>
                {t.syncing}
              </div>
            </div>
          ) : (
            <>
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
                  allSessions={allSessionsForTree}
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
            </>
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
        rateCard={resolvedOverrideRateCard}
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
