import { createPinia } from 'pinia';
import { createApp } from 'vue';

import App from '@/App.vue';
import { createAmaterasuI18n } from '@/i18n';
import router from '@/router';
import '@/styles/tokens.css';
import '@/styles/scroll-theme.css';
import '@/styles/base.css';
import '@/styles/components.css';
import '@/styles/ink-components.css';
import '@/styles/shell.css';
import '@/styles/views.css';

const i18n = await createAmaterasuI18n();

router.afterEach((route) => {
  const key = typeof route.meta.titleKey === 'string' ? route.meta.titleKey : 'ui.nav.overview';
  const title = i18n.global.t(key);
  document.title =
    route.path === '/'
      ? `Amaterasu · ${i18n.global.t('ui.shell.host_console')}`
      : `${title} · Amaterasu`;
});

createApp(App).use(createPinia()).use(router).use(i18n).mount('#app');
