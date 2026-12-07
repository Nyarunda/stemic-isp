<script setup lang="ts">
import { computed, ref } from 'vue'
import { api, ApiError, type Me } from '../api'
import { session } from '../session'

const me = computed(() => session.me)
const phone = ref(session.me?.phone ?? '')
const message = ref('')
const error = ref('')
const busy = ref(false)
const code = ref('')
const codeSent = ref(false)
const codeMessage = ref('')
const codeError = ref('')
const codeBusy = ref(false)

async function save(value: string | null) {
  error.value = ''
  message.value = ''
  busy.value = true
  try {
    session.me = await api<Me>('PATCH', '/auth/profile', { phone: value })
    phone.value = session.me.phone ?? ''
    codeSent.value = false
    code.value = ''
    codeError.value = ''
    codeMessage.value = ''
    message.value = value ? `You can now sign in with ${session.me.phone}.` : 'Mobile sign-in removed.'
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

async function sendCode() {
  codeError.value = ''
  codeMessage.value = ''
  codeBusy.value = true
  try {
    await api<void>('POST', '/auth/phone/code', {})
    codeSent.value = true
    codeMessage.value = `A 6-digit code was sent to ${session.me?.phone}. It expires in 10 minutes.`
  } catch (e) {
    codeError.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    codeBusy.value = false
  }
}

async function confirmCode() {
  codeError.value = ''
  codeMessage.value = ''
  codeBusy.value = true
  try {
    session.me = await api<Me>('POST', '/auth/phone/verify', { code: code.value.trim() })
    codeSent.value = false
    code.value = ''
    codeMessage.value = 'Mobile number verified.'
  } catch (e) {
    codeError.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    codeBusy.value = false
  }
}
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Profile and sign-in</h1>
        <p class="muted">How you sign in to Stemic ISP.</p>
      </div>
    </div>
    <div class="card">
      <div class="card-header"><h2>Sign-in details</h2></div>
      <div class="card-content form-grid">
        <div class="field"><label>Name</label><div>{{ me?.display_name }}</div></div>
        <div v-if="me?.email" class="field"><label>Email</label><div>{{ me.email }}</div></div>
        <div v-if="me?.username" class="field"><label>Username</label><div class="mono">{{ me.username }}</div></div>
        <div class="field"><label>Two-step sign-in</label><div>{{ me?.mfa_enabled ? 'On' : 'Off' }}</div></div>
      </div>
    </div>
    <form class="card" @submit.prevent="save(phone)">
      <div class="card-header">
        <h2>Mobile number</h2>
        <p class="description">Sign in with your mobile number instead of your email. Any format works: 0712 345 678 or +254 712 345 678.</p>
      </div>
      <div class="card-content form-grid">
        <div class="field">
          <label for="phone">Mobile number</label>
          <input id="phone" v-model="phone" class="input" type="tel" autocomplete="tel" inputmode="tel" placeholder="0712 345 678" />
        </div>
        <button class="btn" type="submit" :disabled="busy || !phone">Save</button>
        <button v-if="me?.phone" class="btn btn-outline" type="button" :disabled="busy" @click="save(null)">Remove</button>
      </div>
      <div class="card-content">
        <p v-if="message" class="notice" role="status">{{ message }}</p>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
      </div>
    </form>
    <div v-if="me?.phone && me.sms_enabled" class="card">
      <div class="card-header">
        <h2>Verify your mobile number</h2>
        <p class="description">We send a 6-digit code by SMS to confirm the number is yours.</p>
      </div>
      <div class="card-content">
        <p v-if="me.phone_verified" class="notice" role="status">{{ me.phone }} is verified.</p>
        <template v-else>
          <button class="btn btn-outline" type="button" :disabled="codeBusy" @click="sendCode">
            {{ codeSent ? 'Send a new code' : 'Send code' }}
          </button>
          <form v-if="codeSent" class="form-grid" @submit.prevent="confirmCode">
            <div class="field">
              <label for="code">Code</label>
              <input id="code" v-model="code" class="input mono" inputmode="numeric" autocomplete="one-time-code" maxlength="6" placeholder="123456" />
            </div>
            <button class="btn" type="submit" :disabled="codeBusy || code.trim().length !== 6">Verify</button>
          </form>
        </template>
        <p v-if="codeMessage" class="notice" role="status">{{ codeMessage }}</p>
        <p v-if="codeError" class="error-text" role="alert">{{ codeError }}</p>
      </div>
    </div>
    <div class="card">
      <div class="card-header"><h2>Password</h2><p class="description">Changing it signs out your other devices.</p></div>
      <div class="card-content"><RouterLink class="btn btn-outline" to="/password">Change password</RouterLink></div>
    </div>
  </div>
</template>
