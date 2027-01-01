<script setup lang="ts">
import { computed, ref } from 'vue';
import { useI18n } from 'vue-i18n';

import { apiPost, ApiError, clearCsrfToken } from '@/api/client';
import { UiIcon } from '@/components/ui';
import { useSystemStore } from '@/stores/system';

const system = useSystemStore();
const { t } = useI18n();
const username = ref('');
const password = ref('');
const confirmPassword = ref('');
const rememberMe = ref(false);
const submitting = ref(false);
const error = ref('');

const recovering = ref(false);
const isSetup = computed(() => system.needsSetup || recovering.value);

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
      if (recovering.value) {
        await apiPost('/api/security/recover', {
          newUsername: username.value.trim(),
          newPassword: password.value,
          confirmNewPassword: confirmPassword.value,
        });
        clearCsrfToken();
        recovering.value = false;
      } else {
        await system.createCredentials(username.value.trim(), password.value, confirmPassword.value);
      }
      await system.login(username.value.trim(), password.value, false);
    } else {
      await system.login(username.value.trim(), password.value, rememberMe.value);
    }
  } catch (cause) {
    error.value = (cause instanceof ApiError && [400,403,429].includes(cause.status) && (cause.payload as {error?:string})?.error) ||
      (cause instanceof DOMException && 'Passkey verification did not finish. Sign in again using the enrolled domain.') || t(isSetup.value ? 'auth.create_user_failed' : 'auth.login_failed');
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
        <h2 id="auth-title">{{ recovering ? 'Recover owner access' : t(isSetup ? 'auth.create_first_user' : 'auth.login_title') }}</h2>
        <p v-if="recovering" class="muted">On the idle host, verify with your passkey or one-time code to replace the account. All passkeys, sessions and API tokens will be revoked.</p>
        <p v-else class="muted">
          {{ isSetup ? t('ui.auth.setup_description') : t('ui.auth.login_description') }}
        </p>

        <p v-if="isSetup" class="muted">Use a unique passphrase of at least 15 characters. Save the one-time codes shown after setup.</p>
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
                : recovering ? 'Replace account' : t(isSetup ? 'auth.create_user' : 'auth.login_sign_in')
            }}</span>
            <UiIcon name="chevron-right" />
          </button>
          <button v-if="!system.needsSetup" type="button" class="button" :disabled="submitting"
            @click="recovering = !recovering; error = ''; password = ''; confirmPassword = ''">
            {{ recovering ? 'Back to sign in' : 'Recover on this host' }}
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
