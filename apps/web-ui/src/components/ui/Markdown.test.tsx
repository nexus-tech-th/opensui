import { render, screen } from '@testing-library/react';
import { describe, expect, it } from 'vitest';
import { Markdown, parseMarkdown } from './Markdown';

describe('chat Markdown craft', () => {
  it('renders pipe tables accessibly with alignment, inline content, and keyboard scrolling', () => {
    const { container } = render(
      <Markdown source={'| Check | Evidence | Note |\n| :--- | ---: | :---: |\n| `pnpm test` | **42/42** | escaped \\| pipe |\n| Thai | ทดสอบข้อความยาวมากโดยไม่มีช่องว่าง | done |'} />,
    );
    const region = screen.getByRole('region', { name: 'Scrollable table' });
    expect(region.tabIndex).toBe(0);
    expect(screen.getByRole('columnheader', { name: 'Check' })).toBeTruthy();
    expect(screen.getByRole('columnheader', { name: 'Evidence' }).style.textAlign).toBe('right');
    expect(screen.getByRole('cell', { name: 'escaped | pipe' })).toBeTruthy();
    expect(container.querySelector('td code')?.textContent).toBe('pnpm test');
    expect(container.querySelector('td strong')?.textContent).toBe('42/42');
    expect(container.textContent).toContain('ทดสอบข้อความยาวมากโดยไม่มีช่องว่าง');
  });

  it('auto-links safe bare URLs without swallowing sentence punctuation', () => {
    const { container } = render(<Markdown source="Evidence is at https://example.com/reports/build-42, and https://example.com/final." />);
    const links = Array.from(container.querySelectorAll('a'));
    expect(links.map((link) => link.getAttribute('href'))).toEqual(['https://example.com/reports/build-42', 'https://example.com/final']);
    expect(container.textContent).toContain('build-42, and');
    expect(container.textContent).toContain('final.');
  });

  it('groups quote lines, preserves ordered-list starts, and makes code blocks keyboard-scrollable', () => {
    const { container } = render(<Markdown source={'3. third\n4. fourth\n\n> first\n> second\n\n```ts\nconst veryLong = "scroll me";\n```'} />);
    expect(container.querySelector('ol')?.getAttribute('start')).toBe('3');
    expect(container.querySelectorAll('ol li')).toHaveLength(2);
    expect(container.querySelector('blockquote')?.textContent).toBe('first\nsecond');
    expect(container.querySelector('pre')?.tabIndex).toBe(0);
  });

  it('keeps a hostile wide-and-long table as plain text instead of expanding it into millions of cells', () => {
    const wide = `| ${Array.from({ length: 400 }, (_, i) => `h${i}`).join(' | ')} |`;
    const source = [wide, `| ${Array.from({ length: 400 }, () => '---').join(' | ')} |`, ...Array.from({ length: 3000 }, () => '| x |')].join('\n');
    const started = performance.now();
    const blocks = parseMarkdown(source);
    expect(performance.now() - started).toBeLessThan(500);
    expect(blocks).toHaveLength(1);
    expect(blocks[0].kind).toBe('code');

    const narrowButLong = ['| a | b |', '| --- | --- |', ...Array.from({ length: 2500 }, () => '| 1 | 2 |')].join('\n');
    expect(parseMarkdown(narrowButLong)[0].kind).toBe('code');
    expect(parseMarkdown('| a | b |\n| --- | --- |\n| 1 | 2 |')[0].kind).toBe('table');
  });

  it('keeps ragged table cells instead of dropping authored content', () => {
    const blocks = parseMarkdown('| a | b |\n| --- | --- |\n| one | two | three |');
    expect(blocks[0]).toMatchObject({ kind: 'table', rows: [['one', 'two', 'three']] });
  });
});
