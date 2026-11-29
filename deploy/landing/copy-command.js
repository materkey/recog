const labels = document.documentElement.lang === 'en'
  ? { copied: 'Copied', selected: 'Selected for copying' }
  : { copied: 'Скопировано', selected: 'Выделено для копирования' };

for (const block of document.querySelectorAll('.install-command')) {
  const button = block.querySelector('button');
  const command = block.querySelector('code');
  button.hidden = false;
  button.addEventListener('click', async () => {
    try {
      await navigator.clipboard.writeText(command.textContent);
      button.textContent = labels.copied;
    } catch {
      window.getSelection().selectAllChildren(command);
      button.textContent = labels.selected;
    }
  });
}
