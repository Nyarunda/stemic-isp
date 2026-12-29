<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, ApiError, type Me } from '../api'
import { logout, nextStep, session } from '../session'
import { notify } from '../ui'
import { qrMatrix, qrPath } from '../qr'

const router = useRouter()
const route = useRoute()
const me = computed(() => session.me)
const setup = ref<{ secret: string; otpauth_uri: string } | null>(null)
const code = ref('')
const busy = ref(false)
const copied = ref(false)
const codeInput = ref<HTMLInputElement | null>(null)

// The QR code is drawn here in the browser; the key is never sent to another service.
const qr = computed(() => {
  const grid = setup.value ? qrMatrix(setup.value.otpauth_uri) : null
  return grid ? qrPath(grid) : null
})
const settingUp = computed(() => !!me.value && !me.value.mfa_enabled)
const digits = computed(() => code.value.replace(/\D/g, '').slice(0, 6))

watch(digits, (value) => {
  if (value !== code.value) code.value = value
})

async function focusCode() {
  await nextTick()
  codeInput.value?.focus()
}

async function startSetup() {
  try {
    setup.value = await api('POST', '/auth/mfa/setup', {})
    await focusCode()
  } catch {
    // api() already toasted.
  }
}

async function copySecret() {
  if (!setup.value) return
  try {
    await navigator.clipboard.writeText(setup.value.secret)
    copied.value = true
    notify('success', 'copied')
    window.setTimeout(() => { copied.value = false }, 1500)
  } catch {
    notify('error', 'copyFailed')
  }
}

async function submit() {
  busy.value = true
  try {
    const path = settingUp.value ? '/auth/mfa/enable' : '/auth/mfa/verify'
    session.me = await api<Me>('POST', path, { code: digits.value })
    code.value = ''
    const step = nextStep(session.me)
    await router.push(route.query.next === '/invite' && step !== '/mfa' ? '/invite' : (step ?? '/dashboard'))
  } catch (e) {
    if (e instanceof ApiError && e.status === 401 && e.code === 'unauthenticated') {
      await logout()
      await router.push('/login')
      return
    }
    code.value = ''
    await focusCode()
  } finally {
    busy.value = false
  }
}

async function cancel() {
  await logout()
  await router.push('/login')
}

void focusCode()
</script>

<template>
  <div class="auth">
    <form class="card auth-card" @submit.prevent="submit">
      <div class="card-header mfa-head">
        <p class="eyebrow">{{ settingUp ? 'Step 2 of 2' : 'Sign in' }}</p>
        <h1>{{ settingUp ? 'Set up two-step sign-in' : 'Two-step sign-in' }}</h1>
        <p class="description">
          {{ settingUp
            ? 'Your role needs a code from an authenticator app before you can continue.'
            : 'Enter the 6-digit code from your authenticator app.' }}
        </p>
      </div>
      <div class="card-content stack">
        <template v-if="settingUp && !setup">
          <ol class="steps">
            <li>Install Google Authenticator, Microsoft Authenticator or Authy.</li>
            <li>Scan the code this page shows, or type in the key under it.</li>
            <li>Enter the 6-digit code to finish.</li>
          </ol>
          <button class="btn" type="button" @click="startSetup">Set up two-step sign-in</button>
        </template>

        <template v-if="settingUp && setup">
          <div v-if="qr" class="step-block">
            <p class="step-label">1. Scan with your phone</p>
            <svg class="qr" :viewBox="`0 0 ${qr.size} ${qr.size}`" role="img" aria-label="QR code for your authenticator app" shape-rendering="crispEdges">
              <rect width="100%" height="100%" fill="#fff" />
              <path :d="qr.path" fill="#000" />
            </svg>
            <p class="cell-secondary">In your authenticator app choose Add account, then Scan a QR code.</p>
          </div>
          <div class="step-block">
            <p class="step-label">{{ qr ? "Can't scan? Type this key instead" : '1. Add this key' }}</p>
            <div class="secret-row">
              <code class="secret">{{ setup.secret }}</code>
              <button class="btn btn-outline btn-sm" type="button" @click="copySecret">
                {{ copied ? 'Copied' : 'Copy' }}
              </button>
            </div>
            <a class="link" :href="setup.otpauth_uri">Open in authenticator app</a>
          </div>
          <p class="step-label">2. Enter the code it shows</p>
        </template>

        <div v-if="!settingUp || setup" class="field">
          <label for="code">6-digit code</label>
          <input
            id="code"
            ref="codeInput"
            v-model="code"
            class="input code"
            inputmode="numeric"
            autocomplete="one-time-code" autofocus
            pattern="[0-9]{6}"
            maxlength="6"
            placeholder="000000"
            required
          />
        </div>
        <div class="actions">
          <button v-if="!settingUp || setup" class="btn" type="submit" :disabled="busy || digits.length !== 6">
            {{ busy ? 'Checking…' : 'Verify' }}
          </button>
          <button class="btn btn-ghost" type="button" @click="cancel">Sign out</button>
        </div>
      </div>
    </form>
  </div>
</template>

<style scoped>
.auth {
  min-height: 100vh;
  display: grid;
  place-items: center;
  padding: 24px 16px;
  background: var(--sidebar);
}
.auth-card { width: 100%; max-width: 400px; }
.qr { width: 200px; height: 200px; border: 1px solid var(--border); border-radius: var(--radius-sm); align-self: center; }
.mfa-head { display: flex; flex-direction: column; gap: 4px; grid-template-columns: none; }
.eyebrow {
  margin: 0;
  font-size: 12px;
  line-height: 16px;
  font-weight: 500;
  letter-spacing: 0.04em;
  text-transform: uppercase;
  color: var(--muted-foreground);
}
.stack { display: flex; flex-direction: column; gap: 14px; }
.steps {
  margin: 0;
  padding-left: 18px;
  display: flex;
  flex-direction: column;
  gap: 6px;
  color: var(--muted-foreground);
}
.step-block { display: flex; flex-direction: column; gap: 8px; }
.step-label { margin: 0; font-weight: 500; }
.secret-row {
  display: flex;
  align-items: center;
  gap: 8px;
  padding: 8px 10px;
  border: 1px solid var(--border);
  border-radius: var(--radius-md);
  background: var(--muted);
}
.secret {
  flex: 1;
  min-width: 0;
  font-family: var(--font-mono);
  font-size: 13px;
  letter-spacing: 0.04em;
  word-break: break-all;
}
.link { font-size: 12px; color: var(--muted-foreground); text-underline-offset: 2px; }
.code {
  height: 44px;
  text-align: center;
  font-family: var(--font-mono);
  font-size: 20px;
  letter-spacing: 0.3em;
  font-variant-numeric: tabular-nums;
}
.actions { display: flex; flex-direction: column; gap: 4px; }
.actions .btn { width: 100%; }
</style>
