<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue';
import { useI18n } from 'vue-i18n';

import LinuxCaptureStatus from '@/components/settings/LinuxCaptureStatus.vue';
import VirtualDisplayRecovery from '@/components/VirtualDisplayRecovery.vue';
import { ApiError, apiGet } from '@/api/client';
import {
  AppButton,
  EmptyState,
  InlineAlert,
  LoadingSkeleton,
  PageHeader,
  UiIcon,
  type StatusTone,
} from '@/components/ui';
import type { HostInfo, HostStatsSnapshot } from '@/types/host';
import type { SessionStatus } from '@/types/sessions';
import { useSystemStore } from '@/stores/system';
import { formatBytes } from '@/utils/format';
import { displayRecoverySupported } from '@/utils/displayRecovery';

interface OverviewWarning {
  key: string;
  title: string;
  detail: string;
  to: string;
  action: string;
}

interface VigemHealth {
  status?: unknown;
  installed?: unknown;
  required?: unknown;
  version?: unknown;
}

const { locale, t } = useI18n();
const system = useSystemStore();
const session = ref<SessionStatus | null>(null);
const hostStats = ref<HostStatsSnapshot | null>(null);
const statsStale = ref(false);
const hostInfo = ref<HostInfo | null>(null);
const hostPlatform = ref('');
const vigemInstalled = ref<boolean | null>(null);
const vigemRequired = ref<boolean | null>(null);
const vigemVersion = ref('');
const controllerEnabled = ref<boolean | null>(null);
const loading = ref(true);
const refreshing = ref(false);
const fetchErrors = ref<string[]>([]);
const lastUpdatedAt = ref<number | null>(null);
let pollTimer: number | undefined;

function errorMessage(cause: unknown, fallback: string): string {
  return cause instanceof ApiError ? fallback : cause instanceof Error ? cause.message : fallback;
}

function isWindowsPlatform(value: unknown): boolean {
  const platform = String(value ?? '')
    .trim()
    .toLocaleLowerCase();
  return platform === 'windows' || platform.startsWith('win');
}

function enabledValue(value: unknown): boolean {
  if (typeof value === 'boolean') return value;
  if (typeof value === 'number') return value !== 0;
  if (typeof value === 'string') {
    const normalized = value.trim().toLocaleLowerCase();
    return ['1', 'true', 'yes', 'on', 'enabled'].includes(normalized);
  }
  return false;
}

async function refreshVigem(platform: string): Promise<void> {
  // ViGEm is Windows-only. Do not request its endpoint on another host.
  if (!isWindowsPlatform(platform)) {
    controllerEnabled.value = null;
    vigemInstalled.value = null;
    vigemRequired.value = null;
    vigemVersion.value = '';
    return;
  }

  try {
    const config = await apiGet<Record<string, unknown>>('/api/config');
    if (config.status === false) throw new Error('vigem-config-rejected');
    const enabled = enabledValue(config.controller);
    controllerEnabled.value = enabled;
    if (!enabled) {
      vigemInstalled.value = null;
      vigemRequired.value = null;
      vigemVersion.value = '';
      return;
    }

    const health = await apiGet<VigemHealth>('/api/health/vigem');
    // Only a successful, explicit boolean false means the driver is absent.
    // Auth, network, malformed, and unknown responses remain unknown.
    if (health && health.status !== false && typeof health.installed === 'boolean') {
      vigemInstalled.value = health.installed;
      vigemRequired.value = typeof health.required === 'boolean' ? health.required : null;
      vigemVersion.value = typeof health.version === 'string' ? health.version : '';
    } else {
      vigemInstalled.value = null;
      vigemRequired.value = null;
      vigemVersion.value = '';
    }
  } catch {
    controllerEnabled.value = null;
    vigemInstalled.value = null;
    vigemRequired.value = null;
    vigemVersion.value = '';
  }
}

async function refresh(silent = false): Promise<void> {
  if (refreshing.value) return;
  refreshing.value = true;
  if (!silent) loading.value = true;

  void system.refreshHost();
  const results = await Promise.allSettled([
    apiGet<SessionStatus>('/api/session/status'),
    apiGet<HostStatsSnapshot>('/api/host/stats'),
    apiGet<HostInfo>('/api/host/info'),
  ]);

  const nextErrors: string[] = [];
  const [sessionResult, statsResult, infoResult] = results;

  if (sessionResult.status === 'fulfilled') {
    session.value = sessionResult.value;
  } else {
    nextErrors.push(errorMessage(sessionResult.reason, t('ui.overview.errors.streamStatus')));
  }

  if (statsResult.status === 'fulfilled') {
    hostStats.value = statsResult.value;
    statsStale.value = false;
  } else {
    statsStale.value = true;
    nextErrors.push(errorMessage(statsResult.reason, t('ui.overview.errors.hostMetrics')));
  }

  if (infoResult.status === 'fulfilled') {
    hostInfo.value = infoResult.value;
  } else {
    nextErrors.push(errorMessage(infoResult.reason, t('ui.overview.errors.hostInfo')));
  }

  // The system store discovers metadata independently; a display-driver wait
  // must not hold the dashboard's session status and metrics in loading state.
  hostPlatform.value = system.metadata?.platform ?? hostPlatform.value;
  await refreshVigem(hostPlatform.value || system.metadata?.platform || '');

  fetchErrors.value = [...new Set(nextErrors)];
  lastUpdatedAt.value = Date.now();
  refreshing.value = false;
  loading.value = false;
}

const isStreaming = computed(() =>
  Boolean(session.value?.appRunning || (session.value?.activeSessions ?? 0) > 0),
);

const warnings = computed<OverviewWarning[]>(() => {
  const result: OverviewWarning[] = [];
  if (fetchErrors.value.length) {
    result.push({
      key: 'partial-data',
      title: t('ui.overview.warnings.partialData.title'),
      detail: fetchErrors.value[0],
      to: '/logs',
      action: t('ui.overview.actions.openLogs'),
    });
  }
  if (session.value?.paused) {
    result.push({
      key: 'paused-app',
      title: t('ui.overview.warnings.paused.title'),
      detail: t('ui.overview.warnings.paused.detail', {
        app: session.value.appName || t('ui.overview.currentApplication'),
      }),
      to: '/stats',
      action: t('ui.overview.actions.openStats'),
    });
  }
  if (
    session.value?.lastEncoderProbeFailed ||
    system.metadata?.encoder_status?.state === 'failed'
  ) {
    result.push({
      key: 'encoder-probe-failed',
      title: t('ui.overview.warnings.encoderProbe.title'),
      detail: t('ui.overview.warnings.encoderProbe.detail'),
      to: '/logs',
      action: t('ui.overview.actions.openLogs'),
    });
  }
  const hottest = Math.max(hostStats.value?.cpu_percent ?? 0, hostStats.value?.gpu_percent ?? 0);
  if (hottest >= 95) {
    result.push({
      key: 'host-load',
      title: t('ui.overview.warnings.hostLoad.title'),
      detail: t('ui.overview.warnings.hostLoad.detail', { threshold: 95 }),
      to: '/stats',
      action: t('ui.overview.actions.openStats'),
    });
  }
  return result;
});

const showVigemBanner = computed(
  () =>
    isWindowsPlatform(hostPlatform.value || system.metadata?.platform) &&
    controllerEnabled.value === true &&
    vigemInstalled.value === false &&
    vigemRequired.value !== false,
);

const readiness = computed<{ label: string; detail: string; tone: StatusTone }>(() => {
  if (isStreaming.value) {
    return {
      label: t('ui.overview.readiness.streaming'),
      detail: session.value?.appName || t('ui.overview.readiness.remoteSessionActive'),
      tone: 'info',
    };
  }
  if (system.health === 'unknown')
    return {
      label: t('ui.settings.linux.states.unknown'),
      detail: t('ui.settings.linux.unverified'),
      tone: 'neutral',
    };
  if (system.health === 'warning' && !warnings.value.length)
    return {
      label: t('ui.status.needs_attention'),
      detail: t('ui.settings.linux.check_setup'),
      tone: 'warning',
    };
  if (warnings.value.length) {
    return {
      label: t('ui.overview.readiness.attention'),
      detail: warnings.value[0].title,
      tone: 'warning',
    };
  }
  return {
    label: t('ui.overview.readiness.ready'),
    detail: t('ui.overview.readiness.readyDetail'),
    tone: 'success',
  };
});

const lastUpdatedLabel = computed(() =>
  lastUpdatedAt.value
    ? new Intl.DateTimeFormat(locale.value || undefined, {
        hour: 'numeric',
        minute: '2-digit',
      }).format(lastUpdatedAt.value)
    : t('ui.overview.notUpdated'),
);

const readinessIcon = computed(() => {
  if (readiness.value.tone === 'warning') return 'alert-triangle';
  if (readiness.value.tone === 'neutral') return 'info';
  return isStreaming.value ? 'activity' : 'check-circle';
});
const primaryAction = computed(() => {
  if (isStreaming.value)
    return { to: '/stats', label: t('ui.overview.actions.openStats'), icon: 'activity' } as const;
  if (warnings.value.length)
    return {
      to: warnings.value[0].to,
      label: warnings.value[0].action,
      icon: 'chevron-right',
    } as const;
  if (system.health === 'unknown' || system.health === 'warning')
    return {
      to: '/settings?category=display',
      label: t('ui.overview.actions.reviewSetup'),
      icon: 'settings',
    } as const;
  return { to: '/pair', label: t('ui.overview.actions.pairDevice'), icon: 'plus' } as const;
});
const quickActions = [
  { key: 'library', to: '/library', icon: 'library' },
  { key: 'devices', to: '/devices', icon: 'devices' },
  { key: 'settings', to: '/settings', icon: 'settings' },
] as const;
const metrics = computed(() => [
  { label: t('host.cpu'), value: hostStats.value?.cpu_percent },
  { label: t('host.gpu'), value: hostStats.value?.gpu_percent },
  { label: t('ui.overview.memory'), value: hostStats.value?.ram_percent },
  { label: t('host.vram'), value: hostStats.value?.vram_percent },
]);
function validPercent(value: number | undefined): value is number {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0 && value <= 100;
}
function percent(value: number | undefined): string {
  return validPercent(value)
    ? new Intl.NumberFormat(locale.value || undefined, {
        maximumFractionDigits: 0,
        style: 'percent',
      }).format((value ?? 0) / 100)
    : t('ui.overview.unavailable');
}

function onVisibilityChange(): void {
  if (document.visibilityState === 'visible') void refresh(true);
}

onMounted(() => {
  void refresh();
  pollTimer = window.setInterval(() => {
    if (document.visibilityState === 'visible') void refresh(true);
  }, 10_000);
  document.addEventListener('visibilitychange', onVisibilityChange);
});

onBeforeUnmount(() => {
  if (pollTimer) window.clearInterval(pollTimer);
  document.removeEventListener('visibilitychange', onVisibilityChange);
});
</script>

<template>
  <div class="page page--wide overview-sheet">
    <PageHeader
      class="overview-masthead"
      :title="t('ui.overview.title')"
      :description="t('ui.overview.description')"
    >
      <template #actions>
        <div class="overview-refresh">
          <span class="overview-updated">{{
            t('ui.overview.updated', { time: lastUpdatedLabel })
          }}</span>
          <AppButton
            icon="refresh"
            :label="t('_common.refresh')"
            variant="secondary"
            :busy="refreshing"
            :busy-label="t('ui.overview.refreshing')"
            @click="refresh(true)"
          />
        </div>
      </template>
    </PageHeader>
    <div class="visually-hidden" aria-live="polite" aria-atomic="true">{{ readiness.label }}</div>
    <template v-if="loading">
      <LoadingSkeleton variant="block" height="184px" :label="t('ui.overview.loadingReadiness')" />
      <LoadingSkeleton variant="block" height="320px" :label="t('ui.overview.loadingReadiness')" />
    </template>
    <template v-else>
      <div class="overview-summary">
        <section
          class="overview-status"
          :data-tone="readiness.tone"
          aria-labelledby="readiness-title"
        >
          <p class="ink-summary-label">{{ t('ui.overview.readiness.hostStatus') }}</p>
          <div class="ink-status-body">
            <span class="ink-status-seal" aria-hidden="true"
              ><UiIcon :name="readinessIcon" :size="32"
            /></span>
            <div class="ink-summary-copy">
              <h2 class="ink-status-title" id="readiness-title">{{ readiness.label }}</h2>
              <p class="ink-summary-description">{{ readiness.detail }}</p>
              <RouterLink class="button button--compact button--primary" :to="primaryAction.to">
                <UiIcon :name="primaryAction.icon" />{{ primaryAction.label }}
              </RouterLink>
            </div>
          </div>
        </section>

        <section
          class="overview-activity-panel"
          :data-tone="isStreaming ? 'live' : 'idle'"
          aria-labelledby="activity-title"
        >
          <p class="overview-status-label" id="activity-title">{{ t('ui.overview.sessions') }}</p>
          <div class="overview-activity-state">
            <span class="ink-status-seal" aria-hidden="true"
              ><UiIcon name="activity" :size="30"
            /></span>
            <div class="overview-activity-copy">
              <h2 class="overview-activity-summary">
                {{
                  session
                    ? t(
                        session.activeSessions === 1
                          ? 'ui.overview.activeSessions.one'
                          : 'ui.overview.activeSessions.other',
                        { count: session.activeSessions },
                      )
                    : t('ui.overview.errors.streamStatus')
                }}
              </h2>
              <p v-if="session?.appName" class="muted">{{ session.appName }}</p>
              <RouterLink v-if="!isStreaming" class="button button--secondary" to="/stream">
                <UiIcon name="play" />{{ t('ui.overview.actions.startBrowserStream') }}
              </RouterLink>
              <RouterLink v-else class="button button--secondary" to="/devices">
                <UiIcon name="devices" />{{ t('ui.overview.actions.manageDevices') }}
              </RouterLink>
            </div>
          </div>
        </section>
      </div>

      <div v-if="showVigemBanner || warnings.length" class="overview-notices">
        <InlineAlert v-if="showVigemBanner" tone="warning" :title="t('config.vigem_missing_title')">
          {{ t('config.vigem_missing_desc') }}
          <span v-if="vigemVersion" class="overview-vigem-version">
            ({{ t('config.vigem_detected_version') }}: {{ vigemVersion }})
          </span>
          <template #actions>
            <a
              href="https://github.com/nefarius/ViGEmBus/releases/latest"
              target="_blank"
              rel="noopener noreferrer"
            >
              {{ t('config.vigem_install') }}
              <UiIcon name="external-link" :size="14" aria-hidden="true" />
            </a>
          </template>
        </InlineAlert>
        <InlineAlert
          v-for="warning in warnings"
          :key="warning.key"
          tone="warning"
          :title="warning.title"
        >
          {{ warning.detail }}
          <template #actions
            ><RouterLink :to="warning.to">{{ warning.action }}</RouterLink></template
          >
        </InlineAlert>
      </div>
      <InlineAlert
        v-if="fetchErrors.length > 1"
        tone="warning"
        :title="t('ui.overview.additionalDataUnavailable')"
      >
        {{ fetchErrors.slice(1).join(' ') }}
      </InlineAlert>

      <dl v-if="hostStats" class="metric-grid" :aria-label="t('ui.overview.hostLoad.title')">
        <div
          v-for="metric in metrics"
          :key="metric.label"
          :class="{ 'metric--unavailable': !validPercent(metric.value) }"
        >
          <dt>{{ metric.label }}</dt>
          <dd>{{ percent(metric.value) }}</dd>
          <div class="metric-track" aria-hidden="true">
            <span
              :style="{ width: `${validPercent(metric.value) ? metric.value : 0}%` }"
              :data-high="validPercent(metric.value) && metric.value >= 95"
            />
          </div>
        </div>
      </dl>
    </template>
    <VirtualDisplayRecovery
      v-if="displayRecoverySupported(hostPlatform || system.metadata?.platform || '')"
      @recovered="refresh(true)"
    />
    <template v-if="!loading">
      <div class="overview-detail-grid">
        <section class="overview-panel" aria-labelledby="host-metrics-title">
          <div class="overview-panel__heading">
            <div>
              <h2 id="host-metrics-title">{{ t('ui.overview.hostLoad.title') }}</h2>
              <p :class="{ 'overview-stale': statsStale && hostStats }">
                {{
                  t(
                    statsStale && hostStats
                      ? 'ui.overview.hostLoad.staleDescription'
                      : 'ui.overview.hostLoad.description',
                  )
                }}
              </p>
            </div>
            <RouterLink class="overview-detail-link" to="/stats"
              >{{ t('ui.overview.actions.viewDetails') }}<UiIcon name="chevron-right"
            /></RouterLink>
          </div>
          <EmptyState
            v-if="!hostStats"
            compact
            icon="activity"
            :title="t('ui.overview.hostLoad.unavailableTitle')"
            :description="t('ui.overview.hostLoad.unavailableDescription')"
          />
          <p
            v-if="hostStats && hostStats.ram_total_bytes > 0 && hostStats.ram_used_bytes >= 0"
            class="metric-footnote"
          >
            {{
              t('ui.overview.hostLoad.memoryInUse', {
                total: formatBytes(hostStats.ram_total_bytes, locale),
                used: formatBytes(hostStats.ram_used_bytes, locale),
              })
            }}
          </p>
          <dl class="host-details" :aria-label="t('ui.overview.hostDetails')">
            <div>
              <dt>{{ t('ui.overview.processor') }}</dt>
              <dd>{{ hostInfo?.cpu_model || t('ui.overview.unavailable') }}</dd>
            </div>
            <div>
              <dt>{{ t('ui.overview.graphics') }}</dt>
              <dd>{{ hostInfo?.gpu_model || t('ui.overview.unavailable') }}</dd>
            </div>
          </dl>
        </section>

        <section class="overview-panel workspace-panel" aria-labelledby="workspace-title">
          <div class="overview-panel__heading">
            <h2 id="workspace-title">{{ t('ui.overview.quickActions.title') }}</h2>
          </div>
          <RouterLink
            v-for="action in quickActions"
            :key="action.key"
            class="workspace-link"
            :to="action.to"
          >
            <span class="workspace-link__icon"><UiIcon :name="action.icon" :size="20" /></span>
            <span class="workspace-link__copy"
              ><strong>{{ t(`ui.overview.quickActions.${action.key}`) }}</strong
              ><span>{{ t(`ui.overview.quickActions.${action.key}Detail`) }}</span></span
            >
            <UiIcon name="chevron-right" :size="16" />
          </RouterLink>
        </section>
      </div>
      <LinuxCaptureStatus
        v-if="system.metadata?.platform === 'linux'"
        :metadata="system.metadata"
        :virtual-mode="
          system.metadata.capture_status?.virtual_display_configured === false
            ? 'disabled'
            : undefined
        "
      />
      <footer class="overview-footer">
        <span
          >{{ t('ui.overview.installedVersion') }}
          <strong>{{ system.metadata?.version || t('_common.unknown') }}</strong></span
        >
        <nav :aria-label="t('ui.overview.support')">
          <a
            href="https://github.com/Nonary/vibeshine/issues/new/choose"
            target="_blank"
            rel="noopener noreferrer"
            >{{ t('ui.overview.actions.reportBug') }}<UiIcon name="external-link" :size="14"
          /></a>
          <a
            href="https://github.com/Nonary/vibeshine/releases/latest"
            target="_blank"
            rel="noopener noreferrer"
            >{{ t('ui.overview.actions.checkUpdates') }}<UiIcon name="external-link" :size="14"
          /></a>
        </nav>
      </footer>
    </template>
  </div>
</template>

<style scoped>
.overview-sheet {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  gap: 12px;
}

.overview-sheet .overview-masthead {
  display: flex;
  flex-direction: row;
  align-items: flex-end;
  justify-content: space-between;
  gap: 12px;
  min-height: 0;
  margin: 0;
  padding: 0 0 12px;
  border: 0;
  border-bottom: 1px solid var(--line);
  border-radius: 0;
  background: transparent;
  overflow: visible;
}

.overview-sheet .overview-summary,
.overview-detail-grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 365px), 1fr));
  align-items: stretch;
  gap: 14px;
  margin: 0;
}

.overview-sheet .overview-summary :is(.overview-status, .overview-activity-panel) {
  position: relative;
  isolation: isolate;
  display: grid;
  align-content: start;
  align-items: start;
  gap: 10px;
  min-height: 0;
  height: 100%;
  margin: 0;
  padding: 13px 17px;
  border: 1px solid var(--line);
  border-radius: var(--surface-radius);
  background: var(--panel);
  box-shadow: var(--surface-shadow);
}

.overview-sheet :is(.overview-status, .overview-activity-panel)::after {
  content: '';
  position: absolute;
  inset: auto 0 0 auto;
  z-index: -1;
  width: min(53%, 245px);
  height: min(94px, 80%);
  background: url('/amaterasu/scroll-foothills.svg') right bottom / contain no-repeat;
  mask: linear-gradient(142deg, transparent 12%, #000 82%);
  opacity: 0.24;
  pointer-events: none;
}

.overview-sheet .overview-activity-panel::after {
  background-image: url('/amaterasu/scroll-blossoms.svg');
  width: min(34%, 160px);
  opacity: 0.19;
}

.overview-sheet .overview-status .ink-summary-label,
.overview-sheet .overview-activity-panel .overview-status-label {
  font-size: 11px;
  letter-spacing: 0.09em;
  line-height: 1.25;
}

.overview-sheet .overview-status .ink-status-body,
.overview-sheet .overview-activity-state {
  display: grid;
  grid-template-columns: auto minmax(0, 1fr);
  align-items: start;
  gap: 14px;
}

.overview-sheet .overview-status .ink-status-seal,
.overview-sheet .overview-activity-panel .ink-status-seal {
  width: 66px;
  height: 66px;
}

.overview-sheet .overview-status .ink-status-title {
  margin: 0 0 3px;
  font-family: var(--font-brush);
  font-weight: 400;
  font-size: clamp(25px, 2.35vw, 35px);
  line-height: 1.05;
  letter-spacing: -0.025em;
  overflow-wrap: anywhere;
}

.overview-sheet .overview-status .ink-summary-description,
.overview-sheet .overview-activity-copy .muted {
  margin: 4px 0 0;
  color: var(--secondary);
  font-size: 13px;
  line-height: 1.4;
}

.overview-sheet .overview-activity-summary {
  margin: 0;
  font-size: clamp(19px, 1.9vw, 25px);
  line-height: 1.14;
  letter-spacing: -0.02em;
}

.overview-sheet .overview-activity-copy > .button {
  width: fit-content;
  min-height: 34px;
  margin-top: 9px;
  padding: 4px 13px;
  font-size: 13px;
}

.overview-sheet .overview-activity-panel {
  --summary-ink: var(--gold);
}

.overview-sheet .overview-activity-panel[data-tone='live'] {
  --summary-ink: var(--good);
}

.overview-status[data-tone='success'] {
  --summary-ink: var(--good);
}
.overview-status[data-tone='info'] {
  --summary-ink: var(--info-text);
}
.overview-status[data-tone='warning'] {
  --summary-ink: var(--warning-strong);
}

.overview-masthead :deep(h1) {
  font-size: clamp(30px, 4.2vw, 46px);
  line-height: 1.08;
}
.ink-status-seal {
  display: grid;
  position: relative;
  place-items: center;
  color: var(--summary-ink, var(--secondary));
}
.ink-status-seal::before {
  content: '';
  position: absolute;
  inset: 0;
  background: currentColor;
  mask: url('/amaterasu/ink-seal.svg') center / contain no-repeat;
}
.ink-summary-label,
.overview-status-label {
  font-family: var(--font-display);
  font-weight: 700;
  text-transform: uppercase;
}
.ink-summary-copy .button {
  margin-top: 9px;
}
.overview-summary .button {
  max-width: 100%;
  text-align: center;
  overflow-wrap: anywhere;
}
.overview-activity-copy {
  overflow-wrap: anywhere;
}
.overview-refresh {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--vs-space-16);
}
.overview-updated {
  color: var(--vs-color-text-muted);
  font-size: var(--vs-type-size-metadata);
}
.overview-panel {
  min-width: 0;
  border: var(--vs-border-width) solid var(--vs-color-border-subtle);
  border-radius: var(--vs-radius-card);
  background: var(--vs-color-bg-surface);
}
.overview-notices {
  display: grid;
  gap: var(--vs-space-12);
}
.overview-vigem-version {
  color: var(--vs-color-text-muted);
}
.overview-panel {
  padding: 14px;
}
.overview-panel__heading {
  display: flex;
  flex-wrap: wrap;
  align-items: flex-start;
  justify-content: space-between;
  gap: var(--vs-space-12);
}
.overview-panel h2 {
  font-size: 16px;
  line-height: 24px;
}
.overview-panel__heading p {
  margin-top: var(--vs-space-4);
  color: var(--vs-color-text-muted);
  font-size: var(--vs-type-size-metadata);
}
.overview-panel__heading .overview-stale {
  color: var(--vs-color-status-warning);
}
.overview-detail-link {
  display: inline-flex;
  align-items: center;
  gap: var(--vs-space-4);
  font-size: 12px;
  text-decoration: none;
}
.metric-grid {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: 12px;
}
.metric-grid > div {
  min-width: 0;
  overflow-wrap: anywhere;
  padding: 12px;
  background: var(--panel);
  border: 1px solid var(--line);
  border-top: 2px solid color-mix(in srgb, var(--gold) 66%, var(--line));
  border-radius: var(--surface-radius);
}
.metric-grid dt {
  color: var(--vs-color-text-secondary);
  font-size: var(--vs-type-size-metadata);
}
.metric-grid dd {
  margin: 2px 0 8px;
  font-family: var(--font-display);
  font-size: 25px;
  line-height: 36px;
  font-weight: var(--vs-type-weight-medium);
  letter-spacing: -0.04em;
  font-variant-numeric: tabular-nums;
}
.metric-grid .metric--unavailable dd {
  font-size: var(--vs-type-size-helper);
  letter-spacing: normal;
}
.metric-track {
  height: 4px;
  overflow: hidden;
  border-radius: var(--vs-radius-pill);
  background: var(--vs-color-border-subtle);
}
.metric-track > span {
  display: block;
  height: 100%;
  background: var(--vs-color-accent-default);
  border-radius: inherit;
}
.metric-track > span[data-high='true'] {
  background: var(--vs-color-status-warning);
}
.metric-footnote {
  margin-top: var(--vs-space-16);
  color: var(--vs-color-text-muted);
  font-size: var(--vs-type-size-helper);
}
.host-details {
  display: grid;
  gap: var(--vs-space-12);
  padding-top: var(--vs-space-20);
  margin-top: var(--vs-space-24);
  border-top: 1px solid var(--vs-color-border-subtle);
  font-size: var(--vs-type-size-metadata);
}
.host-details > div {
  display: flex;
  flex-wrap: wrap;
  justify-content: space-between;
  gap: var(--vs-space-8) var(--vs-space-16);
}
.host-details dt {
  color: var(--vs-color-text-muted);
}
.host-details dd {
  color: var(--vs-color-text-secondary);
  overflow-wrap: anywhere;
}
.workspace-panel {
  padding-bottom: var(--vs-space-12);
}
.workspace-panel .overview-panel__heading {
  margin-bottom: var(--vs-space-12);
}
.workspace-link {
  display: flex;
  align-items: center;
  gap: var(--vs-space-16);
  padding: var(--vs-space-16) 0;
  color: var(--vs-color-text-muted);
  text-decoration: none;
}
.workspace-link + .workspace-link {
  border-top: 1px solid var(--vs-color-border-subtle);
}
.workspace-link__icon {
  display: grid;
  flex: none;
  width: 40px;
  height: 40px;
  place-items: center;
  background: var(--vs-color-bg-subtle);
  border-radius: var(--vs-radius-control);
  color: var(--vs-color-text-secondary);
}
.workspace-link__copy {
  min-width: 0;
  flex: 1;
}
.workspace-link strong {
  display: block;
  color: var(--vs-color-text-primary);
  font-size: var(--vs-type-size-control);
  font-weight: var(--vs-type-weight-medium);
}
.workspace-link__copy > span {
  display: block;
  margin-top: var(--vs-space-4);
  font-size: var(--vs-type-size-metadata);
  line-height: 20px;
}
.workspace-link:hover strong,
.workspace-link:hover > svg,
.workspace-link:hover .workspace-link__icon {
  color: var(--vs-color-accent-default);
}
.overview-sheet :deep(.linux-capture) {
  margin-bottom: 0;
}
.overview-footer {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--vs-space-16);
  color: var(--vs-color-text-muted);
  font-size: var(--vs-type-size-helper);
}
.overview-footer strong {
  margin-left: var(--vs-space-8);
  font-weight: var(--vs-type-weight-medium);
  color: var(--vs-color-text-secondary);
}
.overview-footer nav {
  display: flex;
  flex-wrap: wrap;
  gap: var(--vs-space-24);
}
.overview-footer a {
  display: inline-flex;
  align-items: center;
  gap: var(--vs-space-8);
  color: var(--vs-color-text-muted);
  text-decoration: none;
}
.overview-footer a:hover {
  color: var(--vs-color-accent-default);
}
@media (max-width: 767px) {
  .overview-sheet .overview-masthead {
    align-items: start;
    flex-direction: column;
  }
  .overview-sheet .overview-summary .ink-status-seal {
    width: 48px;
    height: 48px;
  }
  .metric-grid {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}
@media (forced-colors: active) {
  .overview-sheet :is(.overview-status, .overview-activity-panel)::after {
    display: none;
  }
  .metric-track {
    border: 1px solid CanvasText;
  }
  .metric-track > span {
    background: Highlight;
    forced-color-adjust: none;
  }
}
</style>
