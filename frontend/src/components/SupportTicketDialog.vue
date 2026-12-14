<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError, formatTime, newKey } from '../api'
import { notify } from '../ui'
import { replyToRequest, statusLabel, toastCommonFailure, viewRequest, type SupportTicketView } from '../support'

const props = defineProps<{ slug: string; number: number; token: string }>()
const emit = defineEmits<{ close: []; lost: []; forget: [] }>()
const data = ref<SupportTicketView | null>(null)
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const message = ref('')
// A new key per message; kept across retries of the same message.
let key = newKey()
let disposed = false
const title = computed(() => data.value ? `Request #${data.value.ticket.number}` : `Request #${props.number}`)

async function load() {
  loading.value = true; error.value = ''
  try {
    const view = await viewRequest(props.slug, props.number, props.token)
    if (!disposed) data.value = view
  } catch (e) {
    if (disposed) return
    if (e instanceof ApiError && e.status === 404) { notify('error', 'accessKeyInvalid'); emit('lost') }
    else if (!toastCommonFailure(e)) error.value = 'This request could not be loaded. Try again.'
  } finally { if (!disposed) loading.value = false }
}

async function send() {
  if (busy.value || !message.value.trim() || !data.value?.ticket.can_reply) return
  busy.value = true; error.value = ''
  try {
    await replyToRequest(props.slug, props.number, props.token, message.value, key)
    if (disposed) return
    message.value = ''
    key = newKey()
    notify('success', 'replySent')
    await load()
  } catch (e) {
    if (disposed) return
    if (e instanceof ApiError && e.status === 409) { notify('warning', 'requestClosed'); await load() }
    else if (e instanceof ApiError && e.status === 400) error.value = e.message
    else if (e instanceof ApiError && e.status === 404) { notify('error', 'accessKeyInvalid'); emit('lost') }
    else if (!toastCommonFailure(e)) error.value = 'Your reply could not be sent. Try again.'
  } finally { busy.value = false }
}
onMounted(load)
onBeforeUnmount(() => { disposed = true })
</script>
<template>
  <AppDialog :title="title" :busy="busy" @close="emit('close')">
    <p v-if="loading && !data" class="muted">Loading…</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <template v-if="data">
      <div class="head">
        <strong>{{ data.ticket.subject }}</strong>
        <span class="badge badge-outline">{{ statusLabel(data.ticket.status) }}</span>
      </div>
      <p class="muted">{{ data.ticket.category }} · opened {{ formatTime(data.ticket.created_at) }}</p>
      <div class="thread" role="log" aria-label="Conversation">
        <article v-for="(item, index) in data.messages" :key="index" class="bubble" :class="item.from">
          <div class="who"><strong>{{ item.from === 'you' ? 'You' : 'Support team' }}</strong><span class="muted">{{ formatTime(item.created_at) }}</span></div>
          <p class="body">{{ item.body }}</p>
        </article>
      </div>
      <form v-if="data.ticket.can_reply" class="stack" aria-label="Reply" @submit.prevent="send">
        <div class="field">
          <label for="st-reply">{{ data.ticket.status === 'resolved' ? 'Not fixed? Reply to reopen this request' : 'Your reply' }}</label>
          <textarea id="st-reply" v-model="message" class="input text-area" rows="4" maxlength="4000" required />
        </div>
        <div class="actions">
          <button class="btn" type="submit" :disabled="busy || !message.trim()">{{ busy ? 'Sending…' : 'Send reply' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy || loading" @click="load">Refresh</button>
        </div>
      </form>
      <p v-else class="muted">This request is closed. If you still need help, open a new request.</p>
      <div class="actions">
        <button class="btn btn-ghost btn-sm" type="button" :disabled="busy" @click="emit('forget')">Remove from this device</button>
      </div>
    </template>
  </AppDialog>
</template>
<style scoped>
.head { display:flex; gap:8px; align-items:center; justify-content:space-between; flex-wrap:wrap; }
.thread { display:grid; gap:8px; max-height:45dvh; overflow:auto; }
.bubble { padding:10px 12px; border:1px solid var(--border); border-radius:var(--radius-md); background:var(--card); overflow-wrap:anywhere; }
.bubble.you { background:var(--secondary); }
.who { display:flex; justify-content:space-between; gap:8px; flex-wrap:wrap; }
.body { margin:6px 0 0; white-space:pre-wrap; }
.stack { display:grid; gap:12px; }
.actions { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.text-area { height:auto; padding:10px; resize:vertical; }
</style>
