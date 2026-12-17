import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { test } from "node:test";

const REPO_ROOT = resolve(import.meta.dirname, "..");

function readRepoFile(relativePath: string): string {
  return readFileSync(resolve(REPO_ROOT, relativePath), "utf8");
}

/** The data rows of the first table under `## <heading>`, header and separator removed. */
function sectionRows(markdown: string, heading: string): string[][] {
  const lines = markdown.split("\n");
  const start = lines.findIndex((line) => line.trim() === `## ${heading}`);
  assert.notEqual(start, -1, `missing section ## ${heading}`);

  const table: string[][] = [];
  for (let index = start + 1; index < lines.length; index += 1) {
    const line = lines[index]!;
    if (line.startsWith("## ")) break;
    if (!line.startsWith("|")) continue;
    table.push(
      line
        .split("|")
        .slice(1, -1)
        .map((cell) => cell.trim()),
    );
  }

  assert.ok(table.length >= 2, `section ## ${heading} has no table`);
  return table.slice(2);
}

/** A table cell with one enclosing code span removed. */
function plainCell(cell: string): string {
  const code = /^`(.+)`$/.exec(cell);
  return code ? code[1]! : cell;
}

function assertExactSet(
  matrixRows: string[][],
  source: readonly string[],
  label: string,
): void {
  const keys = matrixRows.map((row) => plainCell(row[0]!));

  assert.equal(new Set(keys).size, keys.length, `${label} has duplicate rows`);
  assert.equal(
    keys.length,
    source.length,
    `${label} row count ${keys.length} differs from source count ${source.length}`,
  );

  for (const key of source) {
    assert.ok(keys.includes(key), `${label} is missing the row for ${key}`);
  }
  for (const key of keys) {
    assert.ok(source.includes(key), `${label} has an unexpected row for ${key}`);
  }

  for (const row of matrixRows) {
    assert.ok(
      row[1] !== undefined && row[1].length > 0,
      `${label} row ${plainCell(row[0]!)} has an empty Actor cell`,
    );
  }
}

/**
 * The frozen CLI golden catalog is authoritative now that the TypeScript CLI is
 * gone. A path is a leaf when no other catalog path extends it by a space.
 */
function cliLeafPaths(catalog: readonly string[]): string[] {
  return catalog.filter(
    (path) =>
      path.length > 0 &&
      !catalog.some((other) => other.startsWith(`${path} `)),
  );
}

test("the capability matrix CLI table matches the help catalog", () => {
  const golden: Array<{ paths?: string[] }> = JSON.parse(
    readRepoFile("test/parity/golden/cli.json"),
  );
  const catalog = golden[0]?.paths;
  assert.ok(
    catalog !== undefined && catalog.length > 0,
    "frozen CLI golden catalog has no paths",
  );

  const matrix = readRepoFile("docs/capability-matrix.md");
  assertExactSet(
    sectionRows(matrix, "CLI commands"),
    cliLeafPaths(catalog),
    "CLI commands",
  );
});

test("the capability matrix MCP table matches the registered tools", () => {
  const server = readRepoFile("crates/curved-mcp/src/specs.rs");
  const tools = [...server.matchAll(/\bname:\s*"([a-z_]+)"/g)].map(
    (match) => match[1]!,
  );
  assert.equal(
    tools.length,
    24,
    "the MCP server no longer registers twenty-four tools",
  );

  const matrix = readRepoFile("docs/capability-matrix.md");
  assertExactSet(sectionRows(matrix, "MCP tools"), tools, "MCP tools");
});

test("the capability matrix HTTP table matches the API route table", () => {
  const routes = sectionRows(readRepoFile("docs/api.md"), "Routes").map((row) => {
    const method = plainCell(row[0] ?? "");
    const path = plainCell(row[1] ?? "");
    return `${method} ${path}`;
  });

  const matrix = readRepoFile("docs/capability-matrix.md");
  assertExactSet(sectionRows(matrix, "HTTP routes"), routes, "HTTP routes");
});
