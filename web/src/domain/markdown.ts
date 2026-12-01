// Markdown parsing for user-authored descriptions and comments. The output is a
// small AST that the UI renders with React elements, never raw HTML, so the
// parser is the only place that reads untrusted text.
//
// The grammar is deliberately a subset of CommonMark: paragraphs, ATX
// headings, fenced code, blockquotes, lists, and horizontal rules, with the
// inline spans this product needs. Single newlines inside a paragraph become
// explicit breaks. No imports and no React here; the web domain layer stays
// framework-free.

export type MarkdownInline =
  | { type: "text"; value: string }
  | { type: "strong"; children: MarkdownInline[] }
  | { type: "em"; children: MarkdownInline[] }
  | { type: "del"; children: MarkdownInline[] }
  | { type: "code"; value: string }
  | { type: "link"; href: string; children: MarkdownInline[] }
  | { type: "break" };

export type MarkdownListItem = { children: MarkdownBlock[] };

export type MarkdownBlock =
  | { type: "paragraph"; children: MarkdownInline[] }
  | { type: "heading"; level: 1 | 2 | 3 | 4 | 5 | 6; children: MarkdownInline[] }
  | { type: "code"; language: string | null; value: string }
  | { type: "blockquote"; children: MarkdownBlock[] }
  | { type: "list"; ordered: boolean; start: number; items: MarkdownListItem[] }
  | { type: "hr" };

const BLANK = /^\s*$/;
const HR = /^ {0,3}(?:(?:\*[ \t]*){3,}|(?:-[ \t]*){3,}|(?:_[ \t]*){3,})$/;
const FENCE = /^ {0,3}(`{3,}|~{3,})(.*)$/;
const HEADING = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?[ \t]*$/;
const QUOTE = /^ {0,3}> ?/;
const LIST_ITEM = /^(\s*)([-*+]|\d{1,9}[.)])(?:[ \t]+(.*))?$/;

type ListMarker = {
  indent: number;
  ordered: boolean;
  start: number;
  rest: string;
};

function matchListItem(line: string): ListMarker | null {
  const match = LIST_ITEM.exec(line);
  if (match === null) {
    return null;
  }
  const [, indent = "", marker = "", rest = ""] = match;
  const ordered = /^\d/.test(marker);
  return {
    indent: indent.length,
    ordered,
    start: ordered ? Number.parseInt(marker, 10) : 1,
    rest,
  };
}

function startsBlock(line: string): boolean {
  return (
    BLANK.test(line) ||
    FENCE.test(line) ||
    HEADING.test(line) ||
    HR.test(line) ||
    QUOTE.test(line) ||
    matchListItem(line) !== null
  );
}

type DelimiterToken = {
  kind: "delim";
  char: "*" | "_" | "~";
  length: number;
  canOpen: boolean;
  canClose: boolean;
};

type InlineToken =
  | { kind: "text"; value: string }
  | { kind: "code"; value: string }
  | { kind: "node"; node: MarkdownInline }
  | DelimiterToken;

type LinkedToken = {
  token: InlineToken;
  prev: LinkedToken | null;
  next: LinkedToken | null;
  active: boolean;
};

const AUTOLINK = /^<([A-Za-z][A-Za-z0-9+.-]*:[^<>\s]*)>/;

function isSpace(character: string): boolean {
  return character.length === 0 || /\s/.test(character);
}

function isPunctuation(character: string): boolean {
  const code = character.charCodeAt(0);
  return (
    (code >= 33 && code <= 47) ||
    (code >= 58 && code <= 64) ||
    (code >= 91 && code <= 96) ||
    (code >= 123 && code <= 126)
  );
}

function pushInline(target: MarkdownInline[], node: MarkdownInline): void {
  const last = target[target.length - 1];
  if (node.type === "text" && last !== undefined && last.type === "text") {
    target[target.length - 1] = { type: "text", value: last.value + node.value };
    return;
  }
  target.push(node);
}

function emitToken(token: InlineToken, target: MarkdownInline[]): void {
  if (token.kind === "text") {
    if (token.value.length > 0) {
      pushInline(target, { type: "text", value: token.value });
    }
  } else if (token.kind === "code") {
    target.push({ type: "code", value: token.value });
  } else if (token.kind === "node") {
    target.push(token.node);
  } else if (token.length > 0) {
    pushInline(target, { type: "text", value: token.char.repeat(token.length) });
  }
}

function parseLinkAt(
  source: string,
  start: number,
): { node: MarkdownInline; next: number } | null {
  let labelDepth = 0;
  let labelEnd = -1;
  for (let index = start; index < source.length; index += 1) {
    const character = source.charAt(index);
    if (character === "\\") {
      index += 1;
      continue;
    }
    if (character === "[") {
      labelDepth += 1;
    } else if (character === "]") {
      labelDepth -= 1;
      if (labelDepth === 0) {
        labelEnd = index;
        break;
      }
    }
  }
  if (labelEnd < 0 || source.charAt(labelEnd + 1) !== "(") {
    return null;
  }
  let destinationDepth = 0;
  let destinationEnd = -1;
  for (let index = labelEnd + 2; index < source.length; index += 1) {
    const character = source.charAt(index);
    if (character === "\\") {
      index += 1;
      continue;
    }
    if (character === "(") {
      destinationDepth += 1;
    } else if (character === ")") {
      if (destinationDepth === 0) {
        destinationEnd = index;
        break;
      }
      destinationDepth -= 1;
    }
  }
  if (destinationEnd < 0) {
    return null;
  }
  const inner = source.slice(labelEnd + 2, destinationEnd).trim();
  let href: string;
  if (inner.startsWith("<")) {
    const close = inner.indexOf(">");
    if (close < 0) {
      return null;
    }
    href = inner.slice(1, close);
  } else {
    href = /^\S*/.exec(inner)?.[0] ?? "";
  }
  return {
    node: {
      type: "link",
      href,
      children: parseInline(source.slice(start + 1, labelEnd)),
    },
    next: destinationEnd + 1,
  };
}

function parseAutolinkAt(
  source: string,
  start: number,
): { node: MarkdownInline; next: number } | null {
  const match = AUTOLINK.exec(source.slice(start));
  if (match === null) {
    return null;
  }
  const href = match[1] ?? "";
  return {
    node: { type: "link", href, children: [{ type: "text", value: href }] },
    next: start + match[0].length,
  };
}

function tokenizeInline(source: string): InlineToken[] {
  const tokens: InlineToken[] = [];
  let buffer = "";
  const flush = (): void => {
    if (buffer.length > 0) {
      tokens.push({ kind: "text", value: buffer });
      buffer = "";
    }
  };
  let index = 0;
  while (index < source.length) {
    const character = source.charAt(index);
    if (character === "\\") {
      const next = source.charAt(index + 1);
      if (next.length > 0 && isPunctuation(next)) {
        buffer += next;
        index += 2;
        continue;
      }
      buffer += "\\";
      index += 1;
      continue;
    }
    if (character === "`") {
      let run = 0;
      while (source.charAt(index + run) === "`") {
        run += 1;
      }
      let cursor = index + run;
      let closing = -1;
      while (cursor < source.length) {
        if (source.charAt(cursor) === "`") {
          let length = 0;
          while (source.charAt(cursor + length) === "`") {
            length += 1;
          }
          if (length === run) {
            closing = cursor;
            break;
          }
          cursor += length;
        } else {
          cursor += 1;
        }
      }
      if (closing < 0) {
        buffer += "`".repeat(run);
        index += run;
        continue;
      }
      flush();
      let value = source.slice(index + run, closing).replace(/\n/g, " ");
      if (
        value.length >= 2 &&
        value.startsWith(" ") &&
        value.endsWith(" ") &&
        /[^ ]/.test(value)
      ) {
        value = value.slice(1, -1);
      }
      tokens.push({ kind: "code", value });
      index = closing + run;
      continue;
    }
    if (character === "[") {
      // Image syntax is unsupported: `![alt](url)` stays literal text, so the
      // bracket after a `!` never starts a link.
      const link =
        buffer.charAt(buffer.length - 1) === "!"
          ? null
          : parseLinkAt(source, index);
      if (link !== null) {
        flush();
        tokens.push({ kind: "node", node: link.node });
        index = link.next;
        continue;
      }
      buffer += "[";
      index += 1;
      continue;
    }
    if (character === "<") {
      const autolink = parseAutolinkAt(source, index);
      if (autolink !== null) {
        flush();
        tokens.push({ kind: "node", node: autolink.node });
        index = autolink.next;
        continue;
      }
      buffer += "<";
      index += 1;
      continue;
    }
    if (character === "*" || character === "_" || character === "~") {
      let run = 0;
      while (source.charAt(index + run) === character) {
        run += 1;
      }
      const previous = index > 0 ? source.charAt(index - 1) : "";
      const next = source.charAt(index + run);
      const leftFlanking =
        next.length > 0 &&
        !isSpace(next) &&
        (!isPunctuation(next) || isSpace(previous) || isPunctuation(previous));
      const rightFlanking =
        previous.length > 0 &&
        !isSpace(previous) &&
        (!isPunctuation(previous) || isSpace(next) || isPunctuation(next));
      let canOpen = leftFlanking;
      let canClose = rightFlanking;
      if (character === "_") {
        canOpen = leftFlanking && (!rightFlanking || isPunctuation(previous));
        canClose = rightFlanking && (!leftFlanking || isPunctuation(next));
      }
      if (character === "~") {
        const pairs = Math.floor(run / 2);
        if (pairs === 0) {
          buffer += "~".repeat(run);
          index += run;
          continue;
        }
        flush();
        tokens.push({ kind: "delim", char: "~", length: pairs * 2, canOpen, canClose });
        if (run % 2 === 1) {
          tokens.push({ kind: "text", value: "~" });
        }
        index += run;
        continue;
      }
      flush();
      tokens.push({ kind: "delim", char: character, length: run, canOpen, canClose });
      index += run;
      continue;
    }
    buffer += character;
    index += 1;
  }
  flush();
  return tokens;
}

function unlinkToken(node: LinkedToken): void {
  if (node.prev !== null) {
    node.prev.next = node.next;
  }
  if (node.next !== null) {
    node.next.prev = node.prev;
  }
  node.prev = null;
  node.next = null;
}

function resolveInline(tokens: InlineToken[]): MarkdownInline[] {
  const head: LinkedToken = {
    token: { kind: "text", value: "" },
    prev: null,
    next: null,
    active: true,
  };
  let tail = head;
  const delimiters: LinkedToken[] = [];
  for (const token of tokens) {
    const node: LinkedToken = { token, prev: tail, next: null, active: true };
    tail.next = node;
    tail = node;
    if (token.kind === "delim") {
      delimiters.push(node);
    }
  }

  for (let index = 0; index < delimiters.length; index += 1) {
    const closer = delimiters[index];
    if (closer === undefined || !closer.active) {
      continue;
    }
    const closerToken = closer.token;
    if (closerToken.kind !== "delim" || !closerToken.canClose) {
      continue;
    }
    while (closer.active && closerToken.length > 0) {
      let openerNode: LinkedToken | null = null;
      let openerToken: DelimiterToken | null = null;
      for (let earlier = index - 1; earlier >= 0; earlier -= 1) {
        const candidate = delimiters[earlier];
        if (candidate === undefined || !candidate.active) {
          continue;
        }
        const candidateToken = candidate.token;
        if (
          candidateToken.kind !== "delim" ||
          !candidateToken.canOpen ||
          candidateToken.length === 0 ||
          candidateToken.char !== closerToken.char
        ) {
          continue;
        }
        if (closerToken.char === "~" && (candidateToken.length < 2 || closerToken.length < 2)) {
          continue;
        }
        openerNode = candidate;
        openerToken = candidateToken;
        break;
      }
      if (openerNode === null || openerToken === null) {
        break;
      }
      const use =
        closerToken.char === "~" || (openerToken.length >= 2 && closerToken.length >= 2) ? 2 : 1;
      const children: MarkdownInline[] = [];
      let between = openerNode.next;
      while (between !== null && between !== closer) {
        const following = between.next;
        between.active = false;
        unlinkToken(between);
        emitToken(between.token, children);
        between = following;
      }
      const wrapper: MarkdownInline =
        closerToken.char === "~"
          ? { type: "del", children }
          : use === 2
            ? { type: "strong", children }
            : { type: "em", children };
      openerToken.length -= use;
      closerToken.length -= use;
      let anchor = openerNode;
      if (openerToken.length === 0) {
        anchor = openerNode.prev ?? head;
        openerNode.active = false;
        unlinkToken(openerNode);
      }
      const wrapperNode: LinkedToken = {
        token: { kind: "node", node: wrapper },
        prev: anchor,
        next: anchor.next,
        active: true,
      };
      if (anchor.next !== null) {
        anchor.next.prev = wrapperNode;
      }
      anchor.next = wrapperNode;
      if (closerToken.length === 0) {
        closer.active = false;
        unlinkToken(closer);
      }
    }
  }

  const result: MarkdownInline[] = [];
  for (let node = head.next; node !== null; node = node.next) {
    emitToken(node.token, result);
  }
  return result;
}

function parseInline(source: string): MarkdownInline[] {
  return resolveInline(tokenizeInline(source));
}

function parseBlocks(lines: string[]): MarkdownBlock[] {
  const blocks: MarkdownBlock[] = [];
  let index = 0;
  while (index < lines.length) {
    const line = lines[index] ?? "";
    if (BLANK.test(line)) {
      index += 1;
      continue;
    }

    const fence = FENCE.exec(line);
    if (fence !== null) {
      const [, marker = "```", info = ""] = fence;
      const char = marker[0] ?? "`";
      const length = marker.length;
      const language = info.trim().split(/\s+/)[0] ?? "";
      const body: string[] = [];
      index += 1;
      while (index < lines.length) {
        const candidate = lines[index] ?? "";
        const close = FENCE.exec(candidate);
        if (
          close !== null &&
          (close[1] ?? "")[0] === char &&
          (close[1] ?? "").length >= length &&
          (close[2] ?? "").trim().length === 0
        ) {
          index += 1;
          break;
        }
        body.push(candidate);
        index += 1;
      }
      blocks.push({
        type: "code",
        language: language.length > 0 ? language : null,
        value: body.join("\n").replace(/\n$/, ""),
      });
      continue;
    }

    const heading = HEADING.exec(line);
    if (heading !== null) {
      const level = (heading[1] ?? "#").length as 1 | 2 | 3 | 4 | 5 | 6;
      const content = (heading[2] ?? "").replace(/(?:^|\s+)#+\s*$/, "").trim();
      blocks.push({ type: "heading", level, children: parseInline(content) });
      index += 1;
      continue;
    }

    if (HR.test(line)) {
      blocks.push({ type: "hr" });
      index += 1;
      continue;
    }

    if (QUOTE.test(line)) {
      const quoted: string[] = [];
      while (index < lines.length && QUOTE.test(lines[index] ?? "")) {
        quoted.push((lines[index] ?? "").replace(QUOTE, ""));
        index += 1;
      }
      blocks.push({ type: "blockquote", children: parseBlocks(quoted) });
      continue;
    }

    const listMarker = matchListItem(line);
    if (listMarker !== null) {
      const parsed = parseList(lines, index, listMarker);
      blocks.push(parsed.block);
      index = parsed.next;
      continue;
    }

    const paragraph: string[] = [line];
    index += 1;
    while (index < lines.length && !startsBlock(lines[index] ?? "")) {
      paragraph.push(lines[index] ?? "");
      index += 1;
    }
    const children: MarkdownInline[] = [];
    paragraph.forEach((entry, position) => {
      if (position > 0) {
        children.push({ type: "break" });
      }
      children.push(...parseInline(entry));
    });
    blocks.push({ type: "paragraph", children });
  }
  return blocks;
}

function parseList(
  lines: string[],
  start: number,
  first: ListMarker,
): { block: MarkdownBlock; next: number } {
  const { ordered, indent } = first;
  const items: MarkdownListItem[] = [];
  let index = start;
  while (index < lines.length) {
    const marker = matchListItem(lines[index] ?? "");
    if (marker === null || marker.ordered !== ordered || marker.indent !== indent) {
      break;
    }
    const content: string[] = [marker.rest];
    let cursor = index + 1;
    while (cursor < lines.length) {
      const line = lines[cursor] ?? "";
      if (BLANK.test(line)) {
        let lookahead = cursor;
        while (lookahead < lines.length && BLANK.test(lines[lookahead] ?? "")) {
          lookahead += 1;
        }
        const next = lines[lookahead] ?? "";
        const nextMarker = lookahead < lines.length ? matchListItem(next) : null;
        if (
          nextMarker !== null &&
          nextMarker.ordered === ordered &&
          nextMarker.indent === indent
        ) {
          cursor = lookahead;
          break;
        }
        if (lookahead < lines.length && (next.length - next.trimStart().length) >= indent + 2) {
          while (cursor < lookahead) {
            content.push("");
            cursor += 1;
          }
          continue;
        }
        cursor = lookahead;
        break;
      }
      if ((line.length - line.trimStart().length) >= indent + 2) {
        content.push(line.slice(indent + 2));
        cursor += 1;
        continue;
      }
      break;
    }
    items.push({ children: parseBlocks(content) });
    index = cursor;
    const nextMarker = matchListItem(lines[index] ?? "");
    if (nextMarker === null || nextMarker.ordered !== ordered || nextMarker.indent !== indent) {
      break;
    }
  }
  return { block: { type: "list", ordered, start: first.start, items }, next: index };
}

export function parseMarkdown(source: string): MarkdownBlock[] {
  const normalized = source.replace(/\r\n?/g, "\n");
  if (BLANK.test(normalized)) {
    return [];
  }
  return parseBlocks(normalized.split("\n"));
}

export function isSafeMarkdownHref(href: string): boolean {
  const value = href.trim();
  if (value.length === 0) {
    return false;
  }
  if (value.startsWith("//")) {
    return false;
  }
  if (value.startsWith("/") || value.startsWith("#") || value.startsWith("?")) {
    return true;
  }
  return /^(?:https?:\/\/|mailto:)/i.test(value);
}
