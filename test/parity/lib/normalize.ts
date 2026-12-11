/**
 * Normalization rules for the parity harness. Only values that are not part of
 * the public contract are replaced; everything else is compared as-is.
 */

export const ISO_TIMESTAMP_RE =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;
export const AGENT_TOKEN_RE = /^crv_[A-Za-z0-9_-]{32}$/;
export const NONCE_RE = /^[A-Za-z0-9_-]{32}$/;
/** WebAuthn options carry a 32-byte base64url challenge (43 characters). */
export const WEBAUTHN_CHALLENGE_RE = /^[A-Za-z0-9_-]{43}$/;

const TIMESTAMP_SCAN_RE = /\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z/g;
const AGENT_TOKEN_SCAN_RE = /crv_[A-Za-z0-9_-]*/g;
const SESSION_COOKIE_SCAN_RE = /curved_session=([^;\s"']*)/g;

export type NormalizedHeaderValue = string | string[];
export type NormalizedHeaders = Record<string, NormalizedHeaderValue>;

export interface CapturedResponse {
  status: number;
  headers: NormalizedHeaders;
  body: string;
  /** The un-normalized body, for a client that must echo a real nonce. */
  rawBody: string;
}

export function assertTimestampShape(value: string): void {
  if (typeof value !== "string" || !ISO_TIMESTAMP_RE.test(value)) {
    throw new Error(
      `expected an ISO-8601 UTC timestamp with millisecond precision, got ${JSON.stringify(value)}`,
    );
  }
}

export function assertTokenShape(value: string): void {
  if (typeof value !== "string" || !AGENT_TOKEN_RE.test(value)) {
    throw new Error(
      `expected an agent token shaped crv_<32 base64url chars>, got ${JSON.stringify(value)}`,
    );
  }
}

export function assertNonceShape(value: string): void {
  if (typeof value !== "string" || !NONCE_RE.test(value)) {
    throw new Error(
      `expected a 32-character base64url nonce, got ${JSON.stringify(value)}`,
    );
  }
}

/**
 * Recursively replaces only contract-free values. Object and array insertion
 * order is preserved so callers can serialize the result deterministically.
 */
export function normalizeValue(value: unknown, key?: string): unknown {
  if (typeof value === "string") {
    if (ISO_TIMESTAMP_RE.test(value)) {
      return "<timestamp>";
    }
    if (key === "token" && AGENT_TOKEN_RE.test(value)) {
      return "<token>";
    }
    if (key === "challengeId" && NONCE_RE.test(value)) {
      return "<nonce>";
    }
    if (key === "challenge" && NONCE_RE.test(value)) {
      return "<nonce>";
    }
    if (key === "challenge" && WEBAUTHN_CHALLENGE_RE.test(value)) {
      return "<challenge>";
    }
    return value;
  }

  if (Array.isArray(value)) {
    return value.map((entry) => normalizeValue(entry));
  }

  if (value !== null && typeof value === "object") {
    const normalized: Record<string, unknown> = {};
    for (const [entryKey, entryValue] of Object.entries(value)) {
      normalized[entryKey] = normalizeValue(entryValue, entryKey);
    }
    return normalized;
  }

  return value;
}

export function normalizeJsonText(text: string): string {
  const parsed = JSON.parse(text) as unknown;
  return `${JSON.stringify(normalizeValue(parsed), null, 2)}\n`;
}

/**
 * Normalizes plain text (CLI output, headers, cookies) by exact shape. Any
 * `crv_` or `curved_session=` value with the wrong shape is rejected instead of
 * being silently replaced.
 */
export function normalizeRawText(text: string): string {
  let normalized = text.replace(TIMESTAMP_SCAN_RE, () => "<timestamp>");

  normalized = normalized.replace(AGENT_TOKEN_SCAN_RE, (match) => {
    assertTokenShape(match);
    return "<token>";
  });

  normalized = normalized.replace(
    SESSION_COOKIE_SCAN_RE,
    (match, rawValue: string) => {
      if (rawValue === "") {
        return match;
      }
      assertNonceShape(rawValue);
      return "curved_session=<nonce>";
    },
  );

  return normalized;
}

/** Replaces only the `curved_session` value, preserving every attribute. */
export function normalizeSetCookie(value: string): string {
  return value.replace(
    /(^|;\s*)curved_session=([^;]*)/g,
    (match, prefix: string, rawValue: string) => {
      if (rawValue === "") {
        return match;
      }
      assertNonceShape(rawValue);
      return `${prefix}curved_session=<nonce>`;
    },
  );
}

const ALLOWED_HEADERS = [
  "content-type",
  "cache-control",
  "set-cookie",
  "location",
  "x-accel-buffering",
] as const;

/**
 * Lowercases and allowlists response headers. Date, content-length, connection,
 * keep-alive, transfer-encoding, and every other hop-by-hop or run-specific
 * header are dropped.
 */
export function normalizeHeaders(headers: Headers): NormalizedHeaders {
  const normalized: NormalizedHeaders = {};
  for (const name of ALLOWED_HEADERS) {
    if (name === "set-cookie") {
      const cookies =
        typeof headers.getSetCookie === "function"
          ? headers.getSetCookie()
          : [];
      if (cookies.length > 0) {
        normalized[name] = cookies.map(normalizeSetCookie);
      }
      continue;
    }
    const value = headers.get(name);
    if (value !== null) {
      normalized[name] = value;
    }
  }
  return normalized;
}

/**
 * Captures a fetch response as status, allowlisted headers, and a normalized
 * body. SSE responses have no finite body and are rejected.
 */
export async function captureResponse(
  response: Response,
): Promise<CapturedResponse> {
  const contentType = response.headers.get("content-type") ?? "";
  const mediaType = (contentType.split(";", 1)[0] ?? "").trim().toLowerCase();

  if (mediaType === "text/event-stream") {
    throw new Error(
      "cannot capture a text/event-stream response; consume the stream and compare its events instead",
    );
  }

  const body = await response.text();
  const isJson = mediaType === "application/json" || mediaType.endsWith("+json");
  return {
    status: response.status,
    headers: normalizeHeaders(response.headers),
    rawBody: body,
    // HEAD responses keep the JSON content type but carry no body; an empty
    // body is the recorded transcript for them, not malformed JSON.
    body:
      isJson && body !== ""
        ? normalizeJsonText(body)
        : normalizeRawText(body),
  };
}

function valueLabel(value: unknown): string {
  if (value === undefined) {
    return "undefined";
  }
  const text = JSON.stringify(value);
  return text === undefined ? String(value) : text;
}

function childPath(path: string, key: string): string {
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(key)
    ? `${path}.${key}`
    : `${path}[${JSON.stringify(key)}]`;
}

function typeOf(value: unknown): string {
  if (value === null) {
    return "null";
  }
  return Array.isArray(value) ? "array" : typeof value;
}

function collectDifferences(
  expected: unknown,
  actual: unknown,
  path: string,
  differences: string[],
): void {
  if (Object.is(expected, actual)) {
    return;
  }

  const expectedType = typeOf(expected);
  const actualType = typeOf(actual);
  if (expectedType !== actualType) {
    differences.push(
      `${path}: expected ${expectedType} ${valueLabel(expected)}, got ${actualType} ${valueLabel(actual)}`,
    );
    return;
  }

  if (Array.isArray(expected) && Array.isArray(actual)) {
    if (expected.length !== actual.length) {
      differences.push(
        `${path}.length: expected ${expected.length}, got ${actual.length}`,
      );
    }
    const shared = Math.min(expected.length, actual.length);
    for (let index = 0; index < shared; index += 1) {
      collectDifferences(
        expected[index],
        actual[index],
        `${path}[${index}]`,
        differences,
      );
    }
    for (let index = shared; index < expected.length; index += 1) {
      differences.push(
        `${path}[${index}]: expected ${valueLabel(expected[index])}, got <missing>`,
      );
    }
    for (let index = shared; index < actual.length; index += 1) {
      differences.push(
        `${path}[${index}]: expected <missing>, got ${valueLabel(actual[index])}`,
      );
    }
    return;
  }

  if (
    expected !== null &&
    actual !== null &&
    typeof expected === "object" &&
    typeof actual === "object"
  ) {
    const expectedRecord = expected as Record<string, unknown>;
    const actualRecord = actual as Record<string, unknown>;
    for (const key of Object.keys(expectedRecord)) {
      const pathToChild = childPath(path, key);
      if (!Object.hasOwn(actualRecord, key)) {
        differences.push(
          `${pathToChild}: missing in actual (expected ${valueLabel(expectedRecord[key])})`,
        );
        continue;
      }
      collectDifferences(
        expectedRecord[key],
        actualRecord[key],
        pathToChild,
        differences,
      );
    }
    for (const key of Object.keys(actualRecord)) {
      if (!Object.hasOwn(expectedRecord, key)) {
        differences.push(
          `${childPath(path, key)}: unexpected in actual (got ${valueLabel(actualRecord[key])})`,
        );
      }
    }
    return;
  }

  differences.push(
    `${path}: expected ${valueLabel(expected)}, got ${valueLabel(actual)}`,
  );
}

/** Returns a readable, deterministic description of the first mismatch, or null. */
export function diff(
  expected: unknown,
  actual: unknown,
  path = "$",
): string | null {
  const differences: string[] = [];
  collectDifferences(expected, actual, path, differences);
  return differences.length === 0 ? null : differences.join("\n");
}
