<script setup lang="ts">
import { computed, onMounted, ref, watch } from 'vue'
import { api, ApiError } from '../api'
import { notify } from '../ui'
import { canPlatform } from '../session'

const props = defineProps<{ tenantId: string }>()

const balance = ref(0)
const enforced = ref(false)
const add = ref<number | null>(null)
const error = ref('')
const busy = ref(false)
const canManage = computed(() => canPlatform('platform.tenants.manage'))

async function load() {
  try {
    const r = await api<{ balance: number; enforced: boolean }>('GET', `/platform/tenants/${props.tenantId}/sms-credits`)
    balance.value = r.balance
    enforced.value = r.enforced
    error.value = ''
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  }
}

async function change(body: { add?: number; enforced?: boolean }) {
  busy.value = true
  error.value = ''
  try {
    const r = await api<{ balance: number; enforced: boolean }>('POST', `/platform/tenants/${props.tenantId}/sms-credits`, body)
    balance.value = r.balance
    enforced.value = r.enforced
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
      <p>Balance: <strong>{{ balance }}</strong> · Counting: <strong>{{ enforced ? 'on' : 'off' }}</strong></p>
      <form v-if="canManage" class="stack" @submit.prevent="add && change({ add })">
        <div class="field"><label for="sc-add">Add credits</label><input id="sc-add" v-model.number="add" class="input" type="number" min="1" max="100000" step="1" /></div>
        <button class="btn" :disabled="busy || !add">Add</button>
      </form>
      <button v-if="canManage" class="btn btn-outline" :disabled="busy" @click="change({ enforced: !enforced })">
        {{ enforced ? 'Turn counting off' : 'Turn counting on' }}
      </button>
    </div>
  </div>
</template>
