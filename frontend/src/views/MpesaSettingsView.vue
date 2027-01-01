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
  credentials: { sandbox: boolean; production: boolean }
}

const settings = ref<Settings | null>(null)
const loading = ref(true)
const busy = ref(false)
const dialog = ref<'settings' | 'credentials' | null>(null)
const form = reactive({ enabled: false, paybill: '', till: '', alert: '' })
const secret = reactive({ consumer_key: '', consumer_secret: '', passkey: '' })

const isOwner = computed(() => session.me?.active_tenant?.role === 'owner')
const stored = computed(() => (settings.value ? settings.value.credentials[settings.value.environment] : false))
const digits = (v: string) => v === '' || /^\d{5,7}$/.test(v.trim())
const formOk = computed(() => digits(form.paybill) && digits(form.till) && (!form.enabled || form.paybill.trim() !== '' || form.till.trim() !== ''))
const secretOk = computed(() => [secret.consumer_key, secret.consumer_secret, secret.passkey].every((v) => /^\S{1,200}$/.test(v.trim())))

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
onMounted(load)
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
        </dl>
      </div>
      <div v-if="isOwner" class="card-content actions">
        <button class="btn" type="button" :disabled="busy" @click="dialog = 'credentials'">{{ stored ? 'Replace credentials' : 'Save credentials' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="openSettings">Edit settings</button>
      </div>
      <p v-else class="card-content hint">Ask the owner of this ISP to change these.</p>
    </div>
    <p v-else-if="loading" class="hint">Loading…</p>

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
