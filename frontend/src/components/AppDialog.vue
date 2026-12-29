<script setup lang="ts">
import { nextTick, onMounted, onBeforeUnmount, ref } from 'vue'
const props=defineProps<{title:string; busy?:boolean; wide?:boolean}>()
const emit=defineEmits<{close:[]}>()
const dialog=ref<HTMLDialogElement|null>(null)
let opener:HTMLElement|null=null
let overflow=''
onMounted(async()=>{
  opener=document.activeElement instanceof HTMLElement ? document.activeElement : null
  overflow=document.body.style.overflow
  document.body.style.overflow='hidden'
  await nextTick()
  if(dialog.value && !dialog.value.open)dialog.value.showModal()
  dialog.value?.focus()
  document.dispatchEvent(new Event('stemic-dialog-change'))
})
onBeforeUnmount(()=>{
  dialog.value?.close()
  document.dispatchEvent(new Event('stemic-dialog-change'))
  document.body.style.overflow=overflow
  if(opener?.isConnected)opener.focus()
})
function close(){if(!props.busy)emit('close')}
function keyboard(event:KeyboardEvent){
  if(event.key!=='Tab')return
  const items=Array.from(dialog.value?.querySelectorAll<HTMLElement>('button:not([disabled]), input:not([disabled]):not([type=hidden]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex="0"]')??[]).filter(el=>el.getClientRects().length>0)
  const first=items[0], last=items[items.length-1]
  if(!first||!last){event.preventDefault();dialog.value?.focus();return}
  if(event.shiftKey&&(document.activeElement===first||document.activeElement===dialog.value)){event.preventDefault();last.focus()}
  else if(!event.shiftKey&&document.activeElement===last){event.preventDefault();first.focus()}
}
</script>
<template>
  <Teleport to="body">
    <dialog ref="dialog" class="app-dialog" :class="{ wide }" :aria-label="title" aria-modal="true" tabindex="-1" @cancel.prevent="close" @keydown="keyboard">
      <header class="dialog-head"><h2>{{ title }}</h2><button type="button" class="btn btn-ghost" :disabled="busy" aria-label="Close dialog" @click="close">×</button></header>
      <div class="dialog-content"><slot /></div>
    </dialog>
  </Teleport>
</template>
<style scoped>
.app-dialog { margin:auto;background:var(--background);color:var(--foreground);border:1px solid var(--border);border-radius:var(--radius-xl);padding:0;width:min(680px,calc(100% - 32px));max-height:90dvh;overflow:auto;box-shadow:var(--shadow-md); }
.app-dialog.wide { width:min(1000px,calc(100% - 32px)); }
.app-dialog::backdrop { background:var(--overlay); }
.dialog-head { display:flex;align-items:center;justify-content:space-between;padding:10px 12px 10px 16px;gap:12px;border-bottom:1px solid var(--border); }
.dialog-content { padding:14px 16px 16px;display:grid;gap:10px; }
@media(max-width:600px){.app-dialog{width:100%;max-width:100%;max-height:95dvh;margin:auto 0 0;border-radius:var(--radius-xl) var(--radius-xl) 0 0}.dialog-content{padding:12px}}
</style>
