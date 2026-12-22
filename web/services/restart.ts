import { apiGet, apiPost } from '@/api/client';

export async function restartHost(): Promise<void> {
  const { port } = await apiGet<{port: number}>('/api/config');
  const target = new URL(window.location.href);
  target.port = String(port + 1);
  await apiPost('/api/restart');
  window.setTimeout(() => window.location.assign(target.href), 3500);
}
