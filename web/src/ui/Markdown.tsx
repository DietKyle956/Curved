import { useMemo } from "react";
import type { ReactElement, ReactNode } from "react";
import { isSafeMarkdownHref, parseMarkdown } from "../domain/markdown.ts";
import type { MarkdownBlock, MarkdownInline } from "../domain/markdown.ts";

const HEADING_TAG = {
  1: "h1",
  2: "h2",
  3: "h3",
  4: "h4",
  5: "h5",
  6: "h6",
} as const;

export function Markdown({
  source,
  className = "",
  testId,
}: {
  source: string;
  className?: string;
  testId?: string;
}): ReactElement | null {
  const blocks = useMemo(() => parseMarkdown(source), [source]);

  if (source.trim().length === 0) {
    return null;
  }

  return (
    <div className={`markdown ${className}`.trim()} data-testid={testId}>
      {blocks.map((block, index) => (
        <MarkdownBlockView key={index} block={block} />
      ))}
    </div>
  );
}

function MarkdownBlockView({ block }: { block: MarkdownBlock }): ReactNode {
  switch (block.type) {
    case "paragraph":
      return (
        <p>
          <MarkdownInlines nodes={block.children} />
        </p>
      );
    case "heading": {
      const Tag = HEADING_TAG[block.level];
      return (
        <Tag>
          <MarkdownInlines nodes={block.children} />
        </Tag>
      );
    }
    case "code":
      return (
        <pre>
          <code
            className={
              block.language === null ? undefined : `language-${block.language}`
            }
          >
            {block.value}
          </code>
        </pre>
      );
    case "blockquote":
      return (
        <blockquote>
          {block.children.map((child, index) => (
            <MarkdownBlockView key={index} block={child} />
          ))}
        </blockquote>
      );
    case "list": {
      const items = block.items.map((item, index) => (
        <li key={index}>
          {item.children.map((child, childIndex) => (
            <MarkdownBlockView key={childIndex} block={child} />
          ))}
        </li>
      ));
      return block.ordered ? <ol start={block.start}>{items}</ol> : <ul>{items}</ul>;
    }
    case "hr":
      return <hr />;
  }
}

function MarkdownInlines({ nodes }: { nodes: MarkdownInline[] }): ReactNode {
  return nodes.map((node, index) => (
    <MarkdownInlineView key={index} node={node} />
  ));
}

function MarkdownInlineView({ node }: { node: MarkdownInline }): ReactNode {
  switch (node.type) {
    case "text":
      return node.value;
    case "strong":
      return (
        <strong>
          <MarkdownInlines nodes={node.children} />
        </strong>
      );
    case "em":
      return (
        <em>
          <MarkdownInlines nodes={node.children} />
        </em>
      );
    case "del":
      return (
        <del>
          <MarkdownInlines nodes={node.children} />
        </del>
      );
    case "code":
      return <code>{node.value}</code>;
    case "link":
      if (!isSafeMarkdownHref(node.href)) {
        return <MarkdownInlines nodes={node.children} />;
      }
      return (
        <a href={node.href} target="_blank" rel="noreferrer noopener">
          <MarkdownInlines nodes={node.children} />
        </a>
      );
    case "break":
      return <br />;
  }
}
