<script setup lang="ts">
import { computed, ref } from 'vue'
import { RouterLink } from 'vue-router'
import { api, ApiError } from '../api'
import { notify } from '../ui'
import { can } from '../session'

interface RowReport { row: number; ok: boolean; problem: string | null }
interface Report { dry_run: boolean; rows: number; problems: number; imported: number; report: RowReport[] }

// Opened as a window over the customer list (embedded) or as its own page.
const props = defineProps<{ embedded?: boolean }>()
const emit = defineEmits<{ imported: [] }>()
const csv = ref('')
const report = ref<Report | null>(null)
const busy = ref(false)
const error = ref('')
const canManage = computed(() => can('customers.manage'))
const bad = computed(() => report.value?.report.filter((r) => !r.ok) ?? [])
const ready = computed(() => !!report.value && report.value.dry_run && report.value.problems === 0)
const done = ref(0)

function pick(event: Event) {
  const file = (event.target as HTMLInputElement).files?.[0]
  if (!file) return
  report.value = null
  done.value = 0
  const reader = new FileReader()
  reader.onload = () => { csv.value = String(reader.result ?? '') }
  reader.readAsText(file)
}

async function run(dryRun: boolean) {
  busy.value = true
  error.value = ''
  try {
    const r = await api<Report>('POST', '/customers/import', { csv: csv.value, dry_run: dryRun })
    report.value = r
    if (!dryRun) {
      done.value = r.imported
      emit('imported')
      csv.value = ''
      notify('success', 'created')
    }
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not read that file'
  } finally {
    busy.value = false
  }
}
</script>

<template>
  <div :class="props.embedded ? 'stack' : 'page'">
    <div v-if="!props.embedded" class="page-head">
      <div>
        <h1>Import customers</h1>
        <p class="muted">Add customers from a CSV file. The first row names the columns: name and phone are required; email, site and notes are optional. Up to 500 customers per file. Nobody is added unless every row is good.</p>
      </div>
      <RouterLink class="btn btn-outline" to="/customers">Back to customers</RouterLink>
    </div>
    <p v-else class="muted">The first row names the columns: name and phone are required; email, site and notes are optional. Up to 500 customers per file. Check the file first, then add.</p>
    <p v-if="!canManage" class="notice">You can view this page but not import.</p>
    <p v-if="error" class="error-text" role="alert">{{ error }}</p>
    <p v-if="done" class="notice" role="status">{{ done }} customers added.</p>

    <div :class="{ card: !props.embedded }">
      <div class="card-content stack">
        <div class="field"><label for="imp-file">CSV file</label><input id="imp-file" class="input" type="file" accept=".csv,text/csv" :disabled="!canManage || busy" @change="pick" /></div>
        <div class="field"><label for="imp-text">Or paste it here</label>
          <textarea id="imp-text" v-model="csv" class="input mono" rows="8" placeholder="name,phone,email,site,notes" :disabled="!canManage || busy" @input="report = null" />
        </div>
        <div class="dialog-actions">
          <button class="btn btn-outline" type="button" :disabled="!canManage || busy || !csv.trim()" @click="run(true)">{{ busy ? 'Checking…' : 'Check the file' }}</button>
          <button class="btn" type="button" :disabled="!canManage || busy || !ready" @click="run(false)">Add these customers</button>
        </div>
      </div>
    </div>

    <div v-if="report && report.dry_run" :class="{ card: !props.embedded }">
      <div class="card-header"><h2>Check result</h2></div>
      <div class="card-content">
        <p>{{ report.rows }} rows checked. <strong>{{ report.problems }}</strong> need fixing.</p>
        <table v-if="bad.length">
          <thead><tr><th>Row</th><th>Problem</th></tr></thead>
          <tbody><tr v-for="r in bad" :key="r.row"><td>{{ r.row }}</td><td>{{ r.problem }}</td></tr></tbody>
        </table>
        <p v-else class="muted">Every row is good. You can add these customers now.</p>
      </div>
    </div>
  </div>
</template>
