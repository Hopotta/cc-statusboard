import { useEffect, useId, useRef, useState } from "react";
import type { PricingSyncMeta } from "../pricingSync";
import { VERSION_INFO } from "../version";
import type { I18nDict, Locale } from "../i18n";
import type {
  AgentId,
  AgentProfile,
  CloseBehavior,
  ComputedModelRow,
  PrototypeScheme,
  RefreshMode,
  RefreshSettings,
  ThemePreference,
} from "../types";
import {
  ActivityIcon,
  CloseIcon,
  ModelsIcon,
  OverviewIcon,
  RefreshIcon,
  SettingsIcon,
} from "../icons";
import { formatCompactTokens, formatEstimatedUsd } from "../formatters";

type SettingsTab = "appearance" | "sync" | "pricing" | "diagnostics" | "about";

interface SettingsModalProps {
  open: boolean;
  onClose: () => void;
  locale: Locale;
  onLocaleChange: (loc: Locale) => void;
  t: I18nDict;
  scheme: PrototypeScheme;
  onSchemeChange: (s: PrototypeScheme) => void;
  theme: ThemePreference;
  onThemeChange: (t: ThemePreference) => void;
  refresh: RefreshSettings;
  onRefreshChange: (r: RefreshSettings) => void;
  models: ComputedModelRow[];
  agents?: AgentProfile[];
  pricingSyncMeta: PricingSyncMeta;
  pricingSyncing: boolean;
  onSyncPricing: () => void;
  onOpenPricing: (modelId: string) => void;
  onRebuildCache?: () => void;
  onExportDiagnostics?: () => void;
  onNotify: (msg: string) => void;
}

export function SettingsModal({
  open,
  onClose,
  locale,
  onLocaleChange,
  t,
  scheme,
  onSchemeChange,
  theme,
  onThemeChange,
  refresh,
  onRefreshChange,
  models,
  agents = [],
  pricingSyncMeta,
  pricingSyncing,
  onSyncPricing,
  onOpenPricing,
  onRebuildCache,
  onExportDiagnostics,
  onNotify,
}: SettingsModalProps) {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const titleId = useId();
  const [tab, setTab] = useState<SettingsTab>("appearance");
  const [intervalDraft, setIntervalDraft] = useState(String(refresh.intervalSeconds));
  const [pathDrafts, setPathDrafts] = useState<Partial<Record<AgentId, string>>>(refresh.customPaths);
  const debounceTimerRef = useRef<number | null>(null);
  const refreshRef = useRef(refresh);
  refreshRef.current = refresh;

  useEffect(() => {
    setIntervalDraft(String(refresh.intervalSeconds));
  }, [refresh.intervalSeconds]);

  useEffect(() => {
    setPathDrafts(refresh.customPaths);
  }, [refresh.customPaths]);

  useEffect(() => {
    return () => {
      if (debounceTimerRef.current !== null) {
        window.clearTimeout(debounceTimerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    const handleClose = () => onClose();
    dialog.addEventListener("close", handleClose);

    const supportsClosedBy = "closedBy" in HTMLDialogElement.prototype;
    const handleBackdropClick = (event: MouseEvent) => {
      if (event.target !== dialog) return;
      const rect = dialog.getBoundingClientRect();
      const inside =
        rect.top <= event.clientY &&
        event.clientY <= rect.top + rect.height &&
        rect.left <= event.clientX &&
        event.clientX <= rect.left + rect.width;
      if (!inside) dialog.close();
    };
    if (!supportsClosedBy) {
      dialog.addEventListener("click", handleBackdropClick);
    }
    return () => {
      dialog.removeEventListener("close", handleClose);
      if (!supportsClosedBy) dialog.removeEventListener("click", handleBackdropClick);
    };
  }, [onClose]);

  const unpricedModels = models.filter((m) => m.pricingStatus === "unpriced");

  const navItems: Array<{ id: SettingsTab; label: string; icon: typeof SettingsIcon }> = [
    { id: "appearance", label: t.tabAppearance, icon: OverviewIcon },
    { id: "sync", label: t.tabSync, icon: RefreshIcon },
    { id: "pricing", label: t.tabPricing, icon: ModelsIcon },
    { id: "diagnostics", label: t.tabDiagnostics, icon: ActivityIcon },
    { id: "about", label: t.tabAbout, icon: SettingsIcon },
  ];

  const scheduleCommit = (patch: Partial<RefreshSettings>) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
    }
    debounceTimerRef.current = window.setTimeout(() => {
      debounceTimerRef.current = null;
      onRefreshChange({ ...refreshRef.current, ...patch });
    }, 400);
  };

  const commitIntervalNow = (raw: string) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    const clamped = Math.min(3600, Math.max(1, Math.round(Number(raw) || 5)));
    setIntervalDraft(String(clamped));
    if (clamped !== refreshRef.current.intervalSeconds) {
      onRefreshChange({ ...refreshRef.current, intervalSeconds: clamped });
    }
  };

  const handleCustomPathChange = (agentId: AgentId, value: string) => {
    const nextPaths = { ...pathDrafts, [agentId]: value };
    setPathDrafts(nextPaths);
    scheduleCommit({ customPaths: nextPaths });
  };

  const commitCustomPathNow = (agentId: AgentId, value: string) => {
    if (debounceTimerRef.current !== null) {
      window.clearTimeout(debounceTimerRef.current);
      debounceTimerRef.current = null;
    }
    const nextPaths = { ...pathDrafts, [agentId]: value };
    setPathDrafts(nextPaths);
    if (refreshRef.current.customPaths[agentId] !== value) {
      onRefreshChange({ ...refreshRef.current, customPaths: nextPaths });
    }
  };

  return (
    <dialog
      ref={dialogRef}
      aria-labelledby={titleId}
      className="glass-modal-dialog"
      {...({ closedby: "any" } as Record<string, string>)}
    >
      {open && (
        <div className="flex h-full w-full">
          {/* Left Secondary Menu Sidebar */}
          <aside
            className="flex w-[220px] shrink-0 flex-col justify-between p-3.5"
            style={{ borderRight: "1px solid var(--glass-border)" }}
          >
            <div>
              <h2
                id={titleId}
                className="mb-3 px-2.5 text-[15px] font-semibold tracking-tight"
                style={{ color: "var(--glass-fg)" }}
              >
                {t.settingsTitle}
              </h2>
              <nav aria-label={t.settingsTitle} className="space-y-0.5">
                {navItems.map((item) => {
                  const Icon = item.icon;
                  const active = tab === item.id;
                  return (
                    <button
                      key={item.id}
                      type="button"
                      data-active={active}
                      onClick={() => setTab(item.id)}
                      className="glass-btn flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-[13px] font-medium"
                    >
                      <Icon size={15} />
                      <span className="flex-1 truncate">{item.label}</span>
                      {item.id === "pricing" && unpricedModels.length > 0 && (
                        <span
                          className="tnum rounded-full px-1.5 py-0.5 text-[11px]"
                          style={{
                            backgroundColor: "var(--semantic-amber-soft)",
                            color: "var(--semantic-amber)",
                          }}
                        >
                          {unpricedModels.length}
                        </span>
                      )}
                    </button>
                  );
                })}
              </nav>
            </div>

            <div className="px-2.5 text-[11.5px] tnum" style={{ color: "var(--text-muted)" }}>
              v{VERSION_INFO.appVersion}
            </div>
          </aside>

          {/* Right Settings Content Panel */}
          <div className="flex min-w-0 flex-1 flex-col">
            <header
              className="flex items-center justify-between px-6 py-3.5"
              style={{ borderBottom: "1px solid var(--glass-border)" }}
            >
              <h3 className="text-[15px] font-semibold" style={{ color: "var(--glass-fg)" }}>
                {navItems.find((n) => n.id === tab)?.label}
              </h3>
              <button
                type="button"
                onClick={onClose}
                aria-label={t.close}
                className="glass-btn inline-flex h-7 w-7 items-center justify-center rounded-md"
              >
                <CloseIcon size={15} />
              </button>
            </header>

            <div className="desktop-scroll flex-1 overflow-y-auto px-6 py-5 text-[13px]">
              {/* 1. Appearance & Layout */}
              {tab === "appearance" && (
                <div className="space-y-6">
                  {/* Language */}
                  <section className="flex flex-wrap items-center justify-between gap-4">
                    <div>
                      <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                        {t.languageLabel}
                      </div>
                      <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                        {t.languageDesc}
                      </div>
                    </div>
                    <div
                      className="inline-flex rounded-lg p-0.5 text-[12.5px]"
                      style={{ backgroundColor: "var(--bg-subtle)" }}
                      role="radiogroup"
                      aria-label={t.languageLabel}
                    >
                      {(
                        [
                          ["zh-CN", "简体中文"],
                          ["en-US", "English"],
                        ] as Array<[Locale, string]>
                      ).map(([loc, label]) => (
                        <button
                          key={loc}
                          type="button"
                          role="radio"
                          aria-checked={locale === loc}
                          onClick={() => onLocaleChange(loc)}
                          className="rounded-md px-3 py-1 font-medium"
                          style={{
                            backgroundColor: locale === loc ? "var(--bg-surface)" : "transparent",
                            color: locale === loc ? "var(--text-primary)" : "var(--text-muted)",
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </section>

                  {/* Theme */}
                  <section
                    className="flex flex-wrap items-center justify-between gap-4 pt-5"
                    style={{ borderTop: "1px solid var(--glass-border)" }}
                  >
                    <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                      {t.themeLabel}
                    </div>
                    <div
                      className="inline-flex rounded-lg p-0.5 text-[12.5px]"
                      style={{ backgroundColor: "var(--bg-subtle)" }}
                      role="radiogroup"
                      aria-label={t.themeLabel}
                    >
                      {(
                        [
                          ["system", t.themeSystem],
                          ["light", t.themeLight],
                          ["dark", t.themeDark],
                        ] as Array<[ThemePreference, string]>
                      ).map(([id, label]) => (
                        <button
                          key={id}
                          type="button"
                          role="radio"
                          aria-checked={theme === id}
                          onClick={() => onThemeChange(id)}
                          className="rounded-md px-3 py-1 font-medium"
                          style={{
                            backgroundColor: theme === id ? "var(--bg-surface)" : "transparent",
                            color: theme === id ? "var(--text-primary)" : "var(--text-muted)",
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </section>

                  {/* Layout Archetype Selector (Default: B) */}
                  <section
                    className="space-y-3 pt-5"
                    style={{ borderTop: "1px solid var(--glass-border)" }}
                  >
                    <div>
                      <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                        {t.layoutLabel}
                      </div>
                      <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                        {t.layoutDesc}
                      </div>
                    </div>
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                      {(
                        [
                          ["B", t.schemeBName, t.schemeBDesc],
                          ["A", t.schemeAName, t.schemeADesc],
                          ["C", t.schemeCName, t.schemeCDesc],
                        ] as Array<[PrototypeScheme, string, string]>
                      ).map(([id, name, desc]) => {
                        const active = scheme === id;
                        return (
                          <button
                            key={id}
                            type="button"
                            onClick={() => onSchemeChange(id)}
                            className="rounded-xl p-3.5 text-left surface-card"
                            style={{
                              borderColor: active ? "var(--accent)" : "var(--border-hairline)",
                              backgroundColor: active ? "var(--accent-soft)" : "var(--bg-surface)",
                            }}
                          >
                            <div
                              className="text-[13px] font-semibold"
                              style={{ color: active ? "var(--accent-text)" : "var(--text-primary)" }}
                            >
                              {name}
                            </div>
                            <p className="mt-1 text-[12px] leading-snug" style={{ color: "var(--text-muted)" }}>
                              {desc}
                            </p>
                          </button>
                        );
                      })}
                    </div>
                  </section>

                  {/* Currency prefix */}
                  <section
                    className="pt-5"
                    style={{ borderTop: "1px solid var(--glass-border)" }}
                  >
                    <label className="flex cursor-pointer items-center justify-between gap-4">
                      <div>
                        <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                          {t.numberStyleLabel}
                        </div>
                        <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          {t.numberStyleDesc}
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={refresh.approxUsdPrefix}
                        onChange={(e) =>
                          onRefreshChange({ ...refresh, approxUsdPrefix: e.target.checked })
                        }
                        className="h-4 w-4 shrink-0"
                      />
                    </label>
                  </section>
                </div>
              )}

              {/* 2. Sync & Refresh */}
              {tab === "sync" && (
                <div className="space-y-6">
                  <section className="space-y-2.5">
                    <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                      {t.syncModeLabel}
                    </div>
                    <div className="grid grid-cols-3 gap-2.5">
                      {(
                        [
                          ["smart", t.syncSmart],
                          ["poll", t.syncPoll],
                          ["manual", t.syncManual],
                        ] as Array<[RefreshMode, string]>
                      ).map(([id, label]) => (
                        <button
                          key={id}
                          type="button"
                          onClick={() => onRefreshChange({ ...refresh, mode: id })}
                          className="rounded-lg px-3 py-2 text-center font-medium surface-card"
                          style={{
                            borderColor: refresh.mode === id ? "var(--accent)" : "var(--border-hairline)",
                            backgroundColor:
                              refresh.mode === id ? "var(--accent-soft)" : "var(--bg-surface)",
                            color:
                              refresh.mode === id ? "var(--accent-text)" : "var(--text-secondary)",
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </section>

                  {refresh.mode !== "manual" && (
                    <section
                      className="space-y-2.5 pt-5"
                      style={{ borderTop: "1px solid var(--glass-border)" }}
                    >
                      <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                        {t.syncIntervalLabel}
                      </div>
                      <div className="flex flex-wrap items-center gap-2">
                        {[2, 5, 15, 60].map((sec) => (
                          <button
                            key={sec}
                            type="button"
                            onClick={() => onRefreshChange({ ...refresh, intervalSeconds: sec })}
                            className="tnum rounded-lg px-3 py-1.5 text-[12.5px] font-medium surface-card"
                            style={{
                              borderColor:
                                refresh.intervalSeconds === sec
                                  ? "var(--accent)"
                                  : "var(--border-hairline)",
                              backgroundColor:
                                refresh.intervalSeconds === sec
                                  ? "var(--accent-soft)"
                                  : "var(--bg-surface)",
                              color:
                                refresh.intervalSeconds === sec
                                  ? "var(--accent-text)"
                                  : "var(--text-secondary)",
                            }}
                          >
                            {sec}s
                          </button>
                        ))}
                        <label className="ml-1 inline-flex items-center gap-1.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          <span>{t.syncCustomSec}</span>
                          <input
                            type="number"
                            min={1}
                            max={3600}
                            value={intervalDraft}
                            onChange={(e) => {
                              setIntervalDraft(e.target.value);
                              const num = Number(e.target.value);
                              if (Number.isFinite(num) && num >= 1 && num <= 3600) {
                                scheduleCommit({ intervalSeconds: Math.round(num) });
                              }
                            }}
                            onBlur={(e) => commitIntervalNow(e.target.value)}
                            className="tnum w-20 rounded-md px-2.5 py-1 text-[12.5px]"
                            style={{
                              backgroundColor: "var(--bg-surface)",
                              border: "1px solid var(--border-strong)",
                              color: "var(--text-primary)",
                            }}
                          />
                        </label>
                      </div>
                    </section>
                  )}

                  <section
                    className="space-y-3 pt-5"
                    style={{ borderTop: "1px solid var(--glass-border)" }}
                  >
                    <label className="flex cursor-pointer items-center justify-between gap-4">
                      <div>
                        <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                          {t.trayEcoLabel}
                        </div>
                        <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          {t.trayEcoDesc}
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={refresh.trayEcoMode}
                        onChange={(e) =>
                          onRefreshChange({ ...refresh, trayEcoMode: e.target.checked })
                        }
                        className="h-4 w-4 shrink-0"
                      />
                    </label>

                    <label className="flex cursor-pointer items-center justify-between gap-4">
                      <div>
                        <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                          {t.autostartLabel}
                        </div>
                        <div className="mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          {t.autostartDesc}
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={refresh.autostart}
                        onChange={(e) =>
                          onRefreshChange({ ...refresh, autostart: e.target.checked })
                        }
                        className="h-4 w-4 shrink-0"
                      />
                    </label>

                    <div className="flex flex-wrap items-center justify-between gap-4 pt-2">
                      <div className="font-medium" style={{ color: "var(--glass-fg)" }}>
                        {t.closeBehaviorLabel}
                      </div>
                      <div
                        className="inline-flex rounded-lg p-0.5 text-[12px]"
                        style={{ backgroundColor: "var(--bg-subtle)" }}
                      >
                        {(
                          [
                            ["tray", t.closeToTray],
                            ["quit", t.closeQuit],
                          ] as Array<[CloseBehavior, string]>
                        ).map(([id, label]) => (
                          <button
                            key={id}
                            type="button"
                            onClick={() => onRefreshChange({ ...refresh, closeBehavior: id })}
                            className="rounded-md px-2.5 py-1 font-medium"
                            style={{
                              backgroundColor:
                                refresh.closeBehavior === id ? "var(--bg-surface)" : "transparent",
                              color:
                                refresh.closeBehavior === id
                                  ? "var(--text-primary)"
                                  : "var(--text-muted)",
                            }}
                          >
                            {label}
                          </button>
                        ))}
                      </div>
                    </div>
                  </section>

                  <section
                    className="rounded-lg px-3.5 py-2.5 text-[12px]"
                    style={{ backgroundColor: "var(--bg-subtle)", color: "var(--text-secondary)" }}
                  >
                    <div className="mb-1 font-medium" style={{ color: "var(--text-primary)" }}>
                      {t.shortcutsLabel}
                    </div>
                    <div className="grid grid-cols-2 gap-1.5 tnum">
                      <span>Ctrl + R · {t.shortcutRefresh}</span>
                      <span>Ctrl + , · {t.settingsTitle}</span>
                      <span>Alt + 1 / 2 / 3 · {t.layoutLabel}</span>
                      <span>Esc · {t.close}</span>
                    </div>
                  </section>
                </div>
              )}

              {/* 3. Pricing & Models */}
              {tab === "pricing" && (
                <div className="space-y-4">
                  <div className="space-y-3 rounded-xl px-4 py-3.5 surface-card">
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <div>
                        <div className="font-medium" style={{ color: "var(--text-primary)" }}>
                          {t.catalogVersionLabel} · v{pricingSyncMeta.catalogVersion}
                        </div>
                        <div className="tnum mt-0.5 text-[12px]" style={{ color: "var(--text-muted)" }}>
                          {t.lastPricingSyncLabel}: {pricingSyncMeta.lastSyncedAt.slice(0, 16).replace("T", " ")} UTC
                        </div>
                      </div>
                      <button
                        type="button"
                        disabled={pricingSyncing}
                        onClick={onSyncPricing}
                        className="glass-btn rounded-lg px-3 py-1.5 text-[12.5px] font-medium disabled:opacity-50"
                        style={{ border: "1px solid var(--glass-border)" }}
                      >
                        {pricingSyncing ? t.syncingNow : t.checkPriceUpdates}
                      </button>
                    </div>

                    <label
                      className="flex cursor-pointer items-center justify-between gap-4 pt-3"
                      style={{ borderTop: "1px solid var(--border-hairline)" }}
                    >
                      <div>
                        <div className="text-[12.5px] font-medium" style={{ color: "var(--text-primary)" }}>
                          {t.dailyPricingSyncLabel}
                        </div>
                        <div className="mt-0.5 text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                          {t.dailyPricingSyncDesc}
                        </div>
                      </div>
                      <input
                        type="checkbox"
                        checked={refresh.autoDailyPricingSync}
                        onChange={(e) =>
                          onRefreshChange({
                            ...refresh,
                            autoDailyPricingSync: e.target.checked,
                          })
                        }
                        className="h-4 w-4 shrink-0"
                      />
                    </label>
                  </div>

                  <div className="space-y-2">
                    {models.map((m) => (
                      <div
                        key={m.modelId}
                        className="flex flex-wrap items-center justify-between gap-3 rounded-xl px-4 py-2.5 surface-card"
                      >
                        <div className="min-w-0">
                          <div className="mono-id truncate font-medium" style={{ color: "var(--text-primary)" }}>
                            {m.modelId}
                          </div>
                          <div className="mt-0.5 text-[11.5px]" style={{ color: "var(--text-muted)" }}>
                            {m.vendor} · {formatCompactTokens(m.totalTokens)}
                            {m.thinkingEfforts.length > 0
                              ? ` · ${t.thinkingEffortLabel}: ${m.thinkingEfforts.join(", ")}`
                              : ""}
                          </div>
                        </div>
                        <div className="flex items-center gap-2.5">
                          <span className="tnum text-[12.5px]" style={{ color: "var(--text-secondary)" }}>
                            {m.pricingStatus === "unpriced"
                              ? t.unpriced
                              : formatEstimatedUsd(m.costUsd, refresh.approxUsdPrefix)}
                          </span>
                          <button
                            type="button"
                            onClick={() => {
                              onClose();
                              onOpenPricing(m.modelId);
                            }}
                            className="rounded-md px-2.5 py-1 text-[12px] font-medium"
                            style={{
                              backgroundColor:
                                m.pricingStatus === "unpriced"
                                  ? "var(--semantic-amber-soft)"
                                  : "var(--bg-subtle)",
                              color:
                                m.pricingStatus === "unpriced"
                                  ? "var(--semantic-amber)"
                                  : "var(--text-primary)",
                            }}
                          >
                            {m.pricingStatus === "unpriced" ? t.configurePrice : t.editPrice}
                          </button>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}

              {/* 4. Data Sources & Diagnostics */}
              {tab === "diagnostics" && (
                <div className="space-y-4">
                  <div className="space-y-2.5">
                    {agents.map((agent) => (
                      <div key={agent.id} className="rounded-xl px-4 py-3 surface-card">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex items-center gap-2">
                            <span
                              className="h-2.5 w-2.5 rounded-full"
                              style={{ backgroundColor: agent.color }}
                            />
                            <span className="font-medium" style={{ color: "var(--text-primary)" }}>
                              {agent.name}
                            </span>
                          </div>
                          <span
                            className="tnum text-[12px]"
                            style={{
                              color:
                                agent.state === "connected"
                                  ? "var(--semantic-emerald)"
                                  : agent.state === "partial"
                                    ? "var(--semantic-amber)"
                                    : "var(--text-muted)",
                            }}
                          >
                            {agent.state === "connected"
                              ? `${t.connectedCount} · ${agent.lastScanMs}ms`
                              : agent.state === "partial"
                                ? `${t.partialMetadata} · ${agent.lastScanMs}ms`
                                : t.notDetected}
                          </span>
                        </div>
                        <input
                          type="text"
                          value={pathDrafts[agent.id] ?? agent.detectedPath}
                          onChange={(e) => handleCustomPathChange(agent.id, e.target.value)}
                          onBlur={(e) => commitCustomPathNow(agent.id, e.target.value)}
                          aria-label={`${agent.name} path`}
                          className="mono-id mt-2 w-full rounded-md px-2.5 py-1 text-[11.5px]"
                          style={{
                            backgroundColor: "var(--bg-subtle)",
                            color: "var(--text-secondary)",
                          }}
                        />
                        <div
                          className="mt-1.5 flex items-center justify-between text-[11.5px]"
                          style={{ color: "var(--text-muted)" }}
                        >
                          <span>{agent.storageFormat}</span>
                          <span className="tnum">
                            {t.parsedSkipped}: {agent.parsedRecords} / {agent.skippedRecords}
                          </span>
                        </div>
                      </div>
                    ))}
                  </div>

                  <div
                    className="flex flex-wrap items-center gap-2.5 pt-3"
                    style={{ borderTop: "1px solid var(--glass-border)" }}
                  >
                    <button
                      type="button"
                      onClick={() =>
                        onExportDiagnostics ? onExportDiagnostics() : onNotify(t.exportDiagnosticsToast)
                      }
                      className="rounded-lg px-3.5 py-1.5 text-[12.5px] font-medium surface-card"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {t.exportDiagnostics}
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        onRebuildCache ? onRebuildCache() : onNotify(t.rebuildCacheToast)
                      }
                      className="rounded-lg px-3.5 py-1.5 text-[12.5px] font-medium surface-card"
                      style={{ color: "var(--text-primary)" }}
                    >
                      {t.rebuildCache}
                    </button>
                  </div>
                </div>
              )}

              {/* 5. About & Version */}
              {tab === "about" && (
                <div className="space-y-5">
                  <div>
                    <div className="text-[18px] font-semibold tracking-tight" style={{ color: "var(--glass-fg)" }}>
                      {t.appName}
                    </div>
                    <p className="mt-1 text-[13px]" style={{ color: "var(--text-secondary)" }}>
                      {t.aboutDesc}
                    </p>
                  </div>

                  <div className="divide-y rounded-xl surface-card" style={{ borderColor: "var(--border-hairline)" }}>
                    {(
                      [
                        [t.appVersionLabel, `v${VERSION_INFO.appVersion}`],
                        [t.channelLabel, VERSION_INFO.releaseChannel],
                        [t.schemaVersionLabel, `v${VERSION_INFO.schemaVersion}`],
                        [t.catalogVersionLabel, `v${pricingSyncMeta.catalogVersion}`],
                        [t.repoLabel, VERSION_INFO.repository],
                      ] as const
                    ).map(([label, val]) => (
                      <div
                        key={label}
                        className="flex items-center justify-between gap-4 px-4 py-2.5 text-[12.5px]"
                        style={{ borderColor: "var(--border-hairline)" }}
                      >
                        <span style={{ color: "var(--text-muted)" }}>{label}</span>
                        <span className="mono-id truncate font-medium" style={{ color: "var(--text-primary)" }}>
                          {val}
                        </span>
                      </div>
                    ))}
                  </div>

                  <div>
                    <button
                      type="button"
                      onClick={() => onNotify(`${t.upToDateToast} (v${VERSION_INFO.appVersion})`)}
                      className="rounded-lg px-4 py-2 text-[13px] font-medium text-white"
                      style={{ backgroundColor: "var(--accent)" }}
                    >
                      {t.checkAppUpdates}
                    </button>
                  </div>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </dialog>
  );
}
