import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import ts from "typescript";

const dateSource = await readFile(
  new URL("../src/utils/date.ts", import.meta.url),
  "utf8",
);
const compiled = ts.transpileModule(dateSource, {
  compilerOptions: {
    module: ts.ModuleKind.ES2022,
    target: ts.ScriptTarget.ES2022,
  },
}).outputText;
const dateUtils = await import(
  `data:text/javascript;base64,${Buffer.from(compiled).toString("base64")}`
);

const cases = [
  ["2026-10-15T12:34:56.789Z", 1, "2026-09-15"],
  ["2026-10-15T12:34:56.789Z", 3, "2026-07-15"],
  ["2026-10-15T12:34:56.789Z", 6, "2026-04-15"],
  ["2026-10-15T12:34:56.789Z", 12, "2025-10-15"],
  ["2026-03-31T00:00:00.000Z", 1, "2026-02-28"],
  ["2024-03-31T00:00:00.000Z", 1, "2024-02-29"],
  ["2024-02-29T00:00:00.000Z", 12, "2023-02-28"],
  ["2026-10-31T08:00:00.000Z", 1, "2026-09-30"],
  ["2026-01-31T08:00:00.000Z", 1, "2025-12-31"],
];

for (const [today, months, expected] of cases) {
  const result = dateUtils.subtractUtcCalendarMonths(new Date(today), months);
  assert.equal(dateUtils.utcISODate(result), expected, `${months} month(s) before ${today}`);
}

assert.equal(
  dateUtils.subtractUtcCalendarMonths(new Date("2026-10-15T12:34:56.789Z"), 1).toISOString(),
  "2026-09-15T12:34:56.789Z",
  "preserves the time within the UTC date",
);
assert.throws(
  () => dateUtils.subtractUtcCalendarMonths(new Date("2026-10-15T00:00:00Z"), -1),
  RangeError,
);

console.log(`Passed ${cases.length + 2} rolling date range checks.`);
