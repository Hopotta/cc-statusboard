/**
 * Model identity & thinking_effort normalization.
 * Mirrors the planned Rust `crates/pricing::normalize_model_id` contract:
 *  - Detects trailing thinking_effort tokens (`low`, `medium`, `med`, `high`,
 *    `xhigh`, `max`, `ultra`, `minimal`, `none`, `thinking`) separated by `-`, `_`, or `:`.
 *  - Strips the effort suffix for unified visual display and pricing lookup,
 *    while retaining `thinkingEffort` as structured metadata.
 */

export const THINKING_EFFORT_LEVELS = [
  "xhigh",
  "ultra",
  "max",
  "high",
  "medium",
  "med",
  "low",
  "minimal",
  "none",
  "thinking",
] as const;

export type ThinkingEffort = (typeof THINKING_EFFORT_LEVELS)[number];

export interface ParsedModelIdentity {
  rawModelId: string;
  /** Cleaned model ID without vendor prefix or thinking_effort suffix. */
  baseModel: string;
  /** Optional family fallback with trailing `-preview` / `-exp` / `-latest` / `-YYYYMMDD` stripped. */
  familyFallback: string | null;
  /** Detected thinking effort suffix, if present. */
  thinkingEffort: ThinkingEffort | null;
}

const EFFORT_PATTERN = new RegExp(
  `(?:[-_:])(${THINKING_EFFORT_LEVELS.join("|")})$`,
  "i",
);

const VENDOR_PREFIX_PATTERN =
  /^(?:anthropic|openai|google|deepseek|minimax|openrouter|zhipu|z-ai|moonshotai|x-ai|qwen|meta-llama)\//i;
const RELEASE_TAG_PATTERN =
  /(?:-(?:preview|exp|experimental|latest|thinking)|-\d{8}|@\d{8}|-\d{4}-\d{2}-\d{2})$/i;

export function parseModelIdentity(rawModelId: string): ParsedModelIdentity {
  const trimmed = rawModelId.trim();
  const withoutVendor = trimmed.replace(VENDOR_PREFIX_PATTERN, "");
  const match = withoutVendor.match(EFFORT_PATTERN);
  let baseModel = withoutVendor;
  let thinkingEffort: ThinkingEffort | null = null;
  if (match) {
    const candidate = withoutVendor.slice(0, match.index).trim();
    if (candidate.length > 0) {
      baseModel = candidate;
      thinkingEffort = match[1].toLowerCase() as ThinkingEffort;
    }
  }
  const strippedTag = baseModel.replace(RELEASE_TAG_PATTERN, "").trim();
  const familyFallback =
    strippedTag.length > 0 && strippedTag !== baseModel ? strippedTag : null;

  return {
    rawModelId: trimmed,
    baseModel,
    familyFallback,
    thinkingEffort,
  };
}
