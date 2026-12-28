// PRD 0017 release-gate browser workflow for named address-book sharing. Run it in the pinned Shell browser
// container against a signed Contacts 1.0.0-dev.22 workspace (owner-dev or signed Compose). Not a CI test.
//
// /fixture/owner, /fixture/recipient, /fixture/unrelated and /fixture/foreign each hold one temporary synthetic
// account's `login`, `password` and `recovery` files. owner, recipient and unrelated are in the same organization
// with the Contacts route; the recipient is directory-visible under the display name in /fixture/recipient-name.
// foreign belongs to another organization. The run creates and deletes its own book and contact.
import assert from 'node:assert/strict'
import {randomUUID} from 'node:crypto'
import {readFile} from 'node:fs/promises'
import {chromium} from 'playwright-core'

const fixture = process.argv.includes('--isolated')
const origin = fixture ? 'https://localhost:18443' : process.env.FP_ORIGIN ?? 'https://fp-app.localhost:18443'
const organization = fixture ? 'org-first' : process.env.FP_ORGANIZATION ?? 'owner-contacts'
const app = `${origin}/apps/${organization}/org.fuzzypeanut.contacts`
const read = (who, kind) => readFile(`/fixture/${who}/${kind}`, 'utf8')
const browser = await chromium.launch({args:['--no-sandbox','--host-resolver-rules=MAP fp-app.localhost 127.0.0.1']})

async function signIn(who, path = app) {
  const context = await browser.newContext({ignoreHTTPSErrors:true,
    extraHTTPHeaders:fixture ? {'X-Fixture-Account':who} : undefined})
  if (fixture) {
    if (who === 'foreign') path = path.replace('/org-first/', '/org-second/')
  } else {
    const response = await context.request.post(origin + '/api/v1/auth/local/recover', {headers:{Origin:origin}, data:{
      login:(await read(who, 'login')).trim(), password:(await read(who, 'password')).trim(),
      code:(await read(who, 'recovery')).split('\n')[0]}})
    assert.equal(response.status(), 200, `${who} could not sign in`)
  }
  const page = await context.newPage()
  const failures = []
  page.on('pageerror', error => failures.push(error.message))
  const loaded = page.waitForResponse(response => response.url().endsWith('/org.fuzzypeanut.contacts/settings/personal'))
  await page.goto(path)
  assert.equal((await loaded).status(), 200)
  await page.getByRole('heading', {name:'Contacts', exact:true}).waitFor()
  return {context, page, failures}
}

const management = page => page.getByText('Manage Contacts', {exact:true})
async function manage(page) {
  if (!await management(page).evaluate(summary => summary.parentElement.open)) await management(page).click()
}
const bookSelect = page => page.getByRole('combobox', {name:'Address book', exact:true})
async function choose(page, name) {
  const value = await bookSelect(page).locator('option', {hasText:name}).getAttribute('value')
  await bookSelect(page).selectOption(value)
}
async function options(page) {
  const rows = bookSelect(page).locator('option')
  await rows.first().waitFor({state:'attached'})
  return rows.allTextContents()
}

try {
  const book = `Shared fixture ${randomUUID().slice(0, 8)}`
  const recipientName = fixture ? 'Erin Editor' : (await readFile('/fixture/recipient-name', 'utf8')).trim()
  const owner = await signIn('owner')
  // Owner creates the book and grants edit access by keyboard selection in the recipient picker.
  await manage(owner.page)
  await owner.page.getByRole('button', {name:'New address book'}).click()
  await owner.page.getByLabel('Book name').fill(book)
  await owner.page.getByRole('button', {name:'Save address book'}).click()
  await owner.page.getByText('Address book saved.').waitFor()
  await manage(owner.page)
  await owner.page.getByRole('button', {name:'Share address book'}).click()
  const dialog = owner.page.getByRole('dialog', {name:'Share ' + book})
  await dialog.getByText('No people or groups have been given access yet.').waitFor()
  const picker = dialog.getByLabel('Find a person or group')
  await picker.fill(recipientName)
  await dialog.getByRole('list', {name:'Matching recipients'}).waitFor()
  await picker.press('Tab')
  await owner.page.keyboard.press('Enter')
  await dialog.getByRole('button', {name:'Change recipient'}).waitFor()
  await dialog.getByLabel('Permission').selectOption('edit')
  await dialog.getByRole('button', {name:'Save access'}).click()
  await dialog.getByText(`${recipientName}`, {exact:false}).first().waitFor()
  await dialog.locator('span').filter({hasText:recipientName}).filter({hasText:'Can edit contacts'}).waitFor()
  console.log('PASS owner discovered the recipient by label and granted edit access by keyboard')

  // Editor: writes contacts, has no sharing or deletion controls.
  const recipient = await signIn('recipient')
  assert.ok((await options(recipient.page)).some(text => text.includes(book) && text.includes('can edit')))
  await choose(recipient.page, book)
  await manage(recipient.page)
  assert.equal(await recipient.page.getByRole('button', {name:'Share address book'}).count(), 0)
  assert.equal(await recipient.page.getByRole('button', {name:'Delete address book'}).count(), 0)
  await recipient.page.getByText('Administrators with diagnostic access can see whether you chose an address book, but not which one.', {exact:true}).waitFor()
  await recipient.page.getByLabel('Address book for new contacts').selectOption({label:book})
  await recipient.page.getByText('Address book preference saved.').waitFor()
  await bookSelect(recipient.page).selectOption('')
  await recipient.page.getByRole('button', {name:'New contact', exact:true}).click()
  await recipient.page.getByText('Adding to ' + book + '.').waitFor()
  await recipient.page.getByLabel('Display name', {exact:true}).fill('Shared Browser Card')
  await recipient.page.getByRole('button', {name:'Save contact', exact:true}).click()
  await recipient.page.getByRole('heading', {name:'Shared Browser Card', exact:true}).waitFor()
  console.log('PASS editor created a contact and saw no owner controls')

  // Viewer: the owner lowers the grant; after reload the recipient reads only.
  await dialog.getByRole('button', {name:'Change access'}).click()
  await dialog.getByLabel('Permission').selectOption('view')
  await dialog.getByRole('button', {name:'Save access'}).click()
  await dialog.locator('span').filter({hasText:recipientName}).filter({hasText:'Can view contacts'}).waitFor()
  await recipient.page.reload()
  await choose(recipient.page, book)
  await recipient.page.getByText('View-only shared book').waitFor()
  assert.equal(await recipient.page.getByRole('button', {name:'New contact', exact:true}).count(), 0)
  await recipient.page.getByRole('button', {name:'Shared Browser Card', exact:true}).click()
  assert.equal(await recipient.page.getByRole('button', {name:'Edit contact', exact:true}).count(), 0)
  console.log('PASS viewer reads without write controls')

  // A writable preferred book stays reachable while a view-only book is open.
  const own = `Own fixture ${randomUUID().slice(0, 8)}`
  await manage(recipient.page)
  await recipient.page.getByRole('button', {name:'New address book'}).click()
  await recipient.page.getByLabel('Book name').fill(own)
  await recipient.page.getByRole('button', {name:'Save address book'}).click()
  await recipient.page.getByText('Address book saved.').waitFor()
  await manage(recipient.page)
  await recipient.page.getByLabel('Address book for new contacts').selectOption({label:own})
  await recipient.page.getByText('Address book preference saved.').waitFor()
  await choose(recipient.page, book)
  await recipient.page.getByText('View-only shared book').waitFor()
  await recipient.page.getByRole('button', {name:'New contact', exact:true}).click()
  await recipient.page.getByText('Adding to ' + own + '.').waitFor()
  await manage(recipient.page)
  await recipient.page.getByRole('button', {name:'Delete address book'}).click()
  await recipient.page.getByRole('dialog', {name:'Delete address book'}).getByRole('button', {name:'Confirm deletion'}).click()
  await recipient.page.getByText('Address book deleted.').waitFor()
  await recipient.page.getByRole('button', {name:'New contact', exact:true}).click()
  await recipient.page.getByText('Your preferred address book is unavailable. Using your personal address book.').waitFor()
  assert.equal(await bookSelect(recipient.page).inputValue(), '')
  await choose(recipient.page, book)
  await recipient.page.getByText('View-only shared book').waitFor()
  console.log('PASS new contacts reach a writable preferred book from a view-only book and fall back once it is deleted')

  // Organization-wide sharing policy (PRD 0069 C-2). Only the isolated host stands in for the administrative Gateway.
  if (fixture) {
    const setting = 'org.fuzzypeanut.contacts.organization-sharing'
    async function policy(level, layer) {
      const path = `${origin}/api/v1/plugins/org.fuzzypeanut.contacts/settings/${level}`
      const headers = {'X-FP-Organization':organization, 'X-Fixture-Administration':'1'}
      const stored = await owner.context.request.get(path, {headers})
      assert.equal(stored.status(), 200)
      const saved = await owner.context.request.put(path, {headers,
        data:{revision:(await stored.json()).revision, requestId:randomUUID(), values:{[setting]:layer}}})
      assert.equal(saved.status(), 200)
    }
    const page = owner.page
    await dialog.getByRole('button', {name:'Close'}).click()
    const access = page.getByLabel('Who can access this book?')
    const disabled = value => access.locator(`option[value=${value}]`).evaluate(option => option.disabled)
    const save = page.getByRole('button', {name:'Save address book'})
    const wide = `Organization fixture ${randomUUID().slice(0, 8)}`
    await manage(page)
    await page.getByRole('button', {name:'New address book'}).click()
    await page.getByText('Organization-wide sharing is on by default.', {exact:true}).waitFor()
    await page.getByLabel('Book name').fill(wide)
    assert.deepEqual([await disabled('view'), await disabled('edit')], [false, false])
    await access.selectOption('view')
    await save.click()
    await page.getByText('Address book saved.').waitFor()

    // The server turns sharing off while the dialog is open: the service refuses and the dialog explains why.
    await manage(page)
    await page.getByRole('button', {name:'New address book'}).click()
    await page.getByLabel('Book name').fill('Refused fixture')
    await access.selectOption('edit')
    await policy('server', {value:false, locked:true})
    await save.click()
    await page.getByRole('dialog', {name:'New address book'})
      .getByText('Sharing with the whole organization is turned off. Choose another access level.').waitFor()
    await page.getByText('Organization-wide sharing is off in server settings. The server has locked this setting.').waitFor()
    assert.deepEqual([await disabled('view'), await disabled('edit')], [true, true])
    await page.keyboard.press('Escape')
    assert.ok(!(await options(page)).some(text => text.includes('Refused fixture')))

    // The existing organization-wide book stays shared and can be renamed, but not widened.
    await page.getByRole('button', {name:'Book settings'}).click()
    await access.waitFor()
    assert.deepEqual([await access.inputValue(), await disabled('view'), await disabled('edit')], ['view', false, true])
    await page.getByLabel('Book name').fill(wide + ' renamed')
    await save.click()
    await page.getByText('Address book saved.').waitFor()
    const other = await signIn('unrelated')
    assert.ok((await options(other.page)).some(text => text.includes(wide + ' renamed') && text.includes('view only')))
    assert.deepEqual(other.failures, [])
    await other.context.close()

    // Without the lock, the organization can turn sharing on again.
    await policy('server', {value:false})
    await policy('organization', {value:true})
    await manage(page)
    await page.getByRole('button', {name:'Book settings'}).click()
    await page.getByText('Organization-wide sharing is on in organization settings.').waitFor()
    assert.equal(await disabled('edit'), false)
    await page.keyboard.press('Escape')
    await policy('organization', null)
    await policy('server', null)
    await page.getByRole('button', {name:'Delete address book'}).click()
    await page.getByRole('dialog', {name:'Delete address book'}).getByRole('button', {name:'Confirm deletion'}).click()
    await page.getByText('Address book deleted.').waitFor()
    await choose(page, book)
    await manage(page)
    await page.getByRole('button', {name:'Share address book'}).click()
    await dialog.getByRole('button', {name:'Change access'}).waitFor()
    console.log('PASS sharing policy is explained, enforced with an open dialog and leaves existing books shared')
  }

  // Unrelated and foreign accounts never see the book.
  for (const who of ['unrelated', 'foreign']) {
    const other = await signIn(who)
    assert.ok(!(await options(other.page)).some(text => text.includes(book)), `${who} sees the shared book`)
    assert.deepEqual(other.failures, [])
    await other.context.close()
  }
  console.log('PASS unrelated and cross-organization accounts do not see the book')

  // Stale selection: the owner removes access while the recipient has the book open.
  await dialog.getByRole('button', {name:'Remove access'}).click()
  await dialog.getByText('No people or groups have been given access yet.').waitFor()
  await recipient.page.getByRole('searchbox', {name:'Search contacts'}).fill('Shared Browser')
  await recipient.page.getByText('That address book is no longer available to you. Showing your personal address book.').waitFor()
  assert.equal(await bookSelect(recipient.page).inputValue(), '')
  assert.ok(!(await options(recipient.page)).some(text => text.includes(book)))
  await recipient.page.getByRole('button', {name:'New contact', exact:true}).click()
  await recipient.page.getByText('Your preferred address book is unavailable. Using your personal address book.').waitFor()
  assert.equal(await bookSelect(recipient.page).inputValue(), '')
  console.log('PASS revoked selection and preference fall back to the personal book with a notice')

  // Deletion: refused while the book holds a contact, then allowed once it is empty.
  await dialog.getByRole('button', {name:'Close'}).click()
  await manage(owner.page)
  await owner.page.getByRole('button', {name:'Delete address book'}).click()
  const confirm = owner.page.getByRole('dialog', {name:'Delete address book'})
  await confirm.getByRole('button', {name:'Confirm deletion'}).click()
  await confirm.getByText('Move or delete the contacts in this address book before deleting it.').waitFor()
  await confirm.getByRole('button', {name:'Cancel'}).click()
  // The editor created the contact while the owner had the sharing dialog open.
  await owner.page.reload()
  await choose(owner.page, book)
  await owner.page.getByRole('button', {name:'Shared Browser Card', exact:true}).click()
  await owner.page.getByRole('button', {name:'Delete contact', exact:true}).click()
  await owner.page.getByRole('dialog', {name:'Delete contact'}).getByRole('button', {name:'Confirm deletion'}).click()
  await owner.page.getByText('Contact deleted.').waitFor()
  await manage(owner.page)
  await owner.page.getByRole('button', {name:'Delete address book'}).click()
  await confirm.getByRole('button', {name:'Confirm deletion'}).click()
  await owner.page.getByText('Address book deleted.').waitFor()
  assert.ok(!(await options(owner.page)).some(text => text.includes(book)))
  assert.deepEqual(owner.failures, [])
  assert.deepEqual(recipient.failures, [])
  console.log('PASS owner-only deletion refused a non-empty book and deleted the empty book')
} finally {
  await browser.close()
}
