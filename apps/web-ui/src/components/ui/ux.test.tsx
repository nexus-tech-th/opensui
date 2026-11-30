import { act, fireEvent, render, screen } from '@testing-library/react';
import { describe, expect, it, vi } from 'vitest';
import { useStickToBottom } from '../../hooks/useStickToBottom';
import { defaultDroplet } from '../../lib/demo-data';
import { DropletView } from '../sui-droplet-3d';
import { findCitation } from '../../features/settings/KnowledgeContextCard';
import { Markdown } from './Markdown';

describe('safe Markdown', () => {
  const source = [
    '## Verify first',
    'Read `docs/SPEC.md` and apps/web-ui/src/lib/api.ts:12 before **editing**.',
    '',
    '- one',
    '- two',
    '',
    '```bash',
    'pnpm test <script>alert(1)</script>',
    '```',
    '<img src=x onerror=alert(1)>',
    '[ok](https://example.com) [insecure](http://example.com) [loopback](http://127.0.0.1:4310) [bad](javascript:alert) [data](data:text/html,hi)',
    'See https://github.com/org/repo/blob/main/README.md for more.',
  ].join('\n');

  it('renders headings, lists, and code as elements', () => {
    const { container } = render(<Markdown source={source} />);
    expect(screen.getByRole('heading', { name: 'Verify first' })).toBeTruthy();
    expect(container.querySelectorAll('ul li')).toHaveLength(2);
    expect(container.querySelector('pre code')?.textContent).toBe('pnpm test <script>alert(1)</script>');
    expect(container.querySelector('strong')?.textContent).toBe('editing');
  });

  it('never creates markup from daemon text and only links http(s)', () => {
    const { container } = render(<Markdown source={source} />);
    expect(container.querySelector('script, img, iframe')).toBeNull();
    const links = Array.from(container.querySelectorAll('a'), (link) => link.getAttribute('href'));
    expect(links).toEqual(['https://example.com', 'http://127.0.0.1:4310', 'https://github.com/org/repo/blob/main/README.md']);
    expect(screen.getByText('insecure').closest('a')).toBeNull();
    expect(screen.getByTitle(/Remote HTTP links are not opened/)).toBeTruthy();
  });

  it('turns file citations into clickable badges, but not pieces of URLs', () => {
    const onCitation = vi.fn();
    render(<Markdown source={source} onCitation={onCitation} />);
    const badges = screen.getAllByRole('button').map((button) => button.textContent);
    expect(badges).toEqual(['docs/SPEC.md', 'apps/web-ui/src/lib/api.ts:12']);
    fireEvent.click(screen.getByRole('button', { name: 'apps/web-ui/src/lib/api.ts:12' }));
    expect(onCitation).toHaveBeenCalledWith('apps/web-ui/src/lib/api.ts:12');
    expect(findCitation([{ path: 'apps/web-ui/src/lib/api.ts', symbol: 'api', score: 1 }], 'apps/web-ui/src/lib/api.ts:12')?.symbol).toBe('api');
  });

  it('contains no dangerouslySetInnerHTML anywhere in the app', () => {
    const sources = import.meta.glob(['../../**/*.{ts,tsx}', '!../../**/*.test.*'], { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
    expect(Object.entries(sources).filter(([, code]) => code.includes('dangerouslySetInnerHTML')).map(([path]) => path)).toEqual([]);
    expect(Object.entries(sources).filter(([, code]) => /window\.prompt\(/.test(code)).map(([path]) => path)).toEqual([]);
  });
});

describe('smart chat auto-scroll', () => {
  const geometry = { scrollHeight: 1_000, clientHeight: 400, scrollTop: 600 };
  const scrollTo = vi.fn();

  function Harness({ ids, outgoing = 0, conversation = 'a' }: { ids: string[]; outgoing?: number; conversation?: string }) {
    const { ref, unseen, onScroll, scrollToBottom } = useStickToBottom({ conversationKey: conversation, messageIds: ids, revision: ids.join(), outgoing });
    return (
      <>
        <div
          data-testid="scroller"
          onScroll={onScroll}
          ref={(element) => {
            ref.current = element;
            if (!element) return;
            for (const key of ['scrollHeight', 'clientHeight', 'scrollTop'] as const) {
              Object.defineProperty(element, key, { configurable: true, get: () => geometry[key], set: () => undefined });
            }
            element.scrollTo = scrollTo as unknown as typeof element.scrollTo;
          }}
        />
        <output>{unseen}</output>
        <button type="button" onClick={() => scrollToBottom(true)}>jump</button>
      </>
    );
  }

  const unseen = () => screen.getByRole('status').textContent;

  it('follows along at the bottom, but leaves a reader who scrolled up where they are', () => {
    geometry.scrollTop = 600;
    const view = render(<Harness ids={['1']} />);
    scrollTo.mockClear();
    view.rerender(<Harness ids={['1', '2']} />);
    expect(scrollTo).toHaveBeenCalledTimes(1);

    // The reader scrolls up; wait out the grace period of our own smooth scroll.
    vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 5_000);
    geometry.scrollTop = 100;
    fireEvent.scroll(screen.getByTestId('scroller'));
    scrollTo.mockClear();
    view.rerender(<Harness ids={['1', '2', '3']} />);
    view.rerender(<Harness ids={['1', '2', '3', '4']} />);
    expect(scrollTo).not.toHaveBeenCalled();
    expect(unseen()).toBe('2');

    act(() => {
      fireEvent.click(screen.getByRole('button', { name: 'jump' }));
    });
    expect(scrollTo).toHaveBeenCalled();
    expect(unseen()).toBe('0');
  });

  it('brings the viewer down when they send, and when they switch chats', () => {
    geometry.scrollTop = 100;
    const view = render(<Harness ids={['1']} />);
    fireEvent.scroll(screen.getByTestId('scroller'));
    scrollTo.mockClear();
    view.rerender(<Harness ids={['1', '2']} outgoing={1} />);
    expect(scrollTo).toHaveBeenCalledTimes(1);
    fireEvent.scroll(screen.getByTestId('scroller'));
    scrollTo.mockClear();
    view.rerender(<Harness ids={['9']} outgoing={1} conversation="b" />);
    expect(scrollTo).toHaveBeenCalledTimes(1);
    expect(unseen()).toBe('0');
  });
});

describe('layout regressions that only a real browser can see', () => {
  const sources = import.meta.glob(['../../**/*.tsx', '!../../**/*.test.tsx'], { query: '?raw', import: 'default', eager: true }) as Record<string, string>;
  const source = (name: string) => Object.entries(sources).find(([path]) => path.endsWith(`/${name}`))![1];

  it('lets a caller position a droplet slot (a `relative` utility made every avatar 0px tall)', () => {
    render(<DropletView config={defaultDroplet} status="IDLE" className="absolute inset-0" label="slot" />);
    const classes = screen.getByRole('img', { name: 'slot' }).className.split(/\s+/);
    expect(classes).toContain('absolute');
    expect(classes).not.toContain('relative');
    for (const file of ['DropletView.tsx', 'DropletViewImpl.tsx']) {
      expect(source(file)).not.toMatch(/sui-droplet-view[^'"`]*\brelative\b/);
    }
  });

  it('keeps skins overridable, so `md:hidden` and button type utilities work', async () => {
    const { readFileSync } = await import('node:fs');
    const css = readFileSync('src/styles.css', 'utf8');
    const layered = css.slice(css.indexOf('@layer components {\n  .cute-button'), css.indexOf('.chat-scroll,'));
    for (const selector of ['.cute-button {', '.icon-button {']) {
      expect(layered).toContain(`  ${selector}`);
      expect(css).not.toMatch(new RegExp(`^\\${selector.replace(' {', '')} \\{`, 'm'));
    }
    // An unlayered `font: inherit` silently cancelled every `text-xs font-black` on a button.
    expect(css).not.toMatch(/^button,[\s\S]{0,60}font: inherit/m);
    expect(css).toContain('--radius-control: 8px');
    expect(css).toContain('--radius-card: 14px');
    expect(css).toContain('--primary: #0b4f6c');
    expect(css).toContain('--primary-hover: #083d54');
    expect(css).toContain('@media (pointer: coarse)');
    expect(css).toContain('.chip-button');
    expect(css).not.toContain('background: #e11d48');
  });

  it('hides the rail on phones and never lets a tablet drawer offset shift the desktop sidebar', () => {
    // The old `left-14` drawer offset once leaked onto desktop and slid the sidebar over the chat.
    const sidebar = source('Sidebar.tsx');
    expect(sidebar).toContain('fixed inset-y-0 left-0');
    expect(sidebar).toContain('min-[1100px]:relative');
    // The only rail offset allowed is the one scoped to the 768–1099 px drawer range.
    expect((sidebar.match(/\S*left-14\b/g) ?? []).every((cls) => cls.includes('md:max-[1100px]:left-14'))).toBe(true);
    expect(sidebar).not.toMatch(/(?<![\w-])md:left-14\b/);
    expect(source('LeftRail.tsx')).toMatch(/\bhidden\b[^"']*\bmd:flex\b/);
    expect(source('MobileNav.tsx')).toMatch(/\bmd:hidden\b/);
  });
});
