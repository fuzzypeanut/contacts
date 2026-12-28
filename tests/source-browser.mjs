// Direct import wizard (PRD 0055) in Chromium with a stubbed Shell context. It checks the built module only: no
// Shell, Gateway or service. Run it in the platform's Shell browser image, offline, with the module at /dist:
//   docker run --rm --network none -v DIST:/dist:ro -v "$PWD/tests/source-browser.mjs:/fixture-test/test.mjs:ro" --entrypoint node IMAGE /fixture-test/test.mjs
import assert from 'node:assert/strict'
import {readFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const origin = 'https://fp-app.localhost'
const address = origin + '/apps/org-first/org.fuzzypeanut.contacts'
const module = await readFile('/dist/main.js')
const browser = await chromium.launch({args:['--no-sandbox']})
try {
  const page = await browser.newPage()
  const failures = []
  page.on('pageerror', error => failures.push(error.message))
  await page.route('**/*', route => {
    const url = new URL(route.request().url())
    if (url.origin !== origin) return route.fulfill({contentType:'text/html', body:'<h1>Provider</h1>'})
    if (url.pathname === '/main.js') return route.fulfill({contentType:'text/javascript', body:module})
    return route.fulfill({contentType:'text/html', body:'<!doctype html><main id="app"></main>'})
  })
  const open = async query => {
    await page.goto(address + query)
    await page.evaluate(async () => {
      window.sent = []
      const card = name => ({name, email:name.toLowerCase().replace(' ', '.') + '@example.invalid', telephone:'', text:`CARD ${name};`})
      const answer = (path, body) => {
        if (path === '/books') return {items:[]}
        if (path.startsWith('/contacts')) return {items:[], nextCursor:null}
        if (path === '/import-source' && !body) return {google:true, microsoft:false, carddav:['https://dav.example.test']}
        if (path === '/import-source') {
          window.sent.push(body)
          if (body.operation === 'begin') return {authorizationUrl:'https://provider.test/consent'}
          if (body.operation === 'complete') return {connection:'g', provider:'google', folders:[{id:'default', name:'Contacts'}]}
          if (body.operation === 'connect') return {connection:'d', provider:'carddav', folders:[{id:'a', name:'First'}, {id:'b', name:'Second'}]}
          if (body.operation === 'read' && body.page === 1 && !window.failed) {
            window.failed = true
            throw Object.assign(new Error('limited'), {status:429, code:'IMPORT_SOURCE_LIMITED'})
          }
          if (body.operation === 'read') return body.page ? {contacts:[card('Page Two')], skipped:[], next:false}
            : {contacts:[card('Keep Me'), card('Leave Out')], skipped:['Too Large'], next:true}
          return {}
        }
        if (path.startsWith('/import?')) {
          window.sent.push(body)
          return body.confirmation ? {affected:1} : {count:1, confirmation:'ok', knownSources:0, possibleDuplicates:[], rows:[]}
        }
        return {items:[]}
      }
      const {mount} = await import('/main.js')
      await mount(document.querySelector('#app'), {organization:'org-first', signal:new AbortController().signal,
        request:async (path, options) => answer(path, options?.body && JSON.parse(options.body))})
    })
  }
  const sent = () => page.evaluate(() => window.sent)
  const dialog = page.getByRole('dialog', {name:'Import or export contacts'})
  const button = name => dialog.getByRole('button', {name, exact:true})

  await open('')
  await page.getByText('Manage Contacts', {exact:true}).click()
  await page.getByRole('button', {name:'Import or export', exact:true}).click()
  const source = dialog.getByLabel('Import source')
  assert.ok(!(await source.innerText()).includes('Microsoft 365 account'), 'an unconfigured provider must not be offered')
  await source.selectOption('direct-carddav')
  await dialog.getByLabel('Server address').fill('https://dav.example.test/')
  await dialog.getByLabel('Source user name').fill('person')
  await dialog.getByLabel('Source password').fill('secret')
  await button('Connect').click()
  await dialog.getByLabel('Source address book').selectOption('b')
  await button('Load contacts').click()
  await dialog.getByLabel(/Leave Out/).uncheck()
  await dialog.getByText(/1 contact\(s\) cannot be imported.*Too Large/).waitFor()
  await button('Preview import').click()
  await button('Import contacts').click()
  await dialog.getByText('1 contact(s) imported from this page.').waitFor()
  await button('Next page').click()
  await dialog.getByText('The source is busy. Wait a moment, then try again.').waitFor()
  await button('Try this page again').click()
  await dialog.getByLabel(/Page Two/).waitFor()
  await page.keyboard.press('Escape')
  await page.waitForFunction(() => window.sent.at(-1).operation === 'close')
  await page.getByText('1 contact(s) imported.', {exact:true}).waitFor()
  const first = await sent()
  assert.deepEqual(first.filter(body => body.operation === 'read').map(body => [body.folder, body.page]), [['b', 0], ['b', 1], ['b', 1]])
  assert.deepEqual(first.filter(body => 'text' in body).map(body => body.text), ['CARD Keep Me;', 'CARD Keep Me;'])

  await open('')
  await page.getByText('Manage Contacts', {exact:true}).click()
  await page.getByRole('button', {name:'Import or export', exact:true}).click()
  await source.selectOption('direct-google')
  await button('Connect account').click()
  await page.waitForURL('https://provider.test/consent')

  await open('?state=returned&code=granted')
  await button('Load contacts').waitFor()
  assert.equal(page.url(), address, 'the provider reply must leave the address bar')
  assert.deepEqual((await sent())[0], {operation:'complete', state:'returned', code:'granted'})
  await open('?state=returned&error=access_denied')
  await dialog.getByText('Access was not granted. Nothing was imported.').waitFor()
  assert.deepEqual(await sent(), [{operation:'refuse', state:'returned'}])
  await page.setViewportSize({width:390, height:800})
  await open('?state=returned&code=granted')
  await button('Load contacts').click()
  await dialog.getByLabel(/Keep Me/).waitFor()
  assert.deepEqual(failures, [])
  console.log('PASS direct import wizard: CardDAV, selection, paging, retry, close, provider sign-in, return and refusal')
} finally { await browser.close() }
