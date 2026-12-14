<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import AppDialog from '../components/AppDialog.vue'
import SupportMine from '../components/SupportMine.vue'
import SupportNewRequest from '../components/SupportNewRequest.vue'
import SupportTicketDialog from '../components/SupportTicketDialog.vue'
import SupportVerify from '../components/SupportVerify.vue'
import { ApiError } from '../api'
import { notify, toggleTheme, ui } from '../ui'
import {
  copyText, forgetRequest, loadPage, loadSaved, rememberRequest, viewRequest,
  type SavedRequest, type SupportPage,
} from '../support'

// The customer support page for one ISP. No sign-in. Verifying a mobile number
// by SMS is what lets someone open a request or look up their requests; each
// request then has its own private access key.
const route = useRoute()
const slug = computed(() => String(route.params.slug))
const page = ref<SupportPage | null>(null)
const missing = ref(false)
const failed = ref(false)
const loading = ref(true)
type Dialog = 'verify' | 'new' | 'mine' | 'ticket' | 'key' | 'access' | null
const dialog = ref<Dialog>(null)
const purpose = ref<'new' | 'mine'>('new')
const grant = ref<{ value: string; until: number } | null>(null)
const current = ref<SavedRequest | null>(null)
const fresh = ref<SavedRequest | null>(null)
const saved = ref<SavedRequest[]>([])
const accessNumber = ref('')
const accessKey = ref('')
const accessBusy = ref(false)
const accessError = ref('')
const notice = ref('')
let disposed = false

function grantValid(): string | null {
  const held = grant.value
  if (held && Date.now() < held.until) return held.value
  grant.value = null
  return null
}

async function load() {
  loading.value = true; failed.value = false; missing.value = false
  try {
    page.value = await loadPage(slug.value)
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) missing.value = true
    else failed.value = true
  } finally { if (!disposed) loading.value = false }
}

function begin(next: 'new' | 'mine') {
  purpose.value = next
  const held = grantValid()
  if (held) dialog.value = next
  else dialog.value = 'verify'
}

function verified(value: string) {
  // The server accepts a grant for 15 minutes; stop using it a little sooner.
  grant.value = { value, until: Date.now() + 14 * 60 * 1000 }
  dialog.value = purpose.value
}

function expired() { grant.value = null; dialog.value = 'verify' }

function created(entry: SavedRequest) {
  rememberRequest(slug.value, entry)
  saved.value = loadSaved(slug.value)
  fresh.value = entry
  dialog.value = 'key'
}

function duplicate() {
  notice.value = 'That request was already received. Use "Find my requests" to open it again.'
  dialog.value = null
}

function openSaved(entry: SavedRequest) { current.value = entry; dialog.value = 'ticket' }

function opened(entry: SavedRequest) {
  rememberRequest(slug.value, entry)
  saved.value = loadSaved(slug.value)
  current.value = entry
  dialog.value = 'ticket'
}

function forget() {
  if (current.value) forgetRequest(slug.value, current.value.number)
  saved.value = loadSaved(slug.value)
  current.value = null
  dialog.value = null
  notify('success', 'removedFromDevice')
}

function lost() {
  if (current.value) forgetRequest(slug.value, current.value.number)
  saved.value = loadSaved(slug.value)
  current.value = null
  dialog.value = null
}

async function useKey() {
  const number = Number(accessNumber.value.replace(/^#/, '').trim())
  if (accessBusy.value || !Number.isInteger(number) || number <= 0 || !accessKey.value.trim()) return
  accessBusy.value = true; accessError.value = ''
  const token = accessKey.value.trim()
  try {
    await viewRequest(slug.value, number, token)
    if (disposed) return
    rememberRequest(slug.value, { number, token })
    saved.value = loadSaved(slug.value)
    current.value = { number, token }
    accessKey.value = ''
    dialog.value = 'ticket'
  } catch (e) {
    if (disposed) return
    if (e instanceof ApiError && e.status === 404) { notify('error', 'accessKeyInvalid'); accessError.value = 'The request number and access key do not match.' }
    else if (!(e instanceof ApiError && (e.status === 429 || e.status === 503))) accessError.value = 'The request could not be opened. Try again.'
  } finally { accessBusy.value = false }
}

function closeAccess() { accessKey.value = ''; accessError.value = ''; dialog.value = null }

onMounted(() => { saved.value = loadSaved(slug.value); void load() })
onBeforeUnmount(() => { disposed = true })
</script>

<template>
  <main class="support">
    <header class="top">
      <div>
        <h1 v-if="page">{{ page.display_name }} support</h1>
        <h1 v-else>Customer support</h1>
        <p v-if="page" class="muted">Tell us what is wrong and follow the progress here.</p>
      </div>
      <button class="btn btn-outline btn-sm" type="button" :aria-label="ui.theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme'" @click="toggleTheme">{{ ui.theme === 'dark' ? 'Light' : 'Dark' }}</button>
    </header>

    <p v-if="loading" class="muted">Loading…</p>
    <section v-else-if="missing" class="card"><div class="card-content"><h2>This support page is not available</h2><p class="muted">Check the address, or contact your internet provider directly.</p></div></section>
    <section v-else-if="failed || !page" class="card"><div class="card-content"><h2>This page could not be loaded</h2><p class="muted">Check your connection and try again.</p><button class="btn" type="button" @click="load">Try again</button></div></section>

    <template v-else>
      <p v-if="page.notice" class="card banner" role="note">{{ page.notice }}</p>
      <p v-if="notice" class="notice" role="status">{{ notice }}</p>

      <section class="card">
        <div class="card-content stack">
          <h2>How can we help?</h2>
          <p v-if="!page.verification_available" class="muted">Online requests are not available right now.<template v-if="page.care_phone"> Please call {{ page.care_phone }}.</template></p>
          <div class="actions">
            <button class="btn" type="button" :disabled="!page.verification_available" @click="begin('new')">Report a problem</button>
            <button class="btn btn-outline" type="button" :disabled="!page.verification_available" @click="begin('mine')">Find my requests</button>
            <button class="btn btn-outline" type="button" @click="dialog = 'access'">I have an access key</button>
          </div>
          <p v-if="page.care_phone && page.verification_available" class="muted">Prefer to talk? Customer care: <a :href="'tel:' + page.care_phone.replace(/[^0-9+]/g, '')">{{ page.care_phone }}</a></p>
        </div>
      </section>

      <section v-if="saved.length" class="card">
        <div class="card-content stack">
          <h2>On this device</h2>
          <ul class="list">
            <li v-for="entry in saved" :key="entry.number" class="row">
              <strong>Request #{{ entry.number }}</strong>
              <button class="btn btn-outline btn-sm" type="button" @click="openSaved(entry)">Open</button>
            </li>
          </ul>
        </div>
      </section>
    </template>

    <SupportVerify v-if="dialog === 'verify'" :slug="slug" :heading="purpose === 'new' ? 'Verify your number to report a problem' : 'Verify your number to find your requests'" @close="dialog = null" @verified="verified" />
    <SupportNewRequest v-if="dialog === 'new' && page && grantValid()" :slug="slug" :grant="grantValid() ?? ''" :categories="page.categories" @close="dialog = null" @created="created" @expired="expired" @duplicate="duplicate" />
    <SupportMine v-if="dialog === 'mine' && grantValid()" :slug="slug" :grant="grantValid() ?? ''" @close="dialog = null" @open="opened" @expired="expired" />
    <SupportTicketDialog v-if="dialog === 'ticket' && current" :key="current.number + current.token" :slug="slug" :number="current.number" :token="current.token" @close="dialog = null" @forget="forget" @lost="lost" />

    <AppDialog v-if="dialog === 'key' && fresh" title="Your request was sent" @close="dialog = 'ticket'; current = fresh">
      <p>Your request number is <strong>#{{ fresh.number }}</strong>. Keep this access key to come back to your request. It is shown only once.</p>
      <div class="keybox">
        <code class="key" data-sensitive>{{ fresh.token }}</code>
        <button class="btn btn-outline btn-sm" type="button" @click="copyText(fresh.token)">Copy</button>
      </div>
      <p class="muted">This device will remember it so you can open the request again. On a shared device, choose "Remove from this device" inside the request. If you lose the key, verify your number again and open the request from "Find my requests".</p>
      <div class="actions"><button class="btn" type="button" @click="current = fresh; dialog = 'ticket'">View my request</button></div>
    </AppDialog>

    <AppDialog v-if="dialog === 'access'" title="Open a request with its access key" :busy="accessBusy" @close="closeAccess">
      <form class="stack" aria-label="Open a request" @submit.prevent="useKey">
        <p v-if="accessError" class="error-text" role="alert">{{ accessError }}</p>
        <div class="field"><label for="sp-number">Request number</label><input id="sp-number" v-model="accessNumber" class="input" inputmode="numeric" maxlength="12" autocomplete="off" required /></div>
        <div class="field"><label for="sp-key">Access key</label><input id="sp-key" v-model="accessKey" class="input" type="password" maxlength="64" autocomplete="off" required /></div>
        <div class="actions">
          <button class="btn" type="submit" :disabled="accessBusy || !accessNumber.trim() || !accessKey.trim()">{{ accessBusy ? 'Opening…' : 'Open request' }}</button>
          <button class="btn btn-outline" type="button" :disabled="accessBusy" @click="closeAccess">Cancel</button>
        </div>
      </form>
    </AppDialog>
  </main>
</template>

<style scoped>
.support { max-width:720px; margin:0 auto; padding:24px 16px 48px; display:grid; gap:16px; }
.top { display:flex; justify-content:space-between; gap:12px; align-items:flex-start; }
.top h1 { margin:0 0 4px; font-size:1.5rem; }
.stack { display:grid; gap:12px; padding-block:16px; }
.actions { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.banner { padding:12px 16px; margin:0; }
.list { list-style:none; margin:0; padding:0; display:grid; gap:8px; }
.row { display:flex; justify-content:space-between; align-items:center; gap:12px; padding:10px 12px; border:1px solid var(--border); border-radius:var(--radius-md); }
.keybox { display:flex; gap:8px; align-items:center; flex-wrap:wrap; }
.key { font-family:var(--font-mono); padding:8px 10px; border:1px solid var(--border); border-radius:var(--radius-md); background:var(--secondary); overflow-wrap:anywhere; flex:1 1 220px; user-select:all; }
</style>
