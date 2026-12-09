#!/usr/bin/env node
// Architecture check for the curved web contract (ARCH.md section 9): import
// direction rules inside web/src plus the single-source rule for shared
// contract symbols. Plain Node ESM, no dependencies: one rule table, one
// resolver, one walker.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = dirname(fileURLToPath(import.meta.url));
const SKIP_DIRS = new Set(["node_modules", "dist"]);
const WEB_EXTENSIONS = [".ts", ".tsx"];

// A static import/export (`from "x"`), a side-effect import (`import "x"`),
// a dynamic import, and a CommonJS require.
const SPECIFIER_PATTERNS = [
  /\bfrom\s*["']([^"']+)["']/g,
  /\bimport\s*\(\s*["']([^"']+)["']\s*\)/g,
  /\bimport\s*["']([^"']+)["']/g,
  /\brequire\s*\(\s*["']([^"']+)["']\s*\)/g,
];

// The generated module is the only place web code may define these symbols;
// every other declaration is a second source of truth.
const CONTRACT_MODULE = "web/src/domain/contract.generated.ts";
const CONTRACT_SYMBOLS = [
  "STATUSES",
  "PROJECT_STATUSES",
  "FEATURE_STATUSES",
  "EVENT_KINDS",
  "ACTOR_TYPES",
  "PRIORITIES",
  "PROJECT_KEY_PATTERN",
  "Status",
  "ProjectStatus",
  "FeatureStatus",
  "EventKind",
  "ActorType",
  "Priority",
];
// Only declarations match; `export type { Status } from "..."` re-exports the
// symbol without declaring it and is allowed.
const CONTRACT_DECLARATION_PATTERN = new RegExp(
  `\\bexport\\s+(?:const|type|interface|class|function|enum)\\s+(${CONTRACT_SYMBOLS.join("|")})\\b`,
  "g",
);

function under(target, prefix) {
  return target.startsWith(prefix);
}

function isPackage(target, name) {
  return target === name || target.startsWith(`${name}/`);
}

// Layer rules only constrain imports that resolve inside the web tree; an
// import that escapes it is reported separately as web-backend-import.
const RULES = [
  {
    name: "web-domain-layer",
    applies: (file) => under(file, "web/src/domain/"),
    forbids: (file, target) =>
      isPackage(target, "react") ||
      isPackage(target, "react-dom") ||
      under(target, "web/src/adapters/") ||
      under(target, "web/src/application/") ||
      under(target, "web/src/ui/"),
  },
  {
    name: "web-application-layer",
    applies: (file) => under(file, "web/src/application/"),
    forbids: (file, target) =>
      under(target, "web/src/adapters/") || under(target, "web/src/ui/"),
  },
  {
    name: "web-ui-layer",
    applies: (file) => under(file, "web/src/ui/"),
    forbids: (file, target) => under(target, "web/src/adapters/"),
  },
  {
    name: "web-adapter-layer",
    applies: (file) => under(file, "web/src/adapters/"),
    forbids: (file, target) => under(target, "web/src/ui/"),
  },
];

function parseArgs(argv) {
  let root = resolve(SCRIPT_DIR, "..");
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === "--root") {
      const value = argv[index + 1];
      if (value === undefined) {
        return { error: "missing value for --root" };
      }
      root = resolve(value);
      index += 1;
      continue;
    }
    return { error: `unknown argument: ${arg}` };
  }
  return { root };
}

function walk(directory, extensions) {
  const files = [];
  let entries;
  try {
    entries = readdirSync(directory, { withFileTypes: true });
  } catch {
    return files;
  }
  entries.sort((left, right) =>
    left.name < right.name ? -1 : left.name > right.name ? 1 : 0,
  );
  for (const entry of entries) {
    const full = join(directory, entry.name);
    if (entry.isDirectory()) {
      if (SKIP_DIRS.has(entry.name)) continue;
      files.push(...walk(full, extensions));
      continue;
    }
    if (entry.isFile() && extensions.some((ext) => entry.name.endsWith(ext))) {
      files.push(full);
    }
  }
  return files;
}

function extractSpecifiers(source) {
  const found = new Set();
  for (const pattern of SPECIFIER_PATTERNS) {
    pattern.lastIndex = 0;
    for (const match of source.matchAll(pattern)) {
      found.add(match[1]);
    }
  }
  return [...found];
}

function toPosix(path) {
  return path.split(sep).join("/");
}

// Relative specifiers resolve against the importing file; bare specifiers stay
// package names. `escapesWeb` marks any relative import that lands outside the
// `web/` tree, including paths that leave the root entirely: web code may
// never reach back into the retired backend or tooling.
function resolveTarget(root, file, specifier) {
  if (!specifier.startsWith(".")) {
    return { target: specifier, escapesWeb: false };
  }
  const absolute = resolve(dirname(file), specifier);
  const rel = toPosix(relative(root, absolute));
  const insideRoot =
    rel !== "" && rel !== ".." && !rel.startsWith("../") && !isAbsolute(rel);
  if (!insideRoot) {
    return { target: null, escapesWeb: true };
  }
  return { target: rel, escapesWeb: !under(rel, "web/") };
}

function main(argv) {
  const { root, error } = parseArgs(argv);
  if (error !== undefined) {
    console.error("usage: node scripts/check-architecture.mjs [--root <dir>]");
    console.error(error);
    process.exitCode = 2;
    return;
  }

  const files = walk(join(root, "web", "src"), WEB_EXTENSIONS);
  const violations = [];

  for (const file of files) {
    const path = toPosix(relative(root, file));
    const source = readFileSync(file, "utf8");
    for (const specifier of extractSpecifiers(source)) {
      const { target, escapesWeb } = resolveTarget(root, file, specifier);
      if (escapesWeb) {
        violations.push(
          `${path}: forbidden import "${specifier}" (web-backend-import)`,
        );
        continue;
      }
      if (target === null) continue;
      for (const rule of RULES) {
        if (!rule.applies(path)) continue;
        if (rule.forbids(path, target)) {
          violations.push(
            `${path}: forbidden import "${specifier}" (${rule.name})`,
          );
        }
      }
    }
    if (path !== CONTRACT_MODULE) {
      const declared = new Set();
      for (const match of source.matchAll(CONTRACT_DECLARATION_PATTERN)) {
        declared.add(match[1]);
      }
      for (const symbol of declared) {
        violations.push(
          `${path}: redeclares contract symbol "${symbol}" (web-contract-declaration)`,
        );
      }
    }
  }

  if (violations.length > 0) {
    for (const violation of violations) {
      console.error(violation);
    }
    process.exitCode = 1;
    return;
  }

  console.log(`architecture: ok (${files.length} files)`);
}

main(process.argv.slice(2));
