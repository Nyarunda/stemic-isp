<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { api, ApiError } from '../api'
import { notify } from '../ui'
import { canPlatform } from '../session'

const props = defineProps<{ tenantId: string }>()

const balance = ref(0)
const enforced = ref(false)
const source = ref('own')
const price = ref<number | null>(null)
const note = ref('')
const platformReady = ref(false)
const add = ref<number | null>(null)
const error = ref('')
const busy = ref(false)
const canManage = computed(() => canPlatform('platform.tenants.manage'))

interface Account { balance: number; enforced: boolean; source: string; agreed_price_minor: number | null; note: string }
function apply(r: Account) {
  balance.value = r.balance
  enforced.value = r.enforced
  source.value = r.source
  price.value = r.agreed_price_minor
  note.value = r.note
}

async function load() {
  try {
    const r = await api<Account & { platform_provider_configured: boolean }>('GET', `/platform/tenants/${props.tenantId}/sms-credits`)
    apply(r)
    platformReady.value = r.platform_provider_configured
    error.value = ''
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function change(body: { add?: number; enforced?: boolean; source?: string; agreed_price_minor?: number; note?: string }) {
  busy.value = true
  error.value = ''
  try {
    const r = await api<Account>('POST', `/platform/tenants/${props.tenantId}/sms-credits`, body)
    apply(r)
    add.value = null
    notify('success', 'updated')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not change the credits'
  } finally {
    busy.value = false
  }
}

onMounted(load)
watch(() => props.tenantId, load)
</script>

<template>
  <div class="card">
    <div class="card-header">
      <h2>SMS credits</h2>
      <p class="description">When counting is on, each text sent uses one credit and the ISP stops sending at zero. Add credits after you receive payment.</p>
    </div>
    <div class="card-content">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="status-row">
        <p>Balance: <strong>{{ balance }}</strong> · Counting: <strong>{{ enforced ? 'on' : 'off' }}</strong> · Sent through: <strong>{{ source === 'platform' ? 'your provider' : 'their own provider' }}</strong></p>
        <button v-if="canManage" class="btn btn-outline btn-sm" :disabled="busy" @click="change({ enforced: !enforced })">{{ enforced ? 'Turn counting off' : 'Turn counting on' }}</button>
      </div>
      <p v-if="!platformReady" class="muted small">Your own SMS provider login is not set on this server (SMS_PLATFORM_USERNAME and SMS_PLATFORM_API_KEY), so an ISP cannot be moved onto it yet.</p>
      <div v-if="canManage" class="field-row sect">
        <div class="field"><label for="sc-source">Who sends</label>
          <select id="sc-source" class="input" :value="source" :disabled="busy" @change="change({ source: ($event.target as HTMLSelectElement).value })">
            <option value="own">The ISP's own provider</option>
            <option value="platform" :disabled="!platformReady">Your provider (they buy from you)</option>
          </select>
        </div>
      </div>
      <form v-if="canManage" class="sect" @submit.prevent="change({ agreed_price_minor: price ?? 0, note })">
        <div class="field-row">
          <div class="field"><label for="sc-price">Agreed price per text (cents)</label><input id="sc-price" v-model.number="price" class="input" type="number" min="0" max="100000" step="1" /></div>
          <div class="field"><label for="sc-note">Note</label><input id="sc-note" v-model="note" class="input" maxlength="200" /></div>
        </div>
        <div class="foot"><button class="btn btn-outline" :disabled="busy">Save agreement</button></div>
      </form>
      <form v-if="canManage" class="sect" @submit.prevent="add && change({ add })">
        <div class="inline">
          <div class="field"><label for="sc-add">Add credits</label><input id="sc-add" v-model.number="add" class="input" type="number" min="1" max="100000" step="1" /></div>
          <button class="btn" :disabled="busy || !add">Add credits</button>
        </div>
      </form>
    </div>
  </div>
</template>

<style scoped>
.sect { display:grid; gap:10px; padding-top:14px; margin-top:14px; border-top:1px solid var(--border); }
.foot { display:flex; justify-content:flex-end; gap:8px; }
.inline { display:flex; gap:8px; align-items:flex-end; }
.inline .field { flex:1; min-width:0; }
.status-row { display:flex; justify-content:space-between; align-items:center; gap:12px; flex-wrap:wrap; }
</style>
