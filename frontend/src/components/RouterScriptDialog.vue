<script setup lang="ts">
import { computed, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { api } from '../api'
import { notify } from '../ui'

// Maintenance scripts as text to read and paste by hand. Nothing connects to the router or changes it.
const props = defineProps<{ routerId: string; routerName: string }>()
defineEmits<{ close: [] }>()

const kind = ref<'backup' | 'harden_services' | 'reboot' | 'prepare' | 'connect'>('prepare')
const allowedFrom = ref('100.96.0.0/16')
const script = ref('')
const busy = ref(false)
const message = ref('')
const needsNetwork = computed(() => kind.value === 'harden_services')

async function show() {
  busy.value = true; message.value = ''; script.value = ''
  try {
    if (kind.value === 'prepare' || kind.value === 'connect') {
      script.value = (await api<{ text: string }>('POST', '/routers/' + props.routerId + '/management-script', { stage: kind.value })).text
    } else {
      const body: { kind: string; allowed_from?: string } = { kind: kind.value }
      if (needsNetwork.value) body.allowed_from = allowedFrom.value.trim()
      script.value = (await api<{ text: string }>('POST', '/routers/' + props.routerId + '/maintenance-script', body)).text
    }
  } catch {
    message.value = kind.value === 'connect' ? 'Register this router\'s public key first (step 1), then try again.'
      : needsNetwork.value ? 'Enter a private network such as 100.96.0.0/16.' : 'Could not build the script.'
  } finally { busy.value = false }
}
async function copy() {
  try { await navigator.clipboard.writeText(script.value); notify('success', 'copied') } catch { message.value = 'Copy failed. Select the text and copy it by hand.' }
}
function download() {
  const url = URL.createObjectURL(new Blob([script.value], { type: 'text/plain' }))
  const a = document.createElement('a')
  a.href = url; a.download = 'stemic-' + kind.value + '.rsc'; a.click()
  URL.revokeObjectURL(url)
}
</script>

<template>
  <AppDialog wide :title="'Scripts to paste: ' + routerName" :busy="busy" @close="$emit('close')">
    <div class="stack">
      <p class="callout">Stemic only writes the text. It connects to nothing and changes nothing on the router. Read each line and paste it yourself, after taking a backup.</p>
      <form class="dialog-form" aria-label="Script" @submit.prevent="show">
        <div class="field"><label for="script-kind">Script</label>
          <select id="script-kind" v-model="kind" class="input">
            <option value="prepare">Management access, step 1: make the tunnel key</option>
            <option value="connect">Management access, step 2: connect (after the key is registered)</option>
            <option value="backup">Backup and export before changes</option>
            <option value="harden_services">Close unused management services</option>
            <option value="reboot">Restart the router</option>
          </select></div>
        <div v-if="needsNetwork" class="field"><label for="script-net">Network allowed to reach API-SSL</label>
          <input id="script-net" v-model="allowedFrom" class="input mono" maxlength="32" placeholder="100.96.0.0/16" />
          <p class="hint">A private range, for example the tunnel network Stemic uses to reach the router.</p></div>
        <div class="dialog-actions span-2">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Working…' : 'Show script' }}</button>
        </div>
      </form>
      <p v-if="message" class="error-text" role="alert">{{ message }}</p>
      <section v-if="script" class="stack" aria-label="Script text">
        <textarea class="input mono" rows="14" readonly :value="script" aria-label="Script text"></textarea>
        <div class="dialog-actions">
          <button class="btn" type="button" @click="copy">Copy</button>
          <button class="btn btn-outline" type="button" @click="download">Download .rsc</button>
        </div>
      </section>
    </div>
  </AppDialog>
</template>
