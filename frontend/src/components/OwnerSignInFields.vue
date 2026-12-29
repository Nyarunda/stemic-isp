<script setup lang="ts">
// Name, username and optional mobile, email and temporary password for a handed-over sign-in.
export interface SignInFields { name: string; username: string; phone: string; email: string; password: string }
const model = defineModel<SignInFields>({ required: true })
const props = defineProps<{ idPrefix: string; nameLabel?: string }>()
const id = (n: string) => props.idPrefix + '-' + n
</script>

<template>
  <div class="field"><label :for="id('name')">{{ nameLabel ?? 'Name' }}</label><input :id="id('name')" v-model="model.name" class="input" required maxlength="200" autocomplete="off" /></div>
  <div class="field"><label :for="id('user')">Username</label><input :id="id('user')" v-model="model.username" class="input mono" required minlength="3" maxlength="32" autocapitalize="none" autocomplete="off" placeholder="jane.doe" /></div>
  <div class="field"><label :for="id('phone')">Mobile number (optional)</label><input :id="id('phone')" v-model="model.phone" class="input mono" type="tel" inputmode="tel" placeholder="0712 345 678" autocomplete="off" /></div>
  <div class="field"><label :for="id('email')">Email (optional)</label><input :id="id('email')" v-model="model.email" class="input" type="email" autocomplete="off" /></div>
  <div class="field"><label :for="id('pw')">Temporary password (optional)</label><input :id="id('pw')" v-model="model.password" class="input mono" type="text" autocomplete="off" placeholder="Leave empty to generate one" /></div>
</template>
