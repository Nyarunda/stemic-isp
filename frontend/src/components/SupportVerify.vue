<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import AppDialog from './AppDialog.vue'
import { ApiError } from '../api'
import { notify } from '../ui'
import { confirmCode, requestCode, toastCommonFailure } from '../support'

const props = defineProps<{ slug: string; heading: string }>()
const emit = defineEmits<{ close: []; verified: [grant: string] }>()
const phone = ref('')
const code = ref('')
const challenge = ref('')
const busy = ref(false)
const error = ref('')
const wait = ref(0)
let timer: ReturnType<typeof setInterval> | undefined
let disposed = false

function startWait(seconds: number) {
  wait.value = seconds
  if (timer) clearInterval(timer)
  timer = setInterval(() => {
    wait.value = Math.max(0, wait.value - 1)
    if (wait.value === 0 && timer) { clearInterval(timer); timer = undefined }
  }, 1000)
}
onBeforeUnmount(() => { disposed = true; if (timer) clearInterval(timer) })

async function send() {
  if (busy.value || wait.value > 0 || !phone.value.trim()) return
  busy.value = true; error.value = ''
  try {
    const started = await requestCode(props.slug, phone.value)
    if (disposed) return
    challenge.value = started.challenge_id
    code.value = ''
    startWait(60)
    notify('success', 'codeSent')
  } catch (e) {
    if (disposed) return
    if (e instanceof ApiError && e.status === 400) error.value = e.message
    else if (e instanceof ApiError && e.status === 409) { notify('error', 'smsUnavailable'); error.value = 'Text verification is not available right now. Please call the customer care number instead.' }
    else if (e instanceof ApiError && e.status === 404) error.value = 'This support page is not available.'
    else if (!toastCommonFailure(e)) error.value = 'The code could not be sent. Try again.'
  } finally { busy.value = false }
}

async function confirm() {
  if (busy.value || !challenge.value || !/^[0-9]{6}$/.test(code.value)) return
  busy.value = true; error.value = ''
  try {
    const result = await confirmCode(props.slug, challenge.value, code.value)
    if (disposed) return
    notify('success', 'verified')
    emit('verified', result.grant)
  } catch (e) {
    if (disposed) return
    if (e instanceof ApiError && e.status === 400) { notify('error', 'codeInvalid'); error.value = 'That code is not valid. Check the digits or ask for a new code.'; code.value = '' }
    else toastCommonFailure(e)
  } finally { busy.value = false }
}
</script>
<template>
  <AppDialog :title="heading" :busy="busy" @close="emit('close')">
    <form v-if="!challenge" class="stack" aria-label="Verify your mobile number" @submit.prevent="send">
      <p class="muted">We will text a 6-digit code to confirm your number. Standard message rates may apply.</p>
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="field">
        <label for="sv-phone">Mobile number</label>
        <input id="sv-phone" v-model="phone" class="input" type="tel" inputmode="tel" autocomplete="tel" maxlength="20" placeholder="0712 345 678" required />
      </div>
      <div class="actions">
        <button class="btn" type="submit" :disabled="busy || !phone.trim()">{{ busy ? 'Sending…' : 'Send code' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy" @click="emit('close')">Cancel</button>
      </div>
    </form>
    <form v-else class="stack" aria-label="Enter the verification code" @submit.prevent="confirm">
      <p class="muted">Enter the 6-digit code we sent. It expires in 10 minutes.</p>
      <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      <div class="field">
        <label for="sv-code">Verification code</label>
        <input id="sv-code" v-model="code" class="input code" type="text" inputmode="numeric" autocomplete="one-time-code" maxlength="6" pattern="[0-9]{6}" required />
      </div>
      <div class="actions">
        <button class="btn" type="submit" :disabled="busy || code.length !== 6">{{ busy ? 'Checking…' : 'Verify' }}</button>
        <button class="btn btn-outline" type="button" :disabled="busy || wait > 0" @click="send">{{ wait > 0 ? `Send a new code in ${wait}s` : 'Send a new code' }}</button>
      </div>
    </form>
  </AppDialog>
</template>
<style scoped>
.stack { display:grid; gap:12px; }
.actions { display:flex; flex-wrap:wrap; gap:8px; align-items:center; }
.code { letter-spacing:.35em; font-size:1.25rem; text-align:center; font-family:var(--font-mono); }
</style>
