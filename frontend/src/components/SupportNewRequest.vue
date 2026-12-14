<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError, newKey } from '../api'
import { notify } from '../ui'
import { createRequest, toastCommonFailure, verificationExpired, type SavedRequest, type SupportCategory } from '../support'

const props = defineProps<{ slug: string; grant: string; categories: SupportCategory[] }>()
const emit = defineEmits<{ close: []; created: [saved: SavedRequest]; expired: []; duplicate: [number: number] }>()
const category = ref(props.categories[0]?.id ?? '')
const subject = ref('')
const message = ref('')
const busy = ref(false)
const error = ref('')
// One key per form: a retry after a dropped connection can never open two requests.
const key = newKey()
let disposed = false
onBeforeUnmount(() => { disposed = true })

async function submit() {
  if (busy.value || !category.value || !subject.value.trim() || !message.value.trim()) return
  busy.value = true; error.value = ''
  try {
    const result = await createRequest(props.slug, {
      grant: props.grant, category_id: category.value, subject: subject.value, message: message.value, idempotency_key: key,
    })
    if (disposed) return
    if (result.access_token) {
      notify('success', 'requestSent')
      emit('created', { number: result.number, token: result.access_token })
    } else emit('duplicate', result.number)
  } catch (e) {
    if (disposed) return
    if (verificationExpired(e)) { notify('warning', 'verificationExpired'); emit('expired'); return }
    if (e instanceof ApiError && e.status === 409) { notify('warning', 'openLimit'); error.value = e.message }
    else if (e instanceof ApiError && e.status === 400) error.value = e.message
    else if (!toastCommonFailure(e)) error.value = 'Your request could not be sent. Try again.'
  } finally { busy.value = false }
}
</script>
<template>
  <AppDialog title="Tell us what is wrong" :busy="busy" @close="emit('close')">
    <form class="stack" aria-label="New support request" @submit.prevent="submit">
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="field">
        <label for="nr-category">What is it about?</label>
        <select id="nr-category" v-model="category" class="input" required>
          <option v-for="item in categories" :key="item.id" :value="item.id">{{ item.name }}</option>
        </select>
      </div>
      <div class="field">
        <label for="nr-subject">Short summary</label>
        <input id="nr-subject" v-model="subject" class="input" maxlength="160" required />
      </div>
      <div class="field">
        <label for="nr-message">Details</label>
        <textarea id="nr-message" v-model="message" class="input text-area" rows="6" maxlength="4000" required />
      </div>
      <div class="actions">
        <button class="btn" type="submit" :disabled="busy || !category || !subject.trim() || !message.trim()">{{ busy ? 'Sending…' : 'Send request' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="emit('close')">Cancel</button>
      </div>
    </form>
  </AppDialog>
</template>
<style scoped>
.stack { display:grid; gap:12px; }
.actions { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.text-area { height:auto; padding:10px; resize:vertical; min-height:120px; }
</style>
