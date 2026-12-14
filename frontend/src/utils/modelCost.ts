import { formatUSD } from "./format";

export type ModelCostDisplay = {
  value: string;
  title?: string;
  partial: boolean;
};

/** Distinguish absent prices from real zero-cost rows in model summaries. */
export function modelCostDisplay(
  cost: number,
  hasUnpricedUsage = false,
): ModelCostDisplay {
  if (hasUnpricedUsage && cost === 0) {
    return { value: "—", title: "No published rate", partial: false };
  }
  if (hasUnpricedUsage) {
    return {
      value: formatUSD(cost),
      title: "Partial estimate: some usage has no published rate.",
      partial: true,
    };
  }
  return { value: formatUSD(cost), partial: false };
}
