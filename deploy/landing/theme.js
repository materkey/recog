// Кнопка темы переключает на тему, противоположную той, что на экране. Выбор,
// совпадающий с системной темой, не хранится: страница снова следует системе.
// Без light-dark() цвета следуют только системе (site.css), и кнопка не нужна.
const button = document.querySelector('.theme-toggle');
const scheme = document.querySelector('meta[name="color-scheme"]');
const system = matchMedia('(prefers-color-scheme: dark)');
const themeColors = [...document.querySelectorAll('meta[name="theme-color"]')]
  .map((meta) => [meta, meta.content]);

function apply(stored) {
  scheme.content = stored === 'light' || stored === 'dark' ? stored : 'light dark';
  const color = scheme.content !== 'light dark'
    && getComputedStyle(document.documentElement).backgroundColor;
  for (const [meta, systemColor] of themeColors) {
    meta.content = color || systemColor;
  }
}

if (button && CSS.supports('color', 'light-dark(white, black)')) {
  apply(scheme.content);
  button.hidden = false;
  button.addEventListener('click', () => {
    const systemScheme = system.matches ? 'dark' : 'light';
    const shown = scheme.content === 'light dark' ? systemScheme : scheme.content;
    const target = shown === 'dark' ? 'light' : 'dark';
    const stored = target === systemScheme ? null : target;
    apply(stored);
    try {
      if (stored) {
        localStorage.setItem('color-scheme', stored);
      } else {
        localStorage.removeItem('color-scheme');
      }
    } catch {
      // Без доступа к хранилищу тема меняется только на этой странице.
    }
  });
  addEventListener('storage', (event) => {
    if (event.key === 'color-scheme' || event.key === null) {
      apply(event.newValue);
    }
  });
}
