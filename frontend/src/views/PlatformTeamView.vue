<script setup lang="ts">
import Empty from '../components/Empty.vue'
import AppDialog from '../components/AppDialog.vue'
import { computed, onMounted, reactive, ref } from 'vue'
import { api, ApiError } from '../api'
import { canPlatform } from '../session'
import { notify } from '../ui'

// The platform team's own roster. It is for our support staff, not for any ISP.
type Status = 'leave' | 'off_today' | 'available' | 'off_shift'
type Member = { user_id: string; name: string; shift: 'day' | 'night'; title: string; status: Status; leave_until: string | null; leave_note: string | null }
type Day = { day_of_week: number; off_user_id: string | null; forward_to_user_id: string | null; cover_user_id: string | null; notes: string }
type Team = { today: number; members: Member[]; schedule: Day[] }

const team = ref<Team | null>(null)
const loading = ref(true)
const busy = ref(false)
const error = ref('')
const canManage = computed(() => canPlatform('platform.staff.manage'))
const dayNames = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday']
const shiftText = { day: 'Day shift 8:00 to 19:00', night: 'Night shift 15:00 to 23:00' }
const statusText: Record<Status, string> = { leave: 'On leave', off_today: 'Off today', available: 'Available', off_shift: 'Off shift' }
const statusTone: Record<Status, string> = { leave: 'badge-warning', off_today: 'badge-warning', available: 'badge-success', off_shift: 'badge-outline' }

type Dialog = 'member' | 'leave' | 'day' | null
const dialog = ref<Dialog>(null)
const target = ref<Member | null>(null)
const memberForm = reactive({ shift: 'day', title: '' })
const leaveForm = reactive({ until: '', note: '' })
const dayForm = reactive({ day: 0, off: '', forward: '', cover: '', notes: '' })

const nameOf = (id: string | null) => team.value?.members.find((m) => m.user_id === id)?.name ?? ''
const today = () => new Intl.DateTimeFormat('en-CA', { timeZone: 'Africa/Nairobi' }).format(new Date())

async function load() {
  loading.value = true
  try {
    team.value = await api<Team>('GET', '/platform/team')
    error.value = ''
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    loading.value = false
  }
}

function close() { if (!busy.value) { dialog.value = null; error.value = '' } }

async function run(work: () => Promise<Team>) {
  busy.value = true
  error.value = ''
  try {
    team.value = await work()
    dialog.value = null
    notify('success', 'updated')
  } catch (e) {
    error.value = e instanceof ApiError ? e.message : String(e)
  } finally {
    busy.value = false
  }
}

function editMember(m: Member) {
  target.value = m
  Object.assign(memberForm, { shift: m.shift, title: m.title })
  error.value = ''
  dialog.value = 'member'
}
const saveMember = () => target.value && run(() => api<Team>('PUT', `/platform/team/members/${target.value!.user_id}`, { shift: memberForm.shift, title: memberForm.title }))

function openLeave(m: Member) {
  target.value = m
  Object.assign(leaveForm, { until: '', note: '' })
  error.value = ''
  dialog.value = 'leave'
}
const saveLeave = () => target.value && run(() => api<Team>('POST', `/platform/team/members/${target.value!.user_id}/leave`, { until: leaveForm.until || null, note: leaveForm.note }))
const endLeave = (m: Member) => run(() => api<Team>('DELETE', `/platform/team/members/${m.user_id}/leave`))

function editDay(d: Day) {
  Object.assign(dayForm, { day: d.day_of_week, off: d.off_user_id ?? '', forward: d.forward_to_user_id ?? '', cover: d.cover_user_id ?? '', notes: d.notes })
  error.value = ''
  dialog.value = 'day'
}
const saveDay = () => run(() => api<Team>('PUT', `/platform/team/schedule/${dayForm.day}`, {
  off_user_id: dayForm.off || null, forward_to_user_id: dayForm.forward || null, cover_user_id: dayForm.cover || null, notes: dayForm.notes,
}))

onMounted(load)
</script>

<template>
  <div class="page">
    <div class="page-head">
      <div>
        <h1>Support team roster</h1>
        <p class="muted">Who is on shift, who is away, and who takes calls each day. This is for our own support staff.</p>
      </div>
    </div>
    <p v-if="error && !dialog" class="error-text" role="alert">{{ error }}</p>

    <AppDialog v-if="dialog === 'member' && target" :title="'Shift · ' + target.name" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="Edit shift" @submit.prevent="saveMember">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="tm-shift">Shift</label>
          <select id="tm-shift" v-model="memberForm.shift" class="input"><option value="day">{{ shiftText.day }}</option><option value="night">{{ shiftText.night }}</option></select>
        </div>
        <div class="field"><label for="tm-title">Role (optional)</label><input id="tm-title" v-model="memberForm.title" class="input" maxlength="60" placeholder="Technical support" autocomplete="off" /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'leave' && target" :title="'Mark on leave · ' + target.name" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="Mark on leave" @submit.prevent="saveLeave">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="tl-until">Back after (optional)</label><input id="tl-until" v-model="leaveForm.until" class="input" type="date" :min="today()" /></div>
        <div class="field"><label for="tl-note">Note (optional)</label><input id="tl-note" v-model="leaveForm.note" class="input" maxlength="120" placeholder="Annual leave" autocomplete="off" /></div>
        <p class="hint span-2">Leave counts from today. Leave the date empty to keep them away until you end it.</p>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Mark on leave' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <AppDialog v-if="dialog === 'day' && team" :title="dayNames[dayForm.day] + ' plan'" :busy="busy" @close="close">
      <form class="dialog-form" aria-label="Edit day plan" @submit.prevent="saveDay">
        <p v-if="error" class="error-text" role="alert">{{ error }}</p>
        <div class="field"><label for="td-off">Who is off</label>
          <select id="td-off" v-model="dayForm.off" class="input"><option value="">No one</option><option v-for="m in team.members" :key="m.user_id" :value="m.user_id">{{ m.name }}</option></select>
        </div>
        <div class="field"><label for="td-fwd">Forward calls to</label>
          <select id="td-fwd" v-model="dayForm.forward" class="input"><option value="">No one</option><option v-for="m in team.members" :key="m.user_id" :value="m.user_id">{{ m.name }}</option></select>
        </div>
        <div class="field"><label for="td-cover">Covers other duties</label>
          <select id="td-cover" v-model="dayForm.cover" class="input"><option value="">No one</option><option v-for="m in team.members" :key="m.user_id" :value="m.user_id">{{ m.name }}</option></select>
        </div>
        <div class="field"><label for="td-notes">Note (optional)</label><input id="td-notes" v-model="dayForm.notes" class="input" maxlength="120" autocomplete="off" /></div>
        <div class="dialog-actions">
          <button class="btn" type="submit" :disabled="busy">{{ busy ? 'Saving…' : 'Save plan' }}</button>
          <button class="btn btn-outline" type="button" :disabled="busy" @click="close">Cancel</button>
        </div>
      </form>
    </AppDialog>

    <div class="card card-flush">
      <div class="card-header"><h2>Team</h2><p class="description">{{ team?.members.length ?? 0 }} on the team. Times are Nairobi time.</p></div>
      <div class="table-wrap">
        <table v-if="team?.members.length">
          <thead><tr><th>Name</th><th>Shift</th><th>Now</th><th v-if="canManage">Actions</th></tr></thead>
          <tbody>
            <tr v-for="m in team.members" :key="m.user_id">
              <td><div class="cell-primary">{{ m.name }}</div><div v-if="m.title" class="cell-secondary">{{ m.title }}</div></td>
              <td>{{ m.shift === 'day' ? 'Day' : 'Night' }}</td>
              <td>
                <span class="badge" :class="statusTone[m.status]">{{ statusText[m.status] }}</span>
                <div v-if="m.status === 'leave'" class="cell-secondary">{{ m.leave_until ? 'Back after ' + m.leave_until : 'Until ended' }}<template v-if="m.leave_note"> · {{ m.leave_note }}</template></div>
              </td>
              <td v-if="canManage" class="row-buttons">
                <button class="btn btn-outline btn-sm" type="button" @click="editMember(m)">Shift</button>
                <button v-if="m.status === 'leave'" class="btn btn-outline btn-sm" type="button" :disabled="busy" @click="endLeave(m)">End leave</button>
                <button v-else class="btn btn-outline btn-sm" type="button" @click="openLeave(m)">Mark on leave</button>
              </td>
            </tr>
          </tbody>
        </table>
        <Empty v-else :loading="loading" text="No active platform staff." />
      </div>
    </div>

    <div class="card card-flush">
      <div class="card-header"><h2>Weekly call plan</h2><p class="description">Who is off each day, and who takes the calls.</p></div>
      <div class="table-wrap">
        <table v-if="team">
          <thead><tr><th>Day</th><th>Off</th><th>Calls go to</th><th>Covers duties</th><th>Note</th><th v-if="canManage"></th></tr></thead>
          <tbody>
            <tr v-for="d in team.schedule" :key="d.day_of_week" :class="{ today: d.day_of_week === team.today }">
              <td>{{ dayNames[d.day_of_week] }}<span v-if="d.day_of_week === team.today" class="badge badge-success"> Today</span></td>
              <td>{{ nameOf(d.off_user_id) || '—' }}</td>
              <td>{{ nameOf(d.forward_to_user_id) || '—' }}</td>
              <td>{{ nameOf(d.cover_user_id) || '—' }}</td>
              <td>{{ d.notes || '—' }}</td>
              <td v-if="canManage"><button class="btn btn-outline btn-sm" type="button" @click="editDay(d)">Edit</button></td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  </div>
</template>

<style scoped>
.row-buttons { display:flex; gap:6px; flex-wrap:wrap; }
.today td { background: color-mix(in srgb, var(--primary) 6%, transparent); }
</style>
