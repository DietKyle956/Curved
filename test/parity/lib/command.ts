import { spawn, type ChildProcess } from "node:child_process";
import { createServer } from "node:net";
import { resolve } from "node:path";
import type { Readable } from "node:stream";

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
const SERVER_DEFAULT_ARGS = ["serve"];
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
  defaultBin: string,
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
 * (`target/release/curved`). `CURVED_MCP_BIN` overrides the binary and
 * `CURVED_MCP_ARGS` overrides the `["mcp"]` argv.
 */
export function mcpCommand(): CommandSpec {
  return commandSpec(
    "CURVED_MCP_BIN",
    "CURVED_MCP_ARGS",
    MCP_DEFAULT_ARGS,
    CLI_DEFAULT_BIN,
  );
}

/**
 * The HTTP server is the Rust binary selected by `CURVED_CLI_BIN` (default
 * `target/release/curved`) invoked as `curved serve`. `CURVED_RS_BIN` selects a
 * different binary, as the acceptance harness does, and `CURVED_RS_ARGS`
 * overrides the leading argv.
 */
export function serverCommand(): CommandSpec {
  const rawBin = process.env.CURVED_RS_BIN;
  return {
    bin:
      rawBin === undefined || rawBin === ""
        ? cliCommand().bin
        : rawBin,
    args: parseArgs(
      "CURVED_RS_ARGS",
      process.env.CURVED_RS_ARGS,
      SERVER_DEFAULT_ARGS,
    ),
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
 * An ordered line queue over a child's stdout. `next` resolves with the oldest
 * unread line; every line is also kept in `all` in arrival order.
 */
class LineQueue {
  readonly all: string[] = [];
  readonly #waiting: string[] = [];
  readonly #pending: Array<{
    resolve: (line: string) => void;
    reject: (error: Error) => void;
  }> = [];
  #buffer = "";
  #failure: Error | null = null;

  constructor(stream: Readable) {
    stream.setEncoding("utf8");
    stream.on("data", (chunk: string) => {
      this.#buffer += chunk;
      for (;;) {
        const newline = this.#buffer.indexOf("\n");
        if (newline === -1) {
          return;
        }
        const line = this.#buffer.slice(0, newline).replace(/\r$/, "");
        this.#buffer = this.#buffer.slice(newline + 1);
        this.#push(line);
      }
    });
    stream.on("end", () => {
      if (this.#buffer !== "") {
        const line = this.#buffer;
        this.#buffer = "";
        this.#push(line);
      }
      this.#fail(new Error("mcp stdout ended before the expected response"));
    });
    stream.on("error", (error: Error) => this.#fail(error));
  }

  #push(line: string): void {
    this.all.push(line);
    const waiter = this.#pending.shift();
    if (waiter !== undefined) {
      waiter.resolve(line);
      return;
    }
    this.#waiting.push(line);
  }

  #fail(error: Error): void {
    const failure = this.#failure ?? error;
    this.#failure = failure;
    for (const waiter of this.#pending.splice(0)) {
      waiter.reject(failure);
    }
  }

  next(): Promise<string> {
    const line = this.#waiting.shift();
    if (line !== undefined) {
      return Promise.resolve(line);
    }
    if (this.#failure !== null) {
      return Promise.reject(this.#failure);
    }
    const { promise, resolve, reject } = Promise.withResolvers<string>();
    this.#pending.push({ resolve, reject });
    return promise;
  }

  /** Rejects any outstanding read when the child closes. */
  close(): void {
    this.#fail(new Error("mcp closed before the expected response"));
  }
}

/**
 * Runs MCP over one stdio session, one id-bearing request at a time.
 *
 * The server answers requests concurrently, so writing a whole batch and
 * closing stdin races the responses and reorders them. Here each line is
 * written, and only a line carrying a JSON-RPC `id` is followed by a wait for
 * exactly one stdout line. Notifications are written without waiting. The next
 * request is never sent until the previous response has arrived, so stdout
 * order matches request order. The response id is not inspected.
 */
export async function runMcpSerialized(
  inputLines: readonly string[],
  options: RunMcpOptions = {},
): Promise<McpRunResult> {
  const spec = mcpCommand();
  const commandText = [spec.bin, ...spec.args].join(" ");
  const child = spawn(spec.bin, spec.args, {
    cwd: options.cwd ?? REPO_ROOT,
    env: baseEnv(options.env),
    stdio: ["pipe", "pipe", "pipe"],
  });

  const stdout = child.stdout;
  const stderr = child.stderr;
  if (stdout === null || stderr === null) {
    child.kill("SIGKILL");
    throw new Error(`could not capture output from ${commandText}`);
  }

  const timeoutMs = options.timeoutMs ?? DEFAULT_MCP_TIMEOUT_MS;
  const queue = new LineQueue(stdout);
  const { promise: aborted, reject: abort } = Promise.withResolvers<never>();
  aborted.catch(() => undefined);
  const closed = Promise.withResolvers<{
    code: number | null;
    signal: NodeJS.Signals | null;
  }>();
  let err = "";

  const fail = (error: Error): void => {
    abort(error);
    child.kill("SIGKILL");
  };
  const timer = setTimeout(() => {
    const detail = err.trim() === "" ? "" : `\nstderr:\n${err.trimEnd()}`;
    fail(
      new Error(
        `command timed out after ${timeoutMs}ms: ${commandText}${detail}`,
      ),
    );
  }, timeoutMs);

  stderr.setEncoding("utf8");
  stderr.on("data", (chunk: string) => {
    err += chunk;
  });
  child.stdin?.on("error", () => undefined);
  child.once("error", (error) => {
    fail(
      new Error(`could not run ${commandText}: ${error.message}`, {
        cause: error,
      }),
    );
  });
  child.once("close", (code, signal) => {
    queue.close();
    closed.resolve({ code, signal });
  });

  try {
    for (const line of inputLines) {
      child.stdin?.write(`${line}\n`);
      let message: unknown;
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      if (
        message === null ||
        typeof message !== "object" ||
        !("id" in message)
      ) {
        continue;
      }
      await Promise.race([queue.next(), aborted]);
    }
    child.stdin?.end();
    const { code } = await Promise.race([closed.promise, aborted]);
    if (options.expectExit !== false && code !== 0) {
      const detail =
        err.trim() === "" ? "" : `\nstderr:\n${err.trimEnd()}`;
      throw new Error(`mcp exited with code ${String(code)}${detail}`);
    }
    return {
      code,
      stdout: queue.all.map((entry) => `${entry}\n`).join(""),
      stderr: err,
      lines: [...queue.all],
    };
  } finally {
    clearTimeout(timer);
  }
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
