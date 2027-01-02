<script setup lang="ts">
import AppDialog from '../components/AppDialog.vue'
import { computed, onMounted, reactive, ref } from 'vue'
import { api } from '../api'
import { session } from '../session'
import { notify } from '../ui'

// Where this ISP's M-Pesa payments go. Testing (sandbox) only for now: live M-Pesa stays off until Safaricom
// approves it. Credentials are write-only: they are sealed when saved and never shown again.
type Settings = {
  environment: 'sandbox' | 'production'; enabled: boolean
  paybill_shortcode: string | null; till_number: string | null; alert_phone: string | null
  credentials: { sandbox: boolean; production: boolean; initiator_sandbox: boolean; initiator_production: boolean; certificate_sandbox: boolean; certificate_production: boolean }
}

const settings = ref<Settings | null>(null)
const loading = ref(true)
const busy = ref(false)
const dialog = ref<'settings' | 'credentials' | 'initiator' | 'certificate' | 'address' | null>(null)
type Callbacks = { sandbox_token_set: boolean; production_token_set: boolean; allowed_ips: string[] }
const callbacks = ref<Callbacks | null>(null)
// The new address is kept only while the window is open: the server shows it once and never again.
const newAddress = ref('')
const form = reactive({ enabled: false, paybill: '', till: '', alert: '' })
const secret = reactive({ consumer_key: '', consumer_secret: '', passkey: '' })
const initiator = reactive({ name: '', password: '' })
const certificate = ref('')

const isOwner = computed(() => session.me?.active_tenant?.role === 'owner')
const stored = computed(() => (settings.value ? settings.value.credentials[settings.value.environment] : false))
const digits = (v: string) => v === '' || /^\d{5,7}$/.test(v.trim())
const formOk = computed(() => digits(form.paybill) && digits(form.till) && (!form.enabled || form.paybill.trim() !== '' || form.till.trim() !== ''))
const initiatorOk = computed(() => [initiator.name, initiator.password].every((v) => /^\S{1,200}$/.test(v.trim())))
const initiatorStored = computed(() => (settings.value ? settings.value.credentials['initiator_' + settings.value.environment as 'initiator_sandbox' | 'initiator_production'] : false))
const certificateOk = computed(() => /-----BEGIN CERTIFICATE-----[\s\S]+-----END CERTIFICATE-----/.test(certificate.value))
const certificateStored = computed(() => (settings.value ? settings.value.credentials['certificate_' + settings.value.environment as 'certificate_sandbox' | 'certificate_production'] : false))
const secretOk = computed(() => [secret.consumer_key, secret.consumer_secret, secret.passkey].every((v) => /^\S{1,200}$/.test(v.trim())))

async function loadCallbacks() {
  if (!isOwner.value) return
  try {
    callbacks.value = await api<Callbacks>('GET', '/mpesa/callbacks')
  } catch {
    // api() already toasted.
  }
}
async function createAddress() {
  if (busy.value) return
  if (callbacks.value?.sandbox_token_set && !window.confirm('Create a new testing address? The old one stops working, and Safaricom must be told the new one (Register).')) return
  busy.value = true
  try {
    const made = await api<{ confirmation_path: string }>('POST', '/mpesa/callbacks/sandbox/token')
    newAddress.value = window.location.origin + made.confirmation_path
    dialog.value = 'address'
    await loadCallbacks()
  } catch {
    // api() already toasted.
  } finally {
    busy.value = false
  }
}
async function registerAddress() {
  if (busy.value) return
  busy.value = true
  try {
    await api('POST', '/mpesa/callbacks/sandbox/register')
    notify('success', 'updated')
  } catch {
    // api() already toasted; the server's sentence says what was missing or refused.
  } finally {
    busy.value = false
  }
}
async function copyAddress() {
  try { await navigator.clipboard.writeText(newAddress.value); notify('success', 'copied') } catch { notify('error', 'copyFailed') }
}
async function load() {
  loading.value = true
  try {
    settings.value = await api<Settings>('GET', '/mpesa/settings')
  } catch {
    // api() already toasted.
  } finally {
    loading.value = false
  }
}
function openSettings() {
  const s = settings.value
  if (!s) return
  Object.assign(form, { enabled: s.enabled, paybill: s.paybill_shortcode ?? '', till: s.till_number ?? '', alert: s.alert_phone ?? '' })
  dialog.value = 'settings'
}
function close() {
  dialog.value = null
  newAddress.value = ''
  Object.assign(secret, { consumer_key: '', consumer_secret: '', passkey: '' })
}
async function saveSettings() {
  const s = settings.value
  if (!s || busy.value || !formOk.value) return
  busy.value = true
  try {
    // The environment is not changed from here.
    settings.value = await api<Settings>('PUT', '/mpesa/settings', {
      environment: s.environment, enabled: form.enabled,
      paybill_shortcode: form.paybill.trim() || null, till_number: form.till.trim() || null, alert_phone: form.alert.trim() || null,
    })
    notify('success', 'saved')
    close()
  } catch {
    // api() already toasted.
  } finally {
    busy.value = false
  }
}
async function saveInitiator() {
  const s = settings.value
  if (!s || busy.value || !initiatorOk.value) return
  busy.value = true
  try {
    await api('PUT', '/mpesa/initiator/' + s.environment, {
      initiator_name: initiator.name.trim(), initiator_password: initiator.password.trim(),
    })
    notify('success', 'saved')
    close()
    await load()
  } catch {
    // api() already toasted.
  } finally {
    Object.assign(initiator, { name: '', password: '' })
    busy.value = false
  }
}
async function saveCertificate() {
  const s = settings.value
  if (!s || busy.value || !certificateOk.value) return
  busy.value = true
  try {
    await api('PUT', '/mpesa/certificate/' + s.environment, { certificate: certificate.value.trim() })
    notify('success', 'saved')
    close()
    await load()
  } catch {
    // api() already toasted.
  } finally {
    certificate.value = ''
    busy.value = false
  }
}
async function saveCredentials() {
  const s = settings.value
  if (!s || busy.value || !secretOk.value) return
  busy.value = true
  try {
    await api('PUT', '/mpesa/credentials/' + s.environment, {
      consumer_key: secret.consumer_key.trim(), consumer_secret: secret.consumer_secret.trim(), passkey: secret.passkey.trim(),
    })
    notify('success', 'saved')
    close()
    await load()
  } catch {
    // api() already toasted.
  } finally {
    Object.assign(secret, { consumer_key: '', consumer_secret: '', passkey: '' })
    busy.value = false
  }
}
onMounted(async () => { await load(); await loadCallbacks() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>M-Pesa settings</h1>
        <p class="description">The Paybill or Till number customers pay, and the test credentials from Safaricom. This page only saves settings; it does not send or receive a payment.</p>
      </div>
    </div>

    <p class="callout">Testing only. Live M-Pesa stays off until Safaricom has approved it for your business. Only the ISP owner can change these settings.</p>

    <div v-if="settings" class="card">
      <div class="card-header"><h2>Current setup</h2></div>
      <div class="card-content">
        <dl class="facts">
          <div><dt>Environment</dt><dd><span class="badge badge-outline">{{ settings.environment === 'sandbox' ? 'Testing (sandbox)' : 'Live' }}</span></dd></div>
          <div><dt>M-Pesa</dt><dd><span class="badge" :class="settings.enabled ? 'badge-success' : 'badge-outline'">{{ settings.enabled ? 'On' : 'Off' }}</span></dd></div>
          <div><dt>Paybill</dt><dd class="mono">{{ settings.paybill_shortcode ?? 'Not set' }}</dd></div>
          <div><dt>Till number</dt><dd class="mono">{{ settings.till_number ?? 'Not set' }}</dd></div>
          <div><dt>Alert phone</dt><dd class="mono">{{ settings.alert_phone ?? 'Not set' }}</dd></div>
          <div><dt>Credentials</dt><dd><span class="badge" :class="stored ? 'badge-success' : 'badge-warning'">{{ stored ? 'Saved (hidden)' : 'Not saved yet' }}</span></dd></div>
          <div><dt>Initiator login</dt><dd><span class="badge" :class="initiatorStored ? 'badge-success' : 'badge-warning'">{{ initiatorStored ? 'Saved (hidden)' : 'Not saved yet' }}</span></dd></div>
          <div><dt>Safaricom certificate</dt><dd><span class="badge" :class="certificateStored ? 'badge-success' : 'badge-warning'">{{ certificateStored ? 'Saved' : 'Not saved yet' }}</span></dd></div>
        </dl>
      </div>
      <div v-if="isOwner" class="card-content actions">
        <button class="btn" type="button" :disabled="busy" @click="dialog = 'credentials'">{{ stored ? 'Replace credentials' : 'Save credentials' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = 'initiator'">{{ initiatorStored ? 'Replace initiator login' : 'Save initiator login' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="dialog = 'certificate'">{{ certificateStored ? 'Replace certificate' : 'Save certificate' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="openSettings">Edit settings</button>
      </div>
      <p v-else class="card-content hint">Ask the owner of this ISP to change these.</p>
    </div>
    <p v-else-if="loading" class="hint">Loading…</p>

    <div v-if="settings && isOwner && callbacks" class="card">
      <div class="card-header"><h2>Callback address (testing)</h2></div>
      <div class="card-content stack">
        <p class="hint">Safaricom sends payment confirmations to a private web address that Stemic creates for you. The address is shown once, so copy it right away. Testing sends nothing to customers and moves no real money.</p>
        <dl class="facts">
          <div><dt>Testing address</dt><dd><span class="badge" :class="callbacks.sandbox_token_set ? 'badge-success' : 'badge-outline'">{{ callbacks.sandbox_token_set ? 'Created (hidden)' : 'Not created' }}</span></dd></div>
          <div><dt>Live address</dt><dd><span class="badge badge-outline">Not available yet</span></dd></div>
          <div><dt>Allowed live addresses</dt><dd>{{ callbacks.allowed_ips.length ? callbacks.allowed_ips.length + ' saved' : 'None (needed only for live)' }}</dd></div>
        </dl>
        <p v-if="!settings.paybill_shortcode && !settings.till_number" class="hint">Save your Paybill or Till number under Edit settings before you register.</p>
        <div class="actions">
          <button class="btn btn-outline" type="button" :disabled="busy" @click="createAddress">{{ callbacks.sandbox_token_set ? 'Create a new address' : 'Create address' }}</button>
          <button class="btn" type="button" :disabled="busy || !callbacks.sandbox_token_set || !(settings.paybill_shortcode || settings.till_number)" @click="registerAddress">Register with Safaricom (testing)</button>
        </div>
        <p class="hint">Live use needs Safaricom's approval and the list of addresses they send from. It is not available on this page.</p>
      </div>
    </div>

    <AppDialog v-if="dialog === 'address'" wide title="Your testing address" :busy="busy" @close="close">
      <div class="stack">
        <p class="callout">Copy this now. It is shown once and Stemic cannot show it again. Treat it like a password: anyone with it can send fake payment notices in testing.</p>
        <textarea class="input mono" rows="4" readonly :value="newAddress" aria-label="Testing callback address"></textarea>
        <div class="actions">
          <button class="btn" type="button" @click="copyAddress">Copy</button>
          <button class="btn btn-outline" type="button" @click="close">I have copied it</button>
        </div>
        <p class="hint">Next, close this and click Register with Safaricom (testing).</p>
      </div>
    </AppDialog>

    <AppDialog v-if="dialog === 'settings'" wide title="M-Pesa settings" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="M-Pesa settings" @submit.prevent="saveSettings">
        <div class="field"><label for="mp-paybill">Paybill number</label><input id="mp-paybill" v-model="form.paybill" class="input mono" inputmode="numeric" maxlength="7" />
          <p v-if="!digits(form.paybill)" class="hint bad">5 to 7 digits.</p></div>
        <div class="field"><label for="mp-till">Till number</label><input id="mp-till" v-model="form.till" class="input mono" inputmode="numeric" maxlength="7" />
          <p v-if="!digits(form.till)" class="hint bad">5 to 7 digits.</p></div>
        <div class="field span-2"><label for="mp-alert">Alert phone (optional)</label><input id="mp-alert" v-model="form.alert" class="input mono" maxlength="20" placeholder="07XXXXXXXX" />
          <p class="hint">Texted when a payment conflicts or fails.</p></div>
        <div class="field span-2"><label><input v-model="form.enabled" type="checkbox" :disabled="!stored" /> Turn M-Pesa on (testing)</label>
          <p v-if="!stored" class="hint">Save the credentials first.</p></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy || !formOk">{{ busy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'credentials'" wide title="Testing credentials" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="M-Pesa credentials" @submit.prevent="saveCredentials">
        <p class="callout span-2">From your Safaricom developer app, testing (sandbox) only. They are saved sealed and can never be shown again.</p>
        <div class="field span-2"><label for="mp-key">Consumer key</label><input id="mp-key" v-model="secret.consumer_key" class="input" type="password" maxlength="200" autocomplete="off" /></div>
        <div class="field span-2"><label for="mp-secret">Consumer secret</label><input id="mp-secret" v-model="secret.consumer_secret" class="input" type="password" maxlength="200" autocomplete="off" /></div>
        <div class="field span-2"><label for="mp-pass">Passkey</label><input id="mp-pass" v-model="secret.passkey" class="input" type="password" maxlength="200" autocomplete="off" /></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy || !secretOk">{{ busy ? 'Saving…' : 'Save credentials' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'initiator'" title="Initiator login" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="M-Pesa initiator login" @submit.prevent="saveInitiator">
        <p class="callout span-2">The initiator name and password Safaricom gave your business. They are used only to ask Safaricom whether a payment really happened. Saved sealed, never shown again.</p>
        <div class="field span-2"><label for="mp-init-name">Initiator name</label><input id="mp-init-name" v-model="initiator.name" class="input" type="text" maxlength="200" autocomplete="off" /></div>
        <div class="field span-2"><label for="mp-init-pass">Initiator password</label><input id="mp-init-pass" v-model="initiator.password" class="input" type="password" maxlength="200" autocomplete="off" /></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy || !initiatorOk">{{ busy ? 'Saving…' : 'Save initiator login' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'certificate'" title="Safaricom certificate" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="Safaricom certificate" @submit.prevent="saveCertificate">
        <p class="callout span-2">Safaricom's public certificate for this environment (testing and live use different ones). Paste the whole text, from BEGIN CERTIFICATE to END CERTIFICATE. It is used only to seal the initiator password.</p>
        <div class="field span-2"><label for="mp-cert">Certificate</label><textarea id="mp-cert" v-model="certificate" class="input mono" rows="8" maxlength="16000" autocomplete="off" spellcheck="false"></textarea></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy || !certificateOk">{{ busy ? 'Saving…' : 'Save certificate' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.actions { display: flex; flex-wrap: wrap; gap: 8px; }
.facts { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; margin: 0; }
.facts dt { font-size: .8rem; opacity: .7; }
.facts dd { margin: 2px 0 0; }
.callout { padding: 8px 10px; border-left: 3px solid var(--warning, #b7791f); background: rgba(183, 121, 31, .08); border-radius: 4px; font-size: .9rem; }
.hint.bad { color: #b3261e; }
</style>
