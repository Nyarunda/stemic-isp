<script setup lang="ts">
// Copy which plans are offered at one router to another (a second site). It only adds offers: nothing is removed
// and no router is contacted. Speeds reach the router through RADIUS, so there is nothing to copy there.
import { computed, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError, api } from '../api'
import { notify } from '../ui'

const props = defineProps<{ targetId: string; targetName: string; routers: { id: string; name: string; site: string | null; retired_at: string | null }[] }>()
const emit = defineEmits<{ close: [] }>()

type Result = { dry_run: boolean; added: { id: string; name: string }[]; already: number }
const from = ref('')
const result = ref<Result | null>(null)
const busy = ref(false)
const message = ref('')
const sources = computed(() => props.routers.filter((r) => r.id !== props.targetId && !r.retired_at))

function explain(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 400) return 'Choose a different router to copy from.'
    if (e.status === 403) return 'You do not have permission to change plan offers.'
    if (e.status === 404) return 'That router was not found.'
    if (e.status === 409) return 'A retired router cannot be used.'
  }
  return 'The action could not be completed.'
}
async function run(dry: boolean) {
  if (busy.value || !from.value) return
  busy.value = true; message.value = ''
  try {
    result.value = await api<Result>('POST', '/routers/' + props.targetId + '/copy-plans', { from_router_id: from.value, dry_run: dry })
    if (!dry) notify('success', 'updated')
  } catch (e) { message.value = explain(e) } finally { busy.value = false }
}
function pick() { result.value = null; message.value = '' }
</script>

<template>
  <AppDialog :title="'Copy plans to ' + targetName" :busy="busy" @close="emit('close')">
    <div class="stack">
      <p class="hint">Offers every plan that the chosen router offers at this router too. Plans already offered here stay. Nothing is removed, retired plans are skipped, and no router is contacted.</p>
      <p v-if="message" class="error-text" role="alert">{{ message }}</p>
      <div class="field"><label for="cp-from">Copy from</label>
        <select id="cp-from" v-model="from" class="input" @change="pick">
          <option value="" disabled>Choose a router</option>
          <option v-for="r in sources" :key="r.id" :value="r.id">{{ r.name }}{{ r.site ? ' (' + r.site + ')' : '' }}</option>
        </select></div>
      <template v-if="result">
        <p v-if="result.dry_run">Would add {{ result.added.length }} plan{{ result.added.length === 1 ? '' : 's' }}; {{ result.already }} already offered here.</p>
        <p v-else>Added {{ result.added.length }} plan{{ result.added.length === 1 ? '' : 's' }}; {{ result.already }} were already offered here.</p>
        <ul v-if="result.added.length" class="list"><li v-for="p in result.added" :key="p.id">{{ p.name }}</li></ul>
      </template>
      <div class="dialog-actions">
        <button v-if="!result || !result.dry_run" class="btn" type="button" :disabled="busy || !from" @click="run(true)">Preview</button>
        <button v-if="result && result.dry_run && result.added.length" class="btn" type="button" :disabled="busy" @click="run(false)">Copy {{ result.added.length }} plan{{ result.added.length === 1 ? '' : 's' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="emit('close')">Close</button>
      </div>
    </div>
  </AppDialog>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.list { margin: 0; padding-left: 18px; }
</style>
