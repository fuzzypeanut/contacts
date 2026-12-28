// Run by tests/install.sh in the platform's browser test image, after the platform's own `suite-browser.mjs enroll`
// enrolled the first administrator (/state/account.json, /state/session.json). The platform's installer has already
// installed its own build of Contacts (components/contacts-starter, until PRD 0052 R-6), so this replaces it with the
// release under test, the way an operator moves to this repository's releases. With /state/install.json (the
// test-only values tools/release.sh dry-run wrote):
//   1. in the workspace Shell, a contact is stored through the installed Contacts;
//   2. in the Administrative Shell, Calendar, which requires Contacts, and then Contacts are disabled and uninstalled
//      with their data retained;
//   3. the release's local directory source is added, trusted by its index key fingerprint;
//   4. the publisher key is trusted for the org.fuzzypeanut namespace, by its fingerprint;
//   5. Contacts is installed from that source with one confirmation, allowing members to use it;
//   6. the Server settings page shows how many address books are shared with the organization, and turns that
//      sharing off and on again through the administrative Gateway (PRD 0069 C-2).
// Then, in the workspace Shell: the Contacts route answers through the Gateway, the retained contact is there, a new
// one is stored, and the signed module mounts and lists the contact.
import assert from 'node:assert/strict'
import {createHmac, randomUUID} from 'node:crypto'
import {readFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const origin = process.env.FP_APP_ORIGIN
const admin = process.env.FP_ADMIN_ORIGIN
const organization = process.env.FP_ORGANIZATION
const plugin = JSON.parse(await readFile('/state/install.json', 'utf8'))
const account = JSON.parse(await readFile('/state/account.json', 'utf8'))
const pass = text => console.log('PASS ' + text)
assert.equal(plugin.pluginId, 'org.fuzzypeanut.contacts')

// Chromium aborts a navigation with ERR_NETWORK_CHANGED while Docker attaches containers on the test host.
async function open(page, url) {
  for (let attempt = 1; ; attempt++) {
    try {
      return await page.goto(url)
    } catch (error) {
      if (attempt >= 5 || !String(error?.message).includes('net::ERR_NETWORK_CHANGED')) throw error
      await new Promise(resolve => setTimeout(resolve, 2000))
    }
  }
}
function totp(input) {
  const alphabet = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
  const bits = input.toUpperCase().replace(/[^A-Z2-7]/g, '').split('').map(c => alphabet.indexOf(c).toString(2).padStart(5, '0')).join('')
  const secret = Buffer.from((bits.match(/.{8}/g) || []).map(value => parseInt(value, 2)))
  const time = Buffer.alloc(8)
  time.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000)))
  const hash = createHmac('sha1', secret).update(time).digest()
  return String((hash.readUInt32BE(hash[19] & 15) & 0x7fffffff) % 1_000_000).padStart(6, '0')
}
// Each authenticator code is accepted once; enrollment used the current one, so wait for the next interval.
async function freshCode(key) {
  await new Promise(resolve => setTimeout(resolve, 30_000 - Date.now() % 30_000 + 500))
  return totp(key)
}

const browser = await chromium.launch({args: ['--no-sandbox']})
const failures = []
try {
  const context = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900},
    reducedMotion: 'reduce', storageState: '/state/session.json'})
  const request = (method, path, data, key) => {
    const headers = {'X-FP-Organization': organization, Origin: origin}
    if (method !== 'GET') headers['Idempotency-Key'] = key ?? randomUUID()
    return context.request.fetch(`${origin}/api/v1/plugins/${plugin.pluginId}${path}`, {method, data, headers})
  }
  const call = async (method, path, data, status = 200, key) => {
    const response = await request(method, path, data, key)
    assert.equal(response.status(), status, `${method} ${path}: ${response.status()} ${await response.text()}`)
    return response.json()
  }
  const retained = {name: 'Retained ' + randomUUID().slice(0, 8), email: 'retained@example.invalid', telephone: '+1 555 0100'}
  const key = randomUUID()
  const receipt = await call('POST', '/contacts', retained, 201, key)
  assert.equal(receipt.revision, 1)
  assert.ok(receipt.id)
  pass('the platform-built Contacts stored a synthetic contact through the Gateway')

  const shellContext = await browser.newContext({ignoreHTTPSErrors: true, viewport: {width: 1440, height: 900}, reducedMotion: 'reduce'})
  const shell = await shellContext.newPage()
  shell.setDefaultTimeout(30000)
  shell.on('pageerror', error => failures.push(error.message))
  await open(shell, admin)
  await shell.getByLabel('Sign-in name').fill(account.login)
  await shell.getByLabel('Password', {exact: true}).fill(account.password)
  await shell.getByLabel('Verification code').fill(await freshCode(account.key))
  const signedIn = shell.waitForResponse(response => response.url().endsWith('/api/v1/auth/local/login'))
  await shell.getByRole('button', {name: 'Sign in', exact: true}).click()
  assert.equal((await signedIn).status(), 200)
  const nav = shell.getByRole('navigation', {name: 'Workspace'})
  const organizations = nav.getByRole('combobox', {name: 'Organization'})
  if (await organizations.count()) await organizations.selectOption(organization)

  // Disable, then uninstall with the data retained, in Manage plugins (as the platform's reinstall phase does).
  async function uninstall(id, name) {
    // Coming from another view loads the current generation, which the previous uninstall changed.
    await nav.getByRole('button', {name: 'Available plugins', exact: true}).click()
    await nav.getByRole('button', {name: 'Manage plugins', exact: true}).click()
    await shell.getByRole('button', {name: `Disable ${name}`, exact: true}).click()
    await shell.getByRole('dialog', {name: 'Disable plugin'}).getByRole('button', {name: 'Confirm plugin disablement'}).click()
    await shell.getByText(`Disabled ${name}.`, {exact: true}).waitFor()
    await shell.getByRole('button', {name: `Uninstall ${id}`, exact: true}).click()
    const uninstallDialog = shell.getByRole('dialog', {name: 'Uninstall plugin and keep its data'})
    const uncertain = uninstallDialog.getByText('Uninstall could not be confirmed. Retry to check the same request.', {exact: true})
    const rejected = shell.getByText('Uninstall was rejected. Review the current plugin status.', {exact: true})
    async function confirmUninstall() {
      const [request] = await Promise.all([
        shell.waitForRequest(r => r.method() === 'PUT' && r.url() === `${admin}/api/v1/admin/plugins/uninstall`),
        uninstallDialog.getByRole('button', {name: 'Confirm uninstall', exact: true}).click()
      ])
      const headers = request.headers()
      assert.equal(headers['x-fp-organization'], organization)
      assert.deepEqual(request.postDataJSON(), {pluginId: id})
      assert.ok(headers['idempotency-key'] && headers['if-match'])
      return {key: headers['idempotency-key'], generation: headers['if-match']}
    }
    const original = await confirmUninstall()
    let retried = false
    // Until the controller has removed the workload, the Registry reports the cleanup as pending. A view that did not
    // load is opened again.
    const uninstalled = shell.getByRole('table', {name: 'Disabled and uninstalled plugins'}).getByRole('row').filter({hasText: id})
    const deadline = Date.now() + 600_000
    while (!await uninstalled.getByText('Uninstalled, data retained', {exact: true}).count()) {
      if (Date.now() >= deadline) {
        await shell.screenshot({path: '/evidence/uninstall.png'})
        throw new Error(name + ' was not uninstalled. Manage plugins shows: ' + await shell.locator('body').innerText())
      }
      await new Promise(resolve => setTimeout(resolve, 3000))
      assert.equal(await rejected.isVisible(), false, 'uninstall rejected')
      if (await uncertain.isVisible()) {
        // Only the still-open dialog holds the command whose acknowledgement was lost.
        assert.equal(retried, false, 'uninstall still unconfirmed after replay')
        retried = true
        assert.deepEqual(await confirmUninstall(), original, 'uninstall retry changed the key or generation')
        console.log('NOTE Replayed the original uninstall request after an unconfirmed response.')
        continue
      }
      const check = uninstalled.getByRole('button', {name: `Check uninstall for ${id}`, exact: true})
      if (await check.count()) await check.click()
      else if (!await uninstalled.count()) {
        await nav.getByRole('button', {name: 'Available plugins', exact: true}).click()
        await nav.getByRole('button', {name: 'Manage plugins', exact: true}).click()
      }
    }
  }
  // Calendar requires Contacts, and the platform keeps a required plugin installed. An operator removes Calendar first.
  await uninstall('org.fuzzypeanut.calendar', 'Calendar')
  await uninstall(plugin.pluginId, plugin.name)
  assert.notEqual((await request('GET', `/contacts?id=${receipt.id}`)).status(), 200, 'the uninstalled Contacts still answered')
  pass('the platform-built Contacts was disabled and uninstalled with its data retained, and its route stopped answering')

  await nav.getByRole('button', {name: 'Sources', exact: true}).click()
  await shell.getByLabel('Source name').fill(plugin.source)
  await shell.getByLabel('Source address').fill(`file:///sources/${plugin.source}/`)
  await shell.getByLabel('Index key fingerprint (SHA-256)').fill(plugin.indexFingerprint)
  await shell.keyboard.press('Enter')
  const sourceDialog = shell.getByRole('dialog', {name: 'Add source'})
  await sourceDialog.getByText(plugin.indexFingerprint, {exact: true}).waitFor()
  await sourceDialog.getByRole('button', {name: 'Confirm source change'}).click()
  await shell.getByRole('status').filter({hasText: `Added source ${plugin.source}.`}).waitFor()
  pass(`the Administrative Shell added the source ${plugin.source}, trusted by its index key fingerprint`)

  await nav.getByRole('button', {name: 'Publishers', exact: true}).click()
  await shell.getByLabel('Key ID').fill(plugin.keyId)
  await shell.getByLabel('Publisher', {exact: true}).fill(plugin.publisher)
  await shell.getByLabel('Namespace').fill(plugin.namespace)
  await shell.getByLabel('Public key (Ed25519, base64url)').fill(plugin.publisherKey)
  await shell.getByLabel('Key fingerprint (SHA-256)').fill(plugin.publisherFingerprint)
  await shell.getByRole('button', {name: 'Review publisher'}).click()
  const trustDialog = shell.getByRole('dialog', {name: 'Trust publisher'})
  await trustDialog.getByText(plugin.publisherFingerprint, {exact: true}).waitFor()
  await trustDialog.getByRole('checkbox').check()
  await trustDialog.getByRole('button', {name: 'Trust publisher'}).click()
  await shell.getByRole('status').filter({hasText: `Trusted ${plugin.publisher} for ${plugin.namespace}.`}).waitFor()
  pass(`the Administrative Shell trusted the publisher key ${plugin.keyId} for ${plugin.namespace} by its fingerprint`)

  // The installer's own source offers its build of Contacts too; take the row of this release's source.
  await nav.getByRole('button', {name: 'Available plugins', exact: true}).click()
  const install = shell.getByRole('table', {name: 'Available plugins'}).getByRole('row')
    .filter({has: shell.getByRole('rowheader', {name: new RegExp(`${plugin.pluginId.replaceAll('.', '\\.')} · ${plugin.source}$`)})})
    .getByRole('button', {name: `Install ${plugin.name} ${plugin.version}`, exact: true})
  try {
    await install.waitFor({timeout: 180_000})
  } finally {
    await shell.screenshot({path: '/evidence/available.png'})
  }
  await install.click()
  const dialog = shell.getByRole('dialog', {name: 'Review plugin installation'})
  const architecture = dialog.getByLabel('Architecture')
  if (await architecture.count()) await architecture.selectOption(plugin.architecture)
  await dialog.getByText(`${plugin.pluginId}.personal`, {exact: true}).waitFor({timeout: 120_000})
  // PRD 0055: this release asks for the direct imports' network profile and OAuth clients. {} means no clients.
  await dialog.getByText('contacts-migration', {exact: false}).first().waitFor()
  await dialog.getByLabel('contacts-migration-oauth', {exact: true}).fill('{}')
  await dialog.getByLabel('Allow the signed frontend to run in the application Shell').check()
  await dialog.getByLabel(`Allow members to open ${plugin.name}`).check()
  await dialog.getByLabel('Group').selectOption('members')
  await dialog.getByRole('button', {name: 'Confirm installation'}).click()
  await dialog.waitFor({state: 'hidden'})
  const row = shell.getByRole('table', {name: 'Installation progress'}).getByRole('row')
    .filter({hasText: plugin.pluginId}).filter({hasText: plugin.version})
  try {
    await row.getByText('Installed').waitFor({timeout: 600_000})
  } finally {
    await shell.screenshot({path: '/evidence/install.png'})
  }
  pass(`one confirmation installed ${plugin.pluginId} ${plugin.version} for ${plugin.architecture} from ${plugin.source}: fetched, verified, admitted, provisioned, enrolled and activated by the platform`)

  assert.deepEqual(await call('GET', '/import-source'), {google: false, microsoft: false, carddav: []})
  pass('the installed release offers no direct import until an operator approves a source')

  // PRD 0069 C-2: the platform's own settings page, through the administrative Gateway. This installation has one
  // organization, so its settings are the workspace defaults on the Server settings page.
  const shared = await call('POST', '/books', {name: 'Shared fixture', access: 'view'}, 201)
  const defaults = shell.getByRole('region', {name: 'Workspace application defaults', exact: true})
    .getByRole('button', {name: `${plugin.name} defaults`, exact: true})
  for (let attempt = 1; ; attempt++) {
    // A failed call, a refusal and a check that was too slow all leave the button out, so show what the page read.
    const listing = shell.waitForResponse(response => new URL(response.url()).pathname
      === '/api/v1/admin/application-settings/organization', {timeout: 10_000})
      .then(async response => `${response.status()} ${await response.text()}`).catch(error => `no answer: ${error.message}`)
    await nav.getByRole('button', {name: 'Server settings', exact: true}).click()
    // The Gateway learns about the new application shortly after activation.
    if (await defaults.waitFor({timeout: 10_000}).then(() => true, () => false)) break
    console.log(`Attempt ${attempt}: the Server settings page does not list Contacts. It read ${await listing}`)
    assert.ok(attempt < 6, 'the Server settings page does not list Contacts')
    await nav.getByRole('button', {name: 'Overview', exact: true}).click()
  }
  await defaults.click()
  const policy = shell.getByRole('dialog', {name: `${plugin.name} defaults`})
  await policy.getByText(/^1 address book is shared with this organization\./).waitFor()
  await policy.getByRole('combobox', {name: 'Organization-wide address book sharing', exact: true}).selectOption('false')
  await policy.getByRole('button', {name: 'Save application setting', exact: true}).click()
  await policy.getByText('Application setting saved.', {exact: true}).waitFor()
  await policy.getByText(/^1 address book is shared with this organization\./).waitFor()
  await shell.screenshot({path: '/evidence/sharing-setting.png'})
  const refused = await call('POST', '/books', {name: 'Refused fixture', access: 'view'}, 403)
  assert.equal(refused.code, 'ORGANIZATION_SHARING_OFF')
  assert.equal((await call('GET', '/books')).items.find(book => book.id === shared.id)?.access, 'view')
  await policy.getByRole('button', {name: 'Clear application setting', exact: true}).click()
  await policy.getByText('Application setting saved.', {exact: true}).waitFor()
  await call('POST', '/books', {name: 'Allowed fixture', access: 'view'}, 201)
  await policy.getByRole('button', {name: 'Close', exact: true}).click()
  pass('the Server settings page showed how many address books are shared, turned sharing off and on through the '
    + 'Gateway, and left the existing book shared')
  await shellContext.close()

  // A client may have lost the original response before the operator changed sources.
  // Replaying it must return the original receipt without inserting a second contact.
  assert.deepEqual(await call('POST', '/contacts', retained, 201, key), receipt)
  const changed = await call('POST', '/contacts', {...retained, name: 'Changed retry'}, 409, key)
  assert.equal(changed.code, 'REQUEST_CONFLICT')
  const after = await call('GET', `/contacts?id=${receipt.id}`)
  for (const [field, value] of Object.entries({...retained, ...receipt})) assert.equal(after[field], value, field)
  const matches = await call('GET', `/contacts?q=${encodeURIComponent(retained.name)}`)
  assert.deepEqual(matches.items.map(row => row.id), [receipt.id])
  pass('the original create receipt survived reinstall, rejected a changed retry and preserved one unchanged contact')
  const created = {name: 'Released ' + randomUUID().slice(0, 8), email: 'released@example.invalid', telephone: ''}
  created.id = (await call('POST', '/contacts', created, 201)).id
  assert.equal((await call('GET', `/contacts?id=${created.id}`)).name, created.name)
  pass('the released Contacts answered through the Gateway after Authorization allowed the member, found the contact '
    + 'retained from the platform build in its reattached database, and stored a new one')

  const tab = await context.newPage()
  tab.setDefaultTimeout(30000)
  tab.on('pageerror', error => failures.push(error.message))
  await open(tab, `${origin}/apps/${encodeURIComponent(organization)}/${plugin.pluginId}`)
  try {
    await tab.getByRole('heading', {name: 'Contacts', exact: true}).waitFor()
    await tab.getByRole('region', {name: 'Contact list'}).getByText(retained.name).first().waitFor()
  } finally {
    await tab.screenshot({path: '/evidence/application.png'})
  }
  pass('the signed Contacts module mounted in the workspace Shell and listed the retained contact')
  await context.close()
  assert.deepEqual(failures, [], 'no page errors')
} finally {
  await browser.close()
}
