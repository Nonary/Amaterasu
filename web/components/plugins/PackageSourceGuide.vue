<script setup lang="ts">
import { computed, ref } from 'vue';
import { useI18n } from 'vue-i18n';
import { AppButton } from '@/components/ui';

const props = defineProps<{ bundleVersion?: string | null; workers: boolean }>();
const { t } = useI18n();
const result = ref<'copied' | 'copy_failed'>();
const example = computed(() => JSON.stringify({
  ...(props.bundleVersion ? { pinned_key: 'distribution.pub.pem' } : {}),
  updates: {
    version: props.bundleVersion ?? '1.0.0',
    repository: 'https://updates.example.org/v3',
    directory: 'installed-packages',
  },
}, null, 2));

async function copy() {
  try {
    await navigator.clipboard.writeText(example.value);
    result.value = 'copied';
  } catch {
    result.value = 'copy_failed';
  }
}
</script>

<template>
  <section class="source-guide" aria-labelledby="setup-title">
    <h3 id="setup-title">{{ t('ui.packages.setup_title') }}</h3>
    <p v-if="bundleVersion">
      <i18n-t keypath="ui.packages.setup_bundle" scope="global">
        <code>VIBESHINE_BUNDLE_UPDATES</code>
      </i18n-t>
    </p>
    <p v-if="workers">
      <i18n-t keypath="ui.packages.setup_worker" scope="global"><code>updates</code></i18n-t>
    </p>
    <div class="source-example">
      <header>
        <strong>{{ t('ui.packages.example') }}</strong>
        <AppButton icon="copy" variant="tertiary" size="compact" :label="t('ui.packages.copy')" @click="copy" />
      </header>
      <pre><code>{{ example }}</code></pre>
      <p role="status" :class="{ success: result === 'copied' }">{{ result && t('ui.packages.' + result) }}</p>
    </div>
    <p>{{ t('ui.packages.setup_values') }}</p>
    <p>{{ t('ui.packages.setup_restart') }}</p>
  </section>
</template>

<style scoped>
.source-guide { padding: 1rem var(--package-inset); font-size: 0.875rem; border-block-start: 1px solid var(--line); }
.source-guide h3 { margin: 0; font-size: 1.125rem; }
.source-guide p { margin: 0.5rem 0 0; }
.source-guide p:empty { display: none; }
.source-guide p code { color: var(--accent-text); }
.source-example {
  margin-block: 0.75rem;
  padding: 0.375rem 0.875rem 0.875rem;
  border: 1px solid var(--line);
  border-radius: var(--control-radius);
  background: var(--subtle);
}
.source-example header { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; }
.source-example pre { margin: 0.375rem 0 0; font-size: 0.8125rem; white-space: pre-wrap; }
.source-example p { color: var(--danger); }
.source-example .success { color: var(--good); }
</style>
