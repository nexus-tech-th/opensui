/** Browser-chrome colour per theme; matches the `--shell` token in styles.css. */
const CHROME_COLORS: Record<string, string> = { day: '#f7f8fa', clean: '#fafafa', onsen: '#111621' };

export function applyDocumentTheme(theme: string): void {
  document.documentElement.dataset.theme = theme;
  document.querySelector('meta[name="theme-color"]')?.setAttribute('content', CHROME_COLORS[theme] ?? CHROME_COLORS.day);
}
