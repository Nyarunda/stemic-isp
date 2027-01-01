<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { api } from '../api'
import type { Plan } from '../api'
import { notify } from '../ui'

// A dry run for one router. Everything here is a simulation made from the text and from what Stemic already holds:
// nothing is sent to the router, nothing is created, and nothing is checked on the router. Applying from Stemic does not exist.
const props = defineProps<{ routerId: string; routerName: string }>()
defineEmits<{ close: [] }>()

type Kind = 'hotspot' | 'pppoe' | 'wireguard_peer' | 'radius' | 'api_ssl' | 'bandwidth_profile'
interface Gate { key: string; label: string; open: boolean; status: string }
interface Result {
  kind: string; router: string; simulated: boolean; verified_against_router: boolean; checks_passed: boolean
  checks: { label: string; ok: boolean; detail: string }[]
  steps: { title: string; expect: string }[]
  outcome: { commands: number; read_only: number; would_change: number; note: string }
  script: string; secrets_included: boolean; gates: Gate[]
  apply: { available: boolean; reason: string }
}

const labels: Record<Kind, string> = {
  hotspot: 'Hotspot setup', pppoe: 'PPPoE provisioning', wireguard_peer: 'WireGuard peer',
  radius: 'RADIUS configuration', api_ssl: 'Certificate and secure API', bandwidth_profile: 'Bandwidth profile',
}
const kind = ref<Kind>('api_ssl')
const plans = ref<Plan[]>([])
const planId = ref('')
const allowedFrom = ref('100.96.0.0/16')
const radiusAddress = ref('')
const wanted = reactive({
  interface: 'bridge-hs', server: 'hs1', profile: 'hs-profile', pool: 'hs-pool',
  network: '10.5.50.0/24', gateway: '10.5.50.1', pool_first: '10.5.50.10', pool_last: '10.5.50.250',
})
const result = ref<Result | null>(null)
const busy = ref(false)
const message = ref('')

const needsPlan = computed(() => kind.value === 'pppoe' || kind.value === 'bandwidth_profile')
const usablePlans = computed(() => plans.value.filter((p) => !p.retired_at && (kind.value !== 'pppoe' || p.kind === 'pppoe')))

onMounted(async () => {
  try { plans.value = await api<Plan[]>('GET', '/plans') } catch { /* the plan list stays empty */ }
})

async function run() {
  if (busy.value) return
  if (needsPlan.value && !planId.value) { message.value = 'Choose a plan.'; return }
  busy.value = true; message.value = ''; result.value = null
  try {
    const body: Record<string, unknown> = { kind: kind.value }
    if (needsPlan.value) body.plan_id = planId.value
    if (kind.value === 'hotspot') body.wanted = { ...wanted }
    if (kind.value === 'api_ssl') body.allowed_from = allowedFrom.value.trim()
    if (kind.value === 'radius' && radiusAddress.value.trim()) body.radius_address = radiusAddress.value.trim()
    result.value = await api<Result>('POST', '/routers/' + props.routerId + '/setup-preview', body)
  } catch {
    message.value = 'The preview could not be built. Check the values and try again.'
  } finally { busy.value = false }
}
async function copy() {
  if (!result.value) return
  try { await navigator.clipboard.writeText(result.value.script); notify('success', 'copied') } catch { message.value = 'Copy failed. Select the text and copy it by hand.' }
}
function download() {
  if (!result.value) return
  const url = URL.createObjectURL(new Blob([result.value.script], { type: 'text/plain' }))
  const a = document.createElement('a')
  a.href = url; a.download = 'stemic-' + result.value.kind + '.rsc'; a.click()
  URL.revokeObjectURL(url)
}
</script>

<template>
  <AppDialog wide :title="'Preview setup: ' + routerName" :busy="busy" @close="$emit('close')">
    <div class="stack">
      <p class="callout">A dry run. Stemic builds the text and checks it against what it already knows. It connects to nothing, creates nothing and cannot apply anything to the router. You paste the text yourself.</p>
      <form class="dialog-form" aria-label="Preview" @submit.prevent="run">
        <div class="field"><label for="pv-kind">What to preview</label>
          <select id="pv-kind" v-model="kind" class="input">
            <option v-for="(label, k) in labels" :key="k" :value="k">{{ label }}</option>
          </select></div>
        <div v-if="needsPlan" class="field"><label for="pv-plan">Plan</label>
          <select id="pv-plan" v-model="planId" class="input">
            <option value="">Choose a plan</option>
            <option v-for="p in usablePlans" :key="p.id" :value="p.id">{{ p.name }}</option>
          </select></div>
        <div v-if="kind === 'api_ssl'" class="field"><label for="pv-net">Network allowed to reach the secure API</label>
          <input id="pv-net" v-model="allowedFrom" class="input mono" maxlength="32" /></div>
        <div v-if="kind === 'radius'" class="field"><label for="pv-rad">Where the router reaches RADIUS</label>
          <input id="pv-rad" v-model="radiusAddress" class="input mono" maxlength="64" placeholder="100.96.0.1" /></div>
        <template v-if="kind === 'hotspot'">
          <div class="field"><label for="pv-if">Interface</label><input id="pv-if" v-model="wanted.interface" class="input mono" maxlength="64" /></div>
          <div class="field"><label for="pv-sv">Hotspot name</label><input id="pv-sv" v-model="wanted.server" class="input mono" maxlength="64" /></div>
          <div class="field"><label for="pv-pr">Profile</label><input id="pv-pr" v-model="wanted.profile" class="input mono" maxlength="64" /></div>
          <div class="field"><label for="pv-po">Address pool</label><input id="pv-po" v-model="wanted.pool" class="input mono" maxlength="64" /></div>
          <div class="field"><label for="pv-nw">Network</label><input id="pv-nw" v-model="wanted.network" class="input mono" maxlength="32" /></div>
          <div class="field"><label for="pv-gw">Gateway</label><input id="pv-gw" v-model="wanted.gateway" class="input mono" maxlength="15" /></div>
          <div class="field"><label for="pv-pf">First address</label><input id="pv-pf" v-model="wanted.pool_first" class="input mono" maxlength="15" /></div>
          <div class="field"><label for="pv-pl">Last address</label><input id="pv-pl" v-model="wanted.pool_last" class="input mono" maxlength="15" /></div>
        </template>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Working…' : 'Run dry run' }}</button>
        </div>
      </form>
      <p v-if="message" class="error-text" role="alert">{{ message }}</p>

      <section v-if="result" class="stack" aria-label="Dry run result">
        <p><span class="badge badge-outline">Simulated</span> <span class="badge badge-outline">Not checked on the router</span>
          <span class="badge" :class="result.checks_passed ? 'badge-success' : 'badge-warning'">{{ result.checks_passed ? 'Local checks passed' : 'Local checks need attention' }}</span></p>
        <p class="hint">{{ result.outcome.commands }} commands would run ({{ result.outcome.would_change }} change something, {{ result.outcome.read_only }} only read). {{ result.outcome.note }}</p>

        <h3>Checks against what Stemic holds</h3>
        <ul class="plain">
          <li v-for="c in result.checks" :key="c.label"><strong>{{ c.ok ? 'OK' : 'Needs attention' }}:</strong> {{ c.label }}. <span class="hint">{{ c.detail }}</span></li>
        </ul>

        <h3>Steps and what you should see</h3>
        <ol class="plain">
          <li v-for="s in result.steps" :key="s.title"><strong>{{ s.title }}.</strong> <span class="hint">Expected: {{ s.expect }}</span></li>
        </ol>

        <h3>Text to paste</h3>
        <p class="hint">No password, shared secret or private key is in this text. Secrets are typed on the router, so there is nothing to reveal here.</p>
        <textarea class="input mono" rows="14" readonly :value="result.script" aria-label="Script text"></textarea>
        <div class="dialog-actions">
          <button class="btn" type="button" @click="copy">Copy</button>
          <button class="btn btn-outline" type="button" @click="download">Download .rsc</button>
        </div>

        <h3>Before Stemic could ever apply this</h3>
        <ul class="plain">
          <li v-for="g in result.gates" :key="g.key"><strong>{{ g.open ? 'Open' : 'Closed' }}:</strong> {{ g.label }}. <span class="hint">{{ g.status }}</span></li>
        </ul>
        <div class="dialog-actions">
          <button class="btn" type="button" disabled :title="result.apply.reason">Apply from Stemic</button>
          <span class="hint">{{ result.apply.reason }}</span>
        </div>
      </section>
    </div>
  </AppDialog>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.callout { padding: 8px 10px; border-left: 3px solid var(--warning, #b7791f); background: rgba(183, 121, 31, .08); border-radius: 4px; font-size: .9rem; }
.plain { margin: 0; padding-left: 1.2rem; display: flex; flex-direction: column; gap: 4px; }
h3 { margin: 6px 0 0; font-size: .95rem; }
</style>
