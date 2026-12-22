<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { useRoute } from 'vue-router';
import { useI18n } from 'vue-i18n';
import { apiGet } from '@/api/client';
import { AppButton, EmptyState, InlineAlert, PageHeader, StatusBadge } from '@/components/ui';

interface LogRecord {
  timestamp_ms: number;
  level: string;
  plugin: string;
  message: string;
  reason?: string | null;
  outcome?: string | null;
  audit_id?: number | null;
}
interface LogResponse { records: LogRecord[]; plugins: string[]; truncated: boolean; healthy: boolean | null; dropped: number; drop_scope: 'local' | 'writer' }

const { t, locale } = useI18n();
const route = useRoute();
const level = ref(typeof route.query.level === 'string' ? (route.query.level === 'trace' ? 'verbose' : route.query.level) : 'info');
const plugin = ref(typeof route.query.plugin === 'string' ? route.query.plugin : '');
const from = ref('');
const to = ref('');
const search = ref('');
const records = ref<LogRecord[]>([]);
const plugins = ref<string[]>([]);
const truncated = ref(false);
const healthy = ref<boolean | null>(true);
const dropped = ref(0);
const dropScope = ref<'local' | 'writer'>('writer');
const paused = ref(false);
const follow = ref(true);
const loading = ref(true);
const refreshing = ref(false);
const error = ref('');
const notice = ref('');
const viewer = ref<HTMLElement | null>(null);
let timer: number | undefined;
let debounce: number | undefined;
let latestRequest = 0;
let disposed = false;
let controller: AbortController | undefined;
const levels = ['verbose', 'debug', 'info', 'warn', 'error', 'fatal'];
const invalidDates = computed(() => !!from.value && !!to.value && new Date(from.value).getTime() > new Date(to.value).getTime());

function filters(): URLSearchParams {
  const params = new URLSearchParams();
  if (level.value) params.set('level', level.value);
  if (plugin.value) params.set('plugin', plugin.value);
  if (search.value.trim()) params.set('search', search.value.trim());
  if (from.value) params.set('from', String(new Date(from.value).getTime()));
  if (to.value) params.set('to', String(new Date(to.value).getTime()));
  return params;
}

async function refreshLogs(silent = false): Promise<void> {
  if (invalidDates.value) return;
  if (timer !== undefined) window.clearTimeout(timer);
  const requestId = ++latestRequest;
  controller?.abort();
  controller = new AbortController();
  if (!silent) refreshing.value = true;
  const params = filters();
  params.set('format', 'json');
  params.set('tail', '2000');
  try {
    const result = await apiGet<LogResponse>(`/api/logs?${params}`, { signal: controller.signal });
    if (requestId !== latestRequest) return;
    records.value = result.records;
    plugins.value = [...new Set([...plugins.value, ...result.plugins])].sort();
    truncated.value = result.truncated;
    healthy.value = result.healthy;
    dropped.value = result.dropped;
    dropScope.value = result.drop_scope;
    error.value = '';
    if (follow.value) {
      await nextTick();
      if (viewer.value) viewer.value.scrollTop = viewer.value.scrollHeight;
    }
  } catch {
    if (requestId === latestRequest) error.value = t('ui.logs.error.load');
  } finally {
    if (requestId === latestRequest) {
      loading.value = false;
      refreshing.value = false;
      scheduleRefresh();
    }
  }
}

function scheduleRefresh(): void {
  if (timer !== undefined) window.clearTimeout(timer);
  if (disposed || paused.value) return;
  timer = window.setTimeout(() => {
    if (document.hidden) scheduleRefresh();
    else void refreshLogs(true);
  }, 5000);
}

function downloadLogs(filtered: boolean): void {
  const params = filtered ? filters() : new URLSearchParams();
  params.set('format', 'json');
  const query = params.toString();
  const link = document.createElement('a');
  link.href = `/api/logs/export${query ? `?${query}` : ''}`;
  link.download = 'amaterasu-logs.jsonl';
  link.click();
}
async function copyVisible(): Promise<void> {
  try {
    await navigator.clipboard.writeText(records.value.map((record) =>
      `${formatTime(record.timestamp_ms)} ${record.level.toUpperCase()} ${record.plugin} ${record.message}`,
    ).join('\n'));
    notice.value = t('ui.logs.notice.copied', { count: records.value.length }, records.value.length);
    error.value = '';
  } catch {
    error.value = t('ui.logs.error.copy');
  }
}
function formatTime(timestamp: number): string {
  return new Date(timestamp).toLocaleString(locale.value || undefined, { dateStyle: 'short', timeStyle: 'medium' });
}
function onViewerScroll(): void {
  const element = viewer.value;
  if (element && element.scrollTop + element.clientHeight < element.scrollHeight - 24) {
    follow.value = false;
  }
}
watch([level, plugin, from, to, search], () => {
  latestRequest += 1;
  controller?.abort();
  refreshing.value = false;
  if (timer !== undefined) window.clearTimeout(timer);
  if (debounce !== undefined) window.clearTimeout(debounce);
  debounce = window.setTimeout(() => void refreshLogs(), 250);
});
watch(paused, (value) => {
  if (timer !== undefined) window.clearTimeout(timer);
  if (!value) void refreshLogs();
});
watch(follow, async (value) => {
  if (!value) return;
  await nextTick();
  if (viewer.value) viewer.value.scrollTop = viewer.value.scrollHeight;
});
onMounted(() => { void refreshLogs(); });
onBeforeUnmount(() => {
  disposed = true;
  latestRequest += 1;
  controller?.abort();
  if (timer !== undefined) window.clearTimeout(timer);
  if (debounce !== undefined) window.clearTimeout(debounce);
});
</script>

<template>
  <div class="vs-page vs-page--fluid logs-page">
    <PageHeader :title="t('troubleshooting.logs')" :description="t('ui.logs.page.description')">
      <template #meta>
        <StatusBadge :label="paused ? t('ui.logs.status.paused') : t('ui.logs.status.following')" :tone="paused ? 'warning' : 'success'" compact />
      </template>
      <template #actions>
        <AppButton :label="paused ? t('ui.logs.action.resume') : t('ui.logs.action.pause')" :variant="paused ? 'primary' : 'secondary'" @click="paused = !paused" />
        <AppButton :label="refreshing ? t('ui.logs.action.refreshing') : t('_common.refresh')" icon="refresh" :disabled="refreshing || invalidDates" @click="refreshLogs()" />
      </template>
    </PageHeader>
    <InlineAlert v-if="error" tone="danger" :title="t('ui.logs.alert.unavailable_title')" announce="polite">{{ error }}</InlineAlert>
    <InlineAlert v-if="notice" tone="success" :title="t('ui.logs.alert.export_ready')" :dismiss-label="t('_common.dismiss')" @dismiss="notice = ''">{{ notice }}</InlineAlert>
    <InlineAlert v-if="healthy !== true || dropped" :tone="healthy === false || dropped ? 'warning' : 'info'" :title="t('ui.logs.health_title')" announce="polite">
      <span v-if="healthy === false">{{ t('ui.logs.write_failed') }} </span>
      <span v-else-if="healthy === null">{{ t('ui.logs.health_unknown') }} </span>
      <span v-if="dropped">{{ t(dropScope === 'local' ? 'ui.logs.dropped_local' : 'ui.logs.dropped', { count: dropped.toLocaleString(locale || undefined) }) }}</span>
    </InlineAlert>
    <section class="vs-surface log-workspace" :aria-label="t('troubleshooting.logs')">
      <div class="log-toolbar">
        <div class="log-filter-grid">
          <label class="vs-field" for="log-level"><span class="vs-field__label">{{ t('ui.logs.minimum_severity') }}</span>
            <select id="log-level" v-model="level" class="vs-select"><option v-for="item in levels" :key="item" :value="item">{{ item.toUpperCase() }}</option></select>
          </label>
          <label class="vs-field" for="log-plugin"><span class="vs-field__label">{{ t('ui.logs.plugin') }}</span>
            <input id="log-plugin" v-model="plugin" class="vs-input" list="log-plugins" :placeholder="t('ui.logs.all_plugins')" />
            <datalist id="log-plugins"><option v-for="item in plugins" :key="item" :value="item" /></datalist>
          </label>
          <label class="vs-field" for="log-from"><span class="vs-field__label">{{ t('ui.logs.from') }}</span><input id="log-from" v-model="from" class="vs-input" type="datetime-local" /></label>
          <label class="vs-field" for="log-to"><span class="vs-field__label">{{ t('ui.logs.to') }}</span><input id="log-to" v-model="to" class="vs-input" type="datetime-local" /></label>
          <label class="vs-field log-search" for="log-search"><span class="vs-field__label">{{ t('ui.logs.filters.search_label') }}</span><input id="log-search" v-model="search" class="vs-input" type="search" :placeholder="t('ui.logs.filters.search_placeholder')" /></label>
        </div>
        <p v-if="invalidDates" class="date-error" role="alert">{{ t('ui.logs.invalid_dates') }}</p>
        <div class="log-actions">
          <label class="vs-checkbox"><input v-model="follow" type="checkbox" /><span>{{ t('ui.logs.filters.follow_newest') }}</span></label>
          <span class="log-count">{{ t('ui.logs.records', { count: records.length.toLocaleString(locale || undefined) }) }}<span v-if="truncated"> · {{ t('ui.logs.latest_matches') }}</span></span>
          <AppButton :label="t('ui.logs.action.copy_visible')" icon="copy" size="compact" :disabled="!records.length" @click="copyVisible" />
          <AppButton :label="t('ui.logs.export_filtered')" icon="download" size="compact" :disabled="invalidDates" @click="downloadLogs(true)" />
          <AppButton :label="t('ui.logs.export_all')" icon="download" size="compact" @click="downloadLogs(false)" />
        </div>
      </div>
      <div v-if="loading" class="log-loading" role="status">{{ t('ui.logs.viewer.loading', { source: 'logs' }) }}</div>
      <EmptyState v-else-if="!records.length" :title="t('ui.logs.empty.filtered_title')" :description="t('ui.logs.empty.filtered_description')" icon="logs" compact />
      <div v-else ref="viewer" class="log-viewer" role="region" :aria-label="t('ui.logs.viewer.aria_label')" tabindex="0" @scroll="onViewerScroll">
        <article v-for="(record, index) in records" :key="index" class="log-record" :data-level="record.level">
          <time :datetime="new Date(record.timestamp_ms).toISOString()">{{ formatTime(record.timestamp_ms) }}</time>
          <span class="log-level">{{ record.level }}</span><span class="log-plugin">{{ record.plugin }}</span>
          <div class="log-content"><span>{{ record.message }}</span>
            <details v-if="record.reason || record.outcome || record.audit_id != null"><summary>{{ t('ui.logs.details') }}</summary>
              <div v-if="record.reason">{{ t('ui.logs.reason') }}: {{ record.reason }}</div><div v-if="record.outcome">{{ t('ui.logs.outcome') }}: {{ record.outcome }}</div><div v-if="record.audit_id != null">{{ t('ui.logs.audit_id') }}: {{ record.audit_id }}</div>
            </details>
          </div>
        </article>
      </div>
    </section>
  </div>
</template>

<style scoped>
.logs-page { display: grid; gap: var(--vs-space-24); }
.log-workspace { min-width: 0; overflow: clip; }
.log-toolbar { display: grid; gap: var(--vs-space-16); padding: var(--vs-space-16) var(--vs-space-20); border-bottom: 1px solid var(--vs-color-border-subtle); }
.log-filter-grid { display: grid; grid-template-columns: repeat(4, minmax(10rem, 1fr)); gap: var(--vs-space-12); }
.log-search { grid-column: span 2; }
.log-actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--vs-space-8); }
.log-actions .vs-checkbox { margin-right: auto; }
.log-count { color: var(--vs-color-text-muted); font-size: var(--vs-type-size-metadata); }
.date-error { color: var(--vs-color-status-danger); }
.log-loading { min-height: 18rem; display: grid; place-items: center; }
.log-viewer { height: clamp(24rem, 62vh, 52rem); overflow: auto; background: var(--vs-color-bg-canvas); }
.log-record { display: grid; grid-template-columns: 11rem 5rem 13rem minmax(20rem, 1fr); gap: var(--vs-space-12); padding: var(--vs-space-8) var(--vs-space-12); border-bottom: 1px solid var(--vs-color-border-subtle); font-family: var(--vs-type-family-mono); font-size: var(--vs-type-size-metadata); overflow-wrap: anywhere; }
.log-record[data-level='warn'] { border-left: 2px solid var(--vs-color-status-warning); }
.log-record[data-level='error'], .log-record[data-level='fatal'] { border-left: 2px solid var(--vs-color-status-danger); }
.log-level { text-transform: uppercase; font-weight: var(--vs-type-weight-semibold); }
.log-plugin, time { color: var(--vs-color-text-muted); }
.log-content { white-space: pre-wrap; }
.log-content details { white-space: normal; margin-top: var(--vs-space-4); }
.log-content summary { cursor: pointer; color: var(--vs-color-text-secondary); }
@media (max-width: 1000px) { .log-filter-grid { grid-template-columns: repeat(2, minmax(0, 1fr)); } .log-record { grid-template-columns: 1fr auto; } .log-content { grid-column: 1 / -1; } }
@media (max-width: 600px) { .log-filter-grid { grid-template-columns: minmax(0, 1fr); } .log-search { grid-column: auto; } .log-actions .vs-checkbox { width: 100%; } }
</style>
