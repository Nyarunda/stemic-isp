<script setup lang="ts">
import AppDialog from './AppDialog.vue'
import CustomerBillingView from '../views/CustomerBillingView.vue'
defineProps<{ customerId: string; name: string }>()
const emit = defineEmits<{ close: [] }>()
</script>
<template>
  <AppDialog wide :title="'Billing · ' + name" @close="emit('close')">
    <CustomerBillingView :customer-ref="customerId" embedded />
  </AppDialog>
</template>
