<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, ApiError, type Me } from '../api'
import { logout, nextStep, session } from '../session'

const router = useRouter()
const route = useRoute()
const me = computed(() => session.me)
const setup = ref<{ secret: string; otpauth_uri: string } | null>(null)
const code = ref('')
const error = ref('')
const busy = ref(false)

const settingUp = computed(() => !!me.value && !me.value.mfa_enabled)

async function startSetup() {
  error.value = ''
  try {
    setup.value = await api('POST', '/auth/mfa/setup', {})
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not start setup.'
  }
}

async function submit() {
  error.value = ''
  busy.value = true
  try {
    const path = settingUp.value ? '/auth/mfa/enable' : '/auth/mfa/verify'
    session.me = await api<Me>('POST', path, { code: code.value })
    code.value = ''
    const step = nextStep(session.me)
    await router.push(route.query.next === '/invite' && step !== '/mfa' ? '/invite' : (step ?? '/dashboard'))
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not verify the code.'
    if (e instanceof ApiError && e.status === 401 && e.code === 'unauthenticated') {
      await logout()
      await router.push('/login')
    }
  } finally {
    busy.value = false
  }
}

async function cancel() {
  await logout()
  await router.push('/login')
}
</script>

<template>
  <div class="auth">
    <form class="card auth-card" @submit.prevent="submit">
      <div class="card-header">
        <h1>Two-step sign-in</h1>
        <p class="description">
          {{ settingUp ? 'Your role requires a code from an authenticator app.' : 'Enter the 6-digit code from your authenticator app.' }}
        </p>
      </div>
      <div class="card-content stack">
        <template v-if="settingUp && !setup">
          <p class="muted">Use Google Authenticator, Microsoft Authenticator or Authy.</p>
          <button class="btn" type="button" @click="startSetup">Set up two-step sign-in</button>
        </template>
        <template v-if="settingUp && setup">
          <p>Add this key in your authenticator app, then enter the code it shows.</p>
          <div class="notice mono secret">{{ setup.secret }}</div>
          <a class="muted small" :href="setup.otpauth_uri">Open in authenticator app</a>
        </template>
        <div v-if="!settingUp || setup" class="field">
          <label for="code">Code</label>
          <input
            id="code"
            v-model="code"
            class="input mono"
            inputmode="numeric"
            autocomplete="one-time-code"
            pattern="[0-9]{6}"
            maxlength="6"
            required
          />
        </div>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <button v-if="!settingUp || setup" class="btn" type="submit" :disabled="busy || code.length !== 6">Verify</button>
        <button class="btn btn-ghost" type="button" @click="cancel">Sign out</button>
      </div>
    </form>
  </div>
</template>

<style scoped>
.auth { min-height: 100vh; display: grid; place-items: center; padding: 16px; background: var(--sidebar); }
.auth-card { width: 100%; max-width: 420px; }
.stack { display: flex; flex-direction: column; gap: 14px; }
.secret { word-break: break-all; letter-spacing: 0.08em; }
.small { font-size: 12px; }
</style>
