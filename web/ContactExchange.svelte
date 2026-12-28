<script lang="ts">
  import Button from '../../design-system/src/Button.svelte'
  import Dialog from '../../design-system/src/Dialog.svelte'
  import Status from '../../design-system/src/Status.svelte'
  import {onMount, untrack} from 'svelte'
  import type {Context} from './main'

  type Format = 'csv'|'vcard'
  type Book = {id:string;name:string;owned:boolean;access:'private'|'view'|'edit';role:'owner'|'edit'|'view'}
  type Row = {name:string; email:string; telephone:string; existingSource:boolean; sourceChanged:boolean|null; possibleDuplicate:boolean}
  type Preview = {count:number;confirmation:string;possibleDuplicates:string[];knownSources:number;rows:Row[]}
  const guides = {
    file: {label:'CSV or vCard file', help:''},
    icloud: {label:'iCloud vCard', help:'On iCloud.com Contacts, select the contacts you want, then choose Export vCard from the Share menu.'},
    iphone: {label:'iPhone vCard', help:'In Contacts, open Lists, touch and hold a list, then choose Export. Save the contact cards and move the file to this computer.'},
    android: {label:'Android vCard', help:'In Google Contacts on Android, choose Export to file, select the accounts you want, and copy the VCF file to this computer.'},
    google: {label:'Google Contacts file', help:'Use Export in Google Contacts. Choose vCard or Google CSV, then select the downloaded file here.'},
    outlook: {label:'Outlook or Microsoft 365 file', help:'In Outlook People, use Export contacts to save a CSV file. Select the name, email and telephone columns before previewing.'},
    carddav: {label:'CardDAV address book file', help:'Export a vCard from the address book in your existing CardDAV service or client. Select the exported file here.'},
  }
  type Direct = 'google'|'microsoft'|'carddav'
  type SourceContact = {name:string;email:string;telephone:string;text:string;chosen:boolean}
  type SourcePage = {contacts:SourceContact[];skipped:string[];next:boolean}
  type Connection = {connection:string;provider:Direct;folders:{id:string;name:string}[]}
  const directLabels:Record<Direct,string> = {
    google:'Google account (connect directly)', microsoft:'Microsoft 365 account (connect directly)',
    carddav:'CardDAV server (connect directly)',
  }
  const fields = [
    ['name','Display name'],['email','Primary email'],['telephone','Primary telephone'],
    ['given_name','Given name'],['family_name','Family name'],['organization','Organization'],
    ['title','Job title'],['notes','Notes'],['emails','Additional email addresses'],
    ['phones','Additional phone numbers'],['addresses','Postal addresses'],['groups','Groups'],['labels','Labels'],
  ] as const

  let {context, book, books, onimport}: {
    context:Context;book:string;books:Book[];onimport:(count:number,destination:string)=>Promise<void>
  } = $props()
  let open = $state(false)
  let busy = $state(false)
  let exporting = $state(false)
  let source = $state<keyof typeof guides|`direct-${Direct}`>('file')
  let destination = $state('')
  let exportFormat = $state<Format>('csv')
  let importFormat = $state<Format>('csv')
  let input = $state('')
  let fileName = $state('')
  let key = ''
  let error = $state('')
  let columns = $state<string[]>([])
  let mapping = $state<Record<string,string>>({})
  let preview = $state<Preview>()
  let skipDuplicates = $state(true)
  let available = $state<{google:boolean;microsoft:boolean;carddav:string[]}>({google:false,microsoft:false,carddav:[]})
  let connection = $state<Connection>()
  let folder = $state('')
  let page = $state(0)
  let found = $state<SourcePage>()
  let imported = $state('')
  let directTotal = 0
  let remote = $state({url:'',username:'',password:''})
  const direct = $derived(source.startsWith('direct-') ? source.slice(7) as Direct : undefined)
  const guide = $derived(source in guides ? guides[source as keyof typeof guides].help : '')
  const directSources = $derived((Object.keys(directLabels) as Direct[])
    .filter(id => id==='carddav' ? available.carddav.length : available[id]))
  const hasName = $derived(Boolean(mapping.name || mapping.given_name || mapping.family_name))
  let writable = $derived(books.filter(item => item.role !== 'view'))

  const scope = (format:Format, selected:string, after?:string) =>
    new URLSearchParams({format,...(selected?{book:selected}:{}),...(after?{after}:{})})

  function clearFile() {
    input = ''
    fileName = ''
    columns = []
    mapping = {}
    preview = undefined
  }
  const ask = <T,>(body:object) => context.request<T>('/import-source',{method:'POST',body:JSON.stringify(body)})
  const messages:Record<string,string> = {
    IMPORT_SOURCE_DISABLED:'This import source is not available. Ask your administrator.',
    IMPORT_DESTINATION_DENIED:'This address is not an approved import source. Ask your administrator.',
    IMPORT_SOURCE_EXPIRED:'The connection has ended. Connect again. Contacts you already imported will not be repeated.',
    IMPORT_SOURCE_REFUSED:'The source refused access. Check your account and permission, then connect again.',
    IMPORT_SOURCE_LIMITED:'The source is busy. Wait a moment, then try again.',
    IMPORT_SOURCE_BUSY:'Contacts is busy with other imports. Try again in a few minutes.',
    IMPORT_SOURCE_INCOMPLETE:'This address book is too large, or its server did not list all of it. Nothing was read. Export it to a file instead.',
  }
  function disconnect() {
    const id = connection?.connection
    connection = undefined
    found = undefined
    page = 0
    remote = {url:'',username:'',password:''}
    if (id && !context.signal.aborted) void ask({operation:'close',connection:id}).catch(() => {})
  }
  function connected(value:Connection) {
    connection = value
    folder = value.folders[0]?.id ?? ''
    page = 0
    found = undefined
  }
  async function signIn(provider:Direct) {
    const {authorizationUrl} = await ask<{authorizationUrl:string}>({operation:'begin',provider})
    window.location.assign(authorizationUrl)
  }
  async function connectRemote() {
    const body = {operation:'connect',...remote}
    remote.password = ''
    connected(await ask<Connection>(body))
  }
  async function load(next:number) {
    if (!connection) return
    clearFile()
    found = undefined
    // Keep the wanted page when a request fails, so trying again continues where it stopped.
    page = next
    const result = await ask<SourcePage>({operation:'read',connection:connection.connection,folder,page:next})
    found = {...result,contacts:result.contacts.map(contact => ({...contact,chosen:true}))}
  }
  function choosePage() {
    input = (found?.contacts ?? []).filter(contact => contact.chosen).map(contact => contact.text).join('')
    importFormat = 'vcard'
    return review()
  }
  onMount(() => {
    // Never keep a provider's reply in the address bar or browser history.
    const reply = new URLSearchParams(window.location.search)
    const state = reply.get('state')
    const code = reply.get('code')
    const returned = state && (code || reply.has('error'))
    if (returned) window.history.replaceState(null,'',window.location.pathname)
    void (async () => {
      try { available = await context.request('/import-source') } catch { return }
      if (!returned) return
      start()
      await task(async () => {
        if (code) {
          connected(await ask<Connection>({operation:'complete',state,code}))
          source = `direct-${connection!.provider}`
        } else {
          await ask({operation:'refuse',state})
          error = 'Access was not granted. Nothing was imported.'
        }
      },'The account could not be connected. Try again.')
    })()
    return disconnect
  })
  function start() {
    clearFile()
    disconnect()
    imported = ''
    exporting = false
    destination = writable.some(item => item.id===book) ? book : ''
    source = 'file'
    error = ''
    open = true
  }
  $effect(() => { if (!open) untrack(() => {
    clearFile()
    disconnect()
    const count = directTotal
    directTotal = 0
    if (count) void onimport(count,destination)
  }) })

  async function task(operation:()=>Promise<void>, message:string) {
    if (busy) return
    busy = true
    error = ''
    try { await operation() }
    catch (reason) {
      const code = typeof reason === 'object' && reason ? Reflect.get(reason,'code') : undefined
      if (code==='IMPORT_SOURCE_EXPIRED' || code==='IMPORT_SOURCE_REFUSED') disconnect()
      if (!context.signal.aborted) error = messages[code as string] ?? message
    }
    finally { busy = false }
  }
  async function choose(event:Event) {
    const element = event.currentTarget as HTMLInputElement
    const file = element.files?.[0]
    element.value = ''
    clearFile()
    if (!file) return
    if (file.size > 512*1024) {
      error = 'Choose a file under 512 KB with up to 100 contacts.'
      return
    }
    importFormat = file.name.toLowerCase().endsWith('.csv') ? 'csv' : 'vcard'
    await task(async () => {
      input = await file.text()
      if (importFormat==='csv') {
        const result = await context.request<{columns:string[]}>('/import?'+scope(importFormat,destination),
          {method:'POST',body:JSON.stringify({text:input,inspect:true})})
        columns = result.columns
        mapping = Object.fromEntries(fields.map(([key]) => {
          const index = columns.findIndex(column => column.trim().toLowerCase()===key)
          return [key,index < 0 ? '' : String(index)]
        }))
      }
      fileName = file.name
    },'This file could not be read. Check that it is a CSV or vCard export.')
  }

  function data(confirmation?:string) {
    const chosen = Object.fromEntries(Object.entries(mapping)
      .filter(([,index]) => index!=='').map(([name,index]) => [name,Number(index)]))
    return {text:input,confirmation,skip_duplicates:skipDuplicates,...(importFormat==='csv'?{mapping:chosen}:{})}
  }
  async function review() {
    preview = await context.request('/import?'+scope(importFormat,destination),
      {method:'POST',body:JSON.stringify(data())})
    key = crypto.randomUUID()
  }
  async function apply() {
    if (!preview) return
    const result = await context.request<{affected:number}>('/import?'+scope(importFormat,destination),{
      method:'POST',body:JSON.stringify(data(preview.confirmation)),headers:{'Idempotency-Key':key}
    })
    clearFile()
    if (connection) {
      imported = `${result.affected} contact(s) imported from this page.`
      if (found) found.contacts = []
      // The contact list is refreshed once, when the dialog closes, so the next page can follow.
      directTotal += result.affected
      return
    }
    open = false
    await onimport(result.affected,destination)
  }
  async function download() {
    const parts:string[] = []
    let after:string|undefined
    do {
      const page:{text:string;next:string|null} = await context.request('/export?'+scope(exportFormat,book,after))
      parts.push(page.text)
      after = page.next ?? undefined
    } while (after)
    const file = new Blob(parts,{type:exportFormat === 'csv' ? 'text/csv;charset=utf-8' : 'text/vcard;charset=utf-8'})
    const url = URL.createObjectURL(file)
    const link = document.createElement('a')
    link.href = url
    link.download = 'contacts.'+(exportFormat==='csv'?'csv':'vcf')
    link.click()
    setTimeout(() => URL.revokeObjectURL(url),1000)
    open = false
  }
</script>

<Button onclick={() => start()}>Import or export</Button>
<Dialog bind:open title="Import or export contacts">
  {#if error}<Status kind="error">{error}</Status>{/if}
  <div class="fp-actions">
    <Button primary={!exporting} aria-pressed={!exporting} onclick={() => {exporting=false}} disabled={busy}>Import</Button>
    <Button primary={exporting} aria-pressed={exporting} onclick={() => {exporting=true}} disabled={busy}>Export</Button>
  </div>
  {#if exporting}
    <div class="fp-form">
      <label>Export format <select bind:value={exportFormat} disabled={busy}>
        <option value="csv">CSV</option><option value="vcard">vCard</option>
      </select></label>
      <p class="fp-hint">vCard files include the primary contact photograph.</p>
      <div><Button onclick={() => void task(download,'Export did not complete. Try again.')} disabled={busy}>Download address book</Button></div>
    </div>
  {:else}
    <div class="fp-form">
      <label>Import source <select bind:value={source} disabled={busy} onchange={() => { clearFile(); disconnect(); imported = '' }}>
        {#each directSources as id (id)}<option value={`direct-${id}`}>{directLabels[id]}</option>{/each}
        {#each Object.entries(guides) as [id,guide] (id)}<option value={id}>{guide.label}</option>{/each}
      </select></label>
      {#if guide}<p class="fp-hint">{guide}</p>{/if}
      <label>Destination address book
        <select bind:value={destination} disabled={busy} onchange={() => preview=undefined}>
          <option value="">Personal address book</option>
          {#each writable as item (item.id)}<option value={item.id}>{item.name}</option>{/each}
        </select>
      </label>
      {#if imported}<Status kind="success">{imported}</Status>{/if}
      {#if direct}
        {#if !connection}
          <p class="fp-hint">Contacts reads this source once. It never changes the source and forgets the sign-in when you finish.</p>
          {#if direct==='carddav'}
            <label>Server address <input type="url" bind:value={remote.url} list="contact-source-servers" autocomplete="off" disabled={busy}></label>
            <datalist id="contact-source-servers">{#each available.carddav as origin}<option value={origin}></option>{/each}</datalist>
            <label>Source user name <input bind:value={remote.username} autocomplete="off" disabled={busy}></label>
            <label>Source password <input type="password" bind:value={remote.password} autocomplete="off" disabled={busy}></label>
            <p class="fp-hint">Use an app password if your provider offers one.</p>
            <div><Button onclick={() => void task(connectRemote,'This server could not be read. Check the address and try again.')}
              disabled={busy || !remote.url || !remote.username || !remote.password}>Connect</Button></div>
          {:else}
            {@const provider = direct}
            <div><Button onclick={() => void task(() => signIn(provider),'Sign-in could not start. Try again.')} disabled={busy}>Connect account</Button></div>
          {/if}
        {:else}
          <label>Source address book <select bind:value={folder} disabled={busy} onchange={() => { clearFile(); found = undefined; page = 0 }}>
            {#each connection.folders as item (item.id)}<option value={item.id}>{item.name}</option>{/each}
          </select></label>
          {#if !found}
            <div><Button onclick={() => void task(() => load(page),'This page could not be read. Try again.')} disabled={busy}>{page ? 'Try this page again' : 'Load contacts'}</Button></div>
          {:else}
            {#if found.contacts.length}
              <fieldset>
                <legend>Contacts to import</legend>
                <div class="preview-list">
                  {#each found.contacts as contact}
                    <label class="choice"><input type="checkbox" bind:checked={contact.chosen} onchange={() => preview=undefined} disabled={busy}>
                      {contact.name} {contact.email || contact.telephone}</label>
                  {/each}
                </div>
              </fieldset>
            {:else if !imported}<p>There are no contacts to import on this page.</p>{/if}
            {#if found.skipped.length}
              <Status kind="info">{found.skipped.length} contact(s) cannot be imported because they are incomplete, too large or could not be read: {found.skipped.join(', ')}</Status>
            {/if}
            {#if found.next}<div><Button onclick={() => { imported = ''; void task(() => load(page+1),'This page could not be read. Try again.') }} disabled={busy}>Next page</Button></div>{/if}
          {/if}
        {/if}
      {:else}
      <label>Import CSV or vCard <input type="file" accept=".csv,.vcf,.vcard,text/csv,text/vcard" onchange={choose} disabled={busy}></label>
      {#if fileName}<p class="fp-hint">{fileName}</p>{/if}
      {/if}
      {#if columns.length}
        <fieldset>
          <legend>Match CSV columns</legend>
          {#each fields as [id,label] (id)}
            <label>{label} <select bind:value={mapping[id]} disabled={busy} onchange={() => preview=undefined}>
              <option value="">Skip column</option>
              {#each columns as column,index}<option value={String(index)}>{column || `Column ${index+1}`}</option>{/each}
            </select></label>
          {/each}
          <details>
            <summary>More fields</summary>
            {#each fields.slice(5) as [id,label] (id)}
              <label>{label} <select bind:value={mapping[id]} disabled={busy} onchange={() => preview=undefined}>
                <option value="">Skip column</option>
                {#each columns as column,index}<option value={String(index)}>{column || `Column ${index+1}`}</option>{/each}
              </select></label>
            {/each}
          </details>
        </fieldset>
      {/if}
      {#if fileName || found?.contacts.some(contact => contact.chosen)}
        <label>Possible duplicates
          <select bind:value={skipDuplicates} onchange={() => preview=undefined} disabled={busy}>
            <option value={true}>Keep existing contacts and skip possible duplicates</option>
            <option value={false}>Import possible duplicates as separate contacts</option>
          </select>
        </label>
        <div><Button onclick={() => void task(direct ? choosePage : review,'Preview could not be prepared. Check the column choices and contact fields.')} disabled={busy || (!direct && importFormat==='csv' && !hasName)}>
          Preview import
        </Button></div>
      {/if}
      {#if preview}
        <Status kind="info">Review {preview.count} contact(s) before importing.</Status>
        {#if preview.knownSources}<p>{preview.knownSources} contact(s) repeat a source ID in this book or file and will be skipped.</p>{/if}
        <ul class="preview-list">
          {#each preview.rows as row}
            <li><strong>{row.name}</strong> {row.email || row.telephone}
              {#if row.sourceChanged}<small>Different details for the same source ID. The first copy will be kept. Review any changes manually.</small>
              {:else if row.existingSource}<small>Repeated source ID</small>
              {:else if row.possibleDuplicate}<small>Possible duplicate</small>{/if}
            </li>
          {/each}
        </ul>
        <div><Button primary onclick={() => void task(apply,'Import did not complete. Refresh the preview or retry.')} disabled={busy}>Import contacts</Button></div>
      {/if}
    </div>
  {/if}
</Dialog>

<style>
  .fp-form { margin-top:.75rem; }
  fieldset { display:grid; gap:.4rem; padding:.6rem; min-width:0; }
  .preview-list { margin:.1rem 0; min-width:0; max-height:12rem; overflow:auto; overflow-wrap:anywhere; }
  .choice { display:flex; gap:.4rem; align-items:baseline; }
  small { display:block; color:var(--muted); }
  p { margin:0; }
</style>
