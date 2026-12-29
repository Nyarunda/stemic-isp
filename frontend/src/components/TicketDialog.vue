<script setup lang="ts">
import AppDialog from './AppDialog.vue'
import TicketDetailView from '../views/TicketDetailView.vue'
defineProps<{ ticketId: string }>()
const emit = defineEmits<{ close: [] }>()
</script>
<template>
  <AppDialog wide title="Ticket" @close="emit('close')">
    <TicketDetailView :ticket-id="ticketId" embedded />
  </AppDialog>
</template>
