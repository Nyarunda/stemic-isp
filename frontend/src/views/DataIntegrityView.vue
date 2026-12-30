<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { api, formatKes } from '../api'

// Read-only data checks. Nothing here changes anything: each finding names the records to fix on their own screens.
type Check = { key: string; title: string; help: string; count: number; sample: { id: string; label: string }[] }
type Books = { wallets_minor: number; wallet_liability_minor: number; debits_minor: number; credits_minor: number; ok: boolean }
const checks = ref<Check[]>([])
const books = ref<Books | null>(null)
const loading = ref(true)
const error = ref('')

async function load() {
  loading.value = true; error.value = ''
  try {
    const r = await api<{ checks: Check[]; books: Books | null }>('GET', '/data-integrity')
    checks.value = r.checks; books.value = r.books
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally { loading.value = false }
}
onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Data checks</h1>
        <p class="muted">Things that are allowed but are usually mistakes. This page only reads: fix each one on its own screen. Showing up to 20 records per check.</p>
      </div>
      <button class="btn btn-outline" type="button" :disabled="loading" @click="load">{{ loading ? 'Checking…' : 'Check again' }}</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <div v-if="books" class="card">
      <div class="card-header"><h2>Books</h2><p class="description">Customer wallets must equal the wallet liability, and debits must equal credits.</p></div>
      <div class="card-content">
        <p><span class="badge" :class="books.ok ? 'badge-success' : 'badge-destructive'">{{ books.ok ? 'Balanced' : 'Does not agree' }}</span></p>
        <p class="muted small">Wallets {{ formatKes(books.wallets_minor) }} · liability {{ formatKes(books.wallet_liability_minor) }} · debits {{ formatKes(books.debits_minor) }} · credits {{ formatKes(books.credits_minor) }}</p>
        <p v-if="!books.ok" class="error-text">The books do not agree. Do not adjust anything by hand; tell support so it can be traced.</p>
      </div>
    </div>
    <div v-for="c in checks" :key="c.key" class="card">
      <div class="card-header">
        <h2>{{ c.title }} <span class="badge" :class="c.count ? 'badge-warning' : 'badge-success'">{{ c.count ? c.count : 'None' }}</span></h2>
        <p class="description">{{ c.help }}</p>
      </div>
      <div v-if="c.sample.length" class="card-content">
        <ul class="attention" role="list">
          <li v-for="i in c.sample" :key="i.id"><span class="mono">{{ i.label }}</span></li>
        </ul>
        <p v-if="c.count > c.sample.length" class="muted small">And {{ c.count - c.sample.length }} more.</p>
      </div>
    </div>
  </div>
</template>
