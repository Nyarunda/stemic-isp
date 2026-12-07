<script setup lang="ts">
import { ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ApiError } from '../api'
import { login, nextStep } from '../session'

const router = useRouter()
const route = useRoute()
const email = ref('')
const password = ref('')
const error = ref('')
const busy = ref(false)

async function submit() {
  error.value = ''
  busy.value = true
  try {
    const me = await login(email.value, password.value)
    password.value = ''
    const next = typeof route.query.next === 'string' && route.query.next.startsWith('/') ? route.query.next : '/'
    await router.push(nextStep(me) ?? next)
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not reach the server.'
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div class="auth">
    <form class="card auth-card" @submit.prevent="submit">
      <div class="card-header">
        <h1>Sign in</h1>
        <p class="description">Stemic ISP administration</p>
      </div>
      <div class="card-content stack">
        <div class="field">
          <label for="email">Email</label>
          <input id="email" v-model="email" class="input" type="email" autocomplete="username" required />
        </div>
        <div class="field">
          <label for="password">Password</label>
          <input id="password" v-model="password" class="input" type="password" autocomplete="current-password" required />
        </div>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Signing in…' : 'Sign in' }}</button>
        <RouterLink class="btn btn-outline" to="/invite">I have an invitation</RouterLink>
      </div>
    </form>
  </div>
</template>

<style scoped>
.auth { min-height: 100vh; display: grid; place-items: center; padding: 16px; background: var(--sidebar); }
.auth-card { width: 100%; max-width: 380px; }
.stack { display: flex; flex-direction: column; gap: 14px; }
</style>
