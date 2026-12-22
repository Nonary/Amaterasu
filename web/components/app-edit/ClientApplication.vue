<script setup lang="ts">
import { useI18n } from 'vue-i18n';
import { AppButton } from '@/components/ui';
import type { ClientApp } from './clientApp';

defineProps<{ draft: ClientApp; windows: boolean }>();
const { t } = useI18n();
</script>

<template>
  <div class="client-application">
    <label class="vs-field" for="client-scale">
      <span class="vs-field__label">{{ t('ui.clientExtensions.scale') }}</span>
      <input
        id="client-scale"
        class="vs-input"
        type="number"
        min="1"
        step="1"
        :value="draft.scale"
        placeholder="100"
        @input="draft.scale = ($event.target as HTMLInputElement).value"
      />
      <span class="vs-field__helper">{{ t('ui.clientExtensions.scaleHelp') }}</span>
    </label>
    <label class="vs-field" for="client-gamepad">
      <span class="vs-field__label">{{ t('ui.clientExtensions.gamepad') }}</span>
      <select id="client-gamepad" v-model="draft.gamepad" class="vs-input">
        <option value="">{{ t('ui.clientExtensions.hostGamepad') }}</option>
        <option value="disabled">{{ t('ui.clientExtensions.disableGamepad') }}</option>
        <option value="auto">{{ t('ui.clientExtensions.autoGamepad') }}</option>
        <option v-if="windows || draft.gamepad === 'x360'" value="x360">{{ t('ui.clientExtensions.xboxCompatible') }}</option>
        <option value="xone">Xbox One</option>
        <option v-if="windows || draft.gamepad === 'ds4'" value="ds4">DualShock 4</option>
        <option value="ds5">DualSense</option>
        <option value="switch">Nintendo Switch Pro</option>
      </select>
      <span class="vs-field__helper">{{ t(windows ? 'ui.clientExtensions.gamepadWindows' : 'ui.clientExtensions.gamepadHelp') }}</span>
    </label>
    <template v-if="windows">
      <label class="vs-checkbox">
        <input v-model="draft.virtual" type="checkbox" />
        <span>{{ t('ui.clientExtensions.virtual') }}</span>
      </label>
      <label class="vs-checkbox">
        <input v-model="draft.appIdentity" type="checkbox" />
        <span>{{ t('ui.clientExtensions.identity') }}</span>
      </label>
      <label v-if="draft.appIdentity" class="vs-checkbox">
        <input v-model="draft.clientIdentity" type="checkbox" />
        <span>{{ t('ui.clientExtensions.clientIdentity') }}</span>
      </label>
    </template>
    <label class="vs-checkbox">
      <input v-model="draft.clientCommands" type="checkbox" />
      <span>{{ t('ui.clientExtensions.clientCommands') }}</span>
    </label>
    <label class="vs-checkbox">
      <input v-model="draft.terminate" type="checkbox" />
      <span>{{ t('ui.clientExtensions.terminate') }}</span>
    </label>
    <template v-if="!draft.terminate">
      <label class="vs-checkbox">
        <input v-model="draft.excludeGlobal" type="checkbox" />
        <span>{{ t('ui.clientExtensions.excludeGlobal') }}</span>
      </label>
      <p class="vs-field__helper">{{ t('ui.clientExtensions.commandsHelp') }}</p>
      <div v-for="(action, index) in draft.actions" :key="index" class="client-action">
        <label class="vs-field">
          <span class="vs-field__label">{{ t('ui.clientExtensions.resume') }} {{ index + 1 }}</span>
          <input v-model="action.do" class="vs-input vs-monospace" maxlength="2048" />
        </label>
        <label class="vs-field">
          <span class="vs-field__label">{{ t('ui.clientExtensions.pause') }} {{ index + 1 }}</span>
          <input v-model="action.undo" class="vs-input vs-monospace" maxlength="2048" />
        </label>
        <AppButton
          variant="tertiary"
          icon="trash"
          :label="t('ui.clientExtensions.remove')"
          @click="draft.actions.splice(index, 1)"
        />
      </div>
      <AppButton
        variant="secondary"
        icon="plus"
        :label="t('ui.clientExtensions.addTransition')"
        :disabled="draft.actions.length >= 16"
        @click="draft.actions.push({ do: '', undo: '' })"
      />
    </template>
  </div>
</template>

<style scoped>
.client-application {
  display: grid;
  grid-template-columns: minmax(0, 1fr);
  justify-items: start;
  gap: 1rem;
}
.client-application .vs-field {
  width: 100%;
  min-width: 0;
}
#client-scale {
  max-width: 9rem;
}
.client-action {
  display: grid;
  width: 100%;
  align-items: end;
  grid-template-columns: repeat(2, minmax(0, 1fr)) auto;
  gap: 0.75rem;
}
@media (max-width: 720px) {
  .client-action {
    grid-template-columns: minmax(0, 1fr);
    justify-items: start;
  }
}
</style>

