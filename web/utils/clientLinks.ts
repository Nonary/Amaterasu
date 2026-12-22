import type { ClientLinks } from '@/services/clientConsole';

const key = /^[a-z][a-z0-9_-]{0,63}$/i;

function acceptsLinks(links: ClientLinks): boolean {
  return Boolean(links.pairing && links.shortcut) &&
    /^[a-z]{1,20}$/.test(links.scheme) &&
    /^[a-z]{1,20}$/.test(links.file_extension) &&
    !['javascript', 'vbscript', 'data', 'file', 'http', 'https', 'blob', 'about'].includes(links.scheme);
}

// Some clients parse the decoded query twice. Use a fresh hex secret to
// avoid delimiters and keep the operator's passphrase out of links.
export function qrPassphrase(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(16)), b => b.toString(16).padStart(2, '0')).join('');
}

export function pairingLink(links: ClientLinks, address: string, port: number, pin: string, secret: string, name: string): string {
  if (!acceptsLinks(links) || !/^\d{4}$/.test(pin) || !/^[a-f0-9]{32}$/.test(secret)) return '';
  if (!Number.isInteger(port) || port < 1 || port > 65535) return '';
  const host = address.trim();
  if (!host || /[^A-Za-z0-9.:\[\]-]/.test(host)) return '';
  const literal = host.includes(':') && !host.startsWith('[') ? '[' + host + ']' : host;
  try {
    const parsed = new URL('http://' + literal + ':' + port);
    if (!parsed.hostname) return '';
    const fields = links.pairing;
    if (![fields.pin, fields.passphrase, fields.name].every(k => key.test(k))) return '';
    return links.scheme + '://' + parsed.hostname + ':' + port + '?' +
      fields.pin + '=' + pin + '&' + fields.passphrase + '=' + secret + '&' +
      fields.name + '=' + encodeURIComponent(name);
  } catch {
    return '';
  }
}

const uuid = /^[a-f\d]{8}-(?:[a-f\d]{4}-){3}[a-f\d]{12}$/i;

export function shortcut(links: ClientLinks, hostId: string, hostName: string, appId: string, appName: string) {
  if (!acceptsLinks(links) || !uuid.test(appId) || !hostName.trim()) return null;
  const spec = links.shortcut;
  if (!key.test(spec.action)) return null;
  const values = { host_id: hostId, host_uuid: uuid.test(hostId) ? hostId : undefined,
    host_name: hostName, app_uuid: appId, app_name: appName };
  const pairs: [string, string][] = [];
  for (const [name, binding] of spec.fields) {
    if (!key.test(name) || !Object.hasOwn(values, binding)) return null;
    const value = values[binding];
    if (value !== undefined) pairs.push([name, value]);
  }
  const line = (v: string) => v.replace(/[\r\n]+/g, ' ');
  let text: string;
  if (spec.format === 'json') {
    text = JSON.stringify(Object.fromEntries(pairs));
  } else if (spec.format === 'properties') {
    text = pairs.map(([k, v]) => k + '=' + line(v) + '\n').join('');
  } else if (spec.format?.bracketed) {
    text = '# ' + line(spec.format.bracketed.heading) + '\n' +
      pairs.map(([k, v]) => '[' + k + '] ' + line(v) + '\n').join('');
  } else return null;
  return {
    link: links.scheme + '://' + spec.action + '?' + pairs.map(([k, v]) => k + '=' + encodeURIComponent(v)).join('&'),
    file: 'data:application/octet-stream;charset=utf-8,' + encodeURIComponent(text),
    filename: appName.replace(/[\\/:*?"<>|\r\n]/g, '_') + '.' + links.file_extension,
  };
}
