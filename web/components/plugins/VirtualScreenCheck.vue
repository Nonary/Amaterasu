<script setup lang="ts">
import { ref, shallowRef, watch } from 'vue';
import { useI18n } from 'vue-i18n';
import { ApiError, apiPost } from '@/api/client';
import { AppButton, InlineAlert } from '@/components/ui';

const props = defineProps<{ disabled: boolean; revision: number }>();
const { t } = useI18n();

type Result =
  | { kind: 'frame'; width: number; height: number; format: string; planes: number }
  | { kind: 'failure'; message: string };

const running = ref(false);
const result = shallowRef<Result>();
watch(() => props.revision, () => { result.value = undefined; });

function isObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}

function isPositiveInteger(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value > 0;
}

function fourcc(value: number): string {
  const characters = [0, 8, 16, 24].map((shift) => (value >>> shift) & 0xff);
  return characters.every((character) => character >= 0x20 && character <= 0x7e)
    ? String.fromCharCode(...characters)
    : `0x${value.toString(16).toUpperCase().padStart(8, '0')}`;
}

function readFrame(payload: unknown): Result {
  if (!isObject(payload) || !isObject(payload.frame)) throw new Error('invalid-capture-check');
  const { width, height, fourcc: format, planes } = payload.frame;
  if (!isPositiveInteger(width) || !isPositiveInteger(height) || !isPositiveInteger(planes) ||
      !isPositiveInteger(format) || format > 0xffffffff) {
    throw new Error('invalid-capture-check');
  }
  return { kind: 'frame', width, height, format: fourcc(format), planes };
}

function failureMessage(error: unknown): string {
  if (error instanceof ApiError) {
    const diagnostic = error.payload;
    if ((error.status === 409 || error.status === 503) && isObject(diagnostic) && diagnostic.status === false &&
        typeof diagnostic.error === 'string' && diagnostic.error.length > 0 && diagnostic.error.length <= 512) {
      return diagnostic.error;
    }
    if (error.status === 409) return t('ui.plugins.capture.already_running');
  }
  return t('ui.plugins.capture.failed');
}

async function check() {
  if (props.disabled || running.value) return;
  const revision = props.revision;
  running.value = true;
  result.value = undefined;
  let outcome: Result;
  try {
    outcome = readFrame(await apiPost<unknown>('/api/capture/check', { revision }));
  } catch (error) {
    outcome = { kind: 'failure', message: failureMessage(error) };
  } finally {
    running.value = false;
  }
  if (props.revision === revision) result.value = outcome;
}
</script>

<template>
  <div class="capture-check">
    <div class="toolbar">
      <AppButton
        :label="t('ui.plugins.capture.check')"
        :busy-label="t('ui.plugins.capture.running')"
        :disabled="disabled"
        :busy="running"
        @click="check"
      />
      <p v-if="disabled" class="capture-check__hint">{{ t('ui.plugins.capture.saved_settings') }}</p>
    </div>
    <InlineAlert v-if="!disabled && result?.kind === 'frame'" tone="success" :title="t('ui.plugins.capture.frame')" announce="polite">
      {{ t('ui.plugins.capture.metadata', result, result.planes) }}
    </InlineAlert>
    <InlineAlert v-else-if="!disabled && result?.kind === 'failure'" tone="warning" :title="t('ui.plugins.capture.unavailable')" announce="polite">
      {{ result.message }}
    </InlineAlert>
  </div>
</template>

<style scoped>
.capture-check {
  display: grid;
  gap: var(--vs-space-8);
  margin-top: var(--vs-space-16);
  padding-top: var(--vs-space-16);
  border-top: var(--vs-border-width) solid var(--vs-color-border-subtle);
}

.capture-check__hint {
  margin: 0;
  color: var(--vs-color-text-secondary);
}
</style>
