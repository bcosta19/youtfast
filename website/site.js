// The page and all its links also work without JavaScript.
const languageButton = document.querySelector('#language');
const themeToggle = document.querySelector('#theme-toggle');
const themeState = document.querySelector('#theme-state');
const systemTheme = window.matchMedia('(prefers-color-scheme: dark)');
let language = document.documentElement.lang === 'pt-BR' ? 'pt' : 'en';
let themePreference = document.documentElement.dataset.theme || 'system';

const themeOrder = ['system', 'light', 'dark'];
const themeLabels = {
  system: { en: 'System', pt: 'Sistema' },
  light: { en: 'Light', pt: 'Claro' },
  dark: { en: 'Dark', pt: 'Escuro' },
};
const themeIcons = {
  system: '<circle cx="12" cy="12" r="8"/><path d="M12 4v16a8 8 0 0 0 0-16Z" fill="currentColor"/>',
  light: '<circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M4.93 4.93l1.41 1.41m11.32 11.32 1.41 1.41M2 12h2m16 0h2M4.93 19.07l1.41-1.41m11.32-11.32 1.41-1.41"/>',
  dark: '<path d="M20 14.5A8 8 0 1 1 9.5 4a6.5 6.5 0 0 0 10.5 10.5Z"/>',
};

function applyTheme(preference, persist = true) {
  themePreference = preference;
  if (preference === 'system') delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = preference;
  const resolved = preference === 'system' ? (systemTheme.matches ? 'dark' : 'light') : preference;
  for (const meta of document.querySelectorAll('meta[name="theme-color"]')) {
    meta.content = resolved === 'dark' ? '#0f0f11' : '#ffffff';
  }
  if (themeToggle) {
    const label = themeLabels[preference][language];
    const prefix = language === 'en' ? 'Color theme' : 'Tema de cores';
    const hint = language === 'en' ? 'click to switch' : 'clique para alternar';
    themeToggle.setAttribute('aria-label', `${prefix}: ${label} (${hint})`);
    themeToggle.title = `${prefix}: ${label}`;
    const svg = themeToggle.querySelector('svg');
    if (svg) svg.innerHTML = themeIcons[preference];
    if (themeState) {
      themeState.textContent = label;
      themeState.dataset.en = themeLabels[preference].en;
      themeState.dataset.pt = themeLabels[preference].pt;
    }
  }
  if (persist) {
    try {
      if (preference === 'system') localStorage.removeItem('youtfast-theme');
      else localStorage.setItem('youtfast-theme', preference);
    } catch {}
  }
}

function updateCopyButtons() {
  const copyText = language === 'en' ? 'Copy' : 'Copiar';
  const copiedText = language === 'en' ? 'Copied' : 'Copiado';
  for (const button of document.querySelectorAll('.copy-button')) {
    button.textContent = button.classList.contains('is-copied') ? copiedText : copyText;
    button.setAttribute('aria-label', language === 'en' ? 'Copy command' : 'Copiar comando');
  }
}

function setLanguage(next) {
  language = next;
  document.documentElement.lang = next === 'pt' ? 'pt-BR' : 'en';
  for (const element of document.querySelectorAll('[data-en][data-pt]')) {
    element.textContent = element.dataset[next].replaceAll('\\n', '\n');
  }
  // The same page in the other language: `pt/install.html` ↔ `install.html`.
  const file = window.location.pathname.split('/').pop();
  languageButton.textContent = next === 'en' ? 'PT-BR' : 'EN';
  languageButton.href = next === 'en' ? `pt/${file}` : (window.location.pathname.includes('/pt/') ? `../${file}` : `./${file}`);
  languageButton.lang = next === 'en' ? 'pt-BR' : 'en';
  languageButton.setAttribute('aria-label', next === 'en' ? 'Mudar idioma para português' : 'Switch language to English');
  document.querySelector('nav[aria-label]')?.setAttribute('aria-label', next === 'en' ? 'Main navigation' : 'Navegação principal');
  document.querySelector('.footer nav')?.setAttribute('aria-label', next === 'en' ? 'Project links' : 'Links do projeto');
  document.querySelector('.app-frame')?.setAttribute('aria-label', next === 'en' ? 'See YouTFast screenshots' : 'Ver capturas de tela do YouTFast');
  for (const image of document.querySelectorAll('img[data-alt-en][data-alt-pt]')) {
    image.alt = next === 'en' ? image.dataset.altEn : image.dataset.altPt;
  }
  applyTheme(themePreference, false);
  updateCopyButtons();
}

function activateTab(tablist, tab) {
  const tabs = [...tablist.querySelectorAll('[role="tab"]')];
  for (const item of tabs) {
    const selected = item === tab;
    item.setAttribute('aria-selected', String(selected));
    item.tabIndex = selected ? 0 : -1;
    const panel = document.getElementById(item.getAttribute('aria-controls'));
    if (panel) panel.hidden = !selected;
  }
}

function initTabs(tablist, initialTab) {
  const tabs = [...tablist.querySelectorAll('[role="tab"]')];
  if (!tabs.length) return;
  tablist.hidden = false;
  activateTab(tablist, initialTab || tabs[0]);
  tablist.addEventListener('click', (event) => {
    const tab = event.target.closest('[role="tab"]');
    if (tab) activateTab(tablist, tab);
  });
  tablist.addEventListener('keydown', (event) => {
    const index = tabs.indexOf(document.activeElement);
    if (index === -1) return;
    let next = index;
    if (event.key === 'ArrowRight') next = (index + 1) % tabs.length;
    else if (event.key === 'ArrowLeft') next = (index - 1 + tabs.length) % tabs.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = tabs.length - 1;
    else return;
    event.preventDefault();
    tabs[next].focus();
    activateTab(tablist, tabs[next]);
  });
}

function initCopyButtons() {
  for (const block of document.querySelectorAll('.code-block')) {
    const code = block.querySelector('pre code');
    if (!code) continue;
    block.classList.add('has-copy');
    const button = document.createElement('button');
    button.type = 'button';
    button.className = 'copy-button';
    let timer = null;
    button.addEventListener('click', async () => {
      const text = code.textContent.trim();
      try {
        await navigator.clipboard.writeText(text);
      } catch {
        const range = document.createRange();
        range.selectNodeContents(code);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        document.execCommand('copy');
        selection.removeAllRanges();
      }
      button.classList.add('is-copied');
      updateCopyButtons();
      clearTimeout(timer);
      timer = setTimeout(() => {
        button.classList.remove('is-copied');
        updateCopyButtons();
      }, 1800);
    });
    block.appendChild(button);
  }
}

// Point the main button at the visitor's platform, and select that platform's
// tab or install route. Without JavaScript every route stays reachable.
const osLabels = {
  windows: ['Download for Windows', 'Baixar para Windows'],
  macos: ['Download for macOS', 'Baixar para macOS'],
  linux: ['Download for Linux', 'Baixar para Linux'],
};

function detectPlatform() {
  const platform = (navigator.userAgentData?.platform || navigator.platform || '').toLowerCase();
  const agent = navigator.userAgent.toLowerCase();
  if (/android|iphone|ipad|ipod/.test(agent) || (navigator.maxTouchPoints > 1 && /mac/.test(platform))) return null;
  if (/win/.test(platform) || /windows/.test(agent)) return 'windows';
  if (/mac/.test(platform) || /macintosh/.test(agent)) return 'macos';
  if (/linux|x11|cros/.test(platform + agent)) return 'linux';
  return null;
}

const detected = detectPlatform();
if (detected) {
  const button = document.querySelector('#os-download');
  if (button) {
    const label = button.querySelector('span');
    [label.dataset.en, label.dataset.pt] = osLabels[detected];
    button.href = '#download';
  }
  const panel = document.querySelector(`#download-${detected}`);
  if (panel) {
    panel.classList.add('is-detected');
    const badge = panel.querySelector('.recommended');
    if (badge) badge.hidden = false;
  }
  const osTab = document.querySelector(`#tab-${detected}`);
  if (osTab) {
    const badge = osTab.querySelector('.os-badge');
    if (badge) badge.hidden = false;
  }
}

for (const tablist of document.querySelectorAll('[data-tabs]')) {
  const initial = tablist.dataset.tabs === 'download' && detected
    ? document.querySelector(`#tab-${detected}`)
    : null;
  initTabs(tablist, initial);
}

initCopyButtons();

if (themeToggle) {
  themeToggle.hidden = false;
  themeToggle.addEventListener('click', () => {
    const next = themeOrder[(themeOrder.indexOf(themePreference) + 1) % themeOrder.length];
    applyTheme(next);
  });
}

systemTheme.addEventListener('change', () => {
  if (themePreference === 'system') applyTheme('system', false);
});

setLanguage(new URLSearchParams(window.location.search).get('lang') === 'pt' ? 'pt' : language);
