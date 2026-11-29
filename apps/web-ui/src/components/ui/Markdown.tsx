/**
 * A deliberately small Markdown renderer that only ever produces React elements. Daemon output is
 * untrusted, so there is no HTML passthrough, and only http(s) links become anchors.
 */
import type { ReactNode } from 'react';
import { FileText } from 'lucide-react';
import { isExternalUrlAllowed, openExternalUrl } from '../../lib/tauri';
import { cx } from '../../lib/utils';

type Block =
  | { kind: 'heading'; level: number; text: string }
  | { kind: 'paragraph'; text: string }
  | { kind: 'quote'; text: string }
  | { kind: 'list'; ordered: boolean; items: string[] }
  | { kind: 'code'; language: string; text: string }
  | { kind: 'rule' };

/** `lineBreak` is what joins the lines of a paragraph: a space for documents, a newline for chat. */
export function parseMarkdown(source: string, lineBreak = ' '): Block[] {
  const lines = source.replace(/\r\n?/g, '\n').split('\n');
  const blocks: Block[] = [];
  let paragraph: string[] = [];
  const flush = () => {
    if (paragraph.length) blocks.push({ kind: 'paragraph', text: paragraph.join(lineBreak) });
    paragraph = [];
  };

  for (let index = 0; index < lines.length; index += 1) {
    const line = lines[index];
    const fence = /^\s*(`{3,}|~{3,})\s*(.*)$/.exec(line);
    if (fence) {
      flush();
      const body: string[] = [];
      for (index += 1; index < lines.length && !lines[index].trim().startsWith(fence[1]); index += 1) body.push(lines[index]);
      blocks.push({ kind: 'code', language: fence[2].trim(), text: body.join('\n') });
      continue;
    }
    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    const bullet = /^\s*[-*+]\s+(.*)$/.exec(line);
    const numbered = /^\s*\d+[.)]\s+(.*)$/.exec(line);
    if (heading) {
      flush();
      blocks.push({ kind: 'heading', level: heading[1].length, text: heading[2] });
    } else if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      flush();
      blocks.push({ kind: 'rule' });
    } else if (bullet || numbered) {
      flush();
      const ordered = Boolean(numbered);
      const item = (bullet ?? numbered)![1];
      const previous = blocks[blocks.length - 1];
      if (previous?.kind === 'list' && previous.ordered === ordered) previous.items.push(item);
      else blocks.push({ kind: 'list', ordered, items: [item] });
    } else if (line.startsWith('>')) {
      flush();
      blocks.push({ kind: 'quote', text: line.replace(/^>\s?/, '') });
    } else if (!line.trim()) {
      flush();
    } else {
      paragraph.push(line.trim());
    }
  }
  flush();
  return blocks;
}

/** `dir/file.ext`, optionally followed by `:12`, `:12-40`, or `#symbol`. */
const FILE_REFERENCE = /^(?:[\w@.~-]+\/)*[\w@.-]+\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+(?:-\d+)?)?(?:#[\w.:-]+)?$/;
// The look-behind keeps the bare-path branch from lighting up in the middle of a URL.
const INLINE = /(`[^`]+`|\*\*[^*]+\*\*|\[[^\]]+\]\([^()\s]+\)|(?<![\w:/.@-])(?:[\w@.-]+\/)+[\w@.-]+\.[A-Za-z][A-Za-z0-9]{0,7}(?::\d+(?:-\d+)?)?)/g;

export function isFileReference(value: string): boolean {
  if (!FILE_REFERENCE.test(value)) return false;
  // Bare names like `e.g` or `v1.2` are not files; require a path, a line number, or a known suffix.
  return value.includes('/') || /:\d/.test(value) || /\.(rs|tsx?|jsx?|json|md|toml|ya?ml|py|go|kt|kts|swift|sql|css|html|sh)(#|$)/i.test(value);
}

export function isSafeHref(href: string): boolean {
  return /^https?:\/\//i.test(href);
}

interface InlineOptions {
  /** When set, file references become clickable badges; otherwise they are ordinary code chips. */
  onCitation?: (reference: string) => void;
  /** Decorates plain text runs, for example to turn @mentions into chips. */
  renderText?: (text: string, key: number) => ReactNode;
}

export function CitationBadge({ reference, onCitation }: { reference: string; onCitation?: (reference: string) => void }) {
  return (
    <button type="button" className="citation-badge" onClick={() => onCitation?.(reference)} title={`Show ${reference}`}>
      <FileText className="size-3 shrink-0" aria-hidden />
      {reference}
    </button>
  );
}

function fileReference(reference: string, key: number, options: InlineOptions): ReactNode {
  return options.onCitation ? (
    <CitationBadge key={key} reference={reference} onCitation={options.onCitation} />
  ) : (
    <code key={key} className="md-inline-code">{reference}</code>
  );
}

function renderInline(text: string, options: InlineOptions): ReactNode[] {
  return text.split(INLINE).map((part, index) => {
    if (!part) return null;
    if (index % 2 === 0) return options.renderText ? options.renderText(part, index) : part;
    if (part.startsWith('`')) {
      const code = part.slice(1, -1);
      return isFileReference(code) ? (
        fileReference(code, index, options)
      ) : (
        <code key={index} className="md-inline-code">{code}</code>
      );
    }
    if (part.startsWith('**')) return <strong key={index}>{renderInline(part.slice(2, -2), options)}</strong>;
    const link = /^\[([^\]]+)\]\(([^()\s]+)\)$/.exec(part);
    if (link) {
      const [, label, href] = link;
      if (isSafeHref(href)) {
        if (!isExternalUrlAllowed(href)) {
          return (
            <span key={index} className="md-link cursor-not-allowed opacity-70" title="Remote HTTP links are not opened because they are not encrypted">
              {label}
            </span>
          );
        }
        return (
          <a
            key={index}
            href={href}
            target="_blank"
            rel="noreferrer noopener"
            className="md-link"
            onClick={(event) => {
              event.preventDefault();
              void openExternalUrl(href).catch(() => undefined);
            }}
          >
            {label}
          </a>
        );
      }
      return isFileReference(href) ? (
        fileReference(href, index, options)
      ) : (
        <span key={index}>{label}</span>
      );
    }
    return isFileReference(part) ? fileReference(part, index, options) : part;
  });
}

interface MarkdownProps extends InlineOptions {
  source: string;
  /** `chat` keeps the author's line breaks. */
  variant?: 'document' | 'chat';
  className?: string;
}

export function Markdown({ source, onCitation, renderText, variant = 'document', className }: MarkdownProps) {
  const options = { onCitation, renderText };
  return (
    <div className={cx('md-body', className)} data-variant={variant}>
      {parseMarkdown(source, variant === 'chat' ? '\n' : ' ').map((block, index) => {
        switch (block.kind) {
          case 'heading': {
            // Offset so rendered documents sit below the page's own headings.
            const Tag = (['h3', 'h4', 'h5'] as const)[Math.min(2, block.level - 1)];
            return <Tag key={index}>{renderInline(block.text, options)}</Tag>;
          }
          case 'code':
            return (
              <figure key={index}>
                {block.language && <figcaption>{block.language}</figcaption>}
                <pre>
                  <code>{block.text}</code>
                </pre>
              </figure>
            );
          case 'list': {
            const Tag = block.ordered ? 'ol' : 'ul';
            return (
              <Tag key={index}>
                {block.items.map((item, itemIndex) => (
                  <li key={itemIndex}>{renderInline(item, options)}</li>
                ))}
              </Tag>
            );
          }
          case 'quote':
            return <blockquote key={index}>{renderInline(block.text, options)}</blockquote>;
          case 'rule':
            return <hr key={index} />;
          default:
            return <p key={index}>{renderInline(block.text, options)}</p>;
        }
      })}
    </div>
  );
}
