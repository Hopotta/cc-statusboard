import { resolveRateCard } from "../pricingEngine";
import type { I18nDict } from "../i18n";
import type { ComputedSessionRow, ModelRateCard } from "../types";
import { GlassDrawer } from "./GlassDrawer";
import { SessionInspectorBody } from "./VisualPrimitives";

export function SessionDrawer({
  session,
  catalog,
  pricingSyncMeta,
  t,
  approxUsd,
  onClose,
  onOpenPricing,
}: {
  session: ComputedSessionRow | null;
  catalog: Record<string, ModelRateCard>;
  pricingSyncMeta?: { catalogVersion: string; source: "bundled" | "remote" | "offline_fallback" };
  t: I18nDict;
  approxUsd: boolean;
  onClose: () => void;
  onOpenPricing: (modelId: string) => void;
}) {
  const rateCard = session
    ? resolveRateCard(session.modelId, catalog).rate ??
      resolveRateCard(session.displayModelId, catalog).rate
    : undefined;

  return (
    <GlassDrawer
      open={Boolean(session)}
      title={t.sessionDetailTitle}
      subtitle={session ? `${session.project} · ${session.displayModelId}` : undefined}
      closeLabel={t.close}
      onClose={onClose}
    >
      {session && (
        <SessionInspectorBody
          session={session}
          rateCard={rateCard}
          catalogVersion={pricingSyncMeta?.catalogVersion}
          catalogSource={pricingSyncMeta?.source}
          t={t}
          approxUsd={approxUsd}
          onOpenPricing={(mid) => {
            onClose();
            onOpenPricing(mid);
          }}
        />
      )}
    </GlassDrawer>
  );
}
