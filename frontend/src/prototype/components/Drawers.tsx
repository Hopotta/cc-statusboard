import { useEffect, useState } from "react";
import type { I18nDict } from "../i18n";
import type { ModelRateCard } from "../types";
import { GlassDrawer } from "./GlassDrawer";

export function PricingOverrideDrawer({
  modelId,
  rateCard,
  t,
  onClose,
  onSave,
}: {
  modelId: string | null;
  rateCard: ModelRateCard | undefined;
  t: I18nDict;
  onClose: () => void;
  onSave: (modelId: string, next: ModelRateCard) => void;
}) {
  const [inputPerM, setInputPerM] = useState("1.50");
  const [outputPerM, setOutputPerM] = useState("8.00");
  const [cacheReadPerM, setCacheReadPerM] = useState("0.15");
  const [cacheWritePerM, setCacheWritePerM] = useState("1.88");
  const [discount, setDiscount] = useState("1.0");
  const [explicitZero, setExplicitZero] = useState(false);

  useEffect(() => {
    if (!modelId) return;
    if (rateCard && rateCard.status !== "unpriced") {
      setInputPerM(String(rateCard.inputPerM));
      setOutputPerM(String(rateCard.outputPerM));
      setCacheReadPerM(String(rateCard.cacheReadPerM));
      setCacheWritePerM(String(rateCard.cacheWritePerM));
      setDiscount(String(rateCard.discountMultiplier ?? 1));
      setExplicitZero(rateCard.status === "explicit_zero");
    } else if (modelId.includes("gemini-4")) {
      setInputPerM("1.50");
      setOutputPerM("12.00");
      setCacheReadPerM("0.15");
      setCacheWritePerM("1.50");
      setDiscount("1.0");
      setExplicitZero(false);
    } else if (modelId.includes("deepseek")) {
      setInputPerM("0.28");
      setOutputPerM("0.42");
      setCacheReadPerM("0.028");
      setCacheWritePerM("0.28");
      setDiscount("1.0");
      setExplicitZero(false);
    } else {
      setInputPerM("2.00");
      setOutputPerM("10.00");
      setCacheReadPerM("0.20");
      setCacheWritePerM("2.50");
      setDiscount("1.0");
      setExplicitZero(false);
    }
  }, [modelId, rateCard]);

  const handleSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!modelId) return;
    const next: ModelRateCard = {
      modelId,
      vendor: rateCard?.vendor ?? "Custom",
      inputPerM: explicitZero ? 0 : Math.max(0, Number(inputPerM) || 0),
      outputPerM: explicitZero ? 0 : Math.max(0, Number(outputPerM) || 0),
      cacheReadPerM: explicitZero ? 0 : Math.max(0, Number(cacheReadPerM) || 0),
      cacheWritePerM: explicitZero ? 0 : Math.max(0, Number(cacheWritePerM) || 0),
      reasoningPerM: explicitZero ? 0 : rateCard?.reasoningPerM,
      cacheWrite1hPerM: explicitZero ? 0 : rateCard?.cacheWrite1hPerM,
      longContextThreshold: rateCard?.longContextThreshold,
      longContextInputMultiplier: rateCard?.longContextInputMultiplier,
      longContextOutputMultiplier: rateCard?.longContextOutputMultiplier,
      discountMultiplier: Math.max(0.01, Number(discount) || 1),
      status: explicitZero ? "explicit_zero" : "user_override",
      effectiveFrom: t.sourceUserOverride,
    };
    onSave(modelId, next);
    onClose();
  };

  return (
    <GlassDrawer
      open={Boolean(modelId)}
      title={t.pricingOverrideTitle}
      subtitle={modelId ? `${modelId} · ${t.pricingOverrideSub}` : undefined}
      closeLabel={t.close}
      onClose={onClose}
    >
      <form onSubmit={handleSubmit} className="space-y-4 text-[13px]">
        <label className="flex cursor-pointer items-center justify-between rounded-lg px-3.5 py-2.5 surface-card">
          <div>
            <div className="font-medium" style={{ color: "var(--text-primary)" }}>
              {t.markExplicitZero}
            </div>
            <div className="text-[12px]" style={{ color: "var(--text-muted)" }}>
              {t.markExplicitZeroDesc}
            </div>
          </div>
          <input
            type="checkbox"
            checked={explicitZero}
            onChange={(e) => setExplicitZero(e.target.checked)}
            className="h-4 w-4"
          />
        </label>

        <div className="grid grid-cols-2 gap-3">
          {(
            [
              ["Input ($ / 1M)", inputPerM, setInputPerM],
              ["Output ($ / 1M)", outputPerM, setOutputPerM],
              ["Cache Read ($ / 1M)", cacheReadPerM, setCacheReadPerM],
              ["Cache Write ($ / 1M)", cacheWritePerM, setCacheWritePerM],
            ] as const
          ).map(([label, val, setter]) => (
            <label key={label} className="block">
              <span className="mb-1 block text-[12px]" style={{ color: "var(--text-secondary)" }}>
                {label}
              </span>
              <input
                type="number"
                step="0.001"
                min="0"
                disabled={explicitZero}
                value={val}
                onChange={(e) => setter(e.target.value)}
                className="tnum w-full rounded-md px-3 py-1.5 text-[13px] disabled:opacity-45"
                style={{
                  backgroundColor: "var(--bg-surface)",
                  border: "1px solid var(--border-strong)",
                  color: "var(--text-primary)",
                }}
              />
            </label>
          ))}
        </div>

        <label className="block">
          <span className="mb-1 block text-[12px]" style={{ color: "var(--text-secondary)" }}>
            {t.discountLabel}
          </span>
          <input
            type="number"
            step="0.05"
            min="0.05"
            max="5"
            disabled={explicitZero}
            value={discount}
            onChange={(e) => setDiscount(e.target.value)}
            className="tnum w-36 rounded-md px-3 py-1.5 text-[13px] disabled:opacity-45"
            style={{
              backgroundColor: "var(--bg-surface)",
              border: "1px solid var(--border-strong)",
              color: "var(--text-primary)",
            }}
          />
        </label>

        <div
          className="flex items-center justify-end gap-2 pt-3"
          style={{ borderTop: "1px solid var(--glass-border)" }}
        >
          <button
            type="button"
            onClick={onClose}
            className="glass-btn rounded-md px-3.5 py-1.5 text-[13px]"
          >
            {t.cancel}
          </button>
          <button
            type="submit"
            className="rounded-md px-4 py-1.5 text-[13px] font-medium text-white"
            style={{ backgroundColor: "var(--accent)" }}
          >
            {t.save}
          </button>
        </div>
      </form>
    </GlassDrawer>
  );
}
