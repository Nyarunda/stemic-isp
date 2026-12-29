<script setup lang="ts">
import AppDialog from './AppDialog.vue'
import CustomersImportView from '../views/CustomersImportView.vue'
const emit = defineEmits<{ close: []; imported: [] }>()
</script>
<template>
  <AppDialog wide title="Import customers" @close="emit('close')">
    <CustomersImportView embedded @imported="emit('imported')" />
  </AppDialog>
</template>
