// PRD 0069 C-2 and C-5 on the platform's own administration pages: the real administrative Shell shows and changes
// Contacts' settings. Run by tests/signed-browser.sh. The fixture stands in for the administrative Gateway.
import assert from 'node:assert/strict'
import {randomUUID} from 'node:crypto'
import {chromium} from 'playwright-core'

const origin = 'https://localhost:18443'
const organization = 'org-first'
const api = `${origin}/api/v1/plugins/org.fuzzypeanut.contacts`
const title = 'Organization-wide address book sharing'
const browser = await chromium.launch({args:['--no-sandbox']})
const failures = []

async function account(who, headers = {}) {
  const context = await browser.newContext({ignoreHTTPSErrors:true, extraHTTPHeaders:{'X-Fixture-Account':who, ...headers}})
  context.setDefaultTimeout(15000)
  return context
}
async function call(context, method, path, data, status = 200, revision) {
  const headers = {'X-FP-Organization':organization, 'Idempotency-Key':randomUUID(),
    ...(revision ? {'If-Match':`"${revision}"`} : {})}
  const response = await context.request.fetch(api + path, {method, data, headers})
  assert.equal(response.status(), status, `${method} ${path}: ${await response.text()}`)
  return response.json()
}

try {
  const owner = await account('owner')
  const recipient = await account('recipient')
  const books = []
  for (const name of ['First', 'Second']) {
    books.push(await call(owner, 'POST', '/books', {name:name + ' organization fixture', access:'view'}, 201))
  }
  const create = status => call(owner, 'POST', '/books', {name:'Policy fixture', access:'view'}, status)
  const visible = async book => (await call(recipient, 'GET', '/books')).items.some(item => item.id === book.id)

  const admin = await account('owner', {'X-Fixture-Administration':'1'})
  const page = await admin.newPage()
  page.on('pageerror', error => failures.push(error.message))
  await page.goto(origin + '/')
  const nav = page.getByRole('navigation', {name:'Workspace'})
  const dialog = page.getByRole('dialog', {name:'Contacts settings'})
  const value = dialog.getByRole('combobox', {name:title, exact:true})
  const saved = dialog.getByText('Application setting saved.', {exact:true})
  async function settings(level) {
    if (await dialog.isVisible()) {
      await dialog.getByRole('button', {name:'Close', exact:true}).click()
      await dialog.waitFor({state:'hidden'})
    }
    await nav.getByRole('button', {name:`${level} settings`, exact:true}).click()
    await page.getByRole('heading', {name:`${level} settings`, exact:true}).waitFor()
    await page.getByRole('button', {name:'Contacts settings', exact:true}).click()
    await value.waitFor()
  }
  const save = async () => {
    await dialog.getByRole('button', {name:'Save application setting', exact:true}).click()
    await saved.waitFor()
  }
  const clear = async () => {
    await dialog.getByRole('button', {name:'Clear application setting', exact:true}).click()
    await saved.waitFor()
  }

  // The organization page shows the count, before and after sharing is turned off. Existing books stay shared.
  const two = dialog.getByText('2 address books are shared with this organization. Turning sharing off leaves existing shares in place.', {exact:true})
  await settings('Organization')
  await two.waitFor()
  await value.selectOption('false')
  await save()
  await two.waitFor()
  assert.equal((await create(403)).code, 'ORGANIZATION_SHARING_OFF')
  assert.ok(await visible(books[0]) && await visible(books[1]))
  await call(owner, 'DELETE', '/books?id=' + books.pop().id, undefined, 200, 1)
  await settings('Organization')
  await dialog.getByText('1 address book is shared with this organization. Turning sharing off leaves existing shares in place.', {exact:true}).waitFor()
  console.log('PASS the Organization settings page shows how many books are shared, and turning sharing off leaves them shared')

  // A server lock overrides the organization's stored choice, which applies again once the lock is gone.
  await settings('Server')
  assert.equal(await dialog.getByText(/shared with this organization/).count(), 0)
  await value.selectOption('true')
  await dialog.getByRole('checkbox', {name:'Lock this setting for lower levels'}).check()
  await save()
  const allowed = await create(201)
  await call(owner, 'DELETE', '/books?id=' + allowed.id, undefined, 200, 1)
  await settings('Organization')
  await dialog.getByText('Server default · On', {exact:true}).waitFor()
  await dialog.getByText('Locked by Server. Your workspace choice is preserved.', {exact:true}).waitFor()
  assert.ok(await value.isDisabled())
  await settings('Server')
  await clear()
  await create(403)
  await settings('Organization')
  assert.equal(await value.inputValue(), 'false')
  await clear()
  console.log('PASS the Server settings page locks sharing, and the organization choice applies again after the lock')

  // Diagnosis: the built-in default and its source, and only whether the private book preference is set.
  await dialog.getByRole('button', {name:'Close', exact:true}).click()
  const {actorId} = await (await recipient.request.get(origin + '/api/v1/session')).json()
  const secret = await call(recipient, 'POST', '/books', {name:'Secret destination', access:'private'}, 201)
  const choose = async book => {
    const {revision} = await call(recipient, 'GET', '/settings/personal')
    await call(recipient, 'PUT', '/settings/personal', {revision, requestId:randomUUID(),
      values:{'org.fuzzypeanut.contacts.new-contact-book':book}})
  }
  const members = page.getByRole('region', {name:'Member settings', exact:true})
  await members.getByLabel('Member account ID').fill(actorId)
  await members.getByLabel('Application').selectOption({label:'Contacts'})
  const report = members.getByRole('region', {name:'Effective settings'})
  const view = async () => {
    const answer = page.waitForResponse(response => response.url().includes('/application-diagnosis/') && response.url().endsWith('/org.fuzzypeanut.contacts'))
    await members.getByRole('button', {name:'View settings', exact:true}).click()
    const raw = await (await answer).text()
    assert.ok(!raw.includes('Secret destination') && !raw.includes(secret.id))
  }
  await choose(null)
  await view()
  await report.getByText('Built-in default · On', {exact:true}).waitFor()
  await report.getByLabel('Setting').selectOption({label:'Address book for new contacts'})
  await report.getByText('No private value set.', {exact:true}).waitFor()
  await choose(secret.id)
  await view()
  await report.getByLabel('Setting').selectOption({label:'Address book for new contacts'})
  await report.getByText('Private value set.', {exact:true}).waitFor()
  await choose(null)
  await call(recipient, 'DELETE', '/books?id=' + secret.id, undefined, 200, 1)
  await call(owner, 'DELETE', '/books?id=' + books.pop().id, undefined, 200, 1)
  assert.deepEqual(failures, [])
  console.log('PASS member diagnosis shows the built-in sharing default and never the chosen book')
} finally {
  await browser.close()
}
