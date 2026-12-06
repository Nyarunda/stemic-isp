<script setup lang="ts">
import { onMounted, ref } from 'vue'

type Check = 'pending' | 'healthy' | 'unavailable'
const api = ref<Check>('pending')
const database = ref<Check>('pending')
const checking = ref(false)
const checkedAt = ref('Not checked')

async function check(path: string, expected: string): Promise<Check> {
  try {
    const response = await fetch(path, { cache: 'no-store', signal: AbortSignal.timeout(4000) })
    if (!response.ok) return 'unavailable'
    const payload: unknown = await response.json()
    return typeof payload === 'object' && payload !== null && 'status' in payload && payload.status === expected
      ? 'healthy' : 'unavailable'
  } catch {
    return 'unavailable'
  }
}
async function refresh() {
  if (checking.value) return
  checking.value = true
  const [live, ready] = await Promise.all([check('/health/live', 'ok'), check('/health/ready', 'ready')])
  api.value = live
  database.value = ready
  checkedAt.value = new Date().toLocaleTimeString()
  checking.value = false
}
onMounted(refresh)
</script>

<template>
  <main>
    <header><span class="eyebrow">ENGINEERING / PHASE 1A</span><h1>ISP Platform</h1>
      <p>Development environment · foundation verification</p></header>
    <section aria-label="Service health" class="cards" aria-live="polite">
      <article><span>Rust API</span><strong :data-state="api">{{ api }}</strong><small>Process liveness</small></article>
      <article><span>PostgreSQL</span><strong :data-state="database">{{ database }}</strong><small>Connectivity and schema readiness</small></article>
    </section>
    <div class="actions"><button :disabled="checking" @click="refresh">{{ checking ? 'Checking…' : 'Refresh checks' }}</button><small>Last check: {{ checkedAt }}</small></div>
    <section class="note"><h2>Next milestone</h2><p>Tenant accounts, authentication, permissions and durable audit records. No router or payment operations are enabled in this starter.</p></section>
  </main>
</template>

<style>
:root { font-family: system-ui, sans-serif; color: #e7edf6; background: #101827; font-synthesis: none; }
* { box-sizing: border-box; }
body { margin: 0; }
main { max-width: 900px; margin: auto; padding: 64px 24px; }
.eyebrow { font-size: .75rem; font-weight: 700; letter-spacing: .14em; color: #76b7ed; }
h1 { font-size: clamp(2rem, 5vw, 3.25rem); margin: 12px 0; }
p, small { color: #b6c3d3; line-height: 1.6; }
.cards { display: grid; grid-template-columns: repeat(auto-fit, minmax(230px, 1fr)); gap: 16px; margin: 32px 0 20px; }
article, .note { background: #1a2638; border: 1px solid #344357; border-radius: 12px; padding: 22px; }
article { display: grid; gap: 12px; }
strong { font-size: 1.5rem; text-transform: capitalize; }
strong[data-state='healthy'] { color: #7de1ba; }
strong[data-state='unavailable'] { color: #ff9e9e; }
.actions { display: flex; align-items: center; flex-wrap: wrap; gap: 16px; margin-bottom: 36px; }
button { border: 0; border-radius: 8px; padding: 12px 18px; font: inherit; font-weight: 700; color: #132238; background: #91c9fa; cursor: pointer; }
button:disabled { opacity: .6; cursor: wait; }
button:focus-visible { outline: 3px solid white; outline-offset: 3px; }
h2 { font-size: 1.2rem; margin-top: 0; }
.note p { margin-bottom: 0; }
</style>
