<script setup lang="ts">
import { ref } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ApiError } from '../api'
import { notify } from '../ui'
import { login, nextStep } from '../session'

const router = useRouter()
const route = useRoute()
const identifier = ref('')
const password = ref('')
const busy = ref(false)

async function submit() {
  busy.value = true
  try {
    const me = await login(identifier.value, password.value)
    password.value = ''
    const next = typeof route.query.next === 'string' && route.query.next.startsWith('/') ? route.query.next : '/dashboard'
    await router.push(nextStep(me) ?? next)
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'unreachable')
    else if (e.code === 'bad_origin') notify('error', 'originBlocked')
    else if (e.status !== 429 && e.status < 500) notify('error', 'signInFailed')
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
          <label for="login">Email, mobile number or username</label>
          <input id="login" v-model="identifier" class="input" type="text" autocomplete="username" autocapitalize="none" spellcheck="false" placeholder="0712 345 678 or you@isp.co.ke" required />
        </div>
        <div class="field">
          <label for="password">Password</label>
          <input id="password" v-model="password" class="input" type="password" autocomplete="current-password" required />
        </div>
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
