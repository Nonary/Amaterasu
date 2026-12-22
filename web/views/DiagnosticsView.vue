<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { apiGet } from '@/api/client';
import { AppButton, EmptyState, InlineAlert, PageHeader, StatusBadge } from '@/components/ui';

interface Stage { name: string; elapsed_us: number }
interface ProviderCall { plugin: string; operation: string; queued_us: number; running_us: number }
interface Action {
  id: number;
  parent: number | null;
  instance: number;
  plugin: string;
  operation: string;
  track: 'plugin' | 'input' | 'video';
  at_ms: number;
  elapsed_us: number;
  queued_us: number;
  budget_us: number;
  running: boolean;
  overdue: boolean;
  outcome: string | null;
  stages: Stage[];
  calls?: ProviderCall[];
}
interface Warning {
  plugin: string;
  level: string;
  message: string;
  operation: string | null;
  reason: string | null;
  outcome: string | null;
  audit_id: number | null;
}
interface Notice { kind: 'warning'; run: string; warning: Warning; action_id: number | null; first_ms: number; last_ms: number; count: number }
interface Slow { kind: 'slow'; run: string; action: Action; count: number; first_ms: number; last_ms: number }
interface WorkerStage { instance: number; plugin: string; name: string; at_ms: number }
interface Timing { observed: number; completed: number; over_budget: number; max_us: number }
interface Window { at_ms: number; input: Timing; video: Timing; plugin: Timing }
interface Snapshot {
  schema: number;
  run: string;
  observed_ms: number;
  dropped: number;
  history_healthy: boolean;
  active: Action[];
  incidents: (Slow | Notice)[];
  worker_stages: WorkerStage[];
  timing: Window[];
}

const { t, locale } = useI18n();
const page = ref<Snapshot>();
const plugin = ref('');
const failed = ref(false);
let timer: number | undefined;
let controller: AbortController | undefined;
let disposed = false;

const matches = (id: string) => !plugin.value || id === plugin.value;
const matchesAction = (action: Action) => matches(action.plugin)
  || action.calls?.some((call) => matches(call.plugin)) === true;
const plugins = computed(() => [...new Set([
  ...(page.value?.active.map((row) => row.plugin) ?? []),
  ...(page.value?.incidents.flatMap((row) => row.kind === 'slow'
    ? [row.action.plugin, ...(row.action.calls ?? []).map((call) => call.plugin)]
    : [row.warning.plugin]) ?? []),
  ...(page.value?.worker_stages.map((row) => row.plugin) ?? []),
])].sort());
const active = computed(() => page.value?.active.filter((row) => matches(row.plugin)
  && (row.track === 'plugin' || row.overdue)) ?? []);
const slow = computed(() => page.value?.incidents.filter((row): row is Slow =>
  row.kind === 'slow' && matchesAction(row.action)) ?? []);
const warnings = computed(() => page.value?.incidents.filter((row): row is Notice =>
  row.kind === 'warning' && matches(row.warning.plugin)) ?? []);
const workerStages = computed(() => {
  const rows = page.value?.worker_stages.filter((row) => matches(row.plugin)) ?? [];
  return [...new Map([...rows].reverse().map((row) => [row.instance, row])).values()].reverse();
});
const timing = computed(() => page.value?.timing.slice(-36) ?? []);
const scale = computed(() => Math.max(1, ...timing.value.map((row) => Math.max(row.input.max_us, row.video.max_us))));

function schedule() {
  if (disposed || document.hidden || controller) return;
  if (timer !== undefined) window.clearTimeout(timer);
  timer = window.setTimeout(() => void refresh(), 1000);
}

async function refresh() {
  if (disposed || document.hidden || controller) return;
  if (timer !== undefined) window.clearTimeout(timer);
  const request = new AbortController();
  controller = request;
  try {
    const result = await apiGet<Snapshot>('/api/diagnostics', { signal: request.signal });
    if (result.schema !== 1) throw new Error('Unsupported diagnostics schema');
    if (!disposed && !request.signal.aborted) {
      page.value = result;
      failed.value = false;
    }
  } catch {
    if (!disposed && !request.signal.aborted) failed.value = true;
  } finally {
    if (controller === request) controller = undefined;
    schedule();
  }
}

function visibility() {
  if (document.hidden) {
    if (timer !== undefined) window.clearTimeout(timer);
    controller?.abort();
  } else {
    void refresh();
  }
}

function download() {
  const report = page.value;
  if (!report) return;
  const link = document.createElement('a');
  const url = URL.createObjectURL(new Blob([JSON.stringify(report, null, 2)], { type: 'application/json' }));
  link.href = url;
  link.download = 'amaterasu-diagnostics.json';
  link.click();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

function duration(us: number) {
  const seconds = us >= 1_000_000;
  const value = us / (seconds ? 1_000_000 : 1_000);
  return t(seconds ? 'ui.diagnostics.seconds' : 'ui.diagnostics.milliseconds', {
    value: new Intl.NumberFormat(locale.value || undefined, { maximumFractionDigits: 1 }).format(value),
  });
}

function time(ms: number) {
  return new Date(ms).toLocaleString(locale.value || undefined, { dateStyle: 'short', timeStyle: 'medium' });
}

function phase(action: Action) {
  const status = t(`ui.diagnostics.state.${action.outcome ?? (action.running ? 'running' : 'queued')}`);
  return !action.outcome && action.overdue ? t('ui.diagnostics.overdue', { status }) : status;
}

function slowest(action: Action): Stage | undefined {
  let slow: Stage | undefined;
  let prev = 0;
  for (const stage of action.stages) {
    const elapsed_us = Math.max(0, stage.elapsed_us - prev);
    if (!slow || elapsed_us > slow.elapsed_us) slow = { name: stage.name, elapsed_us };
    prev = stage.elapsed_us;
  }
  return slow;
}

onMounted(() => {
  document.addEventListener('visibilitychange', visibility);
  void refresh();
});
onBeforeUnmount(() => {
  disposed = true;
  document.removeEventListener('visibilitychange', visibility);
  if (timer !== undefined) window.clearTimeout(timer);
  controller?.abort();
});
</script>

<template>
  <div class="vs-page vs-page--fluid diagnostics-page">
    <PageHeader :title="t('ui.nav.diagnostics')" :description="t('ui.diagnostics.description')">
      <template #actions>
        <AppButton :label="t('ui.diagnostics.download')" icon="download" :disabled="!page" @click="download" />
      </template>
    </PageHeader>
    <InlineAlert v-if="failed" tone="danger" :title="t('ui.diagnostics.unavailable')" announce="polite">
      {{ t(page ? 'ui.diagnostics.stale' : 'ui.diagnostics.cannot_load') }}
    </InlineAlert>
    <p v-else-if="!page" role="status">{{ t('ui.diagnostics.loading') }}</p>
    <template v-if="page">
      <InlineAlert v-if="page.dropped || !page.history_healthy" tone="warning" :title="t('ui.diagnostics.incomplete')">
        <span v-if="page.dropped">{{ t('ui.diagnostics.dropped', { count: page.dropped }) }} </span>
        <span v-if="!page.history_healthy">{{ t('ui.diagnostics.history_unavailable') }}</span>
      </InlineAlert>
      <div class="diagnostics-toolbar">
        <label class="vs-field">
          <span class="vs-field__label">{{ t('ui.logs.plugin') }}</span>
          <select v-model="plugin" class="vs-select">
            <option value="">{{ t('ui.logs.all_plugins') }}</option>
            <option v-for="id in plugins" :key="id" :value="id">{{ id }}</option>
          </select>
        </label>
        <time :datetime="new Date(page.observed_ms).toISOString()">{{ time(page.observed_ms) }}</time>
      </div>

      <section class="vs-surface diagnostics-panel" aria-labelledby="active-actions">
        <h2 id="active-actions">{{ t('ui.diagnostics.active') }}</h2>
        <EmptyState v-if="!active.length" :title="t('ui.diagnostics.no_active')" icon="activity" compact />
        <ul v-else class="diagnostics-list">
          <li v-for="row in active" :key="row.id">
            <div class="diagnostics-row">
              <div><strong>{{ row.operation }}</strong><small>{{ row.plugin }} #{{ row.instance }}</small></div>
              <StatusBadge :label="phase(row)" :tone="row.overdue ? 'warning' : 'neutral'" compact />
              <time>{{ duration(row.elapsed_us) }}</time>
            </div>
            <small>
              {{ t('ui.diagnostics.queued_time', { time: duration(row.queued_us) }) }}
              <template v-if="row.parent"> · {{ t('ui.diagnostics.parent', { id: row.parent }) }}</template>
              <template v-if="row.stages.length"> · {{ row.stages.at(-1)?.name }}</template>
            </small>
          </li>
        </ul>
        <details v-if="workerStages.length">
          <summary>{{ t('ui.diagnostics.worker_stages') }}</summary>
          <ul class="diagnostics-list">
            <li v-for="row in workerStages" :key="row.instance">
              <strong>{{ row.name }}</strong>
              <small>{{ row.plugin }} #{{ row.instance }} · {{ time(row.at_ms) }}</small>
            </li>
          </ul>
        </details>
      </section>

      <section class="vs-surface diagnostics-panel" aria-labelledby="slow-actions">
        <h2 id="slow-actions">{{ t('ui.diagnostics.slow') }}</h2>
        <div v-if="timing.some((row) => row.input.observed || row.video.observed)" class="diagnostics-trends">
          <div v-for="kind in (['input', 'video'] as const)" :key="kind">
            <div class="diagnostics-row">
              <strong>{{ t(`ui.diagnostics.${kind}`) }}</strong>
              <small>{{ t('ui.diagnostics.peak', { time: duration(Math.max(...timing.map((row) => row[kind].max_us))) }) }}</small>
            </div>
            <div class="diagnostics-bars" aria-hidden="true">
              <i v-for="row in timing" :key="row.at_ms" :style="{ height: `${100 * row[kind].max_us / scale}%` }" :title="time(row.at_ms) + ' · ' + duration(row[kind].max_us)"></i>
            </div>
          </div>
        </div>
        <EmptyState v-if="!slow.length" :title="t('ui.diagnostics.no_slow')" icon="activity" compact />
        <ul v-else class="diagnostics-list">
          <li v-for="row in slow" :key="row.run + '-' + row.action.id">
            <details>
              <summary>
                <span class="diagnostics-row">
                  <span><strong>{{ row.action.operation }}</strong><small>{{ row.action.plugin }} · {{ time(row.action.at_ms) }}</small></span>
                  <StatusBadge :label="phase(row.action)" :tone="row.action.overdue ? 'warning' : 'neutral'" compact />
                  <time>{{ duration(row.action.elapsed_us) }}</time>
                </span>
              </summary>
              <p v-if="row.count > 1">{{ t('ui.diagnostics.repeated', { count: row.count }) }} · {{ time(row.last_ms) }}</p>
              <p>{{ t('ui.diagnostics.budget', { time: duration(row.action.budget_us) }) }} · {{ t('ui.diagnostics.queued_time', { time: duration(row.action.queued_us) }) }}</p>
              <p v-if="slowest(row.action)">{{ t('ui.diagnostics.longest', { stage: slowest(row.action)?.name, time: duration(slowest(row.action)?.elapsed_us ?? 0) }) }}</p>
              <ul v-if="row.action.calls?.length" class="diagnostics-stages" :aria-label="t('ui.diagnostics.provider_calls')">
                <li v-for="(call, index) in row.action.calls" :key="index">
                  {{ call.plugin }} · {{ call.operation }} · {{ duration(call.running_us) }} ·
                  {{ t('ui.diagnostics.queued_time', { time: duration(call.queued_us) }) }}
                </li>
              </ul>
              <ol v-if="row.action.stages.length" class="diagnostics-stages">
                <li v-for="(stage, index) in row.action.stages" :key="index">{{ stage.name }} · {{ duration(stage.elapsed_us) }}</li>
              </ol>
              <RouterLink :to="{ name: 'logs', query: { plugin: row.action.plugin } }">{{ t('ui.diagnostics.open_logs') }}</RouterLink>
            </details>
          </li>
        </ul>
      </section>

      <section class="vs-surface diagnostics-panel" aria-labelledby="warning-list">
        <h2 id="warning-list">{{ t('ui.diagnostics.warnings') }}</h2>
        <EmptyState v-if="!warnings.length" :title="t('ui.diagnostics.no_warnings')" icon="logs" compact />
        <ul v-else class="diagnostics-list">
          <li v-for="row in warnings" :key="row.run + row.first_ms + row.warning.plugin + row.warning.message + row.warning.reason">
            <div class="diagnostics-row">
              <div><strong>{{ row.warning.message }}</strong><small>{{ row.warning.plugin }}<template v-if="row.warning.operation"> · {{ row.warning.operation }}</template></small></div>
              <StatusBadge :label="row.warning.level.toUpperCase()" :tone="row.warning.level === 'warn' ? 'warning' : 'danger'" compact />
              <time :datetime="new Date(row.last_ms).toISOString()">{{ time(row.last_ms) }}</time>
            </div>
            <p v-if="row.warning.reason">{{ row.warning.reason }}</p>
            <p v-if="row.warning.outcome">{{ row.warning.outcome }}</p>
            <small v-if="row.count > 1">{{ t('ui.diagnostics.repeated', { count: row.count }) }} · {{ time(row.first_ms) }}</small>
            <small v-if="row.warning.audit_id !== null">{{ t('ui.logs.audit_id') }} {{ row.warning.audit_id }}</small>
            <small v-if="row.action_id !== null">{{ t('ui.diagnostics.action_id', { id: row.action_id }) }}</small>
            <RouterLink :to="{ name: 'logs', query: { plugin: row.warning.plugin, level: row.warning.level } }">{{ t('ui.diagnostics.open_logs') }}</RouterLink>
          </li>
        </ul>
      </section>
    </template>
  </div>
</template>

<style scoped>
.diagnostics-page, .diagnostics-panel { display: grid; gap: var(--vs-space-16); }
.diagnostics-panel { padding: var(--vs-space-20); }
.diagnostics-panel h2, .diagnostics-list p { margin: 0; }
.diagnostics-toolbar, .diagnostics-row { display: flex; gap: var(--vs-space-12); align-items: baseline; justify-content: space-between; flex-wrap: wrap; }
.diagnostics-row > :first-child { flex: 1 1 14rem; }
.diagnostics-list { list-style: none; padding: 0; margin: 0; overflow-wrap: anywhere; }
.diagnostics-list > li { padding: var(--vs-space-12) 0; border-top: 1px solid var(--vs-color-border-subtle); }
.diagnostics-list p, .diagnostics-list a { margin-top: var(--vs-space-4); }
.diagnostics-list summary { cursor: pointer; }
.diagnostics-list summary .diagnostics-row { display: inline-flex; width: calc(100% - 1.5em); }
.diagnostics-list small { display: block; margin-bottom: var(--vs-space-4); color: var(--vs-color-text-secondary); }
.diagnostics-list time, .diagnostics-toolbar time { color: var(--vs-color-text-secondary); font-variant-numeric: tabular-nums; }
.diagnostics-trends { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 14rem), 1fr)); gap: var(--vs-space-16); }
.diagnostics-bars { display: flex; align-items: end; height: 3rem; gap: 2px; border-bottom: 1px solid var(--vs-color-border-subtle); }
.diagnostics-bars i { min-height: 1px; flex: 1; background: var(--vs-color-status-info, currentColor); }
.diagnostics-stages { font-family: var(--vs-type-family-mono); font-size: var(--vs-type-size-metadata); }
@media (max-width: 600px) {
  .diagnostics-panel { padding: var(--vs-space-12); }
}
</style>
