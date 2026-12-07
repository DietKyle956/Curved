import { mkdir, readFile, writeFile } from "node:fs/promises";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { diff } from "./normalize.ts";

export const PARITY_UPDATE = process.env.PARITY_UPDATE === "1";
export const GOLDEN_ROOT = resolve(import.meta.dirname, "..", "golden");

function assertGoldenName(name: string): string {
  if (typeof name !== "string" || name.trim() === "") {
    throw new Error("golden name must be a non-empty relative path");
  }
  if (isAbsolute(name)) {
    throw new Error(`golden path must be relative to ${GOLDEN_ROOT}: ${name}`);
  }
  const candidate = resolve(GOLDEN_ROOT, name);
  const relation = relative(GOLDEN_ROOT, candidate);
  if (
    relation === "" ||
    relation === ".." ||
    relation.startsWith(`..${sep}`) ||
    isAbsolute(relation)
  ) {
    throw new Error(`golden path escapes ${GOLDEN_ROOT}: ${name}`);
  }
  return candidate;
}

function isErrnoException(error: unknown): error is NodeJS.ErrnoException {
  return (
    typeof error === "object" &&
    error !== null &&
    "code" in error &&
    typeof error.code === "string"
  );
}

async function readGolden(file: string, name: string): Promise<string> {
  try {
    return await readFile(file, "utf8");
  } catch (error) {
    if (isErrnoException(error) && error.code === "ENOENT") {
      throw new Error(
        `golden missing; run npm run parity:generate (${name})`,
      );
    }
    throw error;
  }
}

function canonicalize(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map((entry) => canonicalize(entry));
  }
  if (value !== null && typeof value === "object") {
    const record = value as Record<string, unknown>;
    const sorted: Record<string, unknown> = {};
    for (const key of Object.keys(record).sort()) {
      sorted[key] = canonicalize(record[key]);
    }
    return sorted;
  }
  return value;
}

/** Pretty JSON with recursively sorted keys and one trailing newline. */
export function stableJsonText(actual: unknown): string {
  const value = typeof actual === "string" ? JSON.parse(actual) : actual;
  const text = JSON.stringify(canonicalize(value), null, 2);
  if (text === undefined) {
    throw new Error("cannot serialize a golden value of type undefined");
  }
  return `${text}\n`;
}

async function writeGolden(file: string, content: string): Promise<void> {
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, content, "utf8");
}

/** Reads and parses one golden JSON file without comparing it. */
export async function readJsonGolden<T>(name: string): Promise<T> {
  const text = await readGolden(assertGoldenName(name), name);
  try {
    return JSON.parse(text) as T;
  } catch (error) {
    throw new Error(
      `golden ${name} is not valid JSON: ${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
}

/**
 * Compares canonical JSON against `test/parity/golden/<name>`. With
 * PARITY_UPDATE=1 the file is rewritten first.
 */
export async function checkJsonGolden(
  name: string,
  actual: unknown,
): Promise<void> {
  const file = assertGoldenName(name);
  const text = stableJsonText(actual);
  if (PARITY_UPDATE) {
    await writeGolden(file, text);
  }

  const expectedText = await readGolden(file, name);
  let expected: unknown;
  try {
    expected = JSON.parse(expectedText) as unknown;
  } catch (error) {
    throw new Error(
      `golden ${name} is not valid JSON: ${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
  const actualValue = JSON.parse(text) as unknown;
  const difference = diff(expected, actualValue, name);
  if (difference !== null) {
    throw new Error(`golden mismatch for ${name}:\n${difference}`);
  }
}

/**
 * Compares exact text against `test/parity/golden/<name>`. With
 * PARITY_UPDATE=1 the file is rewritten first.
 */
export async function checkTextGolden(
  name: string,
  actual: string,
): Promise<void> {
  const file = assertGoldenName(name);
  if (PARITY_UPDATE) {
    await writeGolden(file, actual);
  }

  const expected = await readGolden(file, name);
  if (expected === actual) {
    return;
  }
  const difference = diff(expected, actual, name);
  throw new Error(
    `golden mismatch for ${name}:\n${difference ?? "text differs"}`,
  );
}
