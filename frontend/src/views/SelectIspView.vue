<script setup lang="ts">
import { computed, ref } from 'vue'
import { useRouter } from 'vue-router'
import { ApiError } from '../api'
import { logout, nextStep, selectTenant, session } from '../session'

const router = useRouter()
const memberships = computed(() => session.me?.memberships ?? [])
const error = ref('')

async function choose(id: string) {
  error.value = ''
  try {
    const me = await selectTenant(id)
    await router.push(nextStep(me) ?? '/dashboard')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not switch ISP.'
  }
}

async function signOut() {
  await logout()
  await router.push('/login')
}
</script>

<template>
  <div class="auth">
    <div class="card auth-card">
      <div class="card-header">
        <h1>Choose an ISP</h1>
        <p class="description">You have access to more than one ISP.</p>
      </div>
      <div class="card-content stack">
        <button v-for="m in memberships" :key="m.tenant_id" class="btn btn-outline choice" type="button" @click="choose(m.tenant_id)">
          <span>{{ m.name }}</span><span class="badge badge-outline">{{ m.role }}</span>
        </button>
        <p v-if="memberships.length === 0" class="muted">Your account is not linked to an ISP yet. Contact Stemic support.</p>
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <RouterLink class="btn btn-outline" to="/invite">Accept an invitation</RouterLink>
        <button class="btn btn-ghost" type="button" @click="signOut">Sign out</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.auth { min-height: 100vh; display: grid; place-items: center; padding: 16px; background: var(--sidebar); }
.auth-card { width: 100%; max-width: 420px; }
.stack { display: flex; flex-direction: column; gap: 10px; }
.choice { justify-content: space-between; }
</style>
