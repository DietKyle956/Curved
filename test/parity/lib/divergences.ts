import { readFileSync } from "node:fs";
import { resolve } from "node:path";

export interface Divergence {
  surface: string;
  case: string;
  field: string;
  expected: string;
  actual: string;
  authority: string;
}

export interface DifferenceAcceptance {
  accepted: boolean;
  divergence?: Divergence;
  reason?: string;
}

const DIVERGENCES_FILE = resolve(
  import.meta.dirname,
  "..",
  "divergences.toml",
);

const REQUIRED_KEYS = [
  "surface",
  "case",
  "field",
  "expected",
  "actual",
  "authority",
] as const;
type RequiredKey = (typeof REQUIRED_KEYS)[number];
const REQUIRED_KEY_LOOKUP: Record<string, true> = Object.fromEntries(
  REQUIRED_KEYS.map((key) => [key, true]),
);

interface ParsedEntry {
  line: number;
  values: Map<string, string>;
}

/** Removes a trailing `#` comment while leaving hashes inside strings alone. */
function stripComment(line: string): string {
  let inString = false;
  let escaped = false;
  for (let index = 0; index < line.length; index += 1) {
    const character = line[index];
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (character === "\\") {
        escaped = true;
      } else if (character === '"') {
        inString = false;
      }
      continue;
    }
    if (character === '"') {
      inString = true;
    } else if (character === "#") {
      return line.slice(0, index);
    }
  }
  return line;
}

function parseStringValue(rawValue: string, line: number): string {
  const value = rawValue.trim();
  if (value.length < 2 || !value.startsWith('"') || !value.endsWith('"')) {
    throw new Error(`line ${line}: expected a double-quoted string value`);
  }

  const inner = value.slice(1, -1);
  let result = "";
  for (let index = 0; index < inner.length; index += 1) {
    const character = inner[index];
    if (character === '"') {
      throw new Error(`line ${line}: unescaped quote in string value`);
    }
    if (character !== "\\") {
      result += character;
      continue;
    }
    index += 1;
    if (index >= inner.length) {
      throw new Error(`line ${line}: trailing backslash in string value`);
    }
    const escape = inner[index];
    switch (escape) {
      case "n":
        result += "\n";
        break;
      case "t":
        result += "\t";
        break;
      case '"':
        result += '"';
        break;
      case "\\":
        result += "\\";
        break;
      default:
        throw new Error(
          `line ${line}: unsupported escape sequence \\${String(escape)}`,
        );
    }
  }
  return result;
}

/** Parses the checked-in TOML subset: comments, `[[divergence]]`, key = "value". */
export function parseDivergences(text: string): Divergence[] {
  const entries: ParsedEntry[] = [];
  let current: ParsedEntry | null = null;

  const lines = text.split(/\r?\n/);
  for (let index = 0; index < lines.length; index += 1) {
    const lineNumber = index + 1;
    const line = stripComment(lines[index] ?? "").trim();
    if (line === "") {
      continue;
    }
    if (line === "[[divergence]]") {
      if (current !== null) {
        entries.push(current);
      }
      current = { line: lineNumber, values: new Map() };
      continue;
    }
    if (line.startsWith("[")) {
      throw new Error(
        `line ${lineNumber}: only [[divergence]] tables are supported`,
      );
    }
    if (current === null) {
      throw new Error(
        `line ${lineNumber}: key outside a [[divergence]] table`,
      );
    }

    const match = /^([A-Za-z0-9_]+)\s*=\s*(.*)$/.exec(line);
    const key = match?.[1];
    const rawValue = match?.[2];
    if (key === undefined || rawValue === undefined) {
      throw new Error(`line ${lineNumber}: expected key = "value"`);
    }
    if (!Object.hasOwn(REQUIRED_KEY_LOOKUP, key)) {
      throw new Error(`line ${lineNumber}: unknown key "${key}"`);
    }
    if (current.values.has(key)) {
      throw new Error(`line ${lineNumber}: duplicate key "${key}"`);
    }
    current.values.set(key, parseStringValue(rawValue, lineNumber));
  }
  if (current !== null) {
    entries.push(current);
  }

  return entries.map((entry, index) => {
    const missing = REQUIRED_KEYS.filter(
      (key) => !entry.values.has(key),
    );
    if (missing.length > 0) {
      throw new Error(
        `divergence ${index + 1} (line ${entry.line}) is missing ${missing.join(", ")}`,
      );
    }
    const value = (key: RequiredKey): string => {
      const found = entry.values.get(key);
      if (found === undefined) {
        throw new Error(`divergence ${index + 1} is missing ${key}`);
      }
      return found;
    };
    return {
      surface: value("surface"),
      case: value("case"),
      field: value("field"),
      expected: value("expected"),
      actual: value("actual"),
      authority: value("authority"),
    };
  });
}

let cached: readonly Divergence[] | null = null;

/** Loads the checked-in divergence allowlist once per process. */
export function loadDivergences(): readonly Divergence[] {
  if (cached === null) {
    cached = parseDivergences(readFileSync(DIVERGENCES_FILE, "utf8"));
  }
  return cached;
}

/**
 * Resolves the small observation vocabulary the allowlist uses for values that
 * are shaped, not literal. Everything else must match exactly.
 */
function matchesObservation(pattern: string, value: string): boolean {
  switch (pattern) {
    case "<empty>":
      return value === "";
    case "<help-output>":
      return /^Usage: curved\b/.test(value);
    case "<applied-lines>": {
      const lines = value.split("\n").filter((line) => line !== "");
      return (
        lines.length > 0 && lines.every((line) => /^applied \S+$/.test(line))
      );
    }
    case "<version-list>":
      return /^[A-Za-z0-9_]+(?:, [A-Za-z0-9_]+)*\n$/.test(value);
    default:
      return value === pattern;
  }
}

/**
 * Accepts an observed difference only when the allowlist names the exact
 * surface, case, and field, and records the expected -> actual direction.
 * An entry may use an observation class such as `<empty>`, `<help-output>`,
 * `<applied-lines>`, or `<version-list>`; every other value is exact.
 * Equal values never need a divergence entry.
 */
export function acceptDifference(
  surface: string,
  caseId: string,
  field: string,
  expected: string,
  actual: string,
): DifferenceAcceptance {
  if (expected === actual) {
    return {
      accepted: true,
      reason: "values match; no divergence is needed",
    };
  }

  const matches = loadDivergences().filter(
    (entry) =>
      entry.surface === surface &&
      entry.case === caseId &&
      entry.field === field,
  );
  if (matches.length === 0) {
    return {
      accepted: false,
      reason: `no divergence entry for ${surface}/${caseId}/${field}`,
    };
  }
  if (matches.length > 1) {
    return {
      accepted: false,
      reason: `multiple divergence entries for ${surface}/${caseId}/${field}`,
    };
  }

  const entry = matches[0];
  if (entry === undefined) {
    return {
      accepted: false,
      reason: `no divergence entry for ${surface}/${caseId}/${field}`,
    };
  }
  if (
    !matchesObservation(entry.expected, expected) ||
    !matchesObservation(entry.actual, actual)
  ) {
    return {
      accepted: false,
      reason: `divergence for ${surface}/${caseId}/${field} records expected ${JSON.stringify(entry.expected)} -> actual ${JSON.stringify(entry.actual)}, but observed expected ${JSON.stringify(expected)} -> actual ${JSON.stringify(actual)}`,
    };
  }
  return { accepted: true, divergence: entry };
}
