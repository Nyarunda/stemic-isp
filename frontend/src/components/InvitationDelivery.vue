<script setup lang="ts">
import { computed } from 'vue'
import type { IssuedInvitation } from '../api'

const props = defineProps<{ issued: IssuedInvitation }>()
const emit = defineEmits<{ dismiss: [] }>()
const link = computed(() => props.issued.token
  ? window.location.origin + '/invite#' + props.issued.token
  : '')
</script>

<template>
  <div class="card">
    <div class="card-header">
      <h2>Invitation for {{ issued.invitation.email }}</h2>
      <p v-if="issued.delivery === 'queued'" class="description">Accepted by the mail relay. The recipient must accept the invitation; inbox delivery is not confirmed.</p>
      <p v-else-if="issued.delivery === 'failed'" class="error-text" role="alert">Mail submission failed. The invitation is recorded. Resend to rotate the old link and try delivery again.</p>
      <p v-else-if="issued.token" class="description">Development only. This link is shown once; share it only with the intended test recipient.</p>
      <p v-else class="description">Delivery is pending. Check the invitation list before resending.</p>
    </div>
    <div class="card-content">
      <div v-if="link" class="field">
        <label for="dev-invite-link">One-time development link</label>
        <input id="dev-invite-link" class="input mono" :value="link" readonly autocomplete="off" @focus="($event.target as HTMLInputElement).select()" />
      </div>
      <button class="btn btn-outline" type="button" @click="emit('dismiss')">Dismiss</button>
    </div>
  </div>
</template>
