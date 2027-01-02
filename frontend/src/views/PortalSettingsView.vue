<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api, type PortalSettings } from '../api'
import { can, session } from '../session'
import { notify } from '../ui'
import TabBar from '../components/TabBar.vue'
import { useTab } from '../tabs'

const loading = ref(true)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canEdit = computed(() => can('tenant.manage'))
const form = reactive<PortalSettings>({
  display_name: '', theme: 'clean', accent_color: '#0f766e', care_phone: '', notice: '', enabled: false,
  advert_image_url: '', advert_link_url: '', advert_alt: '', pause_when_offline: true, devices_per_pass: 1, extra_device_minor: 0,
})
// Entered in shillings, kept in cents.
const extraKes = computed({
  get: () => (form.extra_device_minor ?? 0) / 100,
  set: (v: number) => { form.extra_device_minor = Math.max(0, Math.round((Number(v) || 0) * 100)) },
})
// The ISP's own address when the platform has handed one out, otherwise the address in use.
const origin = ref(window.location.origin)
const link = computed(() => `${origin.value}/portal/${session.me?.active_tenant?.slug ?? ''}`)
async function loadAddress() {
  try {
    const a = await api<{ origin: string | null }>('GET', '/address')
    if (a.origin) origin.value = a.origin
  } catch { /* keep the address in use */ }
}
const themes = [
  ['clean', 'Clean (light)'], ['dark', 'Dark'], ['sunrise', 'Sunrise'], ['forest', 'Forest'], ['classic', 'Classic blue-grey'],
] as const

async function load() {
  loading.value = true
  error.value = ''
  void loadAddress()
  try {
    Object.assign(form, await api<PortalSettings>('GET', '/portal-settings'))
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

async function save() {
  if (busy.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true
  error.value = ''
  notice.value = ''
  try {
    const saved = await api<PortalSettings>('PUT', '/portal-settings', { ...form })
    if (session.me?.active_tenant?.id !== tenantId) return
    Object.assign(form, saved)
    notice.value = saved.enabled ? 'Saved. The hotspot page is on.' : 'Saved. The hotspot page is off.'
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

// Free trial: one short session per device, granted when the hotspot login page sends the user name and password "trial".
type Trial = { enabled: boolean; minutes: number; up_kbps: number; down_kbps: number; daily_cap: number }
const trial = reactive<Trial>({ enabled: false, minutes: 10, up_kbps: 512, down_kbps: 512, daily_cap: 200 })
const trialBusy = ref(false)
const trialError = ref('')
const tabList = [{ key: 'page', label: 'Portal page' }, { key: 'trial', label: 'Free trial' }, { key: 'remember', label: 'Remembered devices' }, { key: 'router', label: 'Router login page' }]
const { tab, setTab } = useTab(() => tabList.map((t) => t.key))
async function loadTrial() {
  try { Object.assign(trial, await api<Trial>('GET', '/hotspot-trial')) } catch { /* shown as off */ }
}
async function saveTrial() {
  if (trialBusy.value) return
  trialBusy.value = true
  trialError.value = ''
  try {
    Object.assign(trial, await api<Trial>('PUT', '/hotspot-trial', { ...trial }))
    notify('success', 'saved')
  } catch (e) {
    trialError.value = e instanceof Error ? e.message : 'Could not save the trial settings'
  } finally {
    trialBusy.value = false
  }
}
// Remembered devices: a guest's device reconnects to a pass that still has time, without the code.
type Remember = { enabled: boolean; days: number; remembered: number }
const remember = reactive<Remember>({ enabled: false, days: 30, remembered: 0 })
const rememberBusy = ref(false)
const rememberError = ref('')
async function loadRemember() {
  try { Object.assign(remember, await api<Remember>('GET', '/hotspot-remember')) } catch { /* shown as off */ }
}
async function saveRemember() {
  if (rememberBusy.value) return
  rememberBusy.value = true
  rememberError.value = ''
  try {
    Object.assign(remember, await api<Remember>('PUT', '/hotspot-remember', { enabled: remember.enabled, days: remember.days }))
    notify('success', 'saved')
  } catch (e) {
    rememberError.value = e instanceof Error ? e.message : 'Could not save these settings'
  } finally {
    rememberBusy.value = false
  }
}
async function forgetAll() {
  if (rememberBusy.value || !window.confirm('Forget every remembered device? Guests will enter their pass code again.')) return
  rememberBusy.value = true
  rememberError.value = ''
  try {
    Object.assign(remember, await api<Remember>('POST', '/hotspot-remember/forget-all', {}))
    notify('success', 'updated')
  } catch (e) {
    rememberError.value = e instanceof Error ? e.message : 'Could not forget the devices'
  } finally {
    rememberBusy.value = false
  }
}
// Router login page: built from the settings above for the owner to look at and download. Nothing is sent to a router.
type LoginPage = { filename: string; html: string; trial_enabled: boolean; remember_enabled: boolean; has_pay_link: boolean }
const loginPage = ref<LoginPage | null>(null)
const loginBusy = ref(false)
const loginError = ref('')
async function loadLoginPage() {
  if (loginBusy.value) return
  loginBusy.value = true
  loginError.value = ''
  try {
    loginPage.value = await api<LoginPage>('GET', '/hotspot-login-page')
  } catch {
    loginPage.value = null
    loginError.value = 'The login page could not be made. Check the name, colour, notice and phone number on the Portal page tab; a notice or name cannot contain the $ sign.'
  } finally {
    loginBusy.value = false
  }
}
// The router fills its own $(...) words in. For the preview only, they get harmless stand-ins.
const previewHtml = computed(() => (loginPage.value?.html ?? '')
  .replace(/\$\(if error\)[\s\S]*?\$\(endif\)/g, '')
  .replace(/\$\(link-login-only\)|\$\(link-orig\)/g, '#')
  .replace(/\$\(mac\)/g, 'AA:BB:CC:00:11:22'))
function downloadLoginPage() {
  if (!loginPage.value) return
  const url = URL.createObjectURL(new Blob([loginPage.value.html], { type: 'text/html' }))
  const link = document.createElement('a')
  link.href = url
  link.download = loginPage.value.filename
  link.click()
  URL.revokeObjectURL(url)
}
watch(tab, (value) => { if (value === 'router' && can('tenant.manage')) void loadLoginPage() })
onMounted(() => { void load(); if (can('tenant.manage')) { void loadTrial(); void loadRemember(); if (tab.value === 'router') void loadLoginPage() } })
watch(() => session.me?.active_tenant?.id, () => { notice.value = ''; void load() })
</script>

<template>
  <div class="stack">
    <div class="page-header">
      <div>
        <h1>Hotspot portal</h1>
        <p class="description">The page customers see when they join your WiFi: your timed passes and a way to pay. Passes come from your hotspot plans. Turning a pass on at the router is a separate step.</p>
      </div>
    </div>
    <p v-if="notice" class="notice" role="status">{{ notice }}</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <TabBar :tabs="tabList" :model-value="tab" label="Portal sections" @update:model-value="setTab" />
    <form v-if="tab === 'trial'" class="card" @submit.prevent="saveTrial">
      <div class="card-content form-grid">
        <p class="cell-secondary span-2">A guest gets one free trial per device, ever, at the speed and length below. It starts when your hotspot login page sends the user name and password <span class="mono">trial</span>. Trials need the voucher key, which is created for you when you turn trials on.</p>
        <div class="field span-2"><label><input v-model="trial.enabled" type="checkbox" :disabled="!canEdit" /> Free trial is on</label></div>
        <div class="field"><label for="t-min">Length (2 to 30 minutes)</label><input id="t-min" v-model.number="trial.minutes" class="input" type="number" min="2" max="30" :disabled="!canEdit" /></div>
        <div class="field"><label for="t-cap">New trials per day (0 to 5000)</label><input id="t-cap" v-model.number="trial.daily_cap" class="input" type="number" min="0" max="5000" :disabled="!canEdit" />
          <p class="muted">Stops one person with many changing addresses from draining free time. At 0 nobody gets a new trial.</p></div>
        <div class="field"><label for="t-up">Upload speed (kbps, 64 to 10000)</label><input id="t-up" v-model.number="trial.up_kbps" class="input" type="number" min="64" max="10000" :disabled="!canEdit" /></div>
        <div class="field"><label for="t-down">Download speed (kbps, 64 to 10000)</label><input id="t-down" v-model.number="trial.down_kbps" class="input" type="number" min="64" max="10000" :disabled="!canEdit" /></div>
        <p v-if="trialError" class="error-text span-2" role="alert">{{ trialError }}</p>
        <div v-if="canEdit" class="actions"><button class="btn" type="submit" :disabled="trialBusy">{{ trialBusy ? 'Saving…' : 'Save' }}</button></div>
      </div>
    </form>
    <form v-if="tab === 'remember'" class="card" @submit.prevent="saveRemember">
      <div class="card-content form-grid">
        <p class="cell-secondary span-2">When a guest logs in with a pass code, their device can be remembered so it reconnects to the same pass without the code, <strong>only while the pass still has time</strong>. A remembered device never gets time back. Only a coded identifier of the device is kept, never its address. Your router's login page must log in by device address for reconnects to work.</p>
        <div class="field span-2"><label><input v-model="remember.enabled" type="checkbox" :disabled="!canEdit" /> Remember devices</label></div>
        <div class="field"><label for="r-days">Remember for (days, 1 to 90)</label><input id="r-days" v-model.number="remember.days" class="input" type="number" min="1" max="90" :disabled="!canEdit" />
          <p class="muted">After this many days from the last pass login, the guest enters a code again.</p></div>
        <div class="field"><label>Remembered right now</label><p>{{ remember.remembered }}</p></div>
        <p v-if="rememberError" class="error-text span-2" role="alert">{{ rememberError }}</p>
        <div v-if="canEdit" class="actions">
          <button class="btn" type="submit" :disabled="rememberBusy">{{ rememberBusy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="rememberBusy || !remember.remembered" @click="forgetAll">Forget all devices</button>
        </div>
      </div>
    </form>
    <div v-if="tab === 'router'" class="card">
      <div class="card-content form-grid">
        <p class="cell-secondary span-2">This is the login page your guests see on the router, made from your Portal page settings. Stemic does not put it on the router for you yet: download the file and upload it to the router yourself (Files, then the hotspot folder, replacing <span class="mono">login.html</span>). Keep a copy of the old file first.</p>
        <p v-if="loginBusy" class="empty span-2">Making the page…</p>
        <p v-if="loginError" class="error-text span-2" role="alert">{{ loginError }}</p>
        <template v-if="loginPage">
          <p class="muted span-2">Free trial button: {{ loginPage.trial_enabled ? 'included' : 'not included (off)' }}. Reconnect button: {{ loginPage.remember_enabled ? 'included' : 'not included (off)' }}. Buy-a-pass link: {{ loginPage.has_pay_link ? 'included' : 'not included until your ISP has a web address' }}.</p>
          <iframe class="login-preview span-2" title="Login page preview" sandbox="" :srcdoc="previewHtml"></iframe>
          <div class="actions">
            <button class="btn" type="button" @click="downloadLoginPage">Download {{ loginPage.filename }}</button>
            <button class="btn btn-outline" type="button" :disabled="loginBusy" @click="loadLoginPage">Refresh preview</button>
          </div>
        </template>
      </div>
    </div>
    <p v-if="loading && tab === 'page'" class="empty">Loading…</p>
    <form v-else-if="tab === 'page'" class="card" @submit.prevent="save">
      <div class="card-content form-grid">
        <div class="field"><label for="s-name">Name shown to customers</label><input id="s-name" v-model="form.display_name" class="input" maxlength="60" :disabled="!canEdit" required /></div>
        <div class="field">
          <label for="s-theme">Look</label>
          <select id="s-theme" v-model="form.theme" class="input" :disabled="!canEdit">
            <option v-for="t in themes" :key="t[0]" :value="t[0]">{{ t[1] }}</option>
          </select>
        </div>
        <div class="field"><label for="s-colour">Accent colour</label><input id="s-colour" v-model="form.accent_color" class="input" type="color" :disabled="!canEdit" /></div>
        <div class="field"><label for="s-care">Customer care number</label><input id="s-care" v-model="form.care_phone" class="input" maxlength="20" :disabled="!canEdit" /></div>
        <div class="field span-2"><label for="s-adimg">Advert picture address (https, optional)</label><input id="s-adimg" v-model="form.advert_image_url" class="input mono" maxlength="300" placeholder="https://example.com/offer.jpg" autocapitalize="none" autocomplete="off" :disabled="!canEdit" /></div>
        <div class="field"><label for="s-adlink">Where it leads (https, optional)</label><input id="s-adlink" v-model="form.advert_link_url" class="input mono" maxlength="300" placeholder="https://example.com" autocapitalize="none" autocomplete="off" :disabled="!canEdit" /></div>
        <div class="field"><label for="s-adalt">Picture description</label><input id="s-adalt" v-model="form.advert_alt" class="input" maxlength="80" :disabled="!canEdit" /></div>
        <div class="field"><label for="s-notice">Notice (optional, up to 280 characters)</label><textarea id="s-notice" v-model="form.notice" class="input" maxlength="280" rows="3" :disabled="!canEdit" /></div>
        <div class="field"><label><input v-model="form.enabled" type="checkbox" :disabled="!canEdit" /> Hotspot page is on</label></div>
        <div class="field"><label for="p-devices">Devices per pass</label>
          <select id="p-devices" v-model.number="form.devices_per_pass" class="input" :disabled="!canEdit"><option v-for="n in 5" :key="n" :value="n">{{ n }}</option></select>
          <p class="muted">All devices share the pass's time. The first login starts the clock.</p>
        </div>
        <div class="field"><label for="p-extra">Price of each extra device (KES)</label>
          <input id="p-extra" v-model.number="extraKes" class="input" type="number" min="0" max="1000000" step="1" :disabled="!canEdit" />
          <p class="muted">0 lets every pass use the limit above at no extra cost. Above 0, the pass price covers one device and buyers pick how many they need, up to the limit.</p>
        </div>
        <div class="field"><label><input v-model="form.pause_when_offline" type="checkbox" :disabled="!canEdit" /> Pause new purchases while the network is down</label></div>
        <div v-if="canEdit" class="actions"><button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button></div>
      </div>
      <div class="card-content"><p class="cell-secondary">Page address: <span class="mono">{{ link }}</span></p></div>
    </form>
  </div>
</template>

<style scoped>
.actions { display: flex; gap: 8px; align-items: center; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.login-preview { width: 100%; height: 480px; border: 1px solid var(--border, #d0d5db); border-radius: 8px; background: #fff; }
</style>
