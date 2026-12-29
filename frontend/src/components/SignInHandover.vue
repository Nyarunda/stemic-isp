<script setup lang="ts">
import { formatTime } from '../api'
import { notify } from '../ui'

// Sign-in details to hand to a person: shown once, never stored in the browser or sent anywhere else.
defineProps<{ username: string; password?: string | null; expires: string }>()
const emit = defineEmits<{ dismiss: [] }>()
async function copy(text: string) {
  try { await navigator.clipboard.writeText(text); notify('success', 'copied') } catch { notify('error', 'copyFailed') }
}
</script>

<template>
  <div class="stack">
    <p class="muted">Give these to the person. They sign in with the username (or their mobile number if one was set) and must choose a new password at first sign-in, then set up two-step sign-in.</p>
    <dl class="details">
      <dt>Username</dt>
      <dd class="row"><span class="mono">{{ username }}</span><button class="btn btn-outline btn-sm" type="button" @click="copy(username)">Copy</button></dd>
      <template v-if="password">
        <dt>Temporary password</dt>
        <dd class="row"><span class="mono">{{ password }}</span><button class="btn btn-outline btn-sm" type="button" @click="copy(password)">Copy</button></dd>
      </template>
      <dt>Valid until</dt>
      <dd>{{ formatTime(expires) }}</dd>
    </dl>
    <p v-if="password" class="muted small">This password is shown once. Close this window only after you have passed it on; if it is lost, reset it.</p>
    <div class="dialog-actions"><button class="btn" type="button" @click="emit('dismiss')">Done</button></div>
  </div>
</template>

<style scoped>
.details { display: grid; grid-template-columns: max-content 1fr; gap: 8px 16px; margin: 0; }
.details dt { color: var(--muted-foreground); }
.details dd { margin: 0; }
.row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
</style>
