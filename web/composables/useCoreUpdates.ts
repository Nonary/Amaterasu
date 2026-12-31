import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { ApiError, apiRequest } from '@/api/client';
import { useSystemStore } from '@/stores/system';

export const coreModes = ['off', 'check', 'install'] as const;
export const coreChannels = ['stable', 'pre-release'] as const;
type Mode = typeof coreModes[number];
type Channel = typeof coreChannels[number];
type Preference = { action: 'policy'; mode: Mode } | { action: 'channel'; channel: Channel };
type Command = Preference | { action: 'check' | 'update'; id?: string } |
  { action: 'rollback'; id: string };

interface CoreModule {
  id: string;
  bundled: string;
  configured: boolean;
  published?: boolean | null;
  selected: string;
  available: string | null;
  can_rollback: boolean;
  changed: boolean;
  deployment?: {
    running: string;
    restart: boolean;
    modules: number;
    changes: string[] | null;
    rollback: string[] | null;
    failed: number | null;
  };
  error: string | null;
}

interface Status {
  busy: boolean;
  error: string | null;
  report: {
    mode: Mode;
    channel?: Channel | null;
    last_check: number | null;
    next_check: number | null;
    unmatched_sources?: number;
    modules: CoreModule[];
  } | null;
}

async function readStatus(signal: AbortSignal, command?: Command) {
  const result = await apiRequest<Status>('/api/core-updates', {
    method: command ? 'POST' : 'GET', json: command,
    signal: AbortSignal.any([signal, AbortSignal.timeout(10000)]),
  });
  if (typeof result?.busy !== 'boolean' || (result.report !== null &&
      (!coreModes.includes(result.report.mode) || !Array.isArray(result.report.modules) ||
       !result.report.modules.every((m) => m && typeof m.id === 'string' && typeof m.configured === 'boolean'
         && typeof m.can_rollback === 'boolean')))) throw new Error('invalid-core-status');
  return result;
}

export function useCoreUpdates() {
  const system = useSystemStore();
  const status = shallowRef<Status>();
  const report = computed(() => status.value?.report);
  const posting = ref(false);
  const saving = ref<Preference>();
  const channel = computed(() => {
    const current = report.value?.channel;
    return current && coreChannels.includes(current) ? current : undefined;
  });
  const busy = computed(() => posting.value || !!status.value?.busy);
  const unavailable = ref(false);
  const disabled = computed(() => busy.value || unavailable.value);
  const warning = ref<'conflict' | 'failed'>();
  const lifetime = new AbortController();
  let request: AbortController | undefined;
  let timer: number | undefined;

  async function send(command?: Command) {
    if (lifetime.signal.aborted || (command ? disabled.value : request || document.hidden)) return;
    window.clearTimeout(timer);
    // A late poll must never replace a newer change.
    request?.abort();
    const current = new AbortController();
    request = current;
    if (command) {
      warning.value = undefined;
      posting.value = true;
      saving.value = command.action === 'policy' || command.action === 'channel' ? command : undefined;
    }
    try {
      let result: Status;
      try {
        result = await readStatus(current.signal, command);
      } catch (error) {
        if (!command || current.signal.aborted) throw error;
        warning.value = error instanceof ApiError && error.status === 409 ? 'conflict' : 'failed';
        // Reconcile an uncertain outcome without repeating a mutation.
        result = await readStatus(current.signal);
      }
      if (current.signal.aborted) return;
      status.value = result;
      unavailable.value = false;
      system.coreNotices = {
        coreUpdates: result.report?.modules.filter((m) => m.available).length ?? 0,
        coreUpdateIssue: !!result.error || result.report?.modules.some((m) => m.error),
      };
    } catch (error) {
      if (current.signal.aborted) return;
      // Older hosts and restricted operator sessions have no updater controls.
      if (error instanceof ApiError && [403, 404].includes(error.status)) {
        status.value = { busy: false, report: null, error: null };
        unavailable.value = false;
      } else {
        unavailable.value = true;
      }
      system.coreNotices = undefined;
    } finally {
      if (!current.signal.aborted) {
        posting.value = false;
        if (!busy.value || unavailable.value) saving.value = undefined;
        request = undefined;
        if (!document.hidden && (busy.value || report.value || unavailable.value || status.value?.error)) {
          timer = window.setTimeout(refresh, unavailable.value ? 5000 : busy.value ? 600 : 15000);
        }
      }
    }
  }

  function refresh() { void send(); }
  function setMode(event: Event) {
    const select = event.target as HTMLSelectElement;
    const mode = coreModes.find((option) => option === select.value);
    if (mode) void send({ action: 'policy', mode });
  }
  function setChannel(event: Event) {
    const select = event.target as HTMLSelectElement;
    const choice = coreChannels.find((option) => option === select.value);
    if (channel.value && choice && choice !== channel.value) void send({ action: 'channel', channel: choice });
  }
  onMounted(() => {
    window.addEventListener('focus', refresh, { signal: lifetime.signal });
    document.addEventListener('visibilitychange', refresh, { signal: lifetime.signal });
    refresh();
  });
  onBeforeUnmount(() => {
    lifetime.abort();
    request?.abort();
    window.clearTimeout(timer);
    if (system.metadata) Object.assign(system.metadata, system.coreNotices);
    system.coreNotices = undefined;
  });

  return { status, report, channel, saving, busy, disabled, unavailable, warning, refresh, setMode, setChannel, send };
}
