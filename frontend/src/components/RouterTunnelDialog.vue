<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { api } from '../api'
import { notify } from '../ui'

// The router's WireGuard public key and the tunnel address Stemic gives it. This only records the wish in Stemic.
// It does not add anything to the server's tunnel and does not contact the router.
const props = defineProps<{ routerId: string; routerName: string }>()
defineEmits<{ close: [] }>()

type Peer = { id: string; public_key: string; tunnel_ip: string; created_at: string }
type PeerState = { desired_peer: Peer | null; applied: boolean }

const state = ref<PeerState | null>(null)
const key = ref('')
const busy = ref(false)
const loading = ref(true)
const message = ref('')

// Same shape the server accepts: 44 base64 characters ending in one "=".
const keyOk = computed(() => /^[A-Za-z0-9+/]{43}=$/.test(key.value.trim()))
const peer = computed(() => state.value?.desired_peer ?? null)

async function load() {
  loading.value = true
  try {
    state.value = await api<PeerState>('GET', '/routers/' + props.routerId + '/wireguard')
  } catch {
    message.value = 'Could not load the tunnel details.'
  } finally {
    loading.value = false
  }
}
async function save() {
  if (busy.value || !keyOk.value) return
  busy.value = true
  message.value = ''
  try {
    state.value = await api<PeerState>('POST', '/routers/' + props.routerId + '/wireguard', {
      public_key: key.value.trim(),
      expected_peer_id: peer.value?.id ?? null,
    })
    key.value = ''
    notify('success', 'saved')
  } catch {
    // api() already toasted; two-step sign-in and conflicts are explained there.
    message.value = 'The key was not saved. It must be a new valid key, and your sign-in must have two-step verification.'
  } finally {
    busy.value = false
  }
}
async function revoke() {
  if (busy.value || !peer.value || !window.confirm('Remove this router\'s tunnel key from Stemic? The router will no longer be allowed on the tunnel once the server applies it.')) return
  busy.value = true
  message.value = ''
  try {
    await api('POST', '/routers/' + props.routerId + '/wireguard/revoke', { expected_peer_id: peer.value.id })
    notify('success', 'updated')
    await load()
  } catch {
    message.value = 'Could not remove the key.'
  } finally {
    busy.value = false
  }
}
async function copy(text: string) {
  try { await navigator.clipboard.writeText(text); notify('success', 'copied') } catch { notify('error', 'copyFailed') }
}
onMounted(load)
</script>

<template>
  <AppDialog :title="'Tunnel: ' + routerName" :busy="busy" @close="$emit('close')">
    <div class="stack">
      <p class="callout">This records the router's public key and gives it a private tunnel address. It does not change the server's tunnel and does not contact the router. The peer is put on the tunnel separately, after the review.</p>
      <p v-if="loading" class="hint">Loading…</p>
      <template v-else-if="state">
        <section v-if="peer" class="stack" aria-label="Current tunnel key">
          <div class="field"><label>Tunnel address (assigned by Stemic)</label>
            <div class="row"><span class="mono">{{ peer.tunnel_ip }}</span>
              <button class="btn btn-outline btn-sm" type="button" @click="copy(peer.tunnel_ip)">Copy</button></div></div>
          <div class="field"><label>Public key on record</label>
            <div class="row"><span class="mono key">{{ peer.public_key }}</span>
              <button class="btn btn-outline btn-sm" type="button" @click="copy(peer.public_key)">Copy</button></div></div>
          <p class="hint">Status: <span class="badge badge-outline">Recorded, not applied on the server yet</span></p>
        </section>
        <p v-else class="hint">No key has been registered for this router.</p>

        <form class="dialog-form" aria-label="Register tunnel key" @submit.prevent="save">
          <div class="field span-2"><label for="tunnel-key">{{ peer ? 'Replace with a new public key' : 'Router public key' }}</label>
            <input id="tunnel-key" v-model="key" class="input mono" maxlength="44" autocomplete="off" spellcheck="false" placeholder="44 characters ending in =" />
            <p class="hint">Get it from the router using Scripts, "Management access, step 1". Never enter a private key here.</p>
            <p v-if="key && !keyOk" class="hint bad">Not a valid public key yet ({{ key.trim().length }} of 44 characters).</p></div>
          <p v-if="message" class="error-text span-2" role="alert">{{ message }}</p>
          <div class="dialog-actions span-2">
            <button class="btn" type="submit" :disabled="busy || !keyOk">{{ busy ? 'Saving…' : peer ? 'Replace key' : 'Register key' }}</button>
            <button v-if="peer" class="btn btn-outline" type="button" :disabled="busy" @click="revoke">Remove key</button>
            <button class="btn btn-outline" type="button" :disabled="busy" @click="$emit('close')">Close</button>
          </div>
        </form>
      </template>
      <p v-else-if="message" class="error-text" role="alert">{{ message }}</p>
    </div>
  </AppDialog>
</template>

<style scoped>
.stack { display: flex; flex-direction: column; gap: 10px; }
.row { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.key { word-break: break-all; }
.callout { padding: 8px 10px; border-left: 3px solid var(--warning, #b7791f); background: rgba(183, 121, 31, .08); border-radius: 4px; font-size: .9rem; }
.hint.bad { color: #b3261e; }
</style>
