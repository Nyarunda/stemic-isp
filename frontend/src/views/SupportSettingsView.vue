<script setup lang="ts">
import { computed, onMounted, reactive, ref, watch } from 'vue'
import { api } from '../api'
import { can, session } from '../session'
import { notify } from '../ui'
import { copyText, type SupportSettings } from '../support'

// Staff switches for the public customer support page. Both are off by default.
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const info = ref<SupportSettings | null>(null)
const form = reactive({ public_enabled: false, sms_daily_budget: 0 })
const canEdit = computed(() => can('tickets.settings'))
const link = computed(() => info.value?.slug ? `${window.location.origin}/support/${info.value.slug}` : '')

async function load() {
  loading.value = true; error.value = ''
  try {
    const data = await api<SupportSettings>('GET', '/tickets/portal-settings')
    info.value = data
    form.public_enabled = data.public_enabled
    form.sms_daily_budget = data.sms_daily_budget
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally { loading.value = false }
}

async function save() {
  if (busy.value || !canEdit.value) return
  const tenantId = session.me?.active_tenant?.id
  busy.value = true; error.value = ''
  try {
    const saved = await api<SupportSettings>('PUT', '/tickets/portal-settings', {
      public_enabled: form.public_enabled, sms_daily_budget: Math.trunc(Number(form.sms_daily_budget) || 0),
    })
    if (session.me?.active_tenant?.id !== tenantId) return
    info.value = saved
    form.public_enabled = saved.public_enabled
    form.sms_daily_budget = saved.sms_daily_budget
    notify('success', 'saved')
  } catch (e) {
    if (session.me?.active_tenant?.id === tenantId) error.value = e instanceof Error ? e.message : String(e)
  } finally { busy.value = false }
}

onMounted(load)
watch(() => session.me?.active_tenant?.id, () => { void load() })
</script>

<template>
  <div v-if="can('tickets.read')" class="stack">
    <div class="page-header">
      <div>
        <h1>Customer support page</h1>
        <p class="description">A public page where customers verify their mobile number by text message, report a problem and follow its progress. It never shows other customers' information.</p>
      </div>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="loading" class="empty">Loading…</p>
    <form v-else-if="info" class="card" @submit.prevent="save">
      <div class="card-content form-grid">
        <div class="field"><label><input v-model="form.public_enabled" type="checkbox" :disabled="!canEdit" /> Customer support page is on</label></div>
        <div class="field">
          <label for="ss-budget">Verification texts per day (0 to {{ info.max_sms_daily_budget }})</label>
          <input id="ss-budget" v-model.number="form.sms_daily_budget" class="input" type="number" min="0" :max="info.max_sms_daily_budget" step="1" :disabled="!canEdit" />
          <p class="cell-secondary">Each customer needs one text to verify. These texts are counted separately from your reminders and receipts. At 0 customers cannot verify, so they cannot open requests online.</p>
        </div>
        <p v-if="!info.sms_available" class="cell-secondary" role="note">Text messaging is not enabled on this platform yet, so verification will stay unavailable.</p>
        <div v-if="canEdit" class="actions"><button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button></div>
      </div>
      <div v-if="link" class="card-content">
        <p class="cell-secondary">Page address: <span class="mono">{{ link }}</span> <button class="btn btn-ghost btn-sm" type="button" @click="copyText(link)">Copy</button></p>
        <p class="cell-secondary">The page name, care number and notice come from your hotspot portal settings.</p>
      </div>
    </form>
  </div>
</template>
