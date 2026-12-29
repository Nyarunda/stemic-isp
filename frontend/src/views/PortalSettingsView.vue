<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api, type PortalSettings } from '../api'
import { can, session } from '../session'

const loading = ref(true)
const busy = ref(false)
const error = ref('')
const notice = ref('')
const canEdit = computed(() => can('tenant.manage'))
const form = reactive<PortalSettings>({
  display_name: '', theme: 'clean', accent_color: '#0f766e', care_phone: '', notice: '', enabled: false,
  advert_image_url: '', advert_link_url: '', advert_alt: '', pause_when_offline: true, devices_per_pass: 1,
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

onMounted(load)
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
    <p v-if="loading" class="empty">Loading…</p>
    <form v-else class="card" @submit.prevent="save">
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
</style>
