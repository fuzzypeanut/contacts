// PRD 0055 direct imports in the real Shell frontend, with the signed module and the real Contacts service. Run by
// tests/signed-browser.sh. The sources are synthetic (tests/source_fixture.py): no Google, Microsoft or other real
// account is contacted, and this script stands in for the provider's consent page.
import assert from 'node:assert/strict'
import {randomUUID} from 'node:crypto'
import {chromium} from 'playwright-core'

const origin = 'https://localhost:18443'
const organization = 'org-first'
const address = `${origin}/apps/${organization}/org.fuzzypeanut.contacts`
const browser = await chromium.launch({args:['--no-sandbox']})
try {
  const context = await browser.newContext({ignoreHTTPSErrors:true, extraHTTPHeaders:{'X-Fixture-Account':'owner'}})
  context.setDefaultTimeout(15000)
  const call = async (method, path, data, status = 200) => {
    const response = await context.request.fetch(`${origin}/api/v1/plugins/org.fuzzypeanut.contacts${path}`, {method, data,
      headers:{'X-FP-Organization':organization, 'Idempotency-Key':randomUUID()}})
    assert.equal(response.status(), status, `${method} ${path}: ${await response.text()}`)
    return response.json()
  }
  const book = await call('POST', '/books', {name:'Direct browser import', access:'private'}, 201)
  const names = async () => (await call('GET', `/contacts?book=${book.id}`)).items.map(item => item.name).sort()

  const page = await context.newPage()
  const failures = []
  page.on('pageerror', error => failures.push(error.message))
  let consent = 'refused'
  await page.route('https://accounts.google.com/**', route => {
    const asked = new URL(route.request().url()).searchParams
    const reply = new URL(asked.get('redirect_uri'))
    reply.searchParams.set('state', asked.get('state'))
    if (consent === 'granted') reply.searchParams.set('code', 'granted.' + asked.get('code_challenge'))
    else reply.searchParams.set('error', 'access_denied')
    return route.fulfill({contentType:'text/html', body:`<h1>Synthetic consent</h1><a href="${reply.href.replaceAll('&', '&amp;')}">Continue</a>`})
  })
  const dialog = page.getByRole('dialog', {name:'Import or export contacts'})
  const button = name => dialog.getByRole('button', {name, exact:true})
  const open = async () => {
    await page.goto(address)
    await page.getByText('Manage Contacts', {exact:true}).click()
    await page.getByRole('button', {name:'Import or export', exact:true}).click()
  }
  const signIn = async () => {
    await open()
    await dialog.getByLabel('Import source').selectOption('direct-google')
    await button('Connect account').click()
    await page.getByRole('heading', {name:'Synthetic consent'}).waitFor()
    await page.getByRole('link', {name:'Continue'}).click()
  }
  const importPage = async count => {
    await button('Preview import').click()
    await dialog.getByText(`Review ${count} contact(s) before importing.`).waitFor()
  }

  await open()
  await dialog.getByLabel('Import source').selectOption('direct-carddav')
  await dialog.getByLabel('Destination address book').selectOption(book.id)
  const connect = async (url, password) => {
    await dialog.getByLabel('Server address').fill(url)
    await dialog.getByLabel('Source user name').fill('source-user')
    await dialog.getByLabel('Source password').fill(password)
    await button('Connect').click()
  }
  await connect('https://elsewhere.test/', 'fixture-secret-password')
  await dialog.getByText('This address is not an approved import source. Ask your administrator.').waitFor()
  await connect('https://dav.source.test/', 'wrong')
  await dialog.getByText('The source refused access. Check your account and permission, then connect again.').waitFor()
  await connect('https://dav.source.test/', 'fixture-secret-password')
  await dialog.getByLabel('Source address book').selectOption({label:'People & friends'})
  await button('Load contacts').click()
  await dialog.getByLabel(/Dav Two/).uncheck()
  await dialog.getByText(/2 contact\(s\) cannot be imported/).waitFor()
  await importPage(1)
  assert.deepEqual(await names(), [], 'nothing is written before the confirmation')
  await button('Import contacts').click()
  await dialog.getByText('1 contact(s) imported from this page.').waitFor()
  assert.deepEqual(await names(), ['Dav One'])
  console.log('PASS signed Shell: approved CardDAV source, refused address and password, selection and confirmation')

  await signIn()
  await dialog.getByText('Access was not granted. Nothing was imported.').waitFor()
  assert.equal(page.url(), address, 'the provider reply must leave the address bar')
  consent = 'granted'
  const load = async () => {
    await signIn()
    await button('Load contacts').waitFor()
    assert.equal(page.url(), address, 'the authorization code must leave the address bar')
    await dialog.getByLabel('Destination address book').selectOption(book.id)
    await button('Load contacts').click()
    await dialog.getByLabel(/Google Two/).waitFor()
    await importPage(2)
    await button('Import contacts').click()
  }
  await load()
  await dialog.getByText('2 contact(s) imported from this page.').waitFor()
  await button('Next page').click()
  await dialog.getByLabel(/Google Four/).waitFor()
  await importPage(1)
  await button('Import contacts').click()
  await dialog.getByText('1 contact(s) imported from this page.').waitFor()
  assert.deepEqual(await names(), ['Dav One', 'Google Four', 'Google One', 'Google Two'])
  await load()
  await dialog.getByText('0 contact(s) imported from this page.').waitFor()
  assert.equal((await names()).length, 4, 'a repeated import adds nothing')
  assert.deepEqual(await page.evaluate(() => [...Object.values(localStorage), ...Object.values(sessionStorage)]
    .filter(value => /fixture-secret|granted\./.test(value))), [], 'no credential may stay in browser storage')
  assert.deepEqual(failures, [])
  console.log('PASS signed Shell: provider sign-in and return, refusal, two pages and a repeated import (synthetic provider)')
} finally { await browser.close() }
