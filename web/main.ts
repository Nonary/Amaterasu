import { createPinia } from 'pinia';
import { createApp } from 'vue';

import App from '@/App.vue';
import PhonePairView from '@/views/PhonePairView.vue';
import { createAmaterasuI18n } from '@/i18n';
import router from '@/router';
import '@/styles/tokens.css';
import '@/styles/scroll-theme.css';
import '@/styles/base.css';
import '@/styles/components.css';
import '@/styles/ink-components.css';
import '@/styles/shell.css';
import '@/styles/views.css';

// Read once before the router, translations or sign-in can record the URL.
// No persistent storage, query parameters or return-URL redirects.
const phonePairing = location.pathname === '/pair/qr';
const request = phonePairing ? location.hash.slice(1) : '';
if (phonePairing) {
  history.replaceState(null, '', '/pair/qr');
  // Scanning another code in the same tab can be a fragment-only navigation.
  window.addEventListener('hashchange', () => location.reload());
}

const i18n = await createAmaterasuI18n();

router.afterEach((route) => {
  const key = typeof route.meta.titleKey === 'string' ? route.meta.titleKey : 'ui.nav.overview';
  const title = i18n.global.t(key);
  document.title =
    route.path === '/'
      ? `Amaterasu · ${i18n.global.t('ui.shell.host_console')}`
      : `${title} · Amaterasu`;
});

if (phonePairing) {
  document.title = 'Pair device · Amaterasu';
  createApp(PhonePairView, { request }).use(i18n).mount('#app');
} else {
  createApp(App).use(createPinia()).use(router).use(i18n).mount('#app');
}
