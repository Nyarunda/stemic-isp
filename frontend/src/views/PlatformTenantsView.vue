<script setup lang="ts">
import { onMounted, reactive, ref } from 'vue'
import { api, ApiError, formatTime, type TenantSummary } from '../api'

const rows = ref<TenantSummary[]>([])
const error = ref('')
const notice = ref('')
const showForm = ref(false)
const form = reactive({ slug: '', display_name: '', owner_email: '', owner_name: '', owner_password: '' })

async function load() {
  try {
    rows.value = await api<TenantSummary[]>('GET', '/platform/tenants')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

async function create() {
  error.value = ''
  try {
    const created = await api<TenantSummary>('POST', '/platform/tenants', { ...form })
    notice.value = `${created.display_name} created. The owner must set up two-step sign-in at first login.`
    Object.assign(form, { slug: '', display_name: '', owner_email: '', owner_name: '', owner_password: '' })
    showForm.value = false
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  }
}

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>ISP organisations</h1>
        <p class="muted">Platform administration. Every action here is audited as Stemic support.</p>
      </div>
      <button class="btn" type="button" @click="showForm = !showForm">{{ showForm ? 'Cancel' : 'New ISP' }}</button>
    </div>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="notice" class="notice">{{ notice }}</p>
    <form v-if="showForm" class="card" @submit.prevent="create">
      <div class="card-header"><h2>New ISP</h2><p class="description">Creates the organisation and its first owner.</p></div>
      <div class="card-content form-grid">
        <div class="field"><label for="dn">ISP name</label><input id="dn" v-model="form.display_name" class="input" required /></div>
        <div class="field"><label for="sl">Slug</label><input id="sl" v-model="form.slug" class="input mono" placeholder="oxywifi" required /></div>
        <div class="field"><label for="on">Owner name</label><input id="on" v-model="form.owner_name" class="input" required /></div>
        <div class="field"><label for="oe">Owner email</label><input id="oe" v-model="form.owner_email" class="input" type="email" required /></div>
        <div class="field">
          <label for="op">Owner initial password</label>
          <input id="op" v-model="form.owner_password" class="input" type="password" minlength="12" autocomplete="new-password" required />
        </div>
        <button class="btn" type="submit">Create</button>
      </div>
    </form>
    <div class="card card-flush">
      <div class="table-wrap">
        <table>
          <thead><tr><th>ISP</th><th>Status</th><th class="num">Staff</th><th>Created</th></tr></thead>
          <tbody>
            <tr v-for="t in rows" :key="t.id">
              <td><div class="cell-primary">{{ t.display_name }}</div><div class="cell-secondary mono">{{ t.slug }}</div></td>
              <td><span class="badge" :class="t.status === 'active' ? 'badge-success' : 'badge-warning'">{{ t.status }}</span></td>
              <td class="num">{{ t.members }}</td>
              <td class="muted">{{ formatTime(t.created_at) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-if="rows.length === 0" class="empty">No ISPs yet.</p>
      </div>
    </div>
  </div>
</template>
