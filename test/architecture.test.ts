import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve as resolvePath } from "node:path";
import { test } from "node:test";

const REPO_ROOT = resolvePath(import.meta.dirname, "..");
const CHECKER = join(REPO_ROOT, "scripts", "check-architecture.mjs");

type RunResult = { code: number | null; stdout: string; stderr: string };

// Passing a null root runs the checker the way `npm run check` does: from the
// repository root, with the default root derived from the script location.
function runChecker(root: string | null): Promise<RunResult> {
  const { promise, resolve, reject } = Promise.withResolvers<RunResult>();
  const args =
    root === null
      ? [join("scripts", "check-architecture.mjs")]
      : [CHECKER, "--root", root];
  const child = spawn(process.execPath, args, { cwd: REPO_ROOT });
  let stdout = "";
  let stderr = "";
  child.stdout.setEncoding("utf8");
  child.stderr.setEncoding("utf8");
  child.stdout.on("data", (chunk: string) => {
    stdout += chunk;
  });
  child.stderr.on("data", (chunk: string) => {
    stderr += chunk;
  });
  child.on("error", reject);
  child.on("close", (code) => resolve({ code, stdout, stderr }));
  return promise;
}

async function withFixture(
  files: Record<string, string>,
  body: (root: string) => Promise<void>,
): Promise<void> {
  const root = await mkdtemp(join(tmpdir(), "curved-arch-"));
  try {
    for (const [relativePath, contents] of Object.entries(files)) {
      const target = join(root, relativePath);
      await mkdir(dirname(target), { recursive: true });
      await writeFile(target, contents, "utf8");
    }
    await body(root);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
}

test("the repository follows the import-direction rules", async () => {
  const result = await runChecker(null);
  assert.equal(result.code, 0, result.stderr);
  assert.match(result.stdout, /architecture: ok/);
});

test("web ui code may not import an adapter", async () => {
  await withFixture(
    {
      "web/src/ui/bad.ts":
        'import { api } from "../adapters/api-client.ts";\n',
      "web/src/adapters/api-client.ts": "export const api = {};\n",
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/ui\/bad\.ts/);
      assert.match(result.stderr, /web-ui-layer/);
    },
  );
});

test("web application code may not import an adapter", async () => {
  await withFixture(
    {
      "web/src/application/bad.ts":
        'import { createApiClient } from "../adapters/api-client.ts";\n',
      "web/src/adapters/api-client.ts": "export const createApiClient = () => ({});\n",
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/application\/bad\.ts/);
      assert.match(result.stderr, /web-application-layer/);
    },
  );
});

test("web adapter code may not import ui", async () => {
  await withFixture(
    {
      "web/src/adapters/bad.ts":
        'import { Button } from "../ui/button.tsx";\n',
      "web/src/ui/button.tsx": "export const Button = () => null;\n",
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/adapters\/bad\.ts/);
      assert.match(result.stderr, /web-adapter-layer/);
    },
  );
});

test("web domain code may not import react", async () => {
  await withFixture(
    {
      "web/src/domain/bad.ts": 'import type { ReactNode } from "react";\n',
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/domain\/bad\.ts/);
      assert.match(result.stderr, /web-domain-layer/);
    },
  );
});

test("web code may not import a module outside the web tree", async () => {
  await withFixture(
    {
      "web/src/from-scripts.ts":
        'import "../../scripts/check-docs.mjs";\n',
      "web/src/from-test.ts": 'import "../../test/x.ts";\n',
      "web/src/from-src.ts": 'import "../../src/x.ts";\n',
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/from-scripts\.ts/);
      assert.match(result.stderr, /web\/src\/from-test\.ts/);
      assert.match(result.stderr, /web\/src\/from-src\.ts/);
      assert.equal(
        (result.stderr.match(/web-backend-import/g) ?? []).length,
        3,
      );
    },
  );
});

test("web domain code may not import a backend module", async () => {
  await withFixture(
    {
      "web/src/domain/bad.ts":
        'import type { Ports } from "../../../src/application/ports.ts";\n',
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/domain\/bad\.ts/);
      assert.match(result.stderr, /web-backend-import/);
    },
  );
});

test("web domain code may not redeclare a contract symbol", async () => {
  await withFixture(
    {
      "web/src/domain/contract.generated.ts":
        'export const STATUSES = ["backlog"] as const;\n',
      "web/src/domain/redeclare.ts":
        'export const STATUSES = ["backlog"] as const;\n',
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 1);
      assert.match(result.stderr, /web\/src\/domain\/redeclare\.ts/);
      assert.match(result.stderr, /web-contract-declaration/);
      assert.doesNotMatch(result.stderr, /contract\.generated\.ts/);
    },
  );
});

test("web domain code may re-export a contract symbol", async () => {
  await withFixture(
    {
      "web/src/domain/reexport.ts":
        'export type { Status } from "./contract.generated.ts";\n',
    },
    async (root) => {
      const result = await runChecker(root);
      assert.equal(result.code, 0, result.stderr);
      assert.match(result.stdout, /architecture: ok/);
    },
  );
});
