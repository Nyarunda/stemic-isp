<script setup lang="ts">
import { ref } from 'vue'
import ToastHost from './components/ToastHost.vue'
import { loadSession, session } from './session'

const retrying = ref(false)
async function retry() {
  if (retrying.value) return
  retrying.value = true
  try {
    await loadSession()
    // Reload so the route guards run again with the recovered session.
    if (!session.unavailable) window.location.reload()
  } finally { retrying.value = false }
}
</script>
<template>
  <ToastHost />
  <main v-if="session.unavailable" class="unavailable" role="alert">
    <h1>Something went wrong</h1>
    <p>We could not reach the service. Please try again in a moment.</p>
    <button class="btn" type="button" :disabled="retrying" @click="retry">{{ retrying ? 'Trying…' : 'Try again' }}</button>
  </main>
  <RouterView v-else />
</template>
<style scoped>
.unavailable { max-width:420px; margin:20vh auto 0; padding:24px; text-align:center; display:grid; gap:12px; justify-items:center; }
.unavailable h1 { margin:0; font-size:1.4rem; }
.unavailable p { margin:0; color:var(--muted-foreground, #666); }
</style>
