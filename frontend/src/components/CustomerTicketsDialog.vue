<script setup lang="ts">
import { ref } from 'vue'
import AppDialog from './AppDialog.vue'
import TicketDialog from './TicketDialog.vue'
import TicketsView from '../views/TicketsView.vue'
// A customer's tickets (or the new-ticket form on top of them) in a window; a ticket opens in a second window.
defineProps<{ customerId: string; name: string; create?: boolean }>()
const emit = defineEmits<{ close: [] }>()
const open = ref('')
</script>
<template>
  <AppDialog wide :title="(create ? 'New ticket · ' : 'Tickets · ') + name" @close="emit('close')">
    <TicketsView :customer-id="customerId" :create="create" embedded @open="open = $event" />
  </AppDialog>
  <TicketDialog v-if="open" :ticket-id="open" @close="open = ''" />
</template>
