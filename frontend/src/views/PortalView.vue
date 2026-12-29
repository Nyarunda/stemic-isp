<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRoute } from 'vue-router'
import { ApiError, api, formatDuration, formatKes, newKey, type HotspotOrder, type PassOffer, type PortalPage } from '../api'

// The page a phone sees when it joins an ISP's WiFi. No sign-in; everything
// shown comes from that ISP's own public portal address.
const route = useRoute()
const slug = computed(() => String(route.params.slug))
const page = ref<PortalPage | null>(null)
const missing = ref(false)
const error = ref('')
const choice = ref<PassOffer | null>(null)
const phone = ref('')
const busy = ref(false)
const order = ref<HotspotOrder | null>(null)
const voucher = ref('')
const voucherPhone = ref('')
const redeemed = ref<{ plan_name: string; duration_minutes: number } | null>(null)
interface StkView { id: string; order_id: string; state: string; amount_minor: number; phone_hint: string }
const stk = ref<StkView | null>(null)
const accessCode = ref('')
const codeBusy = ref(false)
const codeError = ref('')
let payKey = newKey()
const checking = ref(false)
const polling = ref(false)
const clock = ref(Date.now())
let pollDeadline = 0
let disposed = false
let orderKey = newKey()
let poll: ReturnType<typeof setInterval> | undefined

const palettes: Record<string, { bg: string; card: string; text: string; muted: string; border: string }> = {
  clean: { bg: '#f8fafc', card: '#ffffff', text: '#0f172a', muted: '#64748b', border: '#e2e8f0' },
  dark: { bg: '#0b1120', card: '#111a2e', text: '#f1f5f9', muted: '#94a3b8', border: '#22304d' },
  sunrise: { bg: '#fff7ed', card: '#ffffff', text: '#431407', muted: '#9a5b3b', border: '#fed7aa' },
  forest: { bg: '#f0fdf4', card: '#ffffff', text: '#052e16', muted: '#4d7c5a', border: '#bbf7d0' },
  classic: { bg: '#eef2f7', card: '#ffffff', text: '#1e293b', muted: '#5b6b82', border: '#cbd5e1' },
}
const style = computed(() => {
  const p = palettes[page.value?.theme ?? 'clean'] ?? palettes.clean!
  return {
    '--bg': p.bg, '--card': p.card, '--text': p.text, '--muted': p.muted, '--line': p.border,
    '--accent': page.value?.accent_color ?? '#0f766e',
  }
})

async function load() {
  try {
    page.value = await api<PortalPage>('GET', `/public/portal/${encodeURIComponent(slug.value)}`)
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) missing.value = true
    else error.value = 'This page could not be loaded. Please try again.'
  }
}

function pick(offer: PassOffer) {
  if (busy.value) return
  stopPolling()
  stk.value = null
  payKey = newKey()
  choice.value = offer
  order.value = null
  error.value = ''
  orderKey = newKey()
}

function stopPolling() {
  if (poll) { clearInterval(poll); poll = undefined }
  polling.value = false
}

const retryable = computed(() => !stk.value || ['expired', 'failed'].includes(stk.value.state))
const orderExpired = computed(() => !!order.value && Date.parse(order.value.expires_at) <= clock.value)

async function refreshOrder() {
  clock.value = Date.now()
  if (polling.value && clock.value >= pollDeadline) { stopPolling(); return }
  if (!order.value || checking.value || disposed || busy.value) return
  const id = order.value.id
  const base = `/public/portal/${encodeURIComponent(slug.value)}/orders/${id}`
  checking.value = true
  try {
    const current = await api<HotspotOrder>('GET', base)
    const payment = await api<StkView | null>('GET', `${base}/pay`)
    if (disposed || order.value?.id !== id || busy.value) return
    order.value = current
    stk.value = payment
    if (current.status === 'paid' || payment?.state === 'simulated_paid' || payment?.state === 'failed'
      || (orderExpired.value && (!payment || payment.state === 'expired'))) stopPolling()
  } catch {
    // A failed poll is not proof that payment failed.
  } finally {
    checking.value = false
  }
}

async function buy() {
  clock.value = Date.now()
  if (!choice.value || busy.value || checking.value || !retryable.value) return
  stopPolling()
  if (!phone.value.trim()) { error.value = 'Enter your M-Pesa phone number.'; return }
  if (orderExpired.value) { error.value = 'Order expired. Select a pass again.'; return }
  busy.value = true
  error.value = ''
  try {
    const base = `/public/portal/${encodeURIComponent(slug.value)}/orders`
    if (!order.value) {
      order.value = await api<HotspotOrder>('POST', base, {
        plan_id: choice.value.id, phone: phone.value, idempotency_key: orderKey,
      })
    }
    // A new attempt is explicit; reuse the key after an ambiguous HTTP error.
    if (stk.value && ['expired', 'failed'].includes(stk.value.state)) payKey = newKey()
    stk.value = null
    stk.value = await api<StkView>('POST', `${base}/${order.value.id}/pay`, { idempotency_key: payKey })
  } catch (e) {
    error.value = e instanceof ApiError && e.status === 429
      ? 'Too many attempts. Please wait and try again.'
      : e instanceof Error ? e.message : String(e)
  } finally {
    busy.value = false
    if (order.value && !disposed) {
      stopPolling()
      pollDeadline = Date.now() + 15 * 60 * 1000
      polling.value = true
      poll = setInterval(() => void refreshOrder(), 3000)
      void refreshOrder()
    }
  }
}

// The code that connects a paid pass to the WiFi. Asking again gives a new one
// and the old one stops working, until the pass is first used.
async function showCode() {
  if (!order.value || codeBusy.value) return
  codeBusy.value = true
  codeError.value = ''
  try {
    const r = await api<{ code: string }>('POST', `/public/portal/${encodeURIComponent(slug.value)}/orders/${order.value.id}/access-code`)
    accessCode.value = r.code
  } catch (e) {
    codeError.value = e instanceof ApiError && e.status === 409
      ? 'This pass is already in use, or too many new codes were made. Ask the ISP for help.'
      : 'Could not show your code. Please try again.'
  } finally {
    codeBusy.value = false
  }
}

async function redeemVoucher() {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    redeemed.value = await api<{ plan_name: string; duration_minutes: number }>(
      'POST', `/public/portal/${encodeURIComponent(slug.value)}/vouchers/redeem`,
      { code: voucher.value, phone: voucherPhone.value })
  } catch (e) {
    error.value = e instanceof ApiError && e.status === 429
      ? 'Too many wrong codes. Please wait a few minutes and try again.'
      : e instanceof ApiError && e.status === 400 ? e.message : 'Could not check the code. Please try again.'
  } finally {
    busy.value = false
  }
}

onMounted(load)
onUnmounted(() => { disposed = true; stopPolling() })
</script>

<template>
  <main class="portal" :style="style">
    <p v-if="missing" class="msg">This WiFi page is not available.</p>
    <p v-else-if="error && !page" class="msg">{{ error }}</p>
    <template v-else-if="page">
      <header>
        <h1>{{ page.display_name }}</h1>
        <p class="muted">Choose a pass to get online.</p>
      </header>
      <p v-if="page.notice" class="notice-box">{{ page.notice }}</p>
      <p v-if="(page.devices_per_pass ?? 1) > 1" class="muted">One pass works on up to {{ page.devices_per_pass }} devices at the same time.</p>
      <p v-if="page.sales_paused" class="notice-box" role="status">New purchases are paused because the network is down. Please try again soon. If you already have a voucher code you can still use it below.</p>
      <component :is="page.advert_link_url ? 'a' : 'div'" v-if="page.advert_image_url" class="advert" :href="page.advert_link_url || undefined" target="_blank" rel="noopener noreferrer sponsored">
        <img :src="page.advert_image_url" :alt="page.advert_alt || 'Advert'" loading="lazy" referrerpolicy="no-referrer" />
      </component>

      <section v-if="redeemed" class="card done" role="status">
        <h2>Voucher accepted</h2>
        <p>Your {{ formatDuration(redeemed.duration_minutes) }} pass is recorded. Keep this page open while we connect you.</p>
      </section>
      <section v-else-if="stk?.state === 'simulated_paid'" class="card done" role="status">
        <h2>Test payment confirmed (sandbox)</h2>
        <p>No real internet access or financial entry was created.</p>
      </section>
      <section v-else-if="order?.status === 'paid'" class="card done" role="status">
        <h2>Payment received</h2>
        <p>Your {{ formatDuration(order.duration_minutes) }} pass is recorded.</p>
        <p v-if="accessCode" class="code" role="status">Your code: <strong>{{ accessCode }}</strong><br />Use it as the user name and the password on the WiFi login page. Keep it private.</p>
        <button v-else type="button" :disabled="codeBusy" @click="showCode">{{ codeBusy ? 'Please wait…' : 'Show my WiFi code' }}</button>
        <p v-if="codeError" class="msg" role="alert">{{ codeError }}</p>
      </section>
      <template v-else>
        <p v-if="!page.plans.length" class="msg">No passes are on sale right now.</p>
        <div class="offers">
          <button v-for="offer in page.plans" :key="offer.id" type="button" class="offer"
            :class="{ chosen: choice?.id === offer.id }" @click="pick(offer)" :disabled="busy">
            <span class="time">{{ formatDuration(offer.duration_minutes) }}</span>
            <span class="price">{{ formatKes(offer.price_minor) }}</span>
          </button>
        </div>
        <form v-if="choice" class="card" @submit.prevent="buy">
          <label for="phone">M-Pesa phone number</label>
          <input id="phone" v-model="phone" inputmode="tel" autocomplete="tel" placeholder="0712 345 678" :disabled="!!order || busy" required />
          <p v-if="order" class="muted">To change your phone number, select a pass again. If you already approved payment, check its status first.</p>
          <button class="pay" type="submit" :disabled="busy || checking || !retryable || orderExpired || page.sales_paused">
            {{ busy ? 'Please wait…' : `Test pay ${formatKes(order?.gross_minor ?? choice.price_minor)}` }}
          </button>
          <p v-if="stk?.state === 'created' || stk?.state === 'sent'" class="muted" role="status">Waiting for your M-Pesa prompt or confirmation…</p>
          <p v-else-if="stk?.state === 'answered'" class="muted" role="status">Receipt received. Awaiting independent verification.</p>
          <p v-else-if="stk?.state === 'expired'" class="muted" role="status">Prompt timed out. A late payment can still be checked. Do not pay again if you already approved it.</p>
          <p v-else-if="stk?.state === 'failed'" class="muted" role="status">Prompt failed. You may try again.</p>
          <p v-if="orderExpired" class="muted">Order expired; late receipts can still be reconciled.</p>
          <button v-if="order && !polling" type="button" :disabled="busy || checking" @click="refreshOrder">Check again</button>
        </form>
        <details v-if="!choice || !order" class="card voucher">
          <summary>Have a voucher?</summary>
          <form class="voucher-form" @submit.prevent="redeemVoucher">
            <label for="voucher-code">Voucher code</label>
            <input id="voucher-code" v-model="voucher" autocomplete="off" autocapitalize="characters" placeholder="XXXX-XXXX-XXXX" required />
            <label for="voucher-phone">Your phone number</label>
            <input id="voucher-phone" v-model="voucherPhone" inputmode="tel" autocomplete="tel" placeholder="0712 345 678" required />
            <button class="pay" type="submit" :disabled="busy">{{ busy ? 'Please wait…' : 'Use voucher' }}</button>
          </form>
        </details>
        <p v-if="error" class="error" role="alert">{{ error }}</p>
      </template>
      <footer v-if="page.care_phone" class="muted">Need help? Call {{ page.care_phone }}</footer>
    </template>
  </main>
</template>

<style scoped>
.code { font-size: 1.05rem; word-break: break-all; }
.code strong { letter-spacing: 0.06em; }
.portal { min-height: 100vh; background: var(--bg); color: var(--text); padding: 20px 16px 40px; max-width: 480px; margin: 0 auto; font-size: 16px; }
header h1 { font-size: 26px; margin: 8px 0 4px; }
.muted { color: var(--muted); }
.msg { text-align: center; margin-top: 60px; color: var(--muted); }
.advert { display: block; margin: 12px 0; }
.advert img { display: block; width: 100%; max-height: 220px; object-fit: cover; border-radius: 10px; border: 1px solid var(--line); }
.notice-box { background: var(--card); border: 1px solid var(--line); border-left: 4px solid var(--accent); border-radius: 10px; padding: 10px 12px; margin: 12px 0; }
.offers { display: grid; grid-template-columns: 1fr 1fr; gap: 12px; margin: 16px 0; }
.offer { background: var(--card); color: var(--text); border: 2px solid var(--line); border-radius: 14px; padding: 16px 10px; display: flex; flex-direction: column; gap: 6px; align-items: center; cursor: pointer; font: inherit; }
.offer.chosen { border-color: var(--accent); box-shadow: 0 0 0 3px color-mix(in srgb, var(--accent) 25%, transparent); }
.time { font-weight: 600; }
.price { color: var(--accent); font-weight: 700; font-size: 18px; }
.card { background: var(--card); border: 1px solid var(--line); border-radius: 14px; padding: 16px; display: flex; flex-direction: column; gap: 10px; }
.card input { height: 48px; border: 1px solid var(--line); border-radius: 10px; padding: 0 12px; font-size: 18px; background: var(--bg); color: var(--text); }
.pay { height: 52px; border: 0; border-radius: 12px; background: var(--accent); color: #fff; font-size: 18px; font-weight: 700; cursor: pointer; }
.pay:disabled { opacity: 0.6; cursor: not-allowed; }
.voucher { margin-top: 16px; }
.voucher summary { cursor: pointer; font-weight: 600; }
.voucher-form { display: flex; flex-direction: column; gap: 10px; margin-top: 12px; }
.voucher-form input { height: 48px; border: 1px solid var(--line); border-radius: 10px; padding: 0 12px; font-size: 18px; background: var(--bg); color: var(--text); }
.done h2 { margin: 0; color: var(--accent); }
.error { color: #dc2626; margin-top: 10px; }
footer { margin-top: 24px; text-align: center; }
</style>
