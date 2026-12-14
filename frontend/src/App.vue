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
    <section class="panel">
      <div class="mark" aria-hidden="true">
        <svg viewBox="0 0 64 64" width="72" height="72" fill="none" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round">
          <path d="M10 26a32 32 0 0 1 44 0" opacity=".35" />
          <path d="M17 34a22 22 0 0 1 30 0" opacity=".6" />
          <path d="M24 42a12 12 0 0 1 16 0" />
          <circle cx="32" cy="50" r="2.5" fill="currentColor" stroke="none" />
          <path d="M14 10l36 44" class="slash" />
        </svg>
      </div>
      <h1>We can't reach the service</h1>
      <p class="lead">Something went wrong on our side. Your information is safe, and nothing you did caused this.</p>
      <button class="btn retry" type="button" :disabled="retrying" @click="retry">
        <span v-if="retrying" class="spin" aria-hidden="true" />
        {{ retrying ? 'Trying again…' : 'Try again' }}
      </button>
      <p class="hint">If it keeps happening, wait a minute or contact your administrator.</p>
    </section>
  </main>
  <RouterView v-else />
</template>
<style scoped>
.unavailable { min-height:100dvh; display:grid; place-items:center; padding:24px;
  background:radial-gradient(70rem 30rem at 50% -10%, color-mix(in srgb, var(--destructive) 14%, transparent), transparent 70%), var(--background); }
.panel { width:min(440px,100%); text-align:center; display:grid; gap:14px; justify-items:center; padding:36px 28px 28px;
  background:var(--card); color:var(--card-foreground); border:1px solid var(--border); border-radius:var(--radius-xl); box-shadow:var(--shadow-md); }
.mark { width:104px; height:104px; display:grid; place-items:center; border-radius:50%; color:var(--destructive);
  background:color-mix(in srgb, var(--destructive) 10%, transparent); box-shadow:0 0 0 8px color-mix(in srgb, var(--destructive) 6%, transparent); }
.slash { stroke:var(--destructive); }
h1 { margin:6px 0 0; font-size:1.5rem; line-height:1.2; letter-spacing:-.01em; }
.lead { margin:0; color:var(--muted-foreground); line-height:1.55; }
.retry { min-width:160px; height:44px; font-size:1rem; display:inline-flex; gap:8px; align-items:center; justify-content:center; margin-top:6px; }
.hint { margin:4px 0 0; font-size:.85rem; color:var(--muted-foreground); }
.spin { width:16px; height:16px; border-radius:50%; border:2px solid currentColor; border-right-color:transparent; animation:spin .8s linear infinite; }
@keyframes spin { to { transform:rotate(360deg); } }
@media (prefers-reduced-motion: reduce) { .spin { animation:none; } }
</style>
