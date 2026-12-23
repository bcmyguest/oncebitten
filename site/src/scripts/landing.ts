// Copy buttons and the theme switch. The page reads fully without this script.
const THEME_KEY = 'starlight-theme';
const COPIED_MS = 1600;

for (const button of document.querySelectorAll<HTMLButtonElement>('[data-copy]')) {
  button.hidden = false;
  button.addEventListener('click', async () => {
    const copied = await navigator.clipboard.writeText(button.dataset.copy ?? '').then(() => true, () => false);
    button.textContent = copied ? 'Copied' : 'Failed';
    setTimeout(() => (button.textContent = 'Copy'), COPIED_MS);
  });
}

const root = document.documentElement;
const toggle = document.querySelector<HTMLButtonElement>('[data-theme-toggle]');
if (toggle) {
  toggle.hidden = false;
  toggle.addEventListener('click', () => {
    root.dataset.theme = root.dataset.theme === 'dark' ? 'light' : 'dark';
    try {
      localStorage.setItem(THEME_KEY, root.dataset.theme);
    } catch {
      // Storage can be blocked; the switch still works for this page.
    }
  });
}
