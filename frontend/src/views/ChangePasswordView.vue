<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'
import { api, ApiError } from '../api'
import { loadSession, logout, nextStep, session } from '../session'

const router = useRouter()
const required = computed(() => session.me?.password_change_required ?? false)
const current = ref('')
const next = ref('')
const confirm = ref('')
const error = ref('')
const busy = ref(false)

async function submit() {
  error.value = ''
  if (next.value !== confirm.value) {
    error.value = 'The new passwords do not match.'
    return
  }
  busy.value = true
  try {
    await api<void>('POST', '/auth/password', { current_password: current.value, new_password: next.value })
    const me = await loadSession()
    await router.push((me && nextStep(me)) ?? '/dashboard')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not reach the server.'
  } finally {
    current.value = ''
    next.value = ''
    confirm.value = ''
    busy.value = false
  }
}

async function cancel() {
  if (required.value) {
    await logout()
    await router.push('/login')
  } else {
    await router.push('/profile')
  }
}
</script>

<template>
  <div class="auth">
    <form class="card auth-card" @submit.prevent="submit">
      <div class="card-header">
        <h1>{{ required ? 'Choose your own password' : 'Change password' }}</h1>
        <p class="description">
          {{ required
            ? 'You signed in with a temporary password. Replace it before continuing; only you will know the new one.'
            : 'Your other signed-in devices will be signed out.' }}
        </p>
      </div>
      <div class="card-content stack">
        <div class="field">
          <label for="current">{{ required ? 'Temporary password' : 'Current password' }}</label>
          <input id="current" v-model="current" class="input" type="password" autocomplete="current-password" required />
        </div>
        <div class="field">
          <label for="new">New password</label>
          <input id="new" v-model="next" class="input" type="password" autocomplete="new-password" minlength="12" required />
          <span class="cell-secondary">At least 12 characters. A short sentence is easiest to remember.</span>
        </div>
        <div class="field">
          <label for="confirm">Confirm new password</label>
          <input id="confirm" v-model="confirm" class="input" type="password" autocomplete="new-password" required />
        </div>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save password' }}</button>
        <button class="btn btn-outline" type="button" @click="cancel">{{ required ? 'Sign out' : 'Cancel' }}</button>
      </div>
    </form>
  </div>
</template>
