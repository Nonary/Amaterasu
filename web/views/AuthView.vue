<script setup lang="ts">
import { computed, ref } from 'vue';
import { useI18n } from 'vue-i18n';

import { UiIcon } from '@/components/ui';
import { useSystemStore } from '@/stores/system';

const system = useSystemStore();
const { t } = useI18n();
const username = ref('');
const password = ref('');
const confirmPassword = ref('');
const rememberMe = ref(true);
const submitting = ref(false);
const error = ref('');

const isSetup = computed(() => system.needsSetup);

async function submit(): Promise<void> {
  error.value = '';
  if (!username.value.trim() || !password.value) {
    error.value = t('ui.auth.credentials_required');
    return;
  }
  if (isSetup.value && password.value !== confirmPassword.value) {
    error.value = t('auth.password_mismatch');
    return;
  }

  submitting.value = true;
  try {
    if (isSetup.value) {
      await system.createCredentials(username.value.trim(), password.value, confirmPassword.value);
      await system.login(username.value.trim(), password.value, true);
    } else {
      await system.login(username.value.trim(), password.value, rememberMe.value);
    }
  } catch {
    error.value = t(isSetup.value ? 'auth.create_user_failed' : 'auth.login_failed');
  } finally {
    submitting.value = false;
  }
}
</script>

<template>
  <main id="main-content" class="login-layout">
    <header class="login-intro">
      <div class="brand"><span class="brand-symbol" aria-hidden="true"></span>Amaterasu</div>
      <div class="login-intro-copy">
        <h1>{{ t('ui.shell.host_console') }}</h1>
      </div>
    </header>
    <div class="login-side">
      <section class="login-card" aria-labelledby="auth-title">
        <h2 id="auth-title">{{ t(isSetup ? 'auth.create_first_user' : 'auth.login_title') }}</h2>
        <p class="muted">
          {{ isSetup ? t('ui.auth.setup_description') : t('ui.auth.login_description') }}
        </p>

        <form class="auth-form" novalidate @submit.prevent="submit">
          <div v-if="error" class="form-error" role="alert">
            <UiIcon name="alert-triangle" />
            <span>{{ error }}</span>
          </div>

          <label class="vs-field">
            <span class="vs-field__label">{{ t('_common.username') }}</span>
            <input
              class="vs-input"
              v-model="username"
              name="username"
              autocomplete="username"
              inputmode="text"
              required
              autofocus
            />
          </label>

          <label class="vs-field">
            <span class="vs-field__label">{{ t('auth.password') }}</span>
            <input
              class="vs-input"
              v-model="password"
              name="password"
              :autocomplete="isSetup ? 'new-password' : 'current-password'"
              type="password"
              required
            />
          </label>

          <label v-if="isSetup" class="vs-field">
            <span class="vs-field__label">{{ t('welcome.confirm_password') }}</span>
            <input
              class="vs-input"
              v-model="confirmPassword"
              name="confirm-password"
              autocomplete="new-password"
              type="password"
              required
            />
          </label>

          <label v-else class="vs-checkbox">
            <input v-model="rememberMe" type="checkbox" />
            <span>{{ t('auth.remember_me_label') }}</span>
          </label>

          <button class="button button--primary auth-submit" type="submit" :disabled="submitting">
            <span>{{
              submitting
                ? t('_common.loading')
                : t(isSetup ? 'auth.create_user' : 'auth.login_sign_in')
            }}</span>
            <UiIcon name="chevron-right" />
          </button>
        </form>

        <p class="auth-security-note">
          {{ t('ui.auth.security_note') }}
        </p>
      </section>
    </div>
  </main>
</template>

<style scoped>
.login-card {
  width: 100%;
}

.muted,
.auth-security-note {
  color: var(--secondary);
}

.auth-form {
  display: grid;
  gap: var(--vs-space-16);
}

.form-error {
  display: flex;
  align-items: center;
  gap: var(--vs-space-8);
  padding: var(--vs-space-12);
  border: 1px solid var(--vs-color-status-danger);
  border-radius: var(--vs-radius-control);
  background: var(--vs-color-bg-subtle);
}

.auth-submit {
  width: 100%;
  margin-top: var(--vs-space-8);
}

.auth-security-note {
  margin: var(--vs-space-24) 0 0;
  font-size: 12px;
  line-height: 16px;
  text-align: center;
}
</style>
