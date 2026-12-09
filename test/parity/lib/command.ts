import { spawn, type ChildProcess } from "node:child_process";
import { createServer } from "node:net";
import { resolve } from "node:path";

export interface CommandSpec {
  bin: string;
  args: string[];
}

export interface RunResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

export interface McpRunResult extends RunResult {
  lines: string[];
}

export interface RunCliOptions {
  env?: Record<string, string | undefined>;
  cwd?: string;
  stdin?: string;
  timeoutMs?: number;
}

export interface RunMcpOptions {
  env?: Record<string, string | undefined>;
  cwd?: string;
  timeoutMs?: number;
  expectExit?: boolean;
}

export interface StartServerOptions {
  env: Record<string, string | undefined>;
  cwd?: string;
  readyTimeoutMs?: number;
  /** Overrides the server executable and argv; defaults to `serverCommand()`. */
  command?: CommandSpec;
}

export interface ServerHandle {
  baseUrl: string;
  port: number;
  stderr: () => string;
  close: () => Promise<void>;
  child: ChildProcess;
}

const REPO_ROOT = resolve(import.meta.dirname, "..", "..", "..");
const CLI_DEFAULT_BIN = resolve(REPO_ROOT, "target", "release", "curved");
const MCP_DEFAULT_ARGS = ["mcp"];
const SERVER_DEFAULT_ARGS = ["src/composition/server.ts"];
const DEFAULT_CLI_TIMEOUT_MS = 30_000;
const DEFAULT_MCP_TIMEOUT_MS = 15_000;
const DEFAULT_SERVER_READY_TIMEOUT_MS = 15_000;
const SERVER_FORCE_KILL_MS = 5_000;

const INHERITED_ENV = ["PATH", "HOME", "LANG", "TMPDIR"] as const;
const PASSED_ENV = [
  "DATABASE_URL",
  "CURVED_AGENT_TOKEN",
  "CURVED_UI_TOKEN",
  "GITHUB_WEBHOOK_SECRET",
  "COOKIE_SECURE",
  "CURVED_WEBAUTHN_ORIGINS",
  "CURVED_WEBAUTHN_RP_ID",
] as const;

function parseArgs(
  variable: string,
  raw: string | undefined,
  fallback: readonly string[],
): string[] {
  if (raw === undefined) {
    return [...fallback];
  }
  const trimmed = raw.trim();
  if (trimmed === "") {
    return [...fallback];
  }
  if (!trimmed.startsWith("[")) {
    return trimmed.split(/\s+/);
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch (error) {
    throw new Error(
      `${variable} must be a JSON array of strings or a whitespace-separated list`,
      { cause: error },
    );
  }
  if (
    !Array.isArray(parsed) ||
    parsed.some((entry) => typeof entry !== "string")
  ) {
    throw new Error(`${variable} must be a JSON array of strings`);
  }
  return [...parsed];
}

function commandSpec(
  binVariable: string,
  argsVariable: string,
  defaultArgs: readonly string[],
  defaultBin: string = process.execPath,
): CommandSpec {
  const rawBin = process.env[binVariable];
  return {
    bin:
      rawBin === undefined || rawBin === "" ? defaultBin : rawBin,
    args: parseArgs(
      argsVariable,
      process.env[argsVariable],
      defaultArgs,
    ),
  };
}

/**
 * The CLI is the Rust binary built at `target/release/curved`; the TypeScript
 * CLI was retired in CRV-37. `CURVED_CLI_BIN` overrides the binary, and
 * `CURVED_CLI_ARGS` overrides the empty default argv.
 */
export function cliCommand(): CommandSpec {
  return commandSpec(
    "CURVED_CLI_BIN",
    "CURVED_CLI_ARGS",
    [],
    CLI_DEFAULT_BIN,
  );
}

/**
 * MCP over stdio runs the Rust CLI's `mcp` subcommand
 * (`target/release/curved`) by default. `CURVED_MCP_BIN` overrides the binary
 * and `CURVED_MCP_ARGS` overrides the `["mcp"]` argv, so
 * `CURVED_MCP_BIN=node CURVED_MCP_ARGS=src/composition/mcp.ts` still targets
 * the legacy Node oracle.
 */
export function mcpCommand(): CommandSpec {
  return commandSpec(
    "CURVED_MCP_BIN",
    "CURVED_MCP_ARGS",
    MCP_DEFAULT_ARGS,
    CLI_DEFAULT_BIN,
  );
}

export function serverCommand(): CommandSpec {
  return commandSpec(
    "CURVED_SERVER_BIN",
    "CURVED_SERVER_ARGS",
    SERVER_DEFAULT_ARGS,
  );
}

/**
 * The Rust HTTP server: the parity CLI binary selected by `CURVED_CLI_BIN`
 * (default `target/release/curved`) invoked as `curved serve`. `CURVED_RS_BIN`
 * selects a different binary, as the acceptance harness does, and
 * `CURVED_RS_ARGS` overrides the leading argv.
 */
export function rustServerCommand(): CommandSpec {
  const rawBin = process.env.CURVED_RS_BIN;
  return {
    bin:
      rawBin === undefined || rawBin === ""
        ? cliCommand().bin
        : rawBin,
    args: parseArgs("CURVED_RS_ARGS", process.env.CURVED_RS_ARGS, ["serve"]),
  };
}

/**
 * The minimal child environment: a few process basics, the Curved variables a
 * surface may legitimately read, and caller overrides. PORT is never inherited;
 * startServer injects the port it reserved.
 */
export function baseEnv(
  extra: Record<string, string | undefined> = {},
): Record<string, string> {
  const env: Record<string, string> = {};
  for (const name of [...INHERITED_ENV, ...PASSED_ENV]) {
    const value = process.env[name];
    if (value !== undefined) {
      env[name] = value;
    }
  }
  for (const [name, value] of Object.entries(extra)) {
    if (value !== undefined) {
      env[name] = value;
    }
  }
  return env;
}

interface CaptureOptions {
  env?: Record<string, string | undefined>;
  cwd?: string;
  stdin?: string;
  timeoutMs: number;
}

function capture(
  spec: CommandSpec,
  extraArgs: readonly string[],
  options: CaptureOptions,
): Promise<RunResult> {
  const fullArgs = [...spec.args, ...extraArgs];
  const commandText = [spec.bin, ...fullArgs].join(" ");
  const child = spawn(spec.bin, fullArgs, {
    cwd: options.cwd ?? REPO_ROOT,
    env: baseEnv(options.env),
    stdio: [options.stdin === undefined ? "ignore" : "pipe", "pipe", "pipe"],
  });

  const stdout = child.stdout;
  const stderr = child.stderr;
  if (stdout === null || stderr === null) {
    child.kill("SIGKILL");
    return Promise.reject(
      new Error(`could not capture output from ${commandText}`),
    );
  }

  const { promise, resolve: settle, reject } =
    Promise.withResolvers<RunResult>();
  let out = "";
  let err = "";
  let settled = false;
  const timer = setTimeout(() => {
    if (settled) {
      return;
    }
    settled = true;
    child.kill("SIGKILL");
    const detail = err.trim() === "" ? "" : `\nstderr:\n${err.trimEnd()}`;
    reject(
      new Error(
        `command timed out after ${options.timeoutMs}ms: ${commandText}${detail}`,
      ),
    );
  }, options.timeoutMs);

  stdout.setEncoding("utf8");
  stderr.setEncoding("utf8");
  stdout.on("data", (chunk: string) => {
    out += chunk;
  });
  stderr.on("data", (chunk: string) => {
    err += chunk;
  });

  child.once("error", (error) => {
    if (settled) {
      return;
    }
    settled = true;
    clearTimeout(timer);
    reject(
      new Error(`could not run ${commandText}: ${error.message}`, {
        cause: error,
      }),
    );
  });
  child.once("close", (code) => {
    if (settled) {
      return;
    }
    settled = true;
    clearTimeout(timer);
    settle({ code, stdout: out, stderr: err });
  });

  if (options.stdin !== undefined) {
    child.stdin?.on("error", () => undefined);
    child.stdin?.end(options.stdin);
  }

  return promise;
}

/** Runs the CLI to completion. A timeout kills the child and rejects. */
export function runCli(
  args: readonly string[],
  options: RunCliOptions = {},
): Promise<RunResult> {
  return capture(cliCommand(), args, {
    env: options.env,
    cwd: options.cwd,
    stdin: options.stdin,
    timeoutMs: options.timeoutMs ?? DEFAULT_CLI_TIMEOUT_MS,
  });
}

/**
 * Applies every migration through the Rust binary's `migrate` subcommand
 * (`CURVED_CLI_BIN`, default `target/release/curved`). The Node runner was
 * retired in CRV-39; only the exit status is contract, never stdout.
 */
export async function migrateDatabase(databaseUrl: string): Promise<void> {
  const result = await runCli(["migrate"], {
    env: { DATABASE_URL: databaseUrl },
    timeoutMs: 120_000,
  });
  if (result.code !== 0) {
    throw new Error(
      `curved migrate failed with exit ${String(result.code)}\n${result.stderr.trimEnd()}`,
    );
  }
}

/**
 * Runs MCP over stdio through `mcpCommand()` (the Rust `curved mcp` by
 * default), writes each input line plus a newline, ends stdin, and splits
 * stdout into lines without trailing empties. Exit 0 is required unless
 * `expectExit` is false.
 */
export async function runMcp(
  inputLines: readonly string[],
  options: RunMcpOptions = {},
): Promise<McpRunResult> {
  const stdin = inputLines.map((line) => `${line}\n`).join("");
  const result = await capture(mcpCommand(), [], {
    env: options.env,
    cwd: options.cwd,
    stdin,
    timeoutMs: options.timeoutMs ?? DEFAULT_MCP_TIMEOUT_MS,
  });

  const lines = result.stdout.split(/\r?\n/);
  while (lines.length > 0 && lines[lines.length - 1] === "") {
    lines.pop();
  }

  if (options.expectExit !== false && result.code !== 0) {
    const detail =
      result.stderr.trim() === "" ? "" : `\nstderr:\n${result.stderr.trimEnd()}`;
    throw new Error(
      `mcp exited with code ${String(result.code)}${detail}`,
    );
  }

  return { ...result, lines };
}

/** Binds an ephemeral loopback port, closes it, and returns the port number. */
export function freePort(): Promise<number> {
  const server = createServer();
  const { promise, resolve: settle, reject } =
    Promise.withResolvers<number>();
  server.once("error", reject);
  server.listen(0, "127.0.0.1", () => {
    const address = server.address();
    if (address === null || typeof address === "string") {
      server.close();
      reject(new Error("could not determine a free port"));
      return;
    }
    const port = address.port;
    server.close((error) => {
      if (error) {
        reject(error);
        return;
      }
      settle(port);
    });
  });
  return promise;
}

/**
 * Starts the HTTP server on a reserved loopback port and waits for the exact
 * ready line. Stderr is retained for failure messages and the returned accessor.
 */
export async function startServer(
  options: StartServerOptions,
): Promise<ServerHandle> {
  const port = await freePort();
  const spec = options.command ?? serverCommand();
  const readyLine = `curved listening on http://127.0.0.1:${port}`;
  const commandText = [spec.bin, ...spec.args].join(" ");
  const child = spawn(spec.bin, spec.args, {
    cwd: options.cwd ?? REPO_ROOT,
    env: baseEnv({ ...options.env, PORT: String(port) }),
    stdio: ["ignore", "pipe", "pipe"],
  });

  const stdout = child.stdout;
  const stderr = child.stderr;
  if (stdout === null || stderr === null) {
    child.kill("SIGKILL");
    throw new Error(`could not capture output from ${commandText}`);
  }

  const readyTimeoutMs =
    options.readyTimeoutMs ?? DEFAULT_SERVER_READY_TIMEOUT_MS;
  const { promise, resolve: settle, reject } = Promise.withResolvers<void>();
  let stdoutBuffer = "";
  let stderrText = "";
  let ready = false;
  let failure: Error | null = null;
  let timer: NodeJS.Timeout | undefined;

  const fail = (error: Error): void => {
    if (ready || failure !== null) {
      return;
    }
    failure = error;
    clearTimeout(timer);
    child.kill("SIGKILL");
    reject(error);
  };

  stdout.setEncoding("utf8");
  stdout.on("data", (chunk: string) => {
    stdoutBuffer += chunk;
    for (;;) {
      const newline = stdoutBuffer.indexOf("\n");
      if (newline === -1) {
        return;
      }
      const line = stdoutBuffer.slice(0, newline);
      stdoutBuffer = stdoutBuffer.slice(newline + 1);
      if (line === readyLine && !ready && failure === null) {
        ready = true;
        clearTimeout(timer);
        settle();
      }
    }
  });

  stderr.setEncoding("utf8");
  stderr.on("data", (chunk: string) => {
    stderrText += chunk;
    if (stderrText.length > 20_000) {
      stderrText = stderrText.slice(-20_000);
    }
  });

  child.once("error", (error) => {
    fail(
      new Error(`could not start ${commandText}: ${error.message}`, {
        cause: error,
      }),
    );
  });
  child.once("close", (code, signal) => {
    if (ready || failure !== null) {
      return;
    }
    const detail =
      stderrText.trim() === ""
        ? ""
        : `\nstderr:\n${stderrText.trimEnd()}`;
    fail(
      new Error(
        `server exited before it listened (code ${String(code)}, signal ${String(signal)})${detail}`,
      ),
    );
  });

  timer = setTimeout(() => {
    const detail =
      stderrText.trim() === ""
        ? ""
        : `\nstderr:\n${stderrText.trimEnd()}`;
    fail(
      new Error(
        `server did not print "${readyLine}" within ${readyTimeoutMs}ms${detail}`,
      ),
    );
  }, readyTimeoutMs);

  await promise;

  let closing: Promise<void> | null = null;
  const close = (): Promise<void> => {
    if (closing !== null) {
      return closing;
    }
    const { promise: closePromise, resolve: resolveClose } =
      Promise.withResolvers<void>();
    closing = closePromise;
    if (child.exitCode !== null || child.signalCode !== null) {
      resolveClose();
      return closePromise;
    }
    let forceTimer: NodeJS.Timeout | undefined;
    child.once("close", () => {
      clearTimeout(forceTimer);
      resolveClose();
    });
    child.kill("SIGTERM");
    forceTimer = setTimeout(() => {
      if (child.exitCode === null && child.signalCode === null) {
        child.kill("SIGKILL");
      }
    }, SERVER_FORCE_KILL_MS);
    return closePromise;
  };

  return {
    baseUrl: `http://127.0.0.1:${port}`,
    port,
    stderr: () => stderrText,
    close,
    child,
  };
}

/** Starts the server, runs `fn`, and always closes the server. */
export async function withServer<T>(
  options: StartServerOptions,
  fn: (server: ServerHandle) => Promise<T> | T,
): Promise<T> {
  const server = await startServer(options);
  try {
    return await fn(server);
  } finally {
    await server.close();
  }
}
