import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { ApiError, apiRequest } from '@/api/client';
import { useSystemStore } from '@/stores/system';

export const updateModes = ['off', 'check', 'download', 'install'] as const;
type Mode = (typeof updateModes)[number];
export type UpdateAction = Exclude<Mode, 'off'>;
export interface PluginPackage {
  id: string;
  settingsId?: string;
  managed: boolean;
  channel?: 'stable' | 'pre-release';
  installed: string | null;
  available: string | null;
  downloaded: boolean;
  checked: boolean;
  restartRequired: boolean;
  error: string | null;
}

interface Status {
  mode: Mode;
  revision: number;
  packages: PluginPackage[];
  busy: UpdateAction | null;
  processing: string | null;
  progress?: {
    phase: UpdateAction | 'verify';
    position: number;
    total: number;
    received?: number;
    size?: number | null;
  } | null;
  discoveryFailed: boolean;
  lastCheck: number | null;
  nextCheck: number | null;
}

type Method = 'GET' | 'PUT' | 'POST';
type Payload = Record<string, string | number>;

async function fetchStatus(signal: AbortSignal, method: Method, json?: Payload) {
  const result = await apiRequest<Status>('/api/plugins/updates', {
    method, json, signal: AbortSignal.any([signal, AbortSignal.timeout(10000)]),
  });
  if (!Array.isArray(result.packages) || !updateModes.includes(result.mode) ||
      !result.packages.every((p) => p && typeof p.id === 'string' && typeof p.managed === 'boolean')) {
    throw new Error('invalid-package-status');
  }
  return result;
}

export function usePackageUpdates() {
  const system = useSystemStore();
  const status = shallowRef<Status>();
  const pending = ref<'PUT' | 'POST'>();
  const savingMode = ref<Mode>();
  const selectedMode = computed(() => savingMode.value ?? status.value?.mode ?? 'off');
  const unavailable = ref(false);
  const warning = ref<'conflict' | 'failed'>();
  const saved = ref(false);
  const disabled = computed(() => unavailable.value || !!pending.value || !!status.value?.busy);
  const lifetime = new AbortController();
  let pollTimer: number | undefined;
  let savedTimer: number | undefined;
  let request: AbortController | undefined;

  async function send(method: Method, json?: Payload) {
    if (pending.value || lifetime.signal.aborted || (method !== 'GET' && disabled.value)) return;
    window.clearTimeout(pollTimer);
    if (method !== 'GET') {
      saved.value = false;
      pending.value = method;
      warning.value = undefined;
    }
    // A delayed poll must never replace a newer job acknowledgement or policy.
    request?.abort();
    const current = new AbortController();
    request = current;
    try {
      let result: Status;
      let confirmed = false;
      try {
        result = await fetchStatus(current.signal, method, json);
        confirmed = true;
      } catch (error) {
        if (current.signal.aborted || method === 'GET') throw error;
        warning.value = error instanceof ApiError && error.status === 409 ? 'conflict' : 'failed';
        // Reconcile an uncertain write once. Never replay an install or a save.
        result = await fetchStatus(current.signal, 'GET');
      }
      if (current.signal.aborted) return;
      if (!Array.isArray(result.packages) || !updateModes.includes(result.mode)) throw new Error();
      if (result.revision !== status.value?.revision) saved.value = false;
      status.value = result;
      unavailable.value = false;
      system.pluginNotices = {
        pluginUpdates: result.packages.filter((p) => p.available).length,
        pluginUpdateIssue: result.discoveryFailed || result.packages.some((p) => p.error),
        pluginRestartRequired: result.packages.some((p) => p.restartRequired),
      };
      if (method === 'PUT' && confirmed) {
        saved.value = true;
        window.clearTimeout(savedTimer);
        savedTimer = window.setTimeout(() => { saved.value = false; }, 4000);
      }
    } catch {
      if (current.signal.aborted) return;
      unavailable.value = true;
      system.pluginNotices = undefined;
    } finally {
      if (request === current && !current.signal.aborted) {
        request = undefined;
        pending.value = undefined;
        if (!document.hidden) {
          const delay = unavailable.value ? 5000 : status.value?.busy ? 600 : 15000;
          pollTimer = window.setTimeout(refresh, delay);
        }
      }
    }
  }

  function refresh() {
    if (!document.hidden && !request) void send('GET');
  }
  async function saveMode(event: Event) {
    const select = event.target as HTMLSelectElement;
    if (!status.value) return;
    const mode = updateModes.find((option) => option === select.value);
    if (!mode || disabled.value) return;
    const focused = document.activeElement === select;
    savingMode.value = mode;
    await send('PUT', { revision: status.value.revision, mode });
    savingMode.value = undefined;
    if (focused && document.activeElement === document.body) select.focus({ preventScroll: true });
  }
  async function saveChannel(id: string, event: Event) {
    const select = event.target as HTMLSelectElement;
    const channel = select.value;
    if (status.value && !disabled.value && (channel === 'stable' || channel === 'pre-release')) {
      await send('PUT', { id, channel, revision: status.value.revision });
    }
    select.value = status.value?.packages.find((pkg) => pkg.id === id)?.channel ?? 'stable';
  }
  function run(action: UpdateAction, id?: string) {
    void send('POST', id ? { action, id } : { action });
  }
  onMounted(() => {
    window.addEventListener('focus', refresh, { signal: lifetime.signal });
    document.addEventListener('visibilitychange', refresh, { signal: lifetime.signal });
    refresh();
  });
  onBeforeUnmount(() => {
    lifetime.abort();
    request?.abort();
    window.clearTimeout(pollTimer);
    window.clearTimeout(savedTimer);
    if (system.metadata) Object.assign(system.metadata, system.pluginNotices);
    system.pluginNotices = undefined;
  });

  return { status, pending, disabled, unavailable, warning, saved, selectedMode, saveMode, saveChannel, refresh, run };
}
