/** Settings dialog (Cmd / Ctrl + ,): background-removal backend and model. */

import { button, h, setStatus, statusLine } from '../lib/dom';
import {
  bgBackendStatus,
  downloadBgModel,
  errorMessage,
  onBgModelProgress,
  runningInTauri,
  setBgBackend,
} from '../lib/tauri';
import type { BgBackendId, BgBackendStatus } from '../lib/types';

const TITLE_ID = 'settingsTitle';

export function mountSettings(host: HTMLElement): void {
  let lastFocus: HTMLElement | null = null;
  let status: BgBackendStatus | null = null;
  let busy = false;

  const backendSelect = h('select', { class: 'input', id: 'bgBackendSelect' });
  const backendHint = h('p', { class: 'hint' });
  const modelState = h('p', { class: 'settings__state' }, ['Checking the model…']);
  const modelProgress = statusLine();
  const downloadButton = button('Download model', () => void runDownload(), 'secondary');
  const settingsStatus = statusLine();
  const closeButton = button('Close', () => hide(), 'secondary');

  const section = h('div', { class: 'settings__section' }, [
    h('h3', { class: 'settings__heading' }, ['Background removal']),
    h('label', { class: 'field' }, [
      h('span', { class: 'field__label' }, ['Backend']),
      backendSelect,
    ]),
    backendHint,
    modelState,
    h('div', { class: 'settings__row' }, [downloadButton]),
    modelProgress,
    settingsStatus,
  ]);

  const card = h('div', { class: 'about-card settings-card' }, [
    h('div', { class: 'about-card__head' }, [
      h('span', { class: 'brand__mark' }, ['PC']),
      h('div', {}, [
        h('h2', { class: 'about-card__title', id: TITLE_ID }, ['Settings']),
        h('p', { class: 'about-card__meta' }, ['Cmd , on macOS · Ctrl , on Windows and Linux']),
      ]),
    ]),
    section,
    h('div', { class: 'about-card__foot' }, [closeButton]),
  ]);

  const overlay = h(
    'div',
    {
      class: 'about-overlay',
      role: 'dialog',
      'aria-modal': 'true',
      'aria-labelledby': TITLE_ID,
      hidden: true,
      onClick: (event: Event) => {
        if (event.target === overlay) hide();
      },
    },
    [card],
  );

  const trigger = button('Settings', () => show(), 'ghost');
  trigger.classList.add('about-trigger');

  void onBgModelProgress((event) => {
    if (event.total <= 0) return;
    const percent = Math.min(100, Math.round((event.received / event.total) * 100));
    setStatus(modelProgress, `Downloading model… ${percent}%`);
  });

  function optionLabel(id: BgBackendId, extra: string): string {
    if (id === 'auto') return `Automatic — ${extra}`;
    if (id === 'vision') return 'Apple Vision (macOS only)';
    return 'U²-Net model (downloadable, any OS)';
  }

  function render(): void {
    if (!status) {
      backendSelect.disabled = true;
      backendHint.textContent =
        'The backend only runs inside Tauri — use `npm run tauri dev` to change settings.';
      modelState.textContent = '';
      downloadButton.hidden = true;
      return;
    }

    const effectiveLabel = status.effective === 'vision' ? 'Apple Vision' : 'U²-Net model';
    backendSelect.replaceChildren();
    const auto = h('option', { value: 'auto' }, [optionLabel('auto', effectiveLabel)]);

    const options = [auto];
    if (status.visionAvailable) {
      options.push(h('option', { value: 'vision' }, [optionLabel('vision', '')]));
    }
    options.push(h('option', { value: 'model' }, [optionLabel('model', '')]));
    for (const option of options) backendSelect.append(option);
    backendSelect.value = status.selected;
    backendSelect.disabled = busy;

    backendHint.textContent = status.visionAvailable
      ? 'Apple Vision is built into macOS 14+. The U²-Net model runs everywhere and needs a one-time 4.6 MB download.'
      : 'Apple Vision is macOS only, so this system uses the U²-Net model. Download it once; it then runs offline.';

    modelState.textContent = status.modelInstalled
      ? `Model installed: ${status.modelPath}`
      : `Model not downloaded. It is saved to ${status.modelPath} and runs offline after that.`;
    downloadButton.hidden = status.modelInstalled;
    downloadButton.disabled = busy;
  }

  async function refresh(): Promise<void> {
    if (!runningInTauri()) {
      status = null;
      render();
      return;
    }
    try {
      status = await bgBackendStatus();
    } catch (error) {
      status = null;
      setStatus(settingsStatus, errorMessage(error), 'error');
    }
    render();
  }

  async function runDownload(): Promise<void> {
    if (!runningInTauri() || busy) return;
    busy = true;
    render();
    setStatus(modelProgress, 'Downloading model… 0%');
    try {
      const message = await downloadBgModel();
      setStatus(settingsStatus, message, 'success');
    } catch (error) {
      setStatus(settingsStatus, errorMessage(error), 'error');
    }
    busy = false;
    await refresh();
  }

  function show(): void {
    lastFocus = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    overlay.hidden = false;
    setStatus(settingsStatus, '');
    setStatus(modelProgress, '');
    closeButton.focus();
    void refresh();
  }

  function hide(): void {
    if (overlay.hidden) return;
    overlay.hidden = true;
    (lastFocus ?? trigger).focus();
  }

  backendSelect.addEventListener('change', () => {
    if (!runningInTauri() || !status) return;
    const backend = backendSelect.value as BgBackendId;
    void setBgBackend(backend)
      .then((message) => {
        setStatus(settingsStatus, message, 'success');
        return refresh();
      })
      .catch((error: unknown) => setStatus(settingsStatus, errorMessage(error), 'error'));
  });

  document.addEventListener('keydown', (event) => {
    if ((event.metaKey || event.ctrlKey) && event.key === ',') {
      event.preventDefault();
      show();
      return;
    }
    if (event.key === 'Escape') hide();
  });

  host.append(trigger, overlay);
}
