<script setup lang="ts">
import { computed, onMounted, reactive, ref } from 'vue'
import AppDialog from '../components/AppDialog.vue'
import RowActions, { type Action } from '../components/RowActions.vue'
import { api, ApiError, formatTime } from '../api'
import { notify } from '../ui'
import { can } from '../session'

interface Template { id: string; name: string; body: string }
interface Campaign { id: string; name: string; body: string; audience: string; recipients: number; created_at: string }

const templates = ref<Template[]>([])
const campaigns = ref<Campaign[]>([])
const loading = ref(false)
const busy = ref(false)
const error = ref('')
const sendDialog = ref(false)
const tplDialog = ref(false)
const canManage = computed(() => can('customers.manage'))
const send = reactive({ name: '', body: '', audience: 'all_customers', template: '' })
const tpl = reactive({ name: '', body: '' })
const audiences: Record<string, string> = { all_customers: 'All customers', hotspot_buyers: 'Hotspot buyers (last 90 days)' }
const left = computed(() => 160 - send.body.length)

async function load() {
  loading.value = true
  try {
    const [t, c] = await Promise.all([api<Template[]>('GET', '/sms/templates'), api<Campaign[]>('GET', '/sms/campaigns')])
    templates.value = t
    campaigns.value = c
    error.value = ''
  } catch (e) {
    error.value = e instanceof Error ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function useTemplate() {
  const t = templates.value.find((x) => x.id === send.template)
  if (t) { send.body = t.body; if (!send.name) send.name = t.name }
}

async function sendCampaign() {
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/sms/campaigns', { name: send.name, body: send.body, audience: send.audience })
    sendDialog.value = false
    Object.assign(send, { name: '', body: '', audience: 'all_customers', template: '' })
    notify('success', 'created')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not send the campaign'
  } finally {
    busy.value = false
  }
}

async function saveTemplate() {
  busy.value = true
  error.value = ''
  try {
    await api('POST', '/sms/templates', { name: tpl.name, body: tpl.body })
    tplDialog.value = false
    tpl.name = ''
    tpl.body = ''
    notify('success', 'saved')
    await load()
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : 'Could not save the template'
  } finally {
    busy.value = false
  }
}

const tplActions: Action[] = [{ key: 'delete', label: 'Delete', destructive: true, icon: 'trash', short: 'Delete' }]
async function actTemplate(row: Template, key: string) {
  if (key !== 'delete') return
  busy.value = true
  try {
    await api('DELETE', `/sms/templates/${row.id}`)
    notify('success', 'updated')
    await load()
  } catch (e) {
    if (!(e instanceof ApiError)) notify('error', 'failed')
  } finally {
    busy.value = false
  }
}

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>SMS campaigns</h1>
        <p class="muted">Send one message to a group. Opted-out numbers are skipped, and texts go out between 8am and 8pm. SMS notices must be switched on.</p>
      </div>
      <button v-if="canManage" class="btn" @click="sendDialog = true">New campaign</button>
    </div>
    <p v-if="error && !sendDialog && !tplDialog" class="error-text" role="alert">{{ error }}</p>

    <div class="card">
      <div class="card-header"><h2>Sent campaigns</h2></div>
      <div class="card-content">
        <table v-if="campaigns.length">
          <thead><tr><th>Campaign</th><th>Group</th><th>Texts queued</th><th>When</th></tr></thead>
          <tbody>
            <tr v-for="c in campaigns" :key="c.id">
              <td><div class="cell-primary">{{ c.name }}</div><div class="cell-secondary">{{ c.body }}</div></td>
              <td>{{ audiences[c.audience] ?? c.audience }}</td>
              <td>{{ c.recipients }}</td>
              <td>{{ formatTime(c.created_at) }}</td>
            </tr>
          </tbody>
        </table>
        <p v-else class="empty">{{ loading ? 'Loading…' : 'No campaigns yet.' }}</p>
      </div>
    </div>

    <div class="card">
      <div class="card-header">
        <h2>Templates</h2>
        <p class="description">Saved messages you can start a campaign from.</p>
      </div>
      <div class="card-content">
        <button v-if="canManage" class="btn btn-outline" @click="tplDialog = true">Add template</button>
        <table v-if="templates.length">
          <thead><tr><th>Name</th><th>Message</th><th v-if="canManage" /></tr></thead>
          <tbody>
            <tr v-for="t in templates" :key="t.id">
              <td>{{ t.name }}</td>
              <td>{{ t.body }}</td>
              <td v-if="canManage"><RowActions :actions="tplActions" label="Template actions" :disabled="busy" @select="actTemplate(t, $event)" /></td>
            </tr>
          </tbody>
        </table>
        <p v-else class="empty">No templates yet.</p>
      </div>
    </div>

    <AppDialog v-if="sendDialog" title="New campaign" :busy="busy" @close="sendDialog = false">
      <form class="dialog-form" aria-label="New campaign" @submit.prevent="sendCampaign">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="c-name">Name</label><input id="c-name" v-model="send.name" class="input" maxlength="60" required /></div>
        <div class="field"><label for="c-aud">Send to</label>
          <select id="c-aud" v-model="send.audience" class="input"><option v-for="(label, key) in audiences" :key="key" :value="key">{{ label }}</option></select>
        </div>
        <div v-if="templates.length" class="field"><label for="c-tpl">Start from a template</label>
          <select id="c-tpl" v-model="send.template" class="input" @change="useTemplate"><option value="">None</option><option v-for="t in templates" :key="t.id" :value="t.id">{{ t.name }}</option></select>
        </div>
        <div class="field"><label for="c-body">Message ({{ left }} characters left)</label><textarea id="c-body" v-model="send.body" class="input" maxlength="160" rows="3" required /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy || !send.name || !send.body">{{ busy ? 'Sending…' : 'Send campaign' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="sendDialog = false">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="tplDialog" title="Add template" :busy="busy" @close="tplDialog = false">
      <form class="dialog-form" aria-label="Add template" @submit.prevent="saveTemplate">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="t-name">Name</label><input id="t-name" v-model="tpl.name" class="input" maxlength="60" required /></div>
        <div class="field"><label for="t-body">Message</label><textarea id="t-body" v-model="tpl.body" class="input" maxlength="160" rows="3" required /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy || !tpl.name || !tpl.body">{{ busy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="tplDialog = false">Cancel</button>
        </div>
      </form>
    </AppDialog>
  </div>
</template>
