<script setup lang="ts">
// Repair hotspot / change hotspot IP. Preview first, then approve. Nothing is sent to the router from here:
// approving only marks a preview ready, and applying stays switched off until the lab security review.
import { computed, onMounted, reactive, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError, api, formatTime } from '../api'
import { notify } from '../ui'

const props = defineProps<{ routerId: string; routerName: string }>()
const emit = defineEmits<{ close: [] }>()

type Item = { piece: string; action: string; disconnects_guests: boolean }
type Run = {
  id: string; kind: string; status: string
  wanted: Record<string, string>
  plan: { items: Item[]; blockers: string[] }
  previous_values: {
    pools: { name: string; first: string; last: string }[]
    profiles: { name: string; pool: string | null }[]
    addresses: { interface: string; network: string; address: string }[]
    dhcp_networks: string[]
    dhcp_servers: { interface: string; pool: string }[]
    hotspot_servers: { name: string; interface: string; profile: string }[]
    nat_rules: { tag: string | null; network: string }[]
  }
  guests_online: number; disconnects_guests: boolean; blocked: boolean
  created_at: string; approved_at: string | null; cancelled_at: string | null; seconds_left: number
}

const base = '/routers/' + props.routerId + '/hotspot-changes'
const busy = ref(false)
const message = ref('')
const runs = ref<Run[]>([])
const current = ref<Run | null>(null)
const acceptDisconnect = ref(false)
const script = ref('')
const form = reactive({
  kind: 'repair', interface: '', server: '', profile: '', pool: '',
  network: '', gateway: '', pool_first: '', pool_last: '',
})

const PIECES: Record<string, string> = {
  Pool: 'Guest address pool', Profile: 'Hotspot profile', Address: 'Router address on the hotspot',
  DhcpNetwork: 'DHCP network', DhcpServer: 'DHCP server', HotspotServer: 'Hotspot server', Nat: 'Internet sharing (NAT) rule',
}
const ACTIONS: Record<string, string> = { Add: 'Add', Change: 'Change' }
const STATUS: Record<string, string> = { previewed: 'Waiting for approval', approved: 'Approved, not applied', cancelled: 'Cancelled' }

// Fixed wording for each failure; the server's own text is never shown.
function explain(e: unknown): string {
  if (e instanceof ApiError) {
    if (e.status === 400) return 'Check the names and addresses. Names use letters, digits and . _ - only; addresses must be valid.'
    if (e.status === 403) return 'Only an owner can do this.'
    if (e.status === 409) return 'Nothing was changed. The router cannot be read yet, there is nothing to change, the preview is out of date, writes are off for this router, or it was already used.'
    if (e.status === 404) return 'That router or preview was not found.'
  }
  return 'The action could not be completed.'
}

const canApprove = computed(() => current.value?.status === 'previewed' && !current.value.blocked && current.value.seconds_left > 0)
const minutesLeft = computed(() => Math.ceil((current.value?.seconds_left ?? 0) / 60))

async function loadRuns() {
  try { runs.value = await api<Run[]>('GET', base) } catch { /* the toast already says it */ }
}
async function preview() {
  if (busy.value) return
  busy.value = true; message.value = ''; acceptDisconnect.value = false; script.value = ''
  try {
    const { kind, ...wanted } = form
    if (kind === 'new_script') {
      // Text only: nothing is read from or sent to the router.
      const r = await api<{ text: string }>('POST', '/routers/' + props.routerId + '/hotspot-setup-script', wanted)
      script.value = r.text; current.value = null
      return
    }
    current.value = await api<Run>('POST', base, { kind, wanted })
    notify('success', 'created')
    await loadRuns()
  } catch (e) { message.value = explain(e) } finally { busy.value = false }
}
async function copyScript() {
  try { await navigator.clipboard.writeText(script.value); notify('success', 'copied') } catch { message.value = 'Copy failed. Select the text and copy it by hand.' }
}
function downloadScript() {
  const url = URL.createObjectURL(new Blob([script.value], { type: 'text/plain' }))
  const a = document.createElement('a'); a.href = url; a.download = 'hotspot-setup.rsc'; a.click(); URL.revokeObjectURL(url)
}
async function approve() {
  if (busy.value || !current.value) return
  busy.value = true; message.value = ''
  try {
    current.value = await api<Run>('POST', base + '/' + current.value.id + '/approve', { accept_disconnect: acceptDisconnect.value })
    notify('success', 'updated')
    await loadRuns()
  } catch (e) { message.value = explain(e); await refreshCurrent() } finally { busy.value = false }
}
async function cancel() {
  if (busy.value || !current.value) return
  busy.value = true; message.value = ''
  try {
    current.value = await api<Run>('POST', base + '/' + current.value.id + '/cancel', {})
    notify('success', 'updated')
    await loadRuns()
  } catch (e) { message.value = explain(e); await refreshCurrent() } finally { busy.value = false }
}
async function refreshCurrent() {
  if (!current.value) return
  try { current.value = await api<Run>('GET', base + '/' + current.value.id) } catch { /* ignore */ }
}
async function open(run: Run) { current.value = run; acceptDisconnect.value = false; message.value = ''; await refreshCurrent() }
onMounted(loadRuns)
</script>

<template>
  <AppDialog wide :title="'Hotspot repair and IP change: ' + routerName" :busy="busy" @close="emit('close')">
    <div class="stack">
      <p class="hint">Stemic reads the hotspot, shows what would change and waits for your approval. Nothing is sent to the router from here yet: applying stays off until the security review is done. Needs an owner who has signed in with a code (MFA).</p>
      <p v-if="message" class="error-text" role="alert">{{ message }}</p>

      <form class="dialog-form" aria-label="Hotspot setup wanted" @submit.prevent="preview">
        <div class="field"><label for="hc-kind">What to do</label>
          <select id="hc-kind" v-model="form.kind" class="input">
            <option value="repair">Repair: add what is missing, fix what disagrees</option>
            <option value="change_ip">Change hotspot IP range</option>
            <option value="new_script">New hotspot: show a script to paste by hand</option>
          </select></div>
        <div class="field"><label for="hc-if">Hotspot interface</label><input id="hc-if" v-model="form.interface" class="input" maxlength="64" required /></div>
        <div class="field"><label for="hc-srv">Hotspot server name</label><input id="hc-srv" v-model="form.server" class="input" maxlength="64" required /></div>
        <div class="field"><label for="hc-prof">Hotspot profile name</label><input id="hc-prof" v-model="form.profile" class="input" maxlength="64" required /></div>
        <div class="field"><label for="hc-pool">Address pool name</label><input id="hc-pool" v-model="form.pool" class="input" maxlength="64" required /></div>
        <div class="field"><label for="hc-net">Network</label><input id="hc-net" v-model="form.network" class="input mono" placeholder="10.5.50.0/24" required /></div>
        <div class="field"><label for="hc-gw">Router address</label><input id="hc-gw" v-model="form.gateway" class="input mono" placeholder="10.5.50.1" required /></div>
        <div class="field"><label for="hc-first">Pool first address</label><input id="hc-first" v-model="form.pool_first" class="input mono" required /></div>
        <div class="field"><label for="hc-last">Pool last address</label><input id="hc-last" v-model="form.pool_last" class="input mono" required /></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Working…' : form.kind === 'new_script' ? 'Show script' : 'Preview changes' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="emit('close')">Close</button>
        </div>
      </form>

      <section v-if="script" class="stack" aria-label="Setup script">
        <p class="hint">Text only: nothing was sent to the router. Back up the router first, read every line, then paste it yourself. No password or secret is in it.</p>
        <textarea class="input mono" rows="18" readonly :value="script" aria-label="Setup script text"></textarea>
        <div class="dialog-actions">
          <button class="btn" type="button" @click="copyScript">Copy</button>
          <button class="btn btn-outline" type="button" @click="downloadScript">Download .rsc</button>
        </div>
      </section>

      <section v-if="current" class="stack" aria-label="Preview">
        <h3>Preview: {{ current.kind === 'repair' ? 'repair' : 'change IP range' }}
          <span class="badge" :class="current.status === 'approved' ? 'badge-warning' : 'badge-outline'">{{ STATUS[current.status] }}</span></h3>
        <p>{{ current.guests_online }} guest{{ current.guests_online === 1 ? '' : 's' }} online.
          <strong v-if="current.disconnects_guests">This plan disconnects them.</strong></p>
        <p v-if="current.status === 'previewed'" class="hint">{{ current.seconds_left > 0 ? 'This preview can be approved for about ' + minutesLeft + ' more minute(s).' : 'This preview has expired. Make a new one.' }}</p>
        <ul v-if="current.plan.blockers.length" class="blockers">
          <li v-for="b in current.plan.blockers" :key="b" class="error-text">Blocked: {{ b }}</li>
        </ul>
        <div class="table-wrap">
          <table>
            <thead><tr><th>Step</th><th>Change</th><th>Drops guests</th></tr></thead>
            <tbody>
              <tr v-for="(i, n) in current.plan.items" :key="n">
                <td>{{ PIECES[i.piece] ?? i.piece }}</td><td>{{ ACTIONS[i.action] ?? i.action }}</td><td>{{ i.disconnects_guests ? 'Yes' : 'No' }}</td>
              </tr>
            </tbody>
          </table>
        </div>
        <p class="hint">Nothing is ever removed by a repair. There is no automatic undo: the values below are what the router had, so a person can restore them by hand.</p>
        <details>
          <summary>What the router had before</summary>
          <ul class="before">
            <li v-for="p in current.previous_values.pools" :key="'p' + p.name">Pool {{ p.name }}: {{ p.first }} to {{ p.last }}</li>
            <li v-for="p in current.previous_values.profiles" :key="'f' + p.name">Profile {{ p.name }}: pool {{ p.pool ?? 'none' }}</li>
            <li v-for="a in current.previous_values.addresses" :key="'a' + a.interface + a.address">Address on {{ a.interface }}: {{ a.address }} (network {{ a.network }})</li>
            <li v-for="n in current.previous_values.dhcp_networks" :key="'n' + n">DHCP network {{ n }}</li>
            <li v-for="d in current.previous_values.dhcp_servers" :key="'d' + d.interface">DHCP server on {{ d.interface }}: pool {{ d.pool }}</li>
            <li v-for="h in current.previous_values.hotspot_servers" :key="'h' + h.name">Hotspot server {{ h.name }} on {{ h.interface }}, profile {{ h.profile }}</li>
            <li v-for="(r, n) in current.previous_values.nat_rules" :key="'r' + n">NAT rule for {{ r.network }}{{ r.tag ? ' (' + r.tag + ')' : ' (not made by Stemic)' }}</li>
          </ul>
        </details>
        <label v-if="current.status === 'previewed' && current.disconnects_guests" class="check">
          <input v-model="acceptDisconnect" type="checkbox" /> I understand online guests will be disconnected.
        </label>
        <div v-if="current.status === 'previewed'" class="dialog-actions">
          <button class="btn" type="button" :disabled="busy || !canApprove || (current.disconnects_guests && !acceptDisconnect)" @click="approve">Approve</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="cancel">Cancel this preview</button>
        </div>
        <p v-if="current.status === 'approved'" class="hint">Approved {{ current.approved_at ? formatTime(current.approved_at) : '' }}. Applying to the router is switched off until the security review is finished.</p>
      </section>

      <section v-if="runs.length" class="stack" aria-label="Earlier previews">
        <h3>Earlier previews</h3>
        <div class="table-wrap">
          <table>
            <thead><tr><th>When</th><th>What</th><th>Status</th><th></th></tr></thead>
            <tbody>
              <tr v-for="r in runs" :key="r.id">
                <td>{{ formatTime(r.created_at) }}</td>
                <td>{{ r.kind === 'repair' ? 'Repair' : 'Change IP range' }}</td>
                <td>{{ STATUS[r.status] }}</td>
                <td><button class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="open(r)">View</button></td>
              </tr>
            </tbody>
          </table>
        </div>
      </section>
    </div>
  </AppDialog>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.before { margin: 6px 0 0 18px; padding: 0; }
.blockers { margin: 0; padding-left: 18px; }
.check { display: flex; gap: 8px; align-items: center; }
</style>
