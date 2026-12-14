<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { api, ApiError, formatTime, type AcceptedInvitation, type InvitationPreview } from '../api'
import { forgetInvitation, invitationToken } from '../invitationSession'
import { login, logout, nextStep, selectTenant, session } from '../session'

const route = useRoute()
const router = useRouter()
const preview = ref<InvitationPreview | null>(null)
const pasted = ref('')
const password = ref('')
const confirmPassword = ref('')
const mode = ref<'register' | 'signin'>('register')
const busy = ref(false)
const error = ref('')
const complete = ref(false)

async function inspect() {
  busy.value = true
  error.value = ''
  preview.value = null
  try {
    preview.value = await api<InvitationPreview>('POST', '/invitations/preview', { token: invitationToken.value })
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
    forgetInvitation()
  } finally {
    busy.value = false
  }
}
async function enterToken() {
  const token = pasted.value.trim().split('#').pop() ?? ''
  pasted.value = ''
  if (!/^[A-Za-z0-9_-]{43}$/.test(token)) {
    error.value = 'Enter a valid invitation token or link.'
    return
  }
  invitationToken.value = token
  await inspect()
}
onMounted(async () => {
  if (route.hash) {
    const token = route.hash.slice(1)
    if (/^[A-Za-z0-9_-]{43}$/.test(token)) invitationToken.value = token
    else forgetInvitation()
    // The fragment is never sent to the server; remove it from the address
    // bar before the user enters credentials.
    await router.replace({ path: '/invite', hash: '' })
  }
  if (invitationToken.value) await inspect()
})
async function register() {
  if (busy.value || !preview.value || session.me) return
  if (password.value !== confirmPassword.value) {
    error.value = 'Passwords do not match.'
    return
  }
  busy.value = true
  error.value = ''
  try {
    await api<AcceptedInvitation>('POST', '/invitations/register', { token: invitationToken.value, password: password.value })
    forgetInvitation()
    complete.value = true
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) mode.value = 'signin'
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    password.value = ''
    confirmPassword.value = ''
    busy.value = false
  }
}
async function signIn() {
  if (!preview.value || busy.value) return
  busy.value = true
  error.value = ''
  try {
    const me = await login(preview.value.email, password.value)
    if (me.mfa_required || me.mfa_setup_required) {
      await router.push({ path: '/mfa', query: { next: '/invite' } })
    }
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    password.value = ''
    busy.value = false
  }
}
async function accept() {
  if (busy.value || !preview.value || session.me?.email !== preview.value.email) return
  busy.value = true
  error.value = ''
  try {
    const accepted = await api<AcceptedInvitation>('POST', '/invitations/accept', { token: invitationToken.value })
    forgetInvitation()
    const me = await selectTenant(accepted.tenant_id)
    await router.push(nextStep(me) ?? '/dashboard')
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
  }
}
async function changeAccount() {
  await logout()
  mode.value = 'signin'
}
async function finishMfa() {
  await router.push({ path: '/mfa', query: { next: '/invite' } })
}
function cancel() {
  forgetInvitation()
  password.value = ''
  confirmPassword.value = ''
  void router.push(session.me ? (nextStep(session.me) ?? '/dashboard') : '/login')
}
</script>

<template>
  <div class="auth">
    <div class="card invite-card">
      <div class="card-header">
        <h1>Join Stemic ISP</h1>
        <p class="description">Accept only invitations you recognise. Your password is never shared with the ISP administrator.</p>
      </div>
      <div class="card-content stack">
        <template v-if="complete">
          <p class="notice">Your account has been created and the invitation accepted. Sign in to continue. Privileged roles must set up two-step sign-in.</p>
          <RouterLink class="btn" to="/login">Sign in</RouterLink>
        </template>
        <form v-else-if="!preview" class="stack" @submit.prevent="enterToken">
          <div class="field"><label for="invite-token">Invitation token or link</label><input id="invite-token" v-model="pasted" class="input" autocomplete="off" required /></div>
          <button class="btn" type="submit" :disabled="busy">Review invitation</button>
        </form>
        <template v-else>
          <div class="notice"><strong>{{ preview.tenant_name }}</strong><br />{{ preview.email }} · {{ preview.role }}<br />Expires {{ formatTime(preview.expires_at) }}</div>
          <template v-if="session.me">
            <p v-if="session.me.email !== preview.email" class="error-text">You are signed in to a different account. Sign out and use the invited email.</p>
            <button v-if="session.me.email !== preview.email" class="btn" type="button" @click="changeAccount">Sign in as recipient</button>
            <button v-else-if="session.me.mfa_required || session.me.mfa_setup_required" class="btn" type="button" @click="finishMfa">Complete two-step sign-in</button>
            <button v-else class="btn" type="button" :disabled="busy" @click="accept">Accept invitation and join ISP</button>
          </template>
          <template v-else>
            <form v-if="mode === 'register'" class="stack" @submit.prevent="register">
              <div class="field"><label for="new-pass">Choose a password (at least 12 characters)</label><input id="new-pass" v-model="password" class="input" type="password" autocomplete="new-password" minlength="12" maxlength="256" required /></div>
              <div class="field"><label for="confirm-pass">Confirm password</label><input id="confirm-pass" v-model="confirmPassword" class="input" type="password" autocomplete="new-password" required /></div>
              <button class="btn" type="submit" :disabled="busy">Create account and accept</button>
              <button class="btn btn-outline" type="button" @click="mode = 'signin'; password = ''; confirmPassword = ''">Already have an account? Sign in</button>
            </form>
            <form v-else class="stack" @submit.prevent="signIn">
              <div class="field"><label for="existing-pass">Existing account password</label><input id="existing-pass" v-model="password" class="input" type="password" autocomplete="current-password" required /></div>
              <button class="btn" type="submit" :disabled="busy">Sign in to review consent</button>
              <button class="btn btn-outline" type="button" @click="mode = 'register'; password = ''">Create a new account instead</button>
            </form>
          </template>
        </template>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <button v-if="!complete" class="btn btn-ghost" type="button" @click="cancel">Cancel</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.auth { min-height: 100vh; display: grid; place-items: center; padding: 16px; background: var(--sidebar); }
.invite-card { width: 100%; max-width: 460px; }
.stack { display: flex; flex-direction: column; gap: 12px; }
</style>
