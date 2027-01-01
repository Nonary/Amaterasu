// Called only by the SDK disposable loopback fixture. Trust just its
// certificate in a new browser profile. Never modify the user's trust store.
import { chromium, expect } from '@playwright/test';
import { mkdtempSync, mkdirSync, rmSync } from 'node:fs';
import { execFileSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const [, , origin, cert] = process.argv;
if (!/^https:\/\/localhost:\d+$/.test(origin)) throw Error('Expected isolated loopback fixture');
const home = mkdtempSync(join(tmpdir(), 'owner-profile-'));
let browser;
try {
  for (const dir of ['.pki/nssdb', '.local/share/pki/nssdb']) {
    const db = join(home, dir);
    mkdirSync(db, { recursive: true });
    execFileSync('certutil', ['-N', '--empty-password', '-d', 'sql:' + db]);
    execFileSync('certutil', ['-A', '-n', 'fixture', '-t', 'P,,', '-i', cert, '-d', 'sql:' + db]);
  }
  browser = await chromium.launch({ executablePath: process.env.CHROMIUM_PATH, env: { ...process.env, HOME: home, XDG_DATA_HOME: join(home,'.local/share') } });
  const page = await browser.newPage();
  page.setDefaultTimeout(10000);
  await page.route('**/*', route => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  await cdp.send('WebAuthn.addVirtualAuthenticator', {options:{
    protocol: 'ctap2', transport:'internal', hasResidentKey:true, hasUserVerification:true, isUserVerified:true, automaticPresenceSimulation:true
  }});
  await page.goto(origin + '/maintenance');
  await page.locator('[name=username]').fill('operator');
  await page.locator('[name=password]').fill('disposable console fixture');
  await page.locator('[name=confirm-password]').fill('disposable console fixture');
  await page.locator('.auth-submit').click();
  const codes = (await page.getByLabel('One-time owner codes').inputValue()).split('\n');
  await page.getByText('I saved my codes').click();
  await page.getByRole('button',{name:'Add passkey'}).click();
  await page.locator('.owner-dialog input').fill(codes[0]);
  await page.getByRole('button',{name:'Use code'}).click();
  await expect(page.getByText('Passkey enrolled for this hostname.')).toBeVisible({timeout:10000});
  await page.locator('summary').filter({hasText:'Console access'}).click();
  await expect(page.getByRole('button',{name:'Authorize Internet access'})).toBeDisabled();
  await page.getByRole('button',{name:'This host only'}).click();
  await page.getByRole('button',{name:'Use passkey'}).click();
  await expect(page.getByText('Console access · This host')).toBeVisible();
  await page.getByRole('button',{name:'Private network'}).click();
  await page.getByRole('button',{name:'Use passkey'}).click();
  await expect(page.getByText('Console access · Private network')).toBeVisible();
  await page.getByRole('button',{name:'Replace owner codes'}).click();
  await page.getByRole('button',{name:'Use passkey'}).click();
  await expect(page.getByLabel('One-time owner codes')).toBeVisible();
  await page.getByText('I saved my codes').click();
  page.once('dialog', d=>d.accept());
  await page.getByRole('button',{name:'Revoke sessions and tokens'}).click();
  await page.getByRole('button',{name:'Use passkey'}).click();
  await expect(page.locator('.auth-submit')).toBeVisible();
  await page.getByText('Recover on this host').click();
  await page.locator('[name=username]').fill('new-operator');
  await page.locator('[name=password]').fill('new disposable console fixture');
  await page.locator('[name=confirm-password]').fill('new disposable console fixture');
  await page.locator('.auth-submit').click();
  await page.getByRole('button',{name:'Use passkey'}).click();
  await expect(page.getByLabel('One-time owner codes')).toBeVisible();
  await page.getByText('I saved my codes').click();
  await expect(page.getByText(/localhost · not enrolled/)).toBeVisible();
  console.log('Verified trusted-origin enrollment, independent WebAuthn approvals, logout and recovery.');
} finally {
  await browser?.close();
  rmSync(home,{recursive:true,force:true});
}
