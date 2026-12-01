// Behavior-level tests for the shared Markdown parser. Every case asserts the
// AST shape the UI renders, so the component layer stays a dumb switch over
// these node types.
import assert from "node:assert/strict";
import { test } from "node:test";

import { isSafeMarkdownHref, parseMarkdown } from "../web/src/domain/markdown.ts";

const text = (value: string) => ({ type: "text" as const, value });
const para = (...children: unknown[]) => ({
  type: "paragraph" as const,
  children,
});

test("empty and whitespace-only sources produce no blocks", () => {
  assert.deepEqual(parseMarkdown(""), []);
  assert.deepEqual(parseMarkdown("   \n\n \t \n"), []);
});

test("a single paragraph line becomes a paragraph with text", () => {
  assert.deepEqual(parseMarkdown("Hello world"), [para(text("Hello world"))]);
});

test("consecutive paragraph lines join with a break", () => {
  assert.deepEqual(parseMarkdown("first line\nsecond line"), [
    para(text("first line"), { type: "break" }, text("second line")),
  ]);
});

test("blank lines separate paragraphs", () => {
  assert.deepEqual(parseMarkdown("one\n\ntwo"), [para(text("one")), para(text("two"))]);
});

test("CRLF and CR newlines normalize to LF", () => {
  assert.deepEqual(parseMarkdown("a\r\n\r\nb\rc"), [
    para(text("a")),
    para(text("b"), { type: "break" }, text("c")),
  ]);
});

test("ATX headings parse their level and strip trailing hashes", () => {
  assert.deepEqual(parseMarkdown("# Title"), [
    { type: "heading", level: 1, children: [text("Title")] },
  ]);
  assert.deepEqual(parseMarkdown("### Deep ###"), [
    { type: "heading", level: 3, children: [text("Deep")] },
  ]);
  assert.deepEqual(parseMarkdown("###### Six"), [
    { type: "heading", level: 6, children: [text("Six")] },
  ]);
  assert.deepEqual(parseMarkdown("# Title #"), [
    { type: "heading", level: 1, children: [text("Title")] },
  ]);
  assert.deepEqual(parseMarkdown("## ##"), [{ type: "heading", level: 2, children: [] }]);
});

test("a hash without a following space is not a heading", () => {
  assert.deepEqual(parseMarkdown("#not a heading"), [para(text("#not a heading"))]);
});

test("fenced code captures the language and value", () => {
  assert.deepEqual(parseMarkdown("```ts\nconst x = 1;\n```"), [
    { type: "code", language: "ts", value: "const x = 1;" },
  ]);
});

test("tilde fences and unclosed fences parse as code", () => {
  assert.deepEqual(parseMarkdown("~~~\nplain\n~~~"), [
    { type: "code", language: null, value: "plain" },
  ]);
  assert.deepEqual(parseMarkdown("```\nunclosed"), [
    { type: "code", language: null, value: "unclosed" },
  ]);
});

test("info strings use only their first word as the language", () => {
  assert.deepEqual(parseMarkdown("```json extra\n{}\n```"), [
    { type: "code", language: "json", value: "{}" },
  ]);
});

test("blockquotes strip the marker and parse their content recursively", () => {
  assert.deepEqual(parseMarkdown("> quoted\n> more"), [
    { type: "blockquote", children: [para(text("quoted"), { type: "break" }, text("more"))] },
  ]);
  assert.deepEqual(parseMarkdown("> # Hi"), [
    { type: "blockquote", children: [{ type: "heading", level: 1, children: [text("Hi")] }] },
  ]);
});

test("horizontal rules accept three markers with optional spaces", () => {
  for (const line of ["---", "***", "___", "- - -", "* * *"]) {
    assert.deepEqual(parseMarkdown(line), [{ type: "hr" }], line);
  }
  assert.deepEqual(parseMarkdown("--"), [para(text("--"))]);
});

test("unordered list markers - * + all start one list", () => {
  const list = parseMarkdown("- a\n- b");
  assert.deepEqual(list, [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
    },
  ]);
  assert.deepEqual(parseMarkdown("* a\n+ b"), [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
    },
  ]);
});

test("ordered lists carry their start number", () => {
  assert.deepEqual(parseMarkdown("3) a\n4) b"), [
    {
      type: "list",
      ordered: true,
      start: 3,
      items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
    },
  ]);
  assert.deepEqual(parseMarkdown("1. a\n2. b"), [
    {
      type: "list",
      ordered: true,
      start: 1,
      items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
    },
  ]);
});

test("a blank line between same-kind items keeps one list", () => {
  assert.deepEqual(parseMarkdown("- a\n\n- b"), [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
    },
  ]);
});

test("switching marker kinds starts a new list", () => {
  assert.deepEqual(parseMarkdown("- a\n1. b"), [
    { type: "list", ordered: false, start: 1, items: [{ children: [para(text("a"))] }] },
    { type: "list", ordered: true, start: 1, items: [{ children: [para(text("b"))] }] },
  ]);
});

test("indented markers nest inside an item", () => {
  assert.deepEqual(parseMarkdown("- parent\n  - child"), [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [
        {
          children: [
            para(text("parent")),
            {
              type: "list",
              ordered: false,
              start: 1,
              items: [{ children: [para(text("child"))] }],
            },
          ],
        },
      ],
    },
  ]);
});

test("a blank line plus indented text makes a multi-paragraph item", () => {
  assert.deepEqual(parseMarkdown("- alpha\n\n  beta"), [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [{ children: [para(text("alpha")), para(text("beta"))] }],
    },
  ]);
});

const inline = (...children: unknown[]) => ({ type: "paragraph" as const, children });

test("strong emphasis parses with ** and __", () => {
  assert.deepEqual(parseMarkdown("**bold**"), [
    inline({ type: "strong", children: [text("bold")] }),
  ]);
  assert.deepEqual(parseMarkdown("__bold__"), [
    inline({ type: "strong", children: [text("bold")] }),
  ]);
});

test("emphasis parses with * and _", () => {
  assert.deepEqual(parseMarkdown("*em*"), [inline({ type: "em", children: [text("em")] })]);
  assert.deepEqual(parseMarkdown("_em_"), [inline({ type: "em", children: [text("em")] })]);
});

test("strikethrough parses with ~~", () => {
  assert.deepEqual(parseMarkdown("~~gone~~"), [
    inline({ type: "del", children: [text("gone")] }),
  ]);
});

test("emphasis nests inside strong and vice versa", () => {
  assert.deepEqual(parseMarkdown("**bold *em***"), [
    inline({ type: "strong", children: [text("bold "), { type: "em", children: [text("em")] }] }),
  ]);
  assert.deepEqual(parseMarkdown("*em **strong***"), [
    inline({ type: "em", children: [text("em "), { type: "strong", children: [text("strong")] }] }),
  ]);
});

test("triple markers nest strong inside em", () => {
  assert.deepEqual(parseMarkdown("***both***"), [
    inline({ type: "em", children: [{ type: "strong", children: [text("both")] }] }),
  ]);
});

test("unmatched markers and intraword underscores stay literal", () => {
  assert.deepEqual(parseMarkdown("*left"), [inline(text("*left"))]);
  assert.deepEqual(parseMarkdown("right**"), [inline(text("right**"))]);
  assert.deepEqual(parseMarkdown("a * b"), [inline(text("a * b"))]);
  assert.deepEqual(parseMarkdown("snake_case_word"), [inline(text("snake_case_word"))]);
});

test("backslash escapes punctuation", () => {
  assert.deepEqual(parseMarkdown("\\*not em\\*"), [inline(text("*not em*"))]);
  assert.deepEqual(parseMarkdown("a \\\\ b"), [inline(text("a \\ b"))]);
});

test("code spans keep their content verbatim", () => {
  assert.deepEqual(parseMarkdown("`a *b*`"), [inline({ type: "code", value: "a *b*" })]);
  assert.deepEqual(parseMarkdown("``code ` tick``"), [
    inline({ type: "code", value: "code ` tick" }),
  ]);
  assert.deepEqual(parseMarkdown("` padded `"), [inline({ type: "code", value: "padded" })]);
});

test("links parse their label inline and ignore an optional title", () => {
  assert.deepEqual(parseMarkdown("[label](https://example.com)"), [
    inline({ type: "link", href: "https://example.com", children: [text("label")] }),
  ]);
  assert.deepEqual(parseMarkdown("[**bold**](https://x)"), [
    inline({
      type: "link",
      href: "https://x",
      children: [{ type: "strong", children: [text("bold")] }],
    }),
  ]);
  assert.deepEqual(parseMarkdown('[a](https://x "title")'), [
    inline({ type: "link", href: "https://x", children: [text("a")] }),
  ]);
});

test("image syntax stays literal text", () => {
  assert.deepEqual(parseMarkdown("![alt](https://example.com/x.png)"), [
    para(text("![alt](https://example.com/x.png)")),
  ]);
});

test("autolinks become links and raw HTML stays literal", () => {
  assert.deepEqual(parseMarkdown("<https://example.com>"), [
    inline({
      type: "link",
      href: "https://example.com",
      children: [text("https://example.com")],
    }),
  ]);
  assert.deepEqual(parseMarkdown("<div>hi</div> and <b>"), [
    inline(text("<div>hi</div> and <b>")),
  ]);
});

test("isSafeMarkdownHref accepts web, mail, relative, and fragment hrefs", () => {
  for (const href of [
    "https://example.com",
    "http://example.com",
    "HTTPS://example.com",
    "mailto:person@example.com",
    "/issues/CRV-1",
    "#section",
    "?query=1",
    "  https://example.com  ",
  ]) {
    assert.equal(isSafeMarkdownHref(href), true, href);
  }
});

test("isSafeMarkdownHref rejects empty, script, data, and protocol-relative hrefs", () => {
  for (const href of [
    "",
    "   ",
    "javascript:alert(1)",
    "JaVaScRiPt:alert(1)",
    "data:text/html,<script>",
    "vbscript:msgbox(1)",
    "//evil.example.com",
    "ftp://example.com",
    "example.com",
  ]) {
    assert.equal(isSafeMarkdownHref(href), false, href);
  }
});

test("fenced code drops a trailing newline", () => {
  assert.deepEqual(parseMarkdown("```\ncode\n"), [
    { type: "code", language: null, value: "code" },
  ]);
});

test("blockquotes can contain lists and quoted markers need no space", () => {
  assert.deepEqual(parseMarkdown("> - a\n> - b"), [
    {
      type: "blockquote",
      children: [
        {
          type: "list",
          ordered: false,
          start: 1,
          items: [{ children: [para(text("a"))] }, { children: [para(text("b"))] }],
        },
      ],
    },
  ]);
  assert.deepEqual(parseMarkdown(">no space"), [
    { type: "blockquote", children: [para(text("no space"))] },
  ]);
});

test("headings parse inline content", () => {
  assert.deepEqual(parseMarkdown("# **bold** title"), [
    {
      type: "heading",
      level: 1,
      children: [{ type: "strong", children: [text("bold")] }, text(" title")],
    },
  ]);
});

test("a list item keeps continuation lines as paragraph breaks", () => {
  assert.deepEqual(parseMarkdown("- first\n  continued\n- second"), [
    {
      type: "list",
      ordered: false,
      start: 1,
      items: [
        { children: [para(text("first"), { type: "break" }, text("continued"))] },
        { children: [para(text("second"))] },
      ],
    },
  ]);
});
