<script setup lang="ts">
import { onBeforeUnmount, onMounted, ref, shallowRef } from 'vue';
import { useI18n } from 'vue-i18n';
import { ApiError } from '@/api/client';
import { AppButton, InlineAlert } from '@/components/ui';
import { decide, loadReviews, reviewKey, type Action, type Operation, type Review } from '@/services/pluginPermissions';
import PermissionReview from './PermissionReview.vue';

const { t } = useI18n();
const reviews = shallowRef<Review[]>([]);
const busy = ref(false);
const warning = ref<'load_failed' | 'save_failed' | 'conflict'>();
const lifetime = new AbortController();
let reload = false;

function done() {
  busy.value = false;
  if (reload && !lifetime.signal.aborted) void refresh();
}

async function refresh() {
  if (busy.value) {
    reload = true;
    return;
  }
  reload = false;
  busy.value = true;
  try {
    reviews.value = await loadReviews(lifetime.signal);
    warning.value = undefined;
  } catch {
    if (!lifetime.signal.aborted) warning.value = 'load_failed';
  } finally {
    done();
  }
}

async function save(review: Review, action: Action, optional: Operation[], confirmed: string[]) {
  if (busy.value || warning.value) return;
  busy.value = true;
  try {
    const saved = await decide(review, action, optional, confirmed, lifetime.signal);
    reviews.value = reviews.value.map((r) => r === review ? saved : r);
    // Only the list response includes a fresh view of local worker processes.
    reload = true;
  } catch (error) {
    // Never replay an uncertain decision. Require a fresh review before retrying.
    if (!lifetime.signal.aborted) {
      warning.value = error instanceof ApiError && error.status === 409 ? 'conflict' : 'save_failed';
    }
  } finally {
    done();
  }
}

onMounted(() => {
  void refresh();
  window.addEventListener('focus', refresh, { signal: lifetime.signal });
});
onBeforeUnmount(() => lifetime.abort());
defineExpose({ refresh });
</script>

<template>
  <section class="panel" aria-labelledby="permissions-title" :aria-busy="busy">
    <header class="panel__heading">
      <div>
        <h2 id="permissions-title" tabindex="-1">{{ t('ui.permissions.title') }}</h2>
        <p>{{ t('ui.permissions.description') }}</p>
      </div>
      <AppButton icon="refresh" size="compact" variant="tertiary" :disabled="busy"
        :label="t('ui.permissions.refresh')" @click="refresh" />
    </header>
    <InlineAlert v-if="warning" tone="warning" announce="assertive">{{ t('ui.permissions.' + warning) }}</InlineAlert>
    <p v-else-if="!busy && !reviews.length">{{ t('ui.permissions.no_workers') }}</p>
    <PermissionReview v-for="r in reviews" :key="reviewKey(r)" :review="r" :isolation="warning ? undefined : r.isolation"
      :disabled="busy || !!warning" @decide="save" />
  </section>
</template>
